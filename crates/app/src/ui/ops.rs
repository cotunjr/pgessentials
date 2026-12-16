//! Long-running operations: progress display, cancel, backup.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress as ProgressBar;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;

use pgessentials_core::backup::{self, BackupOptions, BackupRequest};
use pgessentials_core::dblist::format_size;
use pgessentials_core::maintenance::{self, Target, Task};
use pgessentials_core::progress::{Phase, Progress};
use pgessentials_core::{Cancel, ConnParams, Error, log};

use super::MainView;
use crate::i18n::{self, S};

/// The operation currently running on the worker thread.
pub(crate) struct RunningOp {
    pub title: String,
    pub progress: Option<Progress>,
    pub cancel: Cancel,
}

/// The outcome shown under the overview after an operation.
pub(crate) enum Outcome {
    BackupSaved { path: PathBuf, bytes: u64 },
    Restored(pgessentials_core::restore::RestoreOutcome),
}

pub(crate) fn phase_text(s: &'static S, phase: Phase) -> &'static str {
    match phase {
        Phase::Preparing => s.phase_preparing,
        Phase::Dumping => s.phase_dumping,
        Phase::Zipping => s.phase_zipping,
        Phase::Verifying => s.phase_verifying,
        Phase::Extracting => s.phase_extracting,
        Phase::Loading => s.phase_loading,
        Phase::Validating => s.phase_validating,
        Phase::Swapping => s.phase_swapping,
        Phase::Dropping => s.phase_dropping,
        Phase::Truncating => s.phase_truncating,
        Phase::Refreshing => s.phase_refreshing,
        Phase::Vacuuming => s.phase_vacuuming,
        Phase::Analyzing => s.phase_analyzing,
        Phase::Reindexing => s.phase_reindexing,
    }
}

/// Where a backup goes; resolved on the worker because the profile
/// callback needs a connection to the database.
pub(crate) struct BackupTarget {
    override_dir: Option<PathBuf>,
    dir_fn: Option<crate::BackupDirFn>,
    fallback: PathBuf,
    prefix: String,
    pub(crate) options: BackupOptions,
}

impl BackupTarget {
    pub(crate) fn resolve(self, params: &ConnParams, db: &str) -> BackupRequest {
        let dir = self
            .override_dir
            .or_else(|| {
                let f = self.dir_fn?;
                let mut client = params.connect_to(db).ok()?;
                f(&mut client, db)
            })
            .unwrap_or(self.fallback);
        BackupRequest {
            database: db.to_string(),
            dir,
            prefix: self.prefix,
            options: self.options,
        }
    }
}

impl MainView {
    pub(crate) fn busy(&self) -> bool {
        self.op.is_some()
    }

    /// The folder the next backup goes to, when it is known before running
    /// (the profile callback is resolved only when the backup starts).
    pub(crate) fn backup_dir_display(&self) -> Option<PathBuf> {
        if let Some(d) = &self.backup_dir_override {
            return Some(d.clone());
        }
        if self.profile.backup_dir_fn.is_some() {
            return None;
        }
        Some(
            self.config
                .last_backup_dir
                .clone()
                .unwrap_or_else(|| self.profile.default_backup_dir()),
        )
    }

    pub(crate) fn backup_target(&self) -> BackupTarget {
        BackupTarget {
            override_dir: self.backup_dir_override.clone(),
            dir_fn: self.profile.backup_dir_fn.clone(),
            fallback: self
                .config
                .last_backup_dir
                .clone()
                .unwrap_or_else(|| self.profile.default_backup_dir()),
            prefix: self.profile.backup_prefix.clone(),
            options: BackupOptions::default(),
        }
    }

    pub(crate) fn choose_backup_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dir) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    this.backup_dir_override = Some(dir);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Starts `job` on the worker with progress forwarding. `done` runs on
    /// the UI thread with the result.
    pub(crate) fn start_op<T: Send + 'static>(
        &mut self,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        job: impl FnOnce(&Cancel, &(dyn Fn(Progress) + Sync)) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.busy() {
            self.set_error(&Error::Busy, cx);
            return;
        }
        let cancel = Cancel::new();
        let (ptx, prx) = async_channel::unbounded::<Progress>();
        let job_cancel = cancel.clone();
        let rx = match self.worker.submit(move || {
            let sink = move |p: Progress| {
                let _ = ptx.try_send(p);
            };
            job(&job_cancel, &sink)
        }) {
            Ok(rx) => rx,
            Err(e) => {
                self.set_error(&e, cx);
                return;
            }
        };
        self.op = Some(RunningOp {
            title,
            progress: None,
            cancel,
        });
        self.status = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            while let Ok(p) = prx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    if let Some(op) = &mut this.op {
                        op.progress = Some(p);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.recv().await;
            this.update_in(cx, |this, window, cx| {
                this.op = None;
                // Databases may have been renamed or dropped under the browser.
                this.reset_tables();
                match result {
                    Ok(r) => done(this, r, window, cx),
                    // The job panicked; the worker survived.
                    Err(_) => this.set_status("internal error", true, cx),
                }
                // The outcome as a toast too, so it is seen from any tab.
                if let Some(st) = &this.status {
                    let note = if st.error {
                        Notification::error(st.text.clone())
                    } else {
                        Notification::success(st.text.clone())
                    };
                    window.push_notification(note, cx);
                }
                this.ensure_tables_loaded(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn start_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_backup_with(BackupOptions::default(), window, cx);
    }

    /// Backs up the selected database with `options` (partial backups).
    pub(crate) fn start_backup_with(
        &mut self,
        options: BackupOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(conn), Some(db)) = (&self.conn, self.selected.clone()) else {
            return;
        };
        if let Some(problem) = self.tools_problem() {
            self.set_status(problem, true, cx);
            return;
        }
        let Some(tools) = self.current_tools().cloned() else {
            return;
        };
        let params = conn.params.clone();
        let mut target = self.backup_target();
        target.options = options;
        let title = format!("{} — {db}", self.s().backup);
        self.start_op(
            title,
            window,
            cx,
            move |cancel, progress| {
                let op = log::new_operation_id();
                let req = target.resolve(&params, &db);
                backup::backup(&params, &tools, &req, cancel, &op, progress)
            },
            |this, result, window, cx| match result {
                Ok(out) => {
                    if let Some(dir) = out.path.parent() {
                        this.config.last_backup_dir = Some(dir.to_path_buf());
                        this.save_config();
                    }
                    this.outcome = Some(Outcome::BackupSaved {
                        path: out.path,
                        bytes: out.zip_bytes,
                    });
                    this.refresh_databases(window, cx);
                }
                Err(e) => this.set_error(&e, cx),
            },
        );
    }

    pub(crate) fn cancel_op(&mut self, cx: &mut Context<Self>) {
        if let Some(op) = &self.op {
            // Cancelling a query blocks on a network round trip.
            let c = op.cancel.clone();
            cx.background_spawn(async move { c.cancel() }).detach();
        }
    }

    pub(crate) fn render_op(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.s();
        let theme = cx.theme();
        let op = self.op.as_ref()?;
        let (label, fraction, detail) = match &op.progress {
            Some(p) => {
                let secs = p.elapsed.as_secs();
                let elapsed = format!("{:02}:{:02}", secs / 60, secs % 60);
                let detail = if p.total > 0 {
                    format!(
                        "{} / {}  ·  {elapsed}",
                        format_size(p.done as i64),
                        format_size(p.total as i64)
                    )
                } else if p.done > 0 {
                    format!("{}  ·  {elapsed}", format_size(p.done as i64))
                } else {
                    elapsed
                };
                // The dump size only approximates the database size.
                let fraction = p.fraction().map(|f| {
                    if p.phase == Phase::Dumping {
                        f.min(0.99)
                    } else {
                        f
                    }
                });
                (phase_text(s, p.phase), fraction, detail)
            }
            None => (s.phase_preparing, None, String::new()),
        };
        Some(
            v_flex()
                .gap_2()
                .p_3()
                .m_4()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(op.title.clone()),
                )
                .child(
                    h_flex().gap_3().child(div().flex_1().child(label)).child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    ),
                )
                .child(match fraction {
                    Some(f) => ProgressBar::new("op-progress").value(f * 100.0),
                    None => ProgressBar::new("op-progress").loading(true),
                })
                .child(
                    h_flex().justify_end().child(
                        Button::new("cancel-op")
                            .small()
                            .danger()
                            .label(s.cancel)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_op(cx)),
                            ),
                    ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn render_outcome(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.s();
        match self.outcome.as_ref()? {
            Outcome::BackupSaved { path, bytes } => {
                let path = path.clone();
                let text = i18n::fmt(
                    s.backup_done,
                    &[&path.display().to_string(), &format_size(*bytes as i64)],
                );
                Some(
                    h_flex()
                        .gap_2()
                        .px_4()
                        .pt_3()
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .text_color(cx.theme().success)
                                .child(text),
                        )
                        .child(
                            Button::new("reveal")
                                .small()
                                .label(s.show_in_folder)
                                .on_click(move |_, _, cx| cx.reveal_path(&path)),
                        )
                        .into_any_element(),
                )
            }
            Outcome::Restored(out) => {
                let text = match &out.old_database {
                    None => i18n::fmt(
                        s.restore_done_new,
                        &[&out.database, &out.tables.to_string()],
                    ),
                    Some(old) => i18n::fmt(
                        s.restore_done_replace,
                        &[&out.database, &out.tables.to_string(), old],
                    ),
                };
                Some(
                    div()
                        .px_4()
                        .pt_3()
                        .text_sm()
                        .text_color(cx.theme().success)
                        .child(text)
                        .into_any_element(),
                )
            }
        }
    }
}

impl MainView {
    /// Starts VACUUM (ANALYZE), ANALYZE or REINDEX on database `db` or one
    /// of its tables or indexes.
    pub(crate) fn start_maintenance(
        &mut self,
        db: String,
        task: Task,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conn) = &self.conn else {
            return;
        };
        let params = conn.params.clone();
        let label = target.label().unwrap_or_else(|| db.clone());
        let title = format!("{} — {label}", task.label());
        self.start_op(
            title,
            window,
            cx,
            move |cancel, progress| maintenance::run(&params, &db, task, &target, cancel, progress),
            move |this, result, window, cx| match result {
                Ok(()) => {
                    let text = i18n::fmt(this.s().maintenance_done, &[task.label(), &label]);
                    this.set_status(text, false, cx);
                    this.refresh_databases(window, cx);
                }
                Err(e) => this.set_error(&e, cx),
            },
        );
    }

    /// VACUUM (ANALYZE) / ANALYZE / REINDEX buttons for `target`.
    pub(crate) fn render_maintenance_buttons(
        &mut self,
        target: Target,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = self.busy();
        let mut row = h_flex().gap_2().items_center().child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(self.s().maintenance),
        );
        for (id, task) in [
            ("maint-vacuum", Task::VacuumAnalyze),
            ("maint-analyze", Task::Analyze),
            ("maint-reindex", Task::Reindex),
        ] {
            let target = target.clone();
            row = row.child(
                Button::new(id)
                    .small()
                    .label(task.label())
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if let Some(db) = this.selected.clone() {
                            this.start_maintenance(db, task, target.clone(), window, cx)
                        }
                    })),
            );
        }
        row.into_any_element()
    }
}
