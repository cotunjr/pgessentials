//! The SQL tab: a query tool. Statements run in autocommit on a connection
//! that stays open between runs.

use std::sync::{Arc, Mutex};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use pgessentials_core::Error;
use pgessentials_core::console::{self, ConsoleOutput, ConsoleSession};

use super::MainView;
use crate::i18n::{self, Lang};

pub(crate) struct ConsoleState {
    editor: Entity<EditorState>,
    session: Arc<Mutex<ConsoleSession>>,
    /// Output lines of the last run.
    lines: Vec<SharedString>,
    last_ok: Option<bool>,
}

impl ConsoleState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let editor = cx.new(|cx| EditorState::new(window, cx).line_number(true));
        Self {
            editor,
            session: Arc::new(Mutex::new(ConsoleSession::new())),
            lines: Vec::new(),
            last_ok: None,
        }
    }
}

/// Renders a run's output as text lines.
fn output_lines(lang: Lang, out: &ConsoleOutput) -> Vec<SharedString> {
    let s = lang.s();
    let mut lines: Vec<SharedString> = Vec::new();
    for st in &out.statements {
        lines.push(st.tag().into());
        if let Some(rs) = &st.result {
            for l in console::format_table(rs, s.null).lines() {
                lines.push(l.to_string().into());
            }
            let footer = if rs.total_rows as usize > rs.rows.len() {
                i18n::fmt(
                    s.rows_first,
                    &[&rs.rows.len().to_string(), &rs.total_rows.to_string()],
                )
            } else {
                i18n::fmt(s.rows_n, &[&rs.total_rows.to_string()])
            };
            lines.push(footer.into());
        }
        lines.push(SharedString::default());
    }
    lines.push(s.run_done.into());
    lines
}

fn error_lines(lang: Lang, e: &Error) -> Vec<SharedString> {
    let s = lang.s();
    match e {
        Error::Postgres {
            code,
            message,
            position,
        } => vec![
            i18n::fmt(s.error_at, &[message]).into(),
            match position {
                Some(p) => i18n::fmt(s.sqlstate_position, &[code, &p.to_string()]),
                None => i18n::fmt(s.sqlstate_only, &[code]),
            }
            .into(),
        ],
        other => i18n::error_text(lang, other)
            .lines()
            .map(|l| SharedString::from(l.to_string()))
            .collect(),
    }
}

impl MainView {
    /// Closes the query-tool connection (after connecting elsewhere or
    /// disconnecting); an open transaction ends without a commit.
    pub(crate) fn close_console(&mut self, cx: &mut Context<Self>) {
        let session = self.console.session.clone();
        cx.background_spawn(async move {
            session.lock().unwrap_or_else(|e| e.into_inner()).close();
        })
        .detach();
    }

    fn run_console(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(conn), Some(db)) = (&self.conn, self.selected.clone()) else {
            return;
        };
        let params = conn.params.clone();
        let sql = self.console.editor.read(cx).value().to_string();
        let rules = self.profile.sql_rules.clone();
        let session = self.console.session.clone();
        let title = format!("{} — {db}", self.s().run_sql);
        self.start_op(
            title,
            window,
            cx,
            move |cancel, _| {
                let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
                session.run(&params, &db, &sql, &rules, cancel)
            },
            move |this, result, window, cx| {
                let lang = this.lang;
                match result {
                    Ok(out) => {
                        this.console.lines = output_lines(lang, &out);
                        this.console.last_ok = Some(true);
                        // Statements may have changed tables or databases.
                        this.refresh_databases(window, cx);
                    }
                    Err(e) => {
                        this.console.lines = error_lines(lang, &e);
                        this.console.last_ok = Some(false);
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn render_console(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let op_el = self.render_op(cx);
        let theme = cx.theme();
        let Some(db) = self.selected.clone().filter(|_| self.conn.is_some()) else {
            return div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(s.select_database)
                .into_any_element();
        };
        let busy = self.busy();
        let lines = self.console.lines.clone();
        let color = match self.console.last_ok {
            Some(false) => theme.danger,
            _ => theme.foreground,
        };
        let output = uniform_list("sql-output", lines.len(), move |range, _, _| {
            range
                .map(|i| div().id(i).whitespace_nowrap().child(lines[i].clone()))
                .collect::<Vec<_>>()
        })
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .flex_1()
        .min_h_0()
        .font_family(theme.mono_font_family.clone())
        .text_sm()
        .text_color(color);

        v_flex()
            .size_full()
            .p_2()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(s.sql_hint),
            )
            .child(
                div()
                    .h(px(220.))
                    .child(Editor::new(&self.console.editor).h_full()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("sql-run")
                            .primary()
                            .small()
                            .label(s.run_sql)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.run_console(window, cx)
                            })),
                    )
                    .child(div().text_xs().text_color(theme.muted_foreground).child(db)),
            )
            .children(op_el)
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(output),
            )
            .into_any_element()
    }
}
