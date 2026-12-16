//! The Server tab: live sessions, their locks, cancel and terminate.
//! Query texts are shown, never logged.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use pgessentials_core::activity::{self, LockInfo, SessionActivity, Stop};
use pgessentials_core::{ConnParams, Error};

use super::MainView;
use crate::i18n;

pub(crate) const TAB: usize = 4;
const POLL: Duration = Duration::from_secs(2);

pub(crate) struct ServerState {
    /// Dashboard connection, opened on first use and kept.
    client: Arc<Mutex<Option<postgres::Client>>>,
    sessions: Vec<SessionActivity>,
    selected: Option<i32>,
    locks: Vec<LockInfo>,
    polling: bool,
    /// A stop waiting for confirmation.
    confirm: Option<(i32, Stop)>,
    error: Option<String>,
}

impl ServerState {
    pub(crate) fn new() -> Self {
        Self {
            client: Arc::new(Mutex::new(None)),
            sessions: Vec::new(),
            selected: None,
            locks: Vec::new(),
            polling: false,
            confirm: None,
            error: None,
        }
    }
}

/// Runs `f` on the dashboard connection, opening it when needed. A failed
/// call drops the connection so the next one reconnects.
fn with_client<T>(
    slot: &Mutex<Option<postgres::Client>>,
    params: &ConnParams,
    f: impl FnOnce(&mut postgres::Client) -> Result<T, Error>,
) -> Result<T, Error> {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_none_or(|c| c.is_closed()) {
        *guard = Some(params.connect()?);
    }
    let result = f(guard.as_mut().expect("connected"));
    if result.is_err() {
        *guard = None;
    }
    result
}

impl MainView {
    /// Starts refreshing while the Server tab is visible.
    pub(crate) fn ensure_server_polling(&mut self, cx: &mut Context<Self>) {
        if self.tab != TAB || self.conn.is_none() || self.server.polling {
            return;
        }
        self.server.polling = true;
        cx.spawn(async move |this, cx| {
            loop {
                let job = this
                    .update(cx, |this, _| {
                        let visible = this.tab == TAB && this.conn.is_some();
                        if !visible {
                            this.server.polling = false;
                            return None;
                        }
                        let params = this.conn.as_ref()?.params.clone();
                        Some((params, this.server.client.clone(), this.server.selected))
                    })
                    .ok()
                    .flatten();
                let Some((params, slot, selected)) = job else {
                    break;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        with_client(&slot, &params, |c| {
                            let sessions = activity::sessions(c)?;
                            let locks = match selected {
                                Some(pid) => activity::locks(c, pid)?,
                                None => Vec::new(),
                            };
                            Ok((sessions, locks))
                        })
                    })
                    .await;
                let alive = this.update(cx, |this, cx| {
                    match result {
                        Ok((sessions, locks)) => {
                            this.server.error = None;
                            this.server.sessions = sessions;
                            this.server.locks = locks;
                        }
                        Err(e) => this.server.error = Some(i18n::error_text(this.lang, &e)),
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(POLL).await;
            }
        })
        .detach();
    }

    /// Drops the dashboard connection (after connecting elsewhere or disconnecting).
    pub(crate) fn reset_server(&mut self, cx: &mut Context<Self>) {
        self.server.sessions.clear();
        self.server.locks.clear();
        self.server.selected = None;
        self.server.confirm = None;
        let slot = self.server.client.clone();
        cx.background_spawn(async move {
            slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        })
        .detach();
    }

    fn stop_session(&mut self, pid: i32, how: Stop, cx: &mut Context<Self>) {
        let Some(conn) = &self.conn else { return };
        let params = conn.params.clone();
        let slot = self.server.client.clone();
        self.server.confirm = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { with_client(&slot, &params, |c| activity::stop(c, pid, how)) })
                .await;
            this.update(cx, |this, cx| {
                let s = this.s();
                match result {
                    Ok(true) => {
                        let msg = match how {
                            Stop::CancelQuery => s.query_cancelled,
                            Stop::Terminate => s.session_terminated,
                        };
                        this.set_status(i18n::fmt(msg, &[&pid.to_string()]), false, cx);
                    }
                    Ok(false) => {
                        this.set_status(i18n::fmt(s.session_gone, &[&pid.to_string()]), true, cx)
                    }
                    Err(e) => this.set_error(&e, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn render_session_detail(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pid = self.server.selected?;
        let session = self.server.sessions.iter().find(|s| s.pid == pid)?;
        let s = self.s();
        let theme = cx.theme();
        let buttons = match self.server.confirm {
            Some((p, how)) if p == pid => {
                let question = match how {
                    Stop::CancelQuery => s.confirm_cancel_query,
                    Stop::Terminate => s.confirm_terminate,
                };
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child(i18n::fmt(question, &[&pid.to_string()])),
                    )
                    .child(
                        Button::new("stop-yes")
                            .small()
                            .danger()
                            .label(s.yes)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.stop_session(pid, how, cx)
                            })),
                    )
                    .child(
                        Button::new("stop-no")
                            .small()
                            .label(s.no)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.server.confirm = None;
                                cx.notify();
                            })),
                    )
            }
            _ => h_flex()
                .gap_2()
                .child(
                    Button::new("cancel-query")
                        .small()
                        .label(s.cancel_query)
                        .disabled(!session.is_active())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.server.confirm = Some((pid, Stop::CancelQuery));
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("terminate-session")
                        .small()
                        .danger()
                        .label(s.terminate_session)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.server.confirm = Some((pid, Stop::Terminate));
                            cx.notify();
                        })),
                ),
        };
        let mut locks = v_flex().gap_0p5().text_sm();
        for l in &self.server.locks {
            locks = locks.child(
                h_flex()
                    .gap_2()
                    .when(!l.granted, |el| el.text_color(theme.danger))
                    .child(div().w(px(110.)).child(l.locktype.clone()))
                    .child(
                        div()
                            .w(px(200.))
                            .truncate()
                            .child(l.relation.clone().unwrap_or_default()),
                    )
                    .child(div().w(px(200.)).child(l.mode.clone()))
                    .child(if l.granted {
                        s.lock_granted
                    } else {
                        s.lock_waiting
                    }),
            );
        }
        Some(
            v_flex()
                .id("session-detail")
                .h(px(230.))
                .flex_shrink_0()
                .overflow_y_scroll()
                .p_2()
                .gap_2()
                .border_t_1()
                .border_color(theme.border)
                .child(buttons)
                .child(
                    div()
                        .p_2()
                        .rounded_md()
                        .bg(theme.muted)
                        .font_family(theme.mono_font_family.clone())
                        .text_sm()
                        .whitespace_normal()
                        .child(session.query.clone()),
                )
                .when(!self.server.locks.is_empty(), |el| {
                    el.child(div().font_weight(FontWeight::SEMIBOLD).child(s.locks))
                        .child(locks)
                })
                .into_any_element(),
        )
    }

    pub(crate) fn render_server(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        if self.conn.is_none() {
            return div()
                .p_4()
                .text_color(cx.theme().muted_foreground)
                .child(s.not_connected)
                .into_any_element();
        }
        let detail = self.render_session_detail(cx);
        let theme = cx.theme();
        let cell = |t: String, w: f32| div().w(px(w)).flex_shrink_0().truncate().child(t);
        let header = h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .border_b_1()
            .border_color(theme.border)
            .child(cell("PID".into(), 60.))
            .child(cell(s.database.into(), 110.))
            .child(cell(s.user.into(), 90.))
            .child(cell(s.application.into(), 120.))
            .child(cell(s.client.into(), 100.))
            .child(cell(s.state.into(), 120.))
            .child(cell(s.wait.into(), 130.))
            .child(cell(s.duration.into(), 70.))
            .child(cell(s.blocked_by.into(), 80.))
            .child(div().flex_1().child(s.query));
        let mut rows = v_flex()
            .id("session-list")
            .role(Role::List)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_sm();
        for a in &self.server.sessions {
            let pid = a.pid;
            let selected = self.server.selected == Some(pid);
            let blocked = !a.blocked_by.is_empty();
            let duration = a
                .query_seconds
                .filter(|_| a.is_active())
                .map(activity::format_seconds)
                .unwrap_or_default();
            rows = rows.child(
                h_flex()
                    .id(SharedString::from(format!("session:{pid}")))
                    .role(Role::ListItem)
                    .flex_shrink_0()
                    .aria_label(pid.to_string())
                    .aria_selected(selected)
                    .gap_2()
                    .px_2()
                    .py_0p5()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .when(blocked, |el| el.text_color(theme.danger))
                    .hover(|st| st.bg(theme.muted))
                    .child(cell(pid.to_string(), 60.))
                    .child(cell(a.database.clone().unwrap_or_default(), 110.))
                    .child(cell(a.user.clone().unwrap_or_default(), 90.))
                    .child(cell(a.application.clone(), 120.))
                    .child(cell(
                        a.client.clone().unwrap_or_else(|| s.local_socket.into()),
                        100.,
                    ))
                    .child(cell(a.state.clone().unwrap_or_default(), 120.))
                    .child(cell(a.wait(), 130.))
                    .child(cell(duration, 70.))
                    .child(cell(
                        a.blocked_by
                            .iter()
                            .map(i32::to_string)
                            .collect::<Vec<_>>()
                            .join(", "),
                        80.,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .child(pgessentials_core::console::one_line(&a.query, 200)),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.server.selected = Some(pid);
                        this.server.confirm = None;
                        this.server.locks.clear();
                        cx.notify();
                    }))
                    .test_support(),
            );
        }
        v_flex()
            .size_full()
            .when_some(self.server.error.clone(), |el, err| {
                el.child(div().p_2().text_sm().text_color(theme.danger).child(err))
            })
            .child(header)
            .child(rows)
            .children(detail)
            .into_any_element()
    }
}
