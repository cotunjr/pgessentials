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
use pgessentials_core::maintenance::Task;
use pgessentials_core::objops::{self, Action};
use pgessentials_core::script::Script;

use super::MainView;
use super::nav::{NavAction, Node, kind_name};
use crate::i18n::{self, S};

const SOURCE: &str = "explorer";
pub(crate) const TAB: usize = 3;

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
        if e.db.as_ref() != Some(&db) {
            e.expanded.clear();
            e.selected = None;
            e.details = None;
            e.ddl_error = None;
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
        let heading = |t: &'static str| div().mt_2().font_weight(FontWeight::SEMIBOLD).child(t);
        let cell = |t: String, w: f32| div().w(px(w)).flex_shrink_0().truncate().child(t);
        let mut col = v_flex().flex_shrink_0().gap_0p5().text_sm();
        col = col.child(
            h_flex()
                .gap_3()
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().w(px(160.)).child(s.kind))
                .child(div().flex_1().child(s.name))
                .child(div().w(px(90.)).child(s.restriction)),
        );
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
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{}.{}", o.schema, o.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(240.))
                            .child(Editor::new(&e.ddl).h_full().readonly(true)),
                    ),
                };
                col.into_any_element()
            }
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
            .child(
            )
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
