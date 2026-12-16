//! The SQL tab: a query tool. Statements run in autocommit on a connection
//! that stays open between runs.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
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

actions!(sql_console, [RunQuery]);

/// F5 runs the query; Cmd/Ctrl+Enter comes from the editor as a submit.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("f5", RunQuery, Some(CONTEXT))]);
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

pub(crate) struct ConsoleState {
    editor: Entity<EditorState>,
    session: Arc<Mutex<ConsoleSession>>,
    /// Texts run in this session; memory only.
    history: History,
    show_history: bool,
    /// Result sets of the last run.
    results: Vec<Arc<ResultSet>>,
    result_ix: usize,
    grid: Entity<TableState<ResultDelegate>>,
    /// Messages of the last run: statement tags, errors or a plan.
    lines: Vec<SharedString>,
    last_ok: Option<bool>,
    /// Transaction state of the session and the database it is on.
    tx: TxStatus,
    tx_db: Option<String>,
    _subs: Vec<Subscription>,
}

impl ConsoleState {
    pub(crate) fn new(lang: Lang, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
        });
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
        let subs = vec![cx.subscribe_in(
            &editor,
            window,
            |this: &mut MainView, _, ev: &InputEvent, window, cx| {
                if matches!(
                    ev,
                    InputEvent::PressEnter {
                        secondary: true,
                        ..
                    }
                ) {
                    this.run_console(window, cx);
                }
            },
        )];
        Self {
            editor,
            session: Arc::new(Mutex::new(ConsoleSession::new())),
            history: History::new(),
            show_history: false,
            results: Vec::new(),
            result_ix: 0,
            grid,
            lines: Vec::new(),
            last_ok: None,
            tx: TxStatus::Idle,
            tx_db: None,
            _subs: subs,
        }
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
    /// Closes the query-tool connection (after connecting elsewhere or
    /// disconnecting); an open transaction ends without a commit.
    pub(crate) fn close_console(&mut self, cx: &mut Context<Self>) {
        self.console.tx = TxStatus::Idle;
        self.console.tx_db = None;
        let session = self.console.session.clone();
        cx.background_spawn(async move {
            session.lock().unwrap_or_else(|e| e.into_inner()).close();
        })
        .detach();
    }

    /// The selection when there is one, else the whole editor text.
    fn console_text(&self, cx: &App) -> String {
        let editor = self.console.editor.read(cx);
        let all = editor.value();
        console::run_text(&all, editor.selected_range()).to_string()
    }

    fn run_console(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let sql = self.console_text(cx);
        self.console.history.push(&sql);
        let title = self.s().run_sql;
        self.submit_console(title, Job::Run(sql), window, cx);
    }

    fn explain_console(&mut self, analyze: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let sql = self.console_text(cx);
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
        let (Some(conn), Some(db)) = (&self.conn, self.selected.clone()) else {
            return;
        };
        let params = conn.params.clone();
        let rules = self.profile.sql_rules.clone();
        let session = self.console.session.clone();
        let title = format!("{title} — {db}");
        let job_db = db.clone();
        self.start_op(
            title,
            window,
            cx,
            move |cancel, _| {
                let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
                let result = match job {
                    Job::Run(sql) => {
                        JobResult::Ran(session.run(&params, &job_db, &sql, &rules, cancel))
                    }
                    Job::Explain { sql, analyze } => JobResult::Plan(
                        session.explain(&params, &job_db, &sql, analyze, &rules, cancel),
                    ),
                };
                // Unknown (e.g. the connection dropped) reads as no transaction.
                let tx = session.tx_status().unwrap_or_default();
                (result, tx)
            },
            move |this, (result, tx), window, cx| {
                let lang = this.lang;
                this.console.tx = tx;
                this.console.tx_db = Some(db);
                let mut results = Vec::new();
                match result {
                    JobResult::Ran(Ok(out)) => {
                        this.console.lines = output_lines(lang, &out);
                        this.console.last_ok = Some(true);
                        results = out
                            .statements
                            .into_iter()
                            .filter_map(|s| s.result.map(Arc::new))
                            .collect();
                        // Statements may have changed tables or databases.
                        this.refresh_databases(window, cx);
                    }
                    JobResult::Plan(Ok(plan)) => {
                        this.console.lines = plan.into_iter().map(SharedString::from).collect();
                        this.console.last_ok = Some(true);
                    }
                    JobResult::Ran(Err(e)) | JobResult::Plan(Err(e)) => {
                        this.console.lines = error_lines(lang, &e);
                        this.console.last_ok = Some(false);
                    }
                }
                let last = results.len().saturating_sub(1);
                this.console.results = results;
                this.show_result(last, cx);
            },
        );
    }

    fn show_result(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.console.result_ix = ix;
        let result = self.console.results.get(ix).cloned();
        let null = self.s().null;
        self.console.grid.update(cx, |t, cx| {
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
        self.console.results.get(self.console.result_ix).cloned()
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
        self.console
            .editor
            .update(cx, |e, cx| e.set_value(sql, window, cx));
        self.console.show_history = false;
        cx.notify();
    }

    fn render_tx_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.s();
        let theme = cx.theme();
        let db = self.console.tx_db.clone().unwrap_or_default();
        let (text, color) = match self.console.tx {
            TxStatus::Idle => return None,
            TxStatus::Open => (i18n::fmt(s.tx_open, &[&db]), theme.warning),
            TxStatus::Failed => (i18n::fmt(s.tx_failed, &[&db]), theme.danger),
        };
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
                .when(self.console.tx == TxStatus::Open, |el| {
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
        let lines = self.console.lines.clone();
        let color = match self.console.last_ok {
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
        if self.console.results.is_empty() {
            return messages.flex_1().min_h_0().into_any_element();
        }
        let count = self.console.results.len();
        let current = self.console.result_ix;
        let mut bar = h_flex().gap_1();
        if count > 1 {
            for i in 0..count {
                bar = bar.child(
                    Button::new(SharedString::from(format!("result-{i}")))
                        .xsmall()
                        .label(i18n::fmt(s.result_n, &[&(i + 1).to_string()]))
                        .when(i == current, |b| b.outline())
                        .when(i != current, |b| b.ghost())
                        .on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| this.show_result(i, cx)),
                        ),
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
                    .child(DataTable::new(&self.console.grid).stripe(true).small()),
            )
            .child(messages.h(px(84.)))
            .into_any_element()
    }

    pub(crate) fn render_console(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let op_el = self.render_op(cx);
        let tx_el = self.render_tx_bar(cx);
        let history_el = self.render_history(cx);
        if self.selected.is_none() || self.conn.is_none() {
            return div()
                .p_4()
                .text_color(cx.theme().muted_foreground)
                .child(s.select_database)
                .into_any_element();
        }
        let results_el = self.render_results(cx);
        let busy = self.busy();
        let history_label = i18n::fmt(s.history, &[&self.console.history.len().to_string()]);

        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &RunQuery, window, cx| this.run_console(window, cx)))
            .size_full()
            .p_2()
            .gap_2()
            .child(
                div()
                    .h(px(200.))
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
                    .child(
                        Button::new("sql-explain")
                            .small()
                            .label(s.explain)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.explain_console(false, window, cx)
                            })),
                    )
                    .child(
                        Button::new("sql-explain-analyze")
                            .small()
                            .label(s.explain_analyze)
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
