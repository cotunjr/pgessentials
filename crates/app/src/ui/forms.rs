//! Inline forms for restore, create and drop.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use pgessentials_core::archive::InputFormat;
use pgessentials_core::backup::BackupOptions;
use pgessentials_core::catalog::{DbObject, ObjectKind};
use pgessentials_core::dblist::format_size;
use pgessentials_core::dbops::{self, DropRequest, Session};
use pgessentials_core::objops::{self, Action, ObjectRequest};
use pgessentials_core::restore::{self, InputInfo, RestoreRequest, RestoreTarget};
use pgessentials_core::{Error, ident, log};

use super::MainView;
use super::ops::Outcome;
use crate::i18n::{self, S};

pub(crate) enum Form {
    Restore(RestoreForm),
    Create(CreateForm),
    Drop(DropForm),
    Backup(super::backup_form::BackupForm),
    /// Drop or truncate one object; shown on the Object tab.
    Object(ObjectForm),
}

pub(crate) struct ObjectForm {
    db: String,
    object: DbObject,
    action: Action,
    /// Back up the table first (tables only, on by default).
    backup_first: bool,
    typed: Entity<InputState>,
}

pub(crate) struct RestoreForm {
    file: PathBuf,
    info: InputInfo,
    /// The database that "replace" would replace (the selection when opened).
    replace_target: Option<String>,
    replace: bool,
    new_name: Entity<InputState>,
    typed: Entity<InputState>,
    guarded: Vec<String>,
}

pub(crate) struct CreateForm {
    name: Entity<InputState>,
    _sub: Subscription,
}

pub(crate) struct DropForm {
    name: String,
    size: Option<i64>,
    /// `None` while loading.
    sessions: Option<Vec<Session>>,
    guarded: Vec<String>,
    backup_first: bool,
    typed: Entity<InputState>,
}

pub(crate) fn panel(cx: &App) -> Div {
    v_flex()
        .gap_2()
        .p_3()
        .m_4()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
}

fn guarded_warning(s: &'static S, guarded: &[String], cx: &App) -> Option<Div> {
    (!guarded.is_empty()).then(|| {
        div()
            .text_sm()
            .text_color(cx.theme().danger)
            .child(i18n::fmt(s.guarded_running, &[&guarded.join(", ")]))
    })
}

impl MainView {
    fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.notify();
    }

    pub(crate) fn show_form(&mut self, form: Form, cx: &mut Context<Self>) {
        self.tab = match form {
            Form::Object(_) => super::explorer::TAB,
            _ => 0,
        };
        self.form = Some(form);
        self.outcome = None;
        cx.notify();
    }

    /// Looks for guarded processes in the background and stores them in the
    /// open form.
    fn check_guarded(&mut self, cx: &mut Context<Self>) {
        let guarded = self.profile.guarded_processes.clone();
        if guarded.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let running = cx
                .background_executor()
                .spawn(async move { dbops::running_guarded(&guarded) })
                .await;
            this.update(cx, |this, cx| {
                match &mut this.form {
                    Some(Form::Restore(f)) => f.guarded = running,
                    Some(Form::Drop(f)) => f.guarded = running,
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- restore ------------------------------------------------------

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
        let form = Form::Restore(RestoreForm {
            file,
            info,
            replace_target: self.selected.clone(),
            replace: false,
            new_name,
            typed,
            guarded: Vec::new(),
        });
        self.show_form(form, cx);
        self.check_guarded(cx);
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
            RestoreTarget::New(n) => ident::validate_new_name(n),
            RestoreTarget::Replace { name, typed } if typed != name => Err(Error::NameMismatch),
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

    fn render_restore(&self, f: &RestoreForm, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let busy = self.busy();
        let theme = cx.theme();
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
        let mut col = panel(cx)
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
                            .children(guarded_warning(s, &f.guarded, cx))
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
        col.child(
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
        )
        .into_any_element()
    }

    // ---- create -------------------------------------------------------

    pub(crate) fn open_create_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx));
        let sub = cx.subscribe_in(&name, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.start_create(window, cx);
            }
        });
        name.update(cx, |n, cx| n.focus(window, cx));
        self.show_form(Form::Create(CreateForm { name, _sub: sub }), cx);
    }

    fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(Form::Create(f)), Some(conn)) = (&self.form, &self.conn) else {
            return;
        };
        let name = f.name.read(cx).value().trim().to_string();
        if let Err(e) = ident::validate_new_name(&name) {
            self.set_error(&e, cx);
            return;
        }
        let params = conn.params.clone();
        self.form = None;
        let title = format!("{} — {name}", self.s().create_title);
        self.start_op(
            title,
            window,
            cx,
            move |_, _| {
                let op = log::new_operation_id();
                dbops::create(&params, &name, &op).map(|()| name)
            },
            |this, result, window, cx| match result {
                Ok(name) => {
                    let text = i18n::fmt(this.s().created, &[&name]);
                    this.selected = Some(name);
                    this.set_status(text, false, cx);
                    this.refresh_databases(window, cx);
                }
                Err(e) => this.set_error(&e, cx),
            },
        );
    }

    fn render_create(&self, f: &CreateForm, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        panel(cx)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(s.create_title),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().text_sm().child(s.new_name))
                    .child(Input::new(&f.name).small().w(px(260.))),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(s.name_rule),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("create-cancel")
                            .small()
                            .label(s.cancel)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.close_form(cx)),
                            ),
                    )
                    .child(
                        Button::new("create-start")
                            .small()
                            .primary()
                            .label(s.create)
                            .disabled(self.busy())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.start_create(window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    // ---- drop ---------------------------------------------------------

    pub(crate) fn open_drop_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(db), Some(conn)) = (self.selected_info(), &self.conn) else {
            return;
        };
        let name = db.name.clone();
        let size = db.size_bytes;
        let params = conn.params.clone();
        let typed = cx.new(|cx| InputState::new(window, cx));
        self.show_form(
            Form::Drop(DropForm {
                name: name.clone(),
                size,
                sessions: None,
                guarded: Vec::new(),
                backup_first: true,
                typed,
            }),
            cx,
        );
        self.check_guarded(cx);
        cx.spawn(async move |this, cx| {
            let sessions = cx
                .background_executor()
                .spawn(async move {
                    let mut c = params.connect()?;
                    dbops::sessions(&mut c, &name)
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(Form::Drop(f)) = &mut this.form {
                    f.sessions = Some(sessions.unwrap_or_default());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn start_drop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(Form::Drop(f)), Some(conn)) = (&self.form, &self.conn) else {
            return;
        };
        let typed = f.typed.read(cx).value().trim().to_string();
        if typed != f.name {
            self.set_error(&Error::NameMismatch, cx);
            return;
        }
        if f.backup_first
            && let Some(problem) = self.tools_problem()
        {
            self.set_status(problem, true, cx);
            return;
        }
        let params = conn.params.clone();
        let tools = self.current_tools().cloned();
        let name = f.name.clone();
        let backup = f.backup_first.then(|| self.backup_target());
        self.form = None;
        let title = format!("{} — {name}", self.s().drop.trim_end_matches('…'));
        self.start_op(
            title,
            window,
            cx,
            move |cancel, progress| {
                let op = log::new_operation_id();
                let req = DropRequest {
                    backup: backup.map(|b| b.resolve(&params, &name)),
                    name,
                    typed,
                };
                let out =
                    dbops::drop_database(&params, tools.as_ref(), &req, cancel, &op, progress);
                out.map(|o| (req.name, o))
            },
            |this, result, window, cx| match result {
                Ok((name, out)) => {
                    let text = match &out.backup {
                        Some(b) => i18n::fmt(
                            this.s().dropped_with_backup,
                            &[&name, &b.path.display().to_string()],
                        ),
                        None => i18n::fmt(this.s().dropped, &[&name]),
                    };
                    if let Some(b) = out.backup
                        && let Some(dir) = b.path.parent()
                    {
                        this.config.last_backup_dir = Some(dir.to_path_buf());
                        this.save_config();
                    }
                    this.selected = None;
                    this.set_status(text, false, cx);
                    this.refresh_databases(window, cx);
                }
                Err(e) => this.set_error(&e, cx),
            },
        );
    }

    fn render_drop(&self, f: &DropForm, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let size = f
            .size
            .map(format_size)
            .unwrap_or_else(|| s.unknown.to_string());
        let mut sessions = v_flex().gap_1().text_sm().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(s.sessions_title),
        );
        match &f.sessions {
            None => sessions = sessions.child(div().text_color(theme.muted_foreground).child("…")),
            Some(list) if list.is_empty() => {
                sessions = sessions.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(s.no_sessions),
                )
            }
            Some(list) => {
                for (i, ses) in list.iter().enumerate() {
                    let addr = ses
                        .client_addr
                        .clone()
                        .unwrap_or_else(|| s.local_socket.to_string());
                    let app = if ses.application.is_empty() {
                        "—"
                    } else {
                        &ses.application
                    };
                    sessions = sessions.child(
                        h_flex()
                            .id(("session", i))
                            .gap_3()
                            .child(div().w(px(70.)).child(ses.pid.to_string()))
                            .child(div().w(px(160.)).truncate().child(app.to_string()))
                            .child(div().w(px(140.)).child(addr))
                            .child(
                                div()
                                    .w(px(110.))
                                    .child(ses.user.clone().unwrap_or_default()),
                            )
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(ses.state.clone().unwrap_or_default()),
                            ),
                    );
                }
                sessions = sessions.child(div().text_color(theme.warning).child(s.sessions_forced));
            }
        }
        panel(cx)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.danger)
                    .child(i18n::fmt(s.drop_title, &[&f.name])),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(theme.muted_foreground).child(s.size))
                    .child(size),
            )
            .child(sessions)
            .children(guarded_warning(s, &f.guarded, cx))
            .child(
                Checkbox::new("backup-first")
                    .label(s.backup_first)
                    .checked(f.backup_first)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        if let Some(Form::Drop(f)) = &mut this.form {
                            f.backup_first = *checked;
                            cx.notify();
                        }
                    })),
            )
            .when(!f.backup_first, |c| {
                c.child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(s.no_backup_warning),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child(i18n::fmt(s.type_to_confirm, &[&f.name])),
                    )
                    .child(Input::new(&f.typed).small().w(px(260.))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("drop-cancel").small().label(s.cancel).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.close_form(cx)),
                        ),
                    )
                    .child(
                        Button::new("drop-start")
                            .small()
                            .danger()
                            .label(s.drop_button)
                            .disabled(self.busy())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.start_drop(window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    // ---- object drop / truncate -----------------------------------------

    pub(crate) fn open_object_form(
        &mut self,
        db: String,
        object: DbObject,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = cx.new(|cx| InputState::new(window, cx));
        typed.update(cx, |t, cx| t.focus(window, cx));
        let backup_first = object.kind == ObjectKind::Table;
        self.show_form(
            Form::Object(ObjectForm {
                db,
                object,
                action,
                backup_first,
                typed,
            }),
            cx,
        );
    }

    fn submit_object_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Form::Object(f)) = &self.form else {
            return;
        };
        let typed = f.typed.read(cx).value().trim().to_string();
        if typed != f.object.confirm_name() {
            self.set_error(&Error::NameMismatch, cx);
            return;
        }
        if f.backup_first
            && let Some(problem) = self.tools_problem()
        {
            self.set_status(problem, true, cx);
            return;
        }
        let backup = f.backup_first.then(|| {
            let mut target = self.backup_target();
            target.options = BackupOptions {
                tables: vec![(f.object.schema.clone(), f.object.name.clone())],
                ..Default::default()
            };
            target
        });
        let (db, object, action) = (f.db.clone(), f.object.clone(), f.action);
        self.form = None;
        self.start_object_action(db, object, action, typed, backup, window, cx);
    }

    /// Runs `action` on the worker; `typed` is checked again in core.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_object_action(
        &mut self,
        db: String,
        object: DbObject,
        action: Action,
        typed: String,
        backup: Option<super::ops::BackupTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conn) = &self.conn else { return };
        let params = conn.params.clone();
        let tools = self.current_tools().cloned();
        let s = self.s();
        let verb = match action {
            Action::Drop { .. } => s.drop.trim_end_matches('…'),
            Action::Truncate { .. } => s.truncate.trim_end_matches('…'),
            Action::RefreshMaterializedView => s.refresh_matview,
        };
        let title = format!("{verb} — {}.{}", object.schema, object.name);
        let req_object = object.clone();
        let req_db = db.clone();
        self.start_op(
            title,
            window,
            cx,
            move |cancel, progress| {
                let op = log::new_operation_id();
                let req = ObjectRequest {
                    backup: backup.map(|b| b.resolve(&params, &req_db)),
                    database: req_db,
                    object: req_object,
                    action,
                    typed,
                };
                objops::run(&params, tools.as_ref(), &req, cancel, &op, progress)
            },
            move |this, result, window, cx| match result {
                Ok(backup) => {
                    let s = this.s();
                    let name = format!("{}.{}", object.schema, object.name);
                    let mut text = match action {
                        Action::Drop { .. } => i18n::fmt(s.object_dropped, &[&name]),
                        Action::Truncate { .. } => i18n::fmt(s.object_truncated, &[&name]),
                        Action::RefreshMaterializedView => i18n::fmt(s.matview_refreshed, &[&name]),
                    };
                    if let Some(b) = backup {
                        text = format!(
                            "{text} {}",
                            i18n::fmt(
                                s.backup_done,
                                &[
                                    &b.path.display().to_string(),
                                    &format_size(b.zip_bytes as i64)
                                ]
                            )
                        );
                        if let Some(dir) = b.path.parent() {
                            this.config.last_backup_dir = Some(dir.to_path_buf());
                            this.save_config();
                        }
                    }
                    if matches!(action, Action::Drop { .. }) {
                        this.clear_subject(&object);
                    } else {
                        this.refresh_subject(window, cx);
                    }
                    this.load_db(db.clone(), cx);
                    this.set_status(text, false, cx);
                }
                Err(e) => this.set_error(&e, cx),
            },
        );
    }

    fn render_object_form(&self, f: &ObjectForm, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let name = format!("{}.{}", f.object.schema, f.object.name);
        let (title, cascade, restart) = match f.action {
            Action::Drop { cascade } => (i18n::fmt(s.drop_object_title, &[&name]), cascade, None),
            Action::Truncate {
                cascade,
                restart_identity,
            } => (
                i18n::fmt(s.truncate_title, &[&name]),
                cascade,
                Some(restart_identity),
            ),
            Action::RefreshMaterializedView => return div().into_any_element(),
        };
        let is_table = f.object.kind == ObjectKind::Table;
        panel(cx)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.danger)
                    .child(title),
            )
            .child(
                Checkbox::new("obj-cascade")
                    .label(s.cascade)
                    .checked(cascade)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        if let Some(Form::Object(f)) = &mut this.form {
                            match &mut f.action {
                                Action::Drop { cascade } | Action::Truncate { cascade, .. } => {
                                    *cascade = *checked
                                }
                                Action::RefreshMaterializedView => {}
                            }
                            cx.notify();
                        }
                    })),
            )
            .when(cascade, |c| {
                c.child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(s.cascade_warning),
                )
            })
            .when_some(restart, |c, restart| {
                c.child(
                    Checkbox::new("obj-restart")
                        .label(s.restart_identity)
                        .checked(restart)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(Form::Object(f)) = &mut this.form
                                && let Action::Truncate {
                                    restart_identity, ..
                                } = &mut f.action
                            {
                                *restart_identity = *checked;
                                cx.notify();
                            }
                        })),
                )
            })
            .when(is_table, |c| {
                c.child(
                    Checkbox::new("obj-backup-first")
                        .label(s.backup_table_first)
                        .checked(f.backup_first)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(Form::Object(f)) = &mut this.form {
                                f.backup_first = *checked;
                                cx.notify();
                            }
                        })),
                )
                .when(!f.backup_first, |c| {
                    c.child(
                        div()
                            .text_sm()
                            .text_color(theme.danger)
                            .child(s.no_backup_warning),
                    )
                })
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child(i18n::fmt(s.type_to_confirm, &[f.object.confirm_name()])),
                    )
                    .child(Input::new(&f.typed).small().w(px(260.))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("obj-form-cancel")
                            .small()
                            .label(s.cancel)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.close_form(cx)),
                            ),
                    )
                    .child(
                        Button::new("obj-form-start")
                            .small()
                            .danger()
                            .label(match f.action {
                                Action::Truncate { .. } => s.truncate_button,
                                _ => s.drop_button,
                            })
                            .disabled(self.busy())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.submit_object_form(window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The open form: object forms when `object` is set (the Object tab),
    /// the others otherwise (the Overview tab).
    pub(crate) fn render_form(
        &mut self,
        object: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if matches!(self.form, Some(Form::Object(_))) != object {
            return None;
        }
        let form = self.form.take()?;
        let el = match &form {
            Form::Restore(f) => self.render_restore(f, cx),
            Form::Create(f) => self.render_create(f, cx),
            Form::Drop(f) => self.render_drop(f, cx),
            Form::Backup(f) => self.render_backup_form(f, cx),
            Form::Object(f) => self.render_object_form(f, cx),
        };
        self.form = Some(form);
        Some(el)
    }
}
