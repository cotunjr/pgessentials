//! The SQL tab: query tools, one per tab, each on its own database and its
//! own connection that stays open between runs. Statements run in
//! autocommit unless the text opens a transaction.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use pgessentials_core::console::{
    self, ConsoleOutput, ConsoleSession, History, ResultSet, TxStatus,
};
use pgessentials_core::{Error, browse, log};

use super::MainView;
use crate::i18n::{self, Lang};

const SOURCE: &str = "console";
const CONTEXT: &str = "SqlConsole";

actions!(
    sql_console,
    [RunQuery, ExplainQuery, ExplainAnalyzeQuery, ExportResult]
);

/// F5 runs, F7 explains, Shift+F7 explains with ANALYZE, F8 saves the
/// result as CSV; Cmd/Ctrl+Enter comes from the editor as a submit.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f5", RunQuery, Some(CONTEXT)),
        KeyBinding::new("f7", ExplainQuery, Some(CONTEXT)),
        KeyBinding::new("shift-f7", ExplainAnalyzeQuery, Some(CONTEXT)),
        KeyBinding::new("f8", ExportResult, Some(CONTEXT)),
    ]);
}

/// Grid contents for one result set.
pub(crate) struct ResultDelegate {
    result: Option<Arc<ResultSet>>,
    null: &'static str,
}

impl ResultDelegate {
    fn cell(&self, row: usize, col: usize) -> Option<&Option<String>> {
        self.result.as_ref()?.rows.get(row)?.get(col)
    }

    fn cell_text(&self, row: usize, col: usize) -> String {
        match self.cell(row, col) {
            Some(Some(v)) => browse::display_cell(v),
            _ => self.null.to_string(),
        }
    }
}

impl TableDelegate for ResultDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.result.as_ref().map_or(0, |r| r.columns.len())
    }

    fn rows_count(&self, _: &App) -> usize {
        self.result.as_ref().map_or(0, |r| r.rows.len())
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let name = self
            .result
            .as_ref()
            .and_then(|r| r.columns.get(col_ix))
            .cloned()
            .unwrap_or_default();
        Column::new(SharedString::from(format!("c{col_ix}")), name).width(px(160.))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let null = matches!(self.cell(row_ix, col_ix), Some(None));
        div()
            .truncate()
            .when(null, |d| d.text_color(cx.theme().muted_foreground))
            .child(self.cell_text(row_ix, col_ix))
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        Some(self.cell_text(row_ix, col_ix).into())
    }
}

/// One query tool.
pub(crate) struct QueryTab {
    id: usize,
    db: String,
    editor: Entity<EditorState>,
    session: Arc<Mutex<ConsoleSession>>,
    /// Result sets of the last run.
    results: Vec<Arc<ResultSet>>,
    result_ix: usize,
    grid: Entity<TableState<ResultDelegate>>,
    /// Messages of the last run: statement tags, errors or a plan.
    lines: Vec<SharedString>,
    last_ok: Option<bool>,
    /// Transaction state of the session.
    tx: TxStatus,
    _sub: Subscription,
}

pub(crate) struct ConsoleState {
    tabs: Vec<QueryTab>,
    active: usize,
    next_id: usize,
    /// Texts run in this session, across tabs; memory only.
    history: History,
    show_history: bool,
}

impl ConsoleState {
    pub(crate) fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            history: History::new(),
            show_history: false,
        }
    }

    fn tab(&self) -> Option<&QueryTab> {
        self.tabs.get(self.active)
    }

    fn by_id(&mut self, id: usize) -> Option<&mut QueryTab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
}

/// What a console job does on the worker.
enum Job {
    Run(String),
    Explain { sql: String, analyze: bool },
}

enum JobResult {
    Ran(Result<ConsoleOutput, Error>),
    Plan(Result<Vec<String>, Error>),
}

/// Statement tags of a run, noting result sets cut at the row limit.
fn output_lines(lang: Lang, out: &ConsoleOutput) -> Vec<SharedString> {
    let s = lang.s();
    let mut lines: Vec<SharedString> = Vec::new();
    for st in &out.statements {
        let mut line = st.tag();
        if let Some(rs) = st
            .result
            .as_ref()
            .filter(|rs| rs.total_rows as usize > rs.rows.len())
        {
            let rows = i18n::fmt(
                s.rows_first,
                &[&rs.rows.len().to_string(), &rs.total_rows.to_string()],
            );
            line = format!("{line}  {rows}");
        }
        lines.push(line.into());
    }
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
    /// Closes every query tool (after connecting elsewhere or disconnecting);
    /// open transactions end without a commit.
    pub(crate) fn close_console(&mut self, cx: &mut Context<Self>) {
        for tab in self.console.tabs.drain(..) {
            close_session(tab.session, cx);
        }
        self.console.active = 0;
        cx.notify();
    }

    pub(crate) fn console_is_empty(&self) -> bool {
        self.console.tabs.is_empty()
    }

    /// Opens a query tool on `db` with `text`, running it when `run` is set.
    pub(crate) fn open_query_tab(
        &mut self,
        db: String,
        text: Option<String>,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.console.next_id;
        self.console.next_id += 1;
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
        });
        if let Some(text) = text {
            editor.update(cx, |e, cx| e.set_value(text, window, cx));
        }
        let lang = self.lang;
        let grid = cx.new(|cx| {
            TableState::new(
                ResultDelegate {
                    result: None,
                    null: lang.s().null,
                },
                window,
                cx,
            )
            .cell_selectable(true)
            .sortable(false)
            .col_movable(false)
        });
        let sub = cx.subscribe_in(&editor, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(
                ev,
                InputEvent::PressEnter {
                    secondary: true,
                    ..
                }
            ) {
                this.run_console(window, cx);
            }
        });
        editor.update(cx, |e, cx| e.focus(window, cx));
        self.console.tabs.push(QueryTab {
            id,
            db,
            editor,
            session: Arc::new(Mutex::new(ConsoleSession::new())),
            results: Vec::new(),
            result_ix: 0,
            grid,
            lines: Vec::new(),
            last_ok: None,
            tx: TxStatus::Idle,
            _sub: sub,
        });
        self.console.active = self.console.tabs.len() - 1;
        self.tab = 2;
        if run {
            self.run_console(window, cx);
        }
        cx.notify();
    }

    /// Closes a query tool; one in a transaction stays until it ends.
    fn close_query_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.console.tabs.get(ix) else {
            return;
        };
        if tab.tx != TxStatus::Idle {
            let msg = i18n::fmt(self.s().tab_in_transaction, &[&tab.db]);
            self.set_status(msg, true, cx);
            return;
        }
        let tab = self.console.tabs.remove(ix);
        close_session(tab.session, cx);
        if self.console.active >= self.console.tabs.len() {
            self.console.active = self.console.tabs.len().saturating_sub(1);
        }
        cx.notify();
    }

    /// The selection when there is one, else the whole editor text.
    fn console_text(&self, cx: &App) -> Option<String> {
        let editor = self.console.tab()?.editor.read(cx);
        let all = editor.value();
        Some(console::run_text(&all, editor.selected_range()).to_string())
    }

    fn run_console(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(sql) = self.console_text(cx) else {
            return;
        };
        self.console.history.push(&sql);
        let title = self.s().run_sql;
        self.submit_console(title, Job::Run(sql), window, cx);
    }

    fn explain_console(&mut self, analyze: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(sql) = self.console_text(cx) else {
            return;
        };
        self.console.history.push(&sql);
        let s = self.s();
        let title = if analyze {
            s.explain_analyze
        } else {
            s.explain
        };
        self.submit_console(title, Job::Explain { sql, analyze }, window, cx);
    }

    /// Ends the open transaction with `COMMIT` or `ROLLBACK`.
    fn end_transaction(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.s();
        let (title, sql) = if commit {
            (s.commit, "COMMIT")
        } else {
            (s.rollback, "ROLLBACK")
        };
        self.submit_console(title, Job::Run(sql.into()), window, cx);
    }

    fn submit_console(
        &mut self,
        title: &str,
        job: Job,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(conn), Some(tab)) = (&self.conn, self.console.tab()) else {
            return;
        };
        let params = conn.params.clone();
        let rules = self.profile.sql_rules.clone();
        let session = tab.session.clone();
        let db = tab.db.clone();
        let tab_id = tab.id;
        let title = format!("{title} — {db}");
        self.start_op(
            title,
            window,
            cx,
            move |cancel, _| {
                let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
                let result = match job {
                    Job::Run(sql) => {
                        JobResult::Ran(session.run(&params, &db, &sql, &rules, cancel))
                    }
                    Job::Explain { sql, analyze } => JobResult::Plan(
                        session.explain(&params, &db, &sql, analyze, &rules, cancel),
                    ),
                };
                // Unknown (e.g. the connection dropped) reads as no transaction.
                let tx = session.tx_status().unwrap_or_default();
                (result, tx)
            },
            move |this, (result, tx), window, cx| {
                let lang = this.lang;
                let ran_ok = matches!(result, JobResult::Ran(Ok(_)));
                // The tab may have been closed while the job ran.
                let Some(tab) = this.console.by_id(tab_id) else {
                    return;
                };
                tab.tx = tx;
                let mut results = Vec::new();
                match result {
                    JobResult::Ran(Ok(out)) => {
                        tab.lines = output_lines(lang, &out);
                        tab.last_ok = Some(true);
                        results = out
                            .statements
                            .into_iter()
                            .filter_map(|s| s.result.map(Arc::new))
                            .collect();
                    }
                    JobResult::Plan(Ok(plan)) => {
                        tab.lines = plan.into_iter().map(SharedString::from).collect();
                        tab.last_ok = Some(true);
                    }
                    JobResult::Ran(Err(e)) | JobResult::Plan(Err(e)) => {
                        tab.lines = error_lines(lang, &e);
                        tab.last_ok = Some(false);
                    }
                }
                let last = results.len().saturating_sub(1);
                tab.results = results;
                this.show_result(tab_id, last, cx);
                if ran_ok {
                    // Statements may have changed tables or databases.
                    this.refresh_databases(window, cx);
                }
            },
        );
    }

    fn show_result(&mut self, tab_id: usize, ix: usize, cx: &mut Context<Self>) {
        let null = self.s().null;
        let Some(tab) = self.console.by_id(tab_id) else {
            return;
        };
        tab.result_ix = ix;
        let result = tab.results.get(ix).cloned();
        tab.grid.update(cx, |t, cx| {
            let d = t.delegate_mut();
            d.result = result;
            d.null = null;
            t.clear_selection(cx);
            t.refresh(cx);
            cx.notify();
        });
        cx.notify();
    }

    fn current_result(&self) -> Option<Arc<ResultSet>> {
        let tab = self.console.tab()?;
        tab.results.get(tab.result_ix).cloned()
    }

    fn copy_result_csv(&mut self, cx: &mut Context<Self>) {
        let Some(rs) = self.current_result() else {
            return;
        };
        let csv = browse::cells_to_csv(&rs.columns, rs.rows.iter().map(Vec::as_slice));
        cx.write_to_clipboard(ClipboardItem::new_string(csv));
        let text = i18n::fmt(self.s().copied_rows, &[&rs.rows.len().to_string()]);
        self.set_status(text, false, cx);
    }

    fn export_result_csv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rs) = self.current_result() else {
            return;
        };
        let dir: PathBuf = self
            .config
            .last_backup_dir
            .clone()
            .unwrap_or_else(|| self.profile.default_backup_dir());
        let rx = cx.prompt_for_new_path(&dir, Some("result.csv"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let target = path.clone();
            let rows = rs.rows.len();
            let written = cx
                .background_executor()
                .spawn(async move {
                    let csv = browse::cells_to_csv(&rs.columns, rs.rows.iter().map(Vec::as_slice));
                    std::fs::write(&target, csv).map_err(|e| Error::io("CSV export", e))
                })
                .await;
            this.update(cx, |this, cx| match written {
                Ok(()) => {
                    log::info(SOURCE, "SQL_CONSOLE_EXPORT")
                        .ctx("path", path.display().to_string())
                        .ctx("rows", rows)
                        .write();
                    let text = i18n::fmt(
                        this.s().exported_rows,
                        &[&rows.to_string(), &path.display().to_string()],
                    );
                    this.set_status(text, false, cx);
                }
                Err(e) => this.set_error(&e, cx),
            })
            .ok();
        })
        .detach();
    }

    fn load_history(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sql) = self.console.history.get(ix).map(str::to_string) else {
            return;
        };
        if let Some(tab) = self.console.tab() {
            tab.editor.update(cx, |e, cx| e.set_value(sql, window, cx));
        }
        self.console.show_history = false;
        cx.notify();
    }

    fn render_tx_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.s();
        let theme = cx.theme();
        let tab = self.console.tab()?;
        let (text, color) = match tab.tx {
            TxStatus::Idle => return None,
            TxStatus::Open => (i18n::fmt(s.tx_open, &[&tab.db]), theme.warning),
            TxStatus::Failed => (i18n::fmt(s.tx_failed, &[&tab.db]), theme.danger),
        };
        let open = tab.tx == TxStatus::Open;
        let busy = self.busy();
        Some(
            h_flex()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(color)
                .child(
                    div()
                        .id("tx-badge")
                        .role(Role::Status)
                        .aria_label(text.clone())
                        .flex_1()
                        .text_sm()
                        .text_color(color)
                        .child(text)
                        .test_support(),
                )
                .when(open, |el| {
                    el.child(
                        Button::new("tx-commit")
                            .primary()
                            .small()
                            .label(s.commit)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.end_transaction(true, window, cx)
                            })),
                    )
                })
                .child(
                    Button::new("tx-rollback")
                        .small()
                        .label(s.rollback)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.end_transaction(false, window, cx)
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_history(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.console.show_history {
            return None;
        }
        let s = self.s();
        let theme = cx.theme();
        let mut list = v_flex()
            .id("sql-history")
            .role(Role::List)
            .max_h(px(160.))
            .overflow_y_scroll()
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .font_family(theme.mono_font_family.clone())
            .text_sm();
        if self.console.history.is_empty() {
            list = list.child(
                div()
                    .p_1()
                    .text_color(theme.muted_foreground)
                    .child(s.history_empty),
            );
        }
        for (i, sql) in self.console.history.iter().enumerate() {
            let label = console::one_line(sql, 160);
            list = list.child(
                div()
                    .id(SharedString::from(format!("history:{i}")))
                    .role(Role::ListItem)
                    .flex_shrink_0()
                    .aria_label(label.clone())
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .truncate()
                    .hover(|st| st.bg(theme.muted))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.load_history(i, window, cx)
                    }))
                    .test_support(),
            );
        }
        Some(list.into_any_element())
    }

    fn render_results(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        let Some(tab) = self.console.tab() else {
            return div().into_any_element();
        };
        let lines = tab.lines.clone();
        let color = match tab.last_ok {
            Some(false) => theme.danger,
            _ => theme.foreground,
        };
        let messages = uniform_list("sql-output", lines.len(), move |range, _, _| {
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
        let messages = v_flex()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(messages);
        if tab.results.is_empty() {
            return messages.flex_1().min_h_0().into_any_element();
        }
        let count = tab.results.len();
        let current = tab.result_ix;
        let tab_id = tab.id;
        let grid = tab.grid.clone();
        let mut bar = h_flex().gap_1();
        if count > 1 {
            for i in 0..count {
                bar = bar.child(
                    Button::new(SharedString::from(format!("result-{i}")))
                        .xsmall()
                        .label(i18n::fmt(s.result_n, &[&(i + 1).to_string()]))
                        .when(i == current, |b| b.outline())
                        .when(i != current, |b| b.ghost())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.show_result(tab_id, i, cx)
                        })),
                );
            }
        }
        bar = bar
            .child(div().flex_1())
            .child(
                Button::new("result-copy")
                    .xsmall()
                    .label(s.copy_result_csv)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.copy_result_csv(cx))),
            )
            .child(
                Button::new("result-export")
                    .xsmall()
                    .label(s.export_csv)
                    .tooltip("F8")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.export_result_csv(window, cx)
                    })),
            );
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(DataTable::new(&grid).stripe(true).small()),
            )
            .child(messages.h(px(84.)))
            .into_any_element()
    }

    fn render_query_tabs(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let tabs = self.console.tabs.iter().enumerate().map(|(i, t)| {
            let label = format!("{} #{}", t.db, t.id);
            Tab::new().label(label).suffix(
                Button::new(SharedString::from(format!("close-query-{}", t.id)))
                    .xsmall()
                    .ghost()
                    .label("✕")
                    .tooltip(s.close)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.close_query_tab(i, cx)
                    })),
            )
        });
        let tabs: Vec<Tab> = tabs.collect();
        h_flex()
            .gap_1()
            .items_center()
            .child(
                TabBar::new("query-tabs")
                    .small()
                    .selected_index(self.console.active)
                    .children(tabs)
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.console.active = *ix;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("query-new")
                    .xsmall()
                    .ghost()
                    .label("+")
                    .tooltip(s.new_query_tooltip)
                    .disabled(self.selected.is_none())
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if let Some(db) = this.selected.clone() {
                            this.open_query_tab(db, None, false, window, cx);
                        }
                    })),
            )
            .into_any_element()
    }

    pub(crate) fn render_console(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        if self.conn.is_none() {
            return div()
                .p_4()
                .text_color(cx.theme().muted_foreground)
                .child(s.not_connected)
                .into_any_element();
        }
        let tab_bar = self.render_query_tabs(cx);
        let Some(editor) = self.console.tab().map(|t| t.editor.clone()) else {
            return v_flex()
                .size_full()
                .p_2()
                .gap_2()
                .child(tab_bar)
                .child(div().text_color(cx.theme().muted_foreground).child(
                    if self.selected.is_some() {
                        s.no_query_tabs
                    } else {
                        s.select_database
                    },
                ))
                .into_any_element();
        };
        let op_el = self.render_op(cx);
        let tx_el = self.render_tx_bar(cx);
        let history_el = self.render_history(cx);
        let results_el = self.render_results(cx);
        let busy = self.busy();
        let history_label = i18n::fmt(s.history, &[&self.console.history.len().to_string()]);

        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &RunQuery, window, cx| this.run_console(window, cx)))
            .on_action(cx.listener(|this, _: &ExplainQuery, window, cx| {
                this.explain_console(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ExplainAnalyzeQuery, window, cx| {
                this.explain_console(true, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ExportResult, window, cx| {
                    this.export_result_csv(window, cx)
                }),
            )
            .size_full()
            .p_2()
            .gap_2()
            .child(tab_bar)
            .child(div().h(px(200.)).child(Editor::new(&editor).h_full()))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("sql-run")
                            .primary()
                            .small()
                            .label(s.run_sql)
                            .tooltip("F5 / Ctrl+Enter")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.run_console(window, cx)
                            })),
                    )
                    .child(
                        Button::new("sql-explain")
                            .small()
                            .label(s.explain)
                            .tooltip("F7")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.explain_console(false, window, cx)
                            })),
                    )
                    .child(
                        Button::new("sql-explain-analyze")
                            .small()
                            .label(s.explain_analyze)
                            .tooltip("Shift+F7")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.explain_console(true, window, cx)
                            })),
                    )
                    .child(
                        Button::new("sql-history-toggle")
                            .small()
                            .ghost()
                            .label(history_label)
                            .when(self.console.show_history, |b| b.outline())
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.console.show_history = !this.console.show_history;
                                cx.notify();
                            })),
                    ),
            )
            .children(history_el)
            .children(tx_el)
            .children(op_el)
            .child(results_el)
            .into_any_element()
    }
}

/// Closes a session off the UI thread (it may wait on the network).
fn close_session(session: Arc<Mutex<ConsoleSession>>, cx: &mut Context<MainView>) {
    cx.background_spawn(async move {
        session.lock().unwrap_or_else(|e| e.into_inner()).close();
    })
    .detach();
}
