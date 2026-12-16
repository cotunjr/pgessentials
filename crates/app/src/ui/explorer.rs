//! The Object tab: what the tree has selected, like pgAdmin's Properties,
//! SQL, Statistics, Dependencies and Dependents panels, with the object's
//! actions on top.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use pgessentials_core::catalog::{
    self, ColumnDetail, DbObject, Dependency, Description, ObjectKind, Prop, PropValue,
    TableDetails,
};
use pgessentials_core::dblist::format_size;
use pgessentials_core::log;
use pgessentials_core::maintenance::Task;
use pgessentials_core::objops::{self, Action};
use pgessentials_core::script::Script;

use super::MainView;
use super::nav::{NavAction, Node, kind_name};
use crate::i18n::{self, S};

const SOURCE: &str = "explorer";
pub(crate) const TAB: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Properties,
    Sql,
    Statistics,
    Dependencies,
    Dependents,
}

const PANES: [Pane; 5] = [
    Pane::Properties,
    Pane::Sql,
    Pane::Statistics,
    Pane::Dependencies,
    Pane::Dependents,
];

#[derive(Clone)]
pub(crate) enum Subject {
    Object {
        db: String,
        object: DbObject,
    },
    Column {
        table: DbObject,
        column: ColumnDetail,
    },
}

pub(crate) struct ExplorerState {
    subject: Option<Subject>,
    /// Labels from the tree root to the subject.
    path: Vec<SharedString>,
    desc: Option<Description>,
    loading: bool,
    error: Option<String>,
    ddl: Entity<EditorState>,
    pane: Pane,
    /// Exact row count of the subject, once counted.
    rows: Option<i64>,
}

impl ExplorerState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let ddl = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
        });
        Self {
            subject: None,
            path: Vec::new(),
            desc: None,
            loading: false,
            error: None,
            ddl,
            pane: Pane::Properties,
            rows: None,
        }
    }
}

fn pane_label(s: &'static S, p: Pane) -> &'static str {
    match p {
        Pane::Properties => s.properties,
        Pane::Sql => "SQL",
        Pane::Statistics => s.statistics,
        Pane::Dependencies => s.dependencies,
        Pane::Dependents => s.dependents,
    }
}

fn value_text(s: &'static S, v: &PropValue) -> String {
    match v {
        PropValue::Text(t) => t.clone(),
        PropValue::Bool(true) => s.yes.to_string(),
        PropValue::Bool(false) => s.no.to_string(),
        PropValue::Bytes(b) => format_size(*b),
        PropValue::Number(n) => n.to_string(),
        PropValue::Missing => "—".to_string(),
    }
}

impl MainView {
    /// Shows `object` and loads its description.
    pub(crate) fn show_object(
        &mut self,
        db: String,
        object: DbObject,
        path: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let e = &mut self.explorer;
        e.subject = Some(Subject::Object { db, object });
        e.path = path;
        e.rows = None;
        if self
            .form
            .as_ref()
            .is_some_and(|f| matches!(f, super::forms::Form::Object(_)))
        {
            self.form = None;
        }
        self.tab = TAB;
        self.refresh_subject(window, cx);
    }

    pub(crate) fn show_column(
        &mut self,
        _db: String,
        table: DbObject,
        column: ColumnDetail,
        path: Vec<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let e = &mut self.explorer;
        e.subject = Some(Subject::Column { table, column });
        e.path = path;
        e.desc = None;
        e.error = None;
        e.loading = false;
        e.rows = None;
        e.pane = Pane::Properties;
        self.tab = TAB;
        cx.notify();
    }

    /// Reloads the description of the shown object.
    pub(crate) fn refresh_subject(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Subject::Object { db, object }) = &self.explorer.subject else {
            return;
        };
        let Some(conn) = &self.conn else { return };
        let params = conn.params.clone();
        // Roles and tablespaces are read through the connection's database.
        let db = if db.is_empty() {
            params.dbname.clone()
        } else {
            db.clone()
        };
        let object = object.clone();
        let e = &mut self.explorer;
        e.loading = true;
        e.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let obj = object.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut c = catalog::connect(&params, &db)?;
                    catalog::describe(&mut c, &obj)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                let current = matches!(&this.explorer.subject,
                    Some(Subject::Object { object: o, .. }) if *o == object);
                if !current {
                    return;
                }
                this.explorer.loading = false;
                match result {
                    Ok(desc) => {
                        let ddl = desc.ddl.clone();
                        this.explorer
                            .ddl
                            .update(cx, |ed, cx| ed.set_value(ddl, window, cx));
                        this.explorer.desc = Some(desc);
                    }
                    Err(e) => {
                        log::warn(SOURCE, "OBJECT_DESCRIBE_FAILED").err(&e).write();
                        this.explorer.desc = None;
                        this.explorer.error = Some(i18n::error_text(this.lang, &e));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Forgets the subject after it was dropped.
    pub(crate) fn clear_subject(&mut self, object: &DbObject) {
        if matches!(&self.explorer.subject, Some(Subject::Object { object: o, .. }) if o == object)
        {
            self.explorer.subject = None;
            self.explorer.desc = None;
        }
    }

    /// Notes an exact row count for the shown object.
    pub(crate) fn explorer_row_count(&mut self, label: &str, rows: i64) {
        if let Some(Subject::Object { object, .. }) = &self.explorer.subject
            && format!("{}.{}", object.schema, object.name) == label
        {
            self.explorer.rows = Some(rows);
        }
    }

    fn subject_node(&self) -> Option<Node> {
        match &self.explorer.subject {
            Some(Subject::Object { db, object }) => Some(Node::Object {
                db: db.clone(),
                object: object.clone(),
            }),
            _ => None,
        }
    }

    fn action_button(
        &self,
        id: &'static str,
        label: &'static str,
        action: NavAction,
        cx: &mut Context<Self>,
    ) -> Button {
        let node = self.subject_node();
        Button::new(id).small().label(label).on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                if let Some(node) = node.clone() {
                    this.nav_action(node, action, window, cx);
                }
            },
        ))
    }

    fn render_actions(&mut self, object: &DbObject, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let busy = self.busy();
        let tools_ok = self.tools_problem().is_none();
        let kind = object.kind;
        let mut row = h_flex().flex_wrap().gap_2();
        if kind.has_columns() {
            row = row
                .child(self.action_button("obj-view-data", s.view_data, NavAction::ViewData, cx))
                .child(self.action_button("obj-count", s.count_rows, NavAction::CountRows, cx));
        }
        if !matches!(kind, ObjectKind::Role | ObjectKind::Tablespace) {
            row =
                row.child(self.action_button("obj-query", s.query_tool, NavAction::QueryTool, cx));
        }
        row = row.child(self.action_button(
            "obj-create-script",
            s.create_script,
            NavAction::CreateScript,
            cx,
        ));
        if kind == ObjectKind::Table {
            for (id, sc) in [
                ("obj-script-select", Script::Select),
                ("obj-script-insert", Script::Insert),
                ("obj-script-update", Script::Update),
                ("obj-script-delete", Script::Delete),
            ] {
                row = row.child(self.action_button(id, sc.label(), NavAction::Script(sc), cx));
            }
        }
        let mut danger = h_flex().flex_wrap().gap_2();
        match kind {
            ObjectKind::Table | ObjectKind::MaterializedView => {
                for (id, task) in [
                    ("obj-vacuum", Task::VacuumAnalyze),
                    ("obj-analyze", Task::Analyze),
                    ("obj-reindex", Task::Reindex),
                ] {
                    danger = danger.child(
                        self.action_button(id, task.label(), NavAction::Maintenance(task), cx)
                            .disabled(busy),
                    );
                }
                if kind == ObjectKind::Table {
                    danger = danger.child(
                        self.action_button(
                            "obj-backup",
                            s.backup_table,
                            NavAction::BackupTable,
                            cx,
                        )
                        .disabled(busy || !tools_ok),
                    );
                }
            }
            ObjectKind::Index => {
                danger = danger.child(
                    self.action_button(
                        "obj-reindex",
                        "REINDEX",
                        NavAction::Maintenance(Task::Reindex),
                        cx,
                    )
                    .disabled(busy),
                );
            }
            _ => {}
        }
        if objops::supports(kind, Action::RefreshMaterializedView) {
            danger = danger.child(
                self.action_button(
                    "obj-refresh-mv",
                    s.refresh_matview,
                    NavAction::Object(Action::RefreshMaterializedView),
                    cx,
                )
                .disabled(busy),
            );
        }
        let truncate = Action::Truncate {
            cascade: false,
            restart_identity: false,
        };
        if objops::supports(kind, truncate) {
            danger = danger.child(
                self.action_button("obj-truncate", s.truncate, NavAction::Object(truncate), cx)
                    .danger()
                    .disabled(busy),
            );
        }
        let drop = Action::Drop { cascade: false };
        if objops::supports(kind, drop) {
            danger = danger.child(
                self.action_button("obj-drop", s.drop, NavAction::Object(drop), cx)
                    .danger()
                    .disabled(busy),
            );
        }
        v_flex().gap_2().child(row).child(danger).into_any_element()
    }

    fn render_props(&self, props: &[Prop], cx: &App) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let mut col = v_flex().gap_1().text_sm();
        if props.is_empty() {
            col = col.child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(s.nothing_to_show),
            );
        }
        for p in props {
            col = col.child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(i18n::prop_label(self.lang, p.key)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .child(value_text(s, &p.value)),
                    ),
            );
        }
        col.into_any_element()
    }

    fn render_deps(&self, deps: &[Dependency], cx: &App) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let mut col = v_flex().gap_1().text_sm();
        if deps.is_empty() {
            return col
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(s.nothing_to_show),
                )
                .into_any_element();
        }
        col = col.child(
            h_flex()
                .gap_3()
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().w(px(160.)).child(s.kind))
                .child(div().flex_1().child(s.name))
                .child(div().w(px(90.)).child(s.restriction)),
        );
        for d in deps {
            let restriction = match d.deptype.as_str() {
                "a" => "auto",
                "e" => "extension",
                _ => "normal",
            };
            col = col.child(
                h_flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(160.))
                            .flex_shrink_0()
                            .truncate()
                            .child(d.kind.clone()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(d.name.clone()))
                    .child(
                        div()
                            .w(px(90.))
                            .text_color(theme.muted_foreground)
                            .child(restriction),
                    ),
            );
        }
        col.into_any_element()
    }

    fn render_table_details(&self, d: &TableDetails, cx: &App) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let heading = |t: &'static str| div().mt_3().font_weight(FontWeight::SEMIBOLD).child(t);
        let cell = |t: String, w: f32| div().w(px(w)).flex_shrink_0().truncate().child(t);
        let mut col = v_flex().flex_shrink_0().gap_0p5().text_sm();
        col = col.child(heading(s.columns));
        for c in &d.columns {
            let pk = d.primary_key.contains(&c.name);
            col = col.child(
                h_flex()
                    .gap_2()
                    .child(cell(
                        if pk {
                            format!("{} (PK)", c.name)
                        } else {
                            c.name.clone()
                        },
                        200.,
                    ))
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
                        .child(cell(c.name.clone(), 200.))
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
                        .child(cell(i.name.clone(), 200.))
                        .child(cell(format_size(i.bytes), 80.))
                        .child(div().truncate().child(i.definition.clone())),
                );
            }
        }
        if !d.triggers.is_empty() {
            col = col.child(heading(s.kind_triggers));
            for t in &d.triggers {
                col = col.child(
                    h_flex()
                        .gap_2()
                        .child(cell(t.name.clone(), 200.))
                        .child(div().truncate().child(t.definition.clone())),
                );
            }
        }
        col.into_any_element()
    }

    fn render_column(&self, table: &DbObject, c: &ColumnDetail, cx: &App) -> AnyElement {
        let props = [
            (
                "table",
                PropValue::Text(format!("{}.{}", table.schema, table.name)),
            ),
            ("type", PropValue::Text(c.type_name.clone())),
            ("not_null", PropValue::Bool(c.not_null)),
            (
                "default",
                c.default
                    .clone()
                    .map(PropValue::Text)
                    .unwrap_or(PropValue::Missing),
            ),
            (
                "identity",
                c.identity
                    .map(|i| PropValue::Text(i.to_string()))
                    .unwrap_or(PropValue::Missing),
            ),
            ("generated", PropValue::Bool(c.generated)),
        ]
        .map(|(key, value)| Prop { key, value });
        self.render_props(&props, cx)
    }

    pub(crate) fn render_explorer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        // A copy: the action buttons read the subject while it renders.
        let Some(subject) = self.explorer.subject.clone() else {
            return div()
                .p_4()
                .text_color(cx.theme().muted_foreground)
                .child(s.select_object)
                .into_any_element();
        };
        self.render_subject(&subject, cx)
    }

    fn render_subject(&mut self, subject: &Subject, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let (title, kind_text) = match subject {
            Subject::Object { object, .. } => (object.name.clone(), kind_name(s, object.kind)),
            Subject::Column { column, .. } => (column.name.clone(), s.one_column),
        };
        let actions = match subject {
            Subject::Object { object, .. } => Some(self.render_actions(object, cx)),
            Subject::Column { .. } => None,
        };
        let form_el = self.render_form(true, cx);
        let op_el = self.render_op(cx);
        let (danger, muted, border) = {
            let t = cx.theme();
            (t.danger, t.muted_foreground, t.border)
        };
        let crumbs = self
            .explorer
            .path
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join("  ›  ");
        let e = &self.explorer;
        let pane = match subject {
            Subject::Column { .. } => Pane::Properties,
            Subject::Object { .. } => e.pane,
        };
        let content: AnyElement = match subject {
            Subject::Column { table, column } => self.render_column(table, column, cx),
            Subject::Object { .. } => match (&e.error, &e.desc, pane) {
                (Some(err), _, _) => div()
                    .text_sm()
                    .text_color(danger)
                    .whitespace_normal()
                    .child(err.clone())
                    .into_any_element(),
                (None, _, Pane::Sql) if !e.loading => v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(self.action_button(
                                "sql-open",
                                s.open_in_query_tool,
                                NavAction::CreateScript,
                                cx,
                            ))
                            .child(Button::new("sql-copy").small().label(s.copy).on_click(
                                cx.listener(|this, _: &ClickEvent, window, cx| {
                                    let text = this.explorer.ddl.read(cx).value().to_string();
                                    this.copy_text(text, window, cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(240.))
                            .child(Editor::new(&e.ddl).h_full().readonly(true)),
                    )
                    .into_any_element(),
                (None, Some(desc), Pane::Properties) => {
                    let mut col = v_flex()
                        .gap_2()
                        .child(self.render_props(&desc.properties, cx));
                    if let Some(rows) = e.rows {
                        col = col.child(
                            div()
                                .text_sm()
                                .child(i18n::fmt(s.rows_exact, &[&rows.to_string()])),
                        );
                    }
                    if let Some(t) = &desc.table {
                        col = col.child(self.render_table_details(t, cx));
                    }
                    col.into_any_element()
                }
                (None, Some(desc), Pane::Statistics) => self.render_props(&desc.statistics, cx),
                (None, Some(desc), Pane::Dependencies) => self.render_deps(&desc.dependencies, cx),
                (None, Some(desc), Pane::Dependents) => self.render_deps(&desc.dependents, cx),
                _ => div().text_color(muted).child("…").into_any_element(),
            },
        };
        let tabs = match subject {
            Subject::Column { .. } => None,
            Subject::Object { .. } => Some(
                TabBar::new("object-panes")
                    .underline()
                    .small()
                    .selected_index(PANES.iter().position(|p| *p == pane).unwrap_or(0))
                    .children(PANES.map(|p| Tab::new().label(pane_label(s, p))))
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.explorer.pane = PANES[*ix];
                        cx.notify();
                    })),
            ),
        };
        let refresh = self.subject_node().map(|node| {
            Button::new("obj-refresh")
                .small()
                .ghost()
                .label(s.refresh)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.nav_action(node.clone(), NavAction::Refresh, window, cx)
                }))
        });
        let header = v_flex()
            .flex_shrink_0()
            .gap_2()
            .child(div().text_xs().text_color(muted).truncate().child(crumbs))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .px_1()
                            .rounded_md()
                            .border_1()
                            .border_color(border)
                            .text_color(muted)
                            .child(kind_text),
                    )
                    .child(div().flex_1())
                    .children(refresh),
            )
            .children(actions)
            .children(form_el)
            .children(op_el)
            .children(tabs);
        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .child(header)
            .child(
                v_flex()
                    .id("object-detail")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            )
            .into_any_element()
    }
}
