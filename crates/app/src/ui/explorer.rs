//! The Objects tab: schema → kind → object tree, DDL and table details.

use std::collections::HashSet;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use pgessentials_core::catalog::{self, DbObject, ObjectKind, SchemaObjects, TableDetails};
use pgessentials_core::dblist::format_size;
use pgessentials_core::maintenance::Target;
use pgessentials_core::{Cancel, Error, log};

use super::MainView;
use crate::i18n::{self, S};

const SOURCE: &str = "explorer";
pub(crate) const TAB: usize = 3;

pub(crate) struct ExplorerState {
    /// Database the tree belongs to.
    db: Option<String>,
    /// The tree may be out of date (an operation ran); reload when shown.
    stale: bool,
    loading: bool,
    schemas: Vec<SchemaObjects>,
    /// Expanded schema (`s:<schema>`) and kind (`k:<schema>:<kind>`) rows.
    expanded: HashSet<String>,
    selected: Option<DbObject>,
    details: Option<TableDetails>,
    ddl: Entity<EditorState>,
    ddl_loading: bool,
    ddl_error: Option<String>,
}

impl ExplorerState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let ddl = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
        });
        Self {
            db: None,
            stale: false,
            loading: false,
            schemas: Vec::new(),
            expanded: HashSet::new(),
            selected: None,
            details: None,
            ddl,
            ddl_loading: false,
            ddl_error: None,
        }
    }
}

fn kind_label(s: &'static S, kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Table => s.kind_tables,
        ObjectKind::View => s.kind_views,
        ObjectKind::MaterializedView => s.kind_matviews,
        ObjectKind::Function => s.kind_functions,
        ObjectKind::Sequence => s.kind_sequences,
        ObjectKind::Index => s.kind_indexes,
    }
}

fn kind_key(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Table => "table",
        ObjectKind::View => "view",
        ObjectKind::MaterializedView => "matview",
        ObjectKind::Function => "function",
        ObjectKind::Sequence => "sequence",
        ObjectKind::Index => "index",
    }
}

/// One visible row of the tree.
enum Row<'a> {
    Schema {
        schema: &'a str,
        open: bool,
    },
    Kind {
        schema: &'a str,
        kind: ObjectKind,
        count: usize,
        open: bool,
    },
    Object(&'a DbObject),
}

fn visible_rows<'a>(schemas: &'a [SchemaObjects], expanded: &HashSet<String>) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    for s in schemas {
        let open = expanded.contains(&format!("s:{}", s.schema));
        rows.push(Row::Schema {
            schema: &s.schema,
            open,
        });
        if !open {
            continue;
        }
        for kind in ObjectKind::ALL {
            let count = s.of_kind(kind).count();
            if count == 0 {
                continue;
            }
            let open = expanded.contains(&format!("k:{}:{}", s.schema, kind_key(kind)));
            rows.push(Row::Kind {
                schema: &s.schema,
                kind,
                count,
                open,
            });
            if open {
                rows.extend(s.of_kind(kind).map(Row::Object));
            }
        }
    }
    rows
}

impl MainView {
    /// Loads the tree when the Objects tab is visible and the selection changed.
    pub(crate) fn ensure_explorer_loaded(&mut self, cx: &mut Context<Self>) {
        if self.tab != TAB {
            return;
        }
        let (Some(conn), Some(db)) = (&self.conn, self.selected.clone()) else {
            return;
        };
        if self.explorer.db.as_ref() == Some(&db) && !self.explorer.stale {
            return;
        }
        self.load_explorer(conn.params.clone(), db, cx);
    }

    /// Forgets the tree (after the database list changed).
    pub(crate) fn reset_explorer(&mut self) {
        self.explorer.stale = true;
    }

    fn load_explorer(
        &mut self,
        params: pgessentials_core::ConnParams,
        db: String,
        cx: &mut Context<Self>,
    ) {
        let e = &mut self.explorer;
        if e.db.as_ref() != Some(&db) {
            e.expanded.clear();
            e.selected = None;
            e.details = None;
            e.ddl_error = None;
        }
        e.db = Some(db.clone());
        e.stale = false;
        e.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let d = db.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &d)?;
                    catalog::objects(&mut c)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.explorer.db.as_ref() != Some(&db) {
                    return;
                }
                this.explorer.loading = false;
                match result {
                    Ok(schemas) => {
                        log::info(SOURCE, "OBJECTS_LOAD")
                            .ctx("database", db.clone())
                            .ctx("schemas", schemas.len())
                            .ctx(
                                "objects",
                                schemas.iter().map(|s| s.objects.len()).sum::<usize>(),
                            )
                            .write();
                        if schemas.len() == 1 {
                            this.explorer
                                .expanded
                                .insert(format!("s:{}", schemas[0].schema));
                        }
                        this.explorer.schemas = schemas;
                    }
                    Err(e) => {
                        log::warn(SOURCE, "OBJECTS_FAILED").err(&e).write();
                        this.set_error(&e, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh_explorer(&mut self, cx: &mut Context<Self>) {
        let (Some(conn), Some(db)) = (&self.conn, self.selected.clone()) else {
            return;
        };
        self.load_explorer(conn.params.clone(), db, cx);
    }

    fn toggle_row(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.explorer.expanded.remove(&key) {
            self.explorer.expanded.insert(key);
        }
        cx.notify();
    }

    fn select_object(&mut self, object: DbObject, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(conn), Some(db)) = (&self.conn, self.explorer.db.clone()) else {
            return;
        };
        let params = conn.params.clone();
        let tools = self.current_tools().cloned();
        let tools_problem = self.tools_problem();
        let e = &mut self.explorer;
        e.selected = Some(object.clone());
        e.details = None;
        e.ddl_error = None;
        e.ddl_loading = true;
        e.ddl
            .update(cx, |ed, cx| ed.set_value(String::new(), window, cx));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let obj = object.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &db)?;
                    let details = match obj.kind {
                        ObjectKind::Table => Some(catalog::table_details(&mut c, obj.oid)?),
                        _ => None,
                    };
                    let ddl = match catalog::catalog_ddl(&mut c, &obj)? {
                        Some(ddl) => Ok(ddl),
                        None => match (tools, tools_problem) {
                            (Some(t), None) => catalog::dump_ddl(
                                &params,
                                &t,
                                &db,
                                &obj.schema,
                                &obj.name,
                                &Cancel::new(),
                            )
                            .map_err(DdlError::Core),
                            (_, problem) => Err(DdlError::Text(problem.unwrap_or_default())),
                        },
                    };
                    Ok::<_, Error>((details, ddl))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.explorer.selected.as_ref() != Some(&object) {
                    return;
                }
                this.explorer.ddl_loading = false;
                match result {
                    Ok((details, ddl)) => {
                        this.explorer.details = details;
                        match ddl {
                            Ok(text) => this
                                .explorer
                                .ddl
                                .update(cx, |ed, cx| ed.set_value(text, window, cx)),
                            Err(DdlError::Core(e)) => {
                                this.explorer.ddl_error = Some(i18n::error_text(this.lang, &e))
                            }
                            Err(DdlError::Text(t)) => this.explorer.ddl_error = Some(t),
                        }
                    }
                    Err(e) => {
                        log::warn(SOURCE, "OBJECT_DDL_FAILED").err(&e).write();
                        this.set_error(&e, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_tree(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let e = &self.explorer;
        let mut list = v_flex()
            .id("object-tree")
            .role(Role::Tree)
            .w(px(280.))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme.border)
            .p_1()
            .text_sm();
        if e.loading && e.schemas.is_empty() {
            list = list.child(div().p_2().text_color(theme.muted_foreground).child("…"));
        }
        let selected = e.selected.as_ref();
        for row in visible_rows(&e.schemas, &e.expanded) {
            let (depth, label, key, open, sel, obj) = match row {
                Row::Schema { schema, open } => (
                    0,
                    schema.to_string(),
                    format!("s:{schema}"),
                    Some(open),
                    false,
                    None,
                ),
                Row::Kind {
                    schema,
                    kind,
                    count,
                    open,
                } => (
                    1,
                    format!("{} ({count})", kind_label(s, kind)),
                    format!("k:{schema}:{}", kind_key(kind)),
                    Some(open),
                    false,
                    None,
                ),
                Row::Object(o) => (
                    2,
                    o.name.clone(),
                    format!("o:{}:{}:{}", o.schema, kind_key(o.kind), o.oid),
                    None,
                    selected == Some(o),
                    Some(o.clone()),
                ),
            };
            let marker = match open {
                Some(true) => "▾ ",
                Some(false) => "▸ ",
                None => "",
            };
            let toggle_key = key.clone();
            list = list.child(
                div()
                    .id(SharedString::from(key))
                    .role(Role::TreeItem)
                    .flex_shrink_0()
                    .aria_label(label.clone())
                    .aria_selected(sel)
                    .pl(px(8. + depth as f32 * 14.))
                    .pr_2()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .truncate()
                    .when(sel, |el| el.bg(theme.list_active))
                    .when(depth == 0, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .hover(|st| st.bg(theme.muted))
                    .child(format!("{marker}{label}"))
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| match &obj {
                            Some(o) => this.select_object(o.clone(), window, cx),
                            None => this.toggle_row(toggle_key.clone(), cx),
                        }),
                    )
                    .test_support(),
            );
        }
        list.into_any_element()
    }

    fn render_table_details(&self, d: &TableDetails, cx: &App) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let heading = |t: &'static str| div().mt_2().font_weight(FontWeight::SEMIBOLD).child(t);
        let cell = |t: String, w: f32| div().w(px(w)).flex_shrink_0().truncate().child(t);
        let mut col = v_flex().flex_shrink_0().gap_0p5().text_sm();
        col = col.child(
            h_flex()
                .gap_4()
                .child(format!("{}: {}", s.size_table, format_size(d.table_bytes)))
                .child(format!(
                    "{}: {}",
                    s.size_indexes,
                    format_size(d.index_bytes)
                ))
                .child(format!("{}: {}", s.size_total, format_size(d.total_bytes)))
                .when(d.est_rows >= 0, |el| {
                    el.child(i18n::fmt(s.rows_est, &[&d.est_rows.to_string()]))
                }),
        );
        col = col.child(heading(s.columns));
        for c in &d.columns {
            col = col.child(
                h_flex()
                    .gap_2()
                    .child(cell(c.name.clone(), 180.))
                    .child(cell(c.type_name.clone(), 180.))
                    .child(cell(
                        if c.not_null {
                            "NOT NULL".into()
                        } else {
                            String::new()
                        },
                        80.,
                    ))
                    .child(
                        div()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(c.default.clone().unwrap_or_default()),
                    ),
            );
        }
        if !d.constraints.is_empty() {
            col = col.child(heading(s.constraints));
            for c in &d.constraints {
                col = col.child(
                    h_flex()
                        .gap_2()
                        .child(cell(c.name.clone(), 180.))
                        .child(cell(c.kind.clone(), 110.))
                        .child(div().truncate().child(c.definition.clone())),
                );
            }
        }
        if !d.indexes.is_empty() {
            col = col.child(heading(s.kind_indexes));
            for i in &d.indexes {
                col = col.child(
                    h_flex()
                        .gap_2()
                        .child(cell(i.name.clone(), 180.))
                        .child(cell(format_size(i.bytes), 80.))
                        .child(div().truncate().child(i.definition.clone())),
                );
            }
        }
        col.into_any_element()
    }

    pub(crate) fn render_explorer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        if self.selected.is_none() || self.conn.is_none() {
            return div()
                .p_4()
                .text_color(cx.theme().muted_foreground)
                .child(s.select_database)
                .into_any_element();
        }
        let tree = self.render_tree(cx);
        let op_el = self.render_op(cx);
        let table = self
            .explorer
            .selected
            .as_ref()
            .filter(|o| o.kind == ObjectKind::Table)
            .map(|o| Target::Table {
                schema: o.schema.clone(),
                name: o.name.clone(),
            });
        let maint_el = table.map(|t| self.render_maintenance_buttons(t, cx));
        let theme = cx.theme();
        let e = &self.explorer;
        let detail: AnyElement = match &e.selected {
            None => div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(s.select_object)
                .into_any_element(),
            Some(o) => {
                let mut col = v_flex()
                    .id("object-detail")
                    .size_full()
                    .overflow_y_scroll()
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{}.{}", o.schema, o.name)),
                    )
                    .children(maint_el)
                    .children(op_el);
                if let Some(d) = &e.details {
                    col = col.child(self.render_table_details(d, cx));
                }
                col = col.child(div().mt_2().font_weight(FontWeight::SEMIBOLD).child("DDL"));
                col = match (&e.ddl_error, e.ddl_loading) {
                    (Some(err), _) => col.child(
                        div()
                            .text_sm()
                            .text_color(theme.danger)
                            .whitespace_normal()
                            .child(err.clone()),
                    ),
                    (None, true) => col.child(div().text_color(theme.muted_foreground).child("…")),
                    (None, false) => col.child(
                        div()
                            .h(px(320.))
                            .flex_shrink_0()
                            .child(Editor::new(&e.ddl).h_full().readonly(true)),
                    ),
                };
                col.into_any_element()
            }
        };
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("objects-refresh")
                            .small()
                            .label(s.refresh)
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.refresh_explorer(cx)
                                }),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(tree)
                    .child(div().flex_1().min_w_0().h_full().child(detail)),
            )
            .into_any_element()
    }
}

/// Why the DDL pane shows no DDL.
enum DdlError {
    Core(Error),
    Text(String),
}
