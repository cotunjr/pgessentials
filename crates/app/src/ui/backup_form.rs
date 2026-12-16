//! Backup with options: schema only, data only, chosen tables.

use std::collections::BTreeSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use pgessentials_core::backup::{BackupOptions, Content};
use pgessentials_core::catalog::{self, ObjectKind};
use pgessentials_core::log;

use super::MainView;
use super::forms::{Form, panel};

pub(crate) struct BackupForm {
    database: String,
    content: Content,
    /// `(schema, name)`; `None` while loading.
    tables: Option<Vec<(String, String)>>,
    /// Empty means all tables.
    selected: BTreeSet<(String, String)>,
}

impl MainView {
    pub(crate) fn open_backup_form(&mut self, cx: &mut Context<Self>) {
        let (Some(conn), Some(db)) = (&self.conn, self.selected.clone()) else {
            return;
        };
        let params = conn.params.clone();
        self.show_form(
            Form::Backup(BackupForm {
                database: db.clone(),
                content: Content::Full,
                tables: None,
                selected: BTreeSet::new(),
            }),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let d = db.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &d)?;
                    let tables: Vec<(String, String)> = catalog::objects(&mut c)?
                        .into_iter()
                        .flat_map(|s| {
                            s.objects
                                .into_iter()
                                .filter(|o| o.kind == ObjectKind::Table)
                                .map(|o| (o.schema, o.name))
                                .collect::<Vec<_>>()
                        })
                        .collect();
                    Ok::<_, pgessentials_core::Error>(tables)
                })
                .await;
            this.update(cx, |this, cx| {
                let Some(Form::Backup(f)) = &mut this.form else {
                    return;
                };
                if f.database != db {
                    return;
                }
                match result {
                    Ok(tables) => f.tables = Some(tables),
                    Err(e) => {
                        log::warn("ui", "BACKUP_TABLES_FAILED").err(&e).write();
                        f.tables = Some(Vec::new());
                        this.set_error(&e, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn backup_form_mut(&mut self) -> Option<&mut BackupForm> {
        match &mut self.form {
            Some(Form::Backup(f)) => Some(f),
            _ => None,
        }
    }

    fn start_backup_from_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Form::Backup(f)) = self.form.take() else {
            return;
        };
        let options = BackupOptions {
            content: f.content,
            tables: f.selected.into_iter().collect(),
        };
        self.start_backup_with(options, window, cx);
    }

    pub(crate) fn render_backup_form(&self, f: &BackupForm, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let mut content = h_flex().gap_4();
        for (id, value, label) in [
            ("backup-full", Content::Full, s.backup_full),
            ("backup-schema", Content::SchemaOnly, s.backup_schema_only),
            ("backup-data", Content::DataOnly, s.backup_data_only),
        ] {
            content = content.child(
                Radio::new(id)
                    .label(label)
                    .checked(f.content == value)
                    .on_click(cx.listener(move |this, _: &bool, _, cx| {
                        if let Some(f) = this.backup_form_mut() {
                            f.content = value;
                            cx.notify();
                        }
                    })),
            );
        }
        let mut tables = v_flex()
            .id("backup-tables")
            .max_h(px(220.))
            .overflow_y_scroll()
            .gap_1()
            .child(
                Checkbox::new("backup-all-tables")
                    .label(s.all_tables)
                    .checked(f.selected.is_empty())
                    .on_click(cx.listener(|this, _: &bool, _, cx| {
                        if let Some(f) = this.backup_form_mut() {
                            f.selected.clear();
                            cx.notify();
                        }
                    })),
            );
        match &f.tables {
            None => tables = tables.child(div().text_color(cx.theme().muted_foreground).child("…")),
            Some(list) => {
                for (i, key) in list.iter().enumerate() {
                    let label = format!("{}.{}", key.0, key.1);
                    let k = key.clone();
                    tables = tables.child(
                        Checkbox::new(SharedString::from(format!("backup-table-{i}")))
                            .label(label)
                            .checked(f.selected.contains(key))
                            .flex_shrink_0()
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(f) = this.backup_form_mut() {
                                    if *checked {
                                        f.selected.insert(k.clone());
                                    } else {
                                        f.selected.remove(&k);
                                    }
                                    cx.notify();
                                }
                            })),
                    );
                }
            }
        }
        panel(cx)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} — {}", s.backup, f.database)),
            )
            .child(content)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(s.kind_tables),
            )
            .child(tables)
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("backup-form-cancel")
                            .small()
                            .label(s.cancel)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.form = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("backup-form-start")
                            .small()
                            .primary()
                            .label(s.backup)
                            .disabled(self.busy() || self.tools_problem().is_some())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.start_backup_from_form(window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }
}
