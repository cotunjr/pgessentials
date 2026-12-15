//! Inline forms for restore, create and drop.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use pgessentials_core::archive::InputFormat;
use pgessentials_core::dblist::format_size;
use pgessentials_core::log;
use pgessentials_core::restore::{self, InputInfo, RestoreRequest, RestoreTarget};

use super::MainView;
use super::ops::Outcome;
use crate::i18n;

pub(crate) enum Form {
    Restore(RestoreForm),
}

pub(crate) struct RestoreForm {
    file: PathBuf,
    info: InputInfo,
    /// The database that "replace" would replace (the selection when opened).
    replace_target: Option<String>,
    replace: bool,
    new_name: Entity<InputState>,
    typed: Entity<InputState>,
}

impl MainView {
    pub(crate) fn pick_restore_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(file) = paths.into_iter().next() else {
                return;
            };
            let f = file.clone();
            let info = cx
                .background_executor()
                .spawn(async move { restore::inspect_input(&f) })
                .await;
            this.update_in(cx, |this, window, cx| match info {
                Ok(info) => this.open_restore_form(file, info, window, cx),
                Err(e) => {
                    log::warn("ui", "RESTORE_INPUT_REJECTED")
                        .ctx("file", file.display().to_string())
                        .err(&e)
                        .write();
                    this.set_error(&e, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_restore_form(
        &mut self,
        file: PathBuf,
        info: InputInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_name = cx.new(|cx| InputState::new(window, cx));
        let typed = cx.new(|cx| InputState::new(window, cx));
        self.form = Some(Form::Restore(RestoreForm {
            file,
            info,
            replace_target: self.selected.clone(),
            replace: false,
            new_name,
            typed,
        }));
        self.outcome = None;
        self.tab = 0;
        cx.notify();
    }

    fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.notify();
    }

    fn start_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Form::Restore(f)) = &self.form else {
            return;
        };
        let target = match (&f.replace_target, f.replace) {
            (Some(name), true) => RestoreTarget::Replace {
                name: name.clone(),
                typed: f.typed.read(cx).value().trim().to_string(),
            },
            _ => RestoreTarget::New(f.new_name.read(cx).value().trim().to_string()),
        };
        // Cheap checks first, so the form stays open for a correction.
        let precheck = match &target {
            RestoreTarget::New(n) => pgessentials_core::ident::validate_new_name(n),
            RestoreTarget::Replace { name, typed } if typed != name => {
                Err(pgessentials_core::Error::NameMismatch)
            }
            RestoreTarget::Replace { .. } => Ok(()),
        };
        if let Err(e) = precheck {
            self.set_error(&e, cx);
            return;
        }
        if let Some(problem) = self.tools_problem() {
            self.set_status(problem, true, cx);
            return;
        }
        let (Some(conn), Some(tools)) = (&self.conn, self.current_tools().cloned()) else {
            return;
        };
        let params = conn.params.clone();
        let req = RestoreRequest {
            file: f.file.clone(),
            target,
        };
        self.form = None;
        let title = format!("{} — {}", self.s().restore_title, req.target.name());
        self.start_op(
            title,
            window,
            cx,
            move |cancel, progress| {
                let op = log::new_operation_id();
                restore::restore(&params, &tools, &req, cancel, &op, progress)
            },
            |this, result, window, cx| match result {
                Ok(out) => {
                    this.selected = Some(out.database.clone());
                    this.outcome = Some(Outcome::Restored(out));
                    this.refresh_databases(window, cx);
                }
                Err(e) => this.set_error(&e, cx),
            },
        );
    }

    pub(crate) fn render_form(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.s();
        let busy = self.busy();
        let theme = cx.theme();
        let Some(Form::Restore(f)) = &self.form else {
            return None;
        };
        let format = match f.info.format {
            InputFormat::Zip => i18n::fmt(
                s.format_zip,
                &[
                    f.info.entry.as_deref().unwrap_or(""),
                    &format_size(f.info.size as i64),
                ],
            ),
            InputFormat::Custom => s.format_custom.to_string(),
            InputFormat::PlainSql => s.format_plain.to_string(),
        };
        let replace = f.replace && f.replace_target.is_some();
        let mut col = v_flex()
            .gap_2()
            .p_3()
            .m_4()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(s.restore_title),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(theme.muted_foreground).child(s.file))
                    .child(div().truncate().child(f.file.display().to_string())),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format),
            )
            .child(
                Radio::new("restore-new")
                    .label(s.restore_as_new)
                    .checked(!replace)
                    .on_click(cx.listener(|this, _: &bool, _, cx| {
                        if let Some(Form::Restore(f)) = &mut this.form {
                            f.replace = false;
                            cx.notify();
                        }
                    })),
            )
            .when(!replace, |c| {
                c.child(
                    h_flex()
                        .gap_2()
                        .pl_6()
                        .child(div().text_sm().child(s.new_name))
                        .child(Input::new(&f.new_name).small().w(px(260.))),
                )
            });
        if let Some(target) = &f.replace_target {
            col = col
                .child(
                    Radio::new("restore-replace")
                        .label(i18n::fmt(s.restore_replace, &[target]))
                        .checked(replace)
                        .on_click(cx.listener(|this, _: &bool, _, cx| {
                            if let Some(Form::Restore(f)) = &mut this.form {
                                f.replace = true;
                                cx.notify();
                            }
                        })),
                )
                .when(replace, |c| {
                    c.child(
                        v_flex()
                            .gap_2()
                            .pl_6()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.warning)
                                    .child(i18n::fmt(s.replace_note, &[target])),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .child(i18n::fmt(s.type_to_confirm, &[target])),
                                    )
                                    .child(Input::new(&f.typed).small().w(px(260.))),
                            ),
                    )
                });
        }
        col = col.child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("restore-cancel")
                        .small()
                        .label(s.cancel)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_form(cx))),
                )
                .child(
                    Button::new("restore-start")
                        .small()
                        .map(|b| if replace { b.danger() } else { b.primary() })
                        .label(s.start_restore)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.start_restore(window, cx)
                        })),
                ),
        );
        Some(col.into_any_element())
    }
}
