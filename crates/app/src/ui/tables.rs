//! The read-only table browser tab.

use std::sync::{Arc, Mutex};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use pgessentials_core::browse::{self, Browser, ColumnInfo, Filter, Page, TableInfo, TableMeta};
use pgessentials_core::dblist::format_size;
use pgessentials_core::log;

use super::MainView;
use crate::i18n::{self, Lang};

const SOURCE: &str = "tables";

/// Grid contents for the current page.
pub(crate) struct PageDelegate {
    columns: Vec<ColumnInfo>,
    rows: Vec<Vec<Option<String>>>,
    lang: Lang,
}

impl PageDelegate {
    fn cell_text(&self, row: usize, col: usize) -> String {
        let s = self.lang.s();
        match self.rows.get(row).and_then(|r| r.get(col)) {
            Some(Some(v)) if self.columns[col].is_bytea => i18n::fmt(s.bytes_n, &[v]),
            Some(Some(v)) => browse::display_cell(v),
            _ => s.null.to_string(),
        }
    }
}

impl TableDelegate for PageDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let c = &self.columns[col_ix];
        Column::new(SharedString::from(format!("c{col_ix}")), c.name.clone()).width(px(160.))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let null = matches!(
            self.rows.get(row_ix).and_then(|r| r.get(col_ix)),
            Some(None)
        );
        div()
            .truncate()
            .when(null, |d| d.text_color(cx.theme().muted_foreground))
            .child(self.cell_text(row_ix, col_ix))
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        Some(self.cell_text(row_ix, col_ix).into())
    }
}

pub(crate) struct TablesState {
    /// Database the browser session belongs to.
    db: Option<String>,
    browser: Option<Arc<Mutex<Browser>>>,
    list: Vec<TableInfo>,
    loading: bool,
    meta: Option<TableMeta>,
    /// Start key of each visited page (`None` = first page).
    page_starts: Vec<Option<Vec<String>>>,
    page: Option<Page>,
    filter_col: Entity<SelectState<Vec<String>>>,
    filter_text: Entity<InputState>,
    filter: Option<Filter>,
    grid: Entity<TableState<PageDelegate>>,
    detail: Option<String>,
    /// Opened once the browsing session is ready (View data from the tree).
    pending: Option<TableInfo>,
    _subs: Vec<Subscription>,
}

impl TablesState {
    pub(crate) fn new(lang: Lang, window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let filter_col = cx.new(|cx| SelectState::new(Vec::<String>::new(), None, window, cx));
        let filter_text = cx.new(|cx| InputState::new(window, cx));
        let grid = cx.new(|cx| {
            TableState::new(
                PageDelegate {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    lang,
                },
                window,
                cx,
            )
            .cell_selectable(true)
            .sortable(false)
            .col_movable(false)
        });
        let subs = vec![
            cx.subscribe_in(
                &grid,
                window,
                |this: &mut MainView, _, ev: &TableEvent, _, cx| {
                    let (TableEvent::SelectCell(row, col)
                    | TableEvent::DoubleClickedCell(row, col)) = *ev
                    else {
                        return;
                    };
                    this.show_cell(row, col, cx);
                },
            ),
            cx.subscribe_in(
                &filter_text,
                window,
                |this: &mut MainView, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.apply_filter(window, cx);
                    }
                },
            ),
        ];
        Self {
            db: None,
            browser: None,
            list: Vec::new(),
            loading: false,
            meta: None,
            page_starts: Vec::new(),
            page: None,
            filter_col,
            filter_text,
            filter: None,
            grid,
            detail: None,
            pending: None,
            _subs: subs,
        }
    }
}

impl MainView {
    /// Opens a read-only session on the selected database when the Tables
    /// tab is visible and the selection changed.
    pub(crate) fn ensure_tables_loaded(&mut self, cx: &mut Context<Self>) {
        if self.tab != 1 {
            return;
        }
        let (Some(conn), Some(db)) = (&self.conn, self.selected.clone()) else {
            return;
        };
        if self.tables.db.as_ref() == Some(&db) {
            return;
        }
        let params = conn.params.clone();
        let t = &mut self.tables;
        t.db = Some(db.clone());
        t.browser = None;
        t.list.clear();
        t.meta = None;
        t.page = None;
        t.detail = None;
        t.loading = true;
        self.set_grid(Vec::new(), Vec::new(), cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let d = db.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut b = Browser::open(&params, &d)?;
                    let list = b.tables()?;
                    Ok::<_, pgessentials_core::Error>((b, list))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.tables.db.as_ref() != Some(&db) {
                    return;
                }
                this.tables.loading = false;
                match result {
                    Ok((b, list)) => {
                        log::info(SOURCE, "TABLE_VIEW_OPEN")
                            .ctx("database", db.clone())
                            .ctx("tables", list.len())
                            .write();
                        this.tables.browser = Some(Arc::new(Mutex::new(b)));
                        this.tables.list = list;
                    }
                    Err(e) => {
                        log::warn(SOURCE, "TABLE_VIEW_FAILED").err(&e).write();
                        this.set_error(&e, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows the rows of `table` (in the selected database) on the Tables tab.
    pub(crate) fn open_table_data(
        &mut self,
        table: TableInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab = 1;
        self.tables.pending = Some(table);
        self.ensure_tables_loaded(cx);
        self.open_pending_table(window, cx);
        cx.notify();
    }

    /// Opens the table View data asked for, once the session is ready.
    pub(crate) fn open_pending_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tables.browser.is_none() || self.tables.db != self.selected {
            return;
        }
        if let Some(t) = self.tables.pending.take() {
            // The list has the estimate and size; the tree did not.
            let t = self
                .tables
                .list
                .iter()
                .find(|l| l.oid == t.oid)
                .cloned()
                .unwrap_or(t);
            self.open_table(t, window, cx);
        }
    }

    /// Forgets the browsing session (after the database list changed).
    pub(crate) fn reset_tables(&mut self) {
        self.tables.db = None;
        self.tables.browser = None;
    }

    fn set_grid(
        &mut self,
        columns: Vec<ColumnInfo>,
        rows: Vec<Vec<Option<String>>>,
        cx: &mut Context<Self>,
    ) {
        let lang = self.lang;
        self.tables.grid.update(cx, |t, cx| {
            let d = t.delegate_mut();
            let columns_changed = d.columns != columns;
            d.columns = columns;
            d.rows = rows;
            d.lang = lang;
            t.clear_selection(cx);
            if columns_changed {
                t.refresh(cx);
            }
            cx.notify();
        });
    }

    fn open_table(&mut self, table: TableInfo, window: &mut Window, cx: &mut Context<Self>) {
        let Some(browser) = self.tables.browser.clone() else {
            return;
        };
        self.tables.loading = true;
        self.tables.detail = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut b = browser.lock().unwrap_or_else(|e| e.into_inner());
                    let meta = b.meta(&table)?;
                    let page = b.page(&meta, None, None)?;
                    Ok::<_, pgessentials_core::Error>((meta, page))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.tables.loading = false;
                match result {
                    Ok((meta, page)) => {
                        log::info(SOURCE, "TABLE_VIEW_PAGE")
                            .ctx(
                                "table",
                                format!("{}.{}", meta.table.schema, meta.table.name),
                            )
                            .ctx("rows", page.rows.len())
                            .write();
                        let names: Vec<String> =
                            meta.columns.iter().map(|c| c.name.clone()).collect();
                        this.tables.filter_col.update(cx, |s, cx| {
                            s.set_items(names, window, cx);
                            s.set_selected_index(Some(IndexPath::new(0)), window, cx);
                        });
                        this.tables
                            .filter_text
                            .update(cx, |s, cx| s.set_value("", window, cx));
                        this.tables.filter = None;
                        this.tables.page_starts = vec![None];
                        let rows = page.rows.iter().map(|r| r.cells.clone()).collect();
                        this.set_grid(meta.columns.clone(), rows, cx);
                        this.tables.meta = Some(meta);
                        this.tables.page = Some(page);
                    }
                    Err(e) => {
                        log::warn(SOURCE, "TABLE_VIEW_FAILED").err(&e).write();
                        this.set_error(&e, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Loads the page that starts after `start` and records it as the current page.
    fn load_page(&mut self, starts: Vec<Option<Vec<String>>>, cx: &mut Context<Self>) {
        let (Some(browser), Some(meta)) = (self.tables.browser.clone(), self.tables.meta.clone())
        else {
            return;
        };
        let filter = self.tables.filter.clone();
        let start = starts.last().cloned().flatten();
        self.tables.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut b = browser.lock().unwrap_or_else(|e| e.into_inner());
                    b.page(&meta, filter.as_ref(), start.as_deref())
                })
                .await;
            this.update(cx, |this, cx| {
                this.tables.loading = false;
                match result {
                    Ok(page) => {
                        let rows = page.rows.iter().map(|r| r.cells.clone()).collect();
                        let columns = this
                            .tables
                            .meta
                            .as_ref()
                            .map(|m| m.columns.clone())
                            .unwrap_or_default();
                        this.set_grid(columns, rows, cx);
                        this.tables.page_starts = starts;
                        this.tables.page = Some(page);
                        this.tables.detail = None;
                    }
                    Err(e) => {
                        log::warn(SOURCE, "TABLE_VIEW_FAILED").err(&e).write();
                        this.set_error(&e, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn next_page(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self
            .tables
            .page
            .as_ref()
            .filter(|p| p.has_more)
            .and_then(|p| p.rows.last())
        else {
            return;
        };
        let mut starts = self.tables.page_starts.clone();
        starts.push(Some(last.key.clone()));
        self.load_page(starts, cx);
    }

    fn prev_page(&mut self, cx: &mut Context<Self>) {
        if self.tables.page_starts.len() < 2 {
            return;
        }
        let mut starts = self.tables.page_starts.clone();
        starts.pop();
        self.load_page(starts, cx);
    }

    fn apply_filter(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(meta) = &self.tables.meta else {
            return;
        };
        let text = self.tables.filter_text.read(cx).value().to_string();
        let column = self
            .tables
            .filter_col
            .read(cx)
            .selected_value()
            .and_then(|name| meta.columns.iter().position(|c| &c.name == name));
        self.tables.filter = match (column, text.trim().is_empty()) {
            (Some(column), false) => Some(Filter { column, text }),
            _ => None,
        };
        self.load_page(vec![None], cx);
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tables
            .filter_text
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.tables.filter = None;
        self.load_page(vec![None], cx);
    }

    fn show_cell(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        let s = self.s();
        let (Some(page), Some(meta)) = (&self.tables.page, &self.tables.meta) else {
            return;
        };
        let Some(cell) = page.rows.get(row).and_then(|r| r.cells.get(col)) else {
            return;
        };
        let column = &meta.columns[col];
        let value = match cell {
            None => s.null.to_string(),
            Some(v) if column.is_bytea => i18n::fmt(s.bytes_n, &[v]),
            Some(v) => v.clone(),
        };
        self.tables.detail = Some(format!("{} ({}):\n{value}", column.name, column.type_name));
        cx.notify();
    }

    fn copy_csv(&mut self, cx: &mut Context<Self>) {
        let (Some(page), Some(meta)) = (&self.tables.page, &self.tables.meta) else {
            return;
        };
        let headers: Vec<String> = meta.columns.iter().map(|c| c.name.clone()).collect();
        cx.write_to_clipboard(ClipboardItem::new_string(browse::to_csv(
            &headers, &page.rows,
        )));
        let text = i18n::fmt(self.s().copied_rows, &[&page.rows.len().to_string()]);
        self.set_status(text, false, cx);
    }

    pub(crate) fn render_tables(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s();
        let theme = cx.theme();
        if self.selected.is_none() || self.conn.is_none() {
            return div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(s.select_database)
                .into_any_element();
        }
        let t = &self.tables;
        let current = t.meta.as_ref().map(|m| m.table.oid);
        let mut list = v_flex()
            .id("table-list")
            .role(Role::List)
            .w(px(240.))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme.border)
            .p_1()
            .gap_0p5();
        if !t.loading && t.list.is_empty() && t.browser.is_some() {
            list = list.child(
                div()
                    .p_2()
                    .text_color(theme.muted_foreground)
                    .child(s.no_tables),
            );
        }
        for table in &t.list {
            let label = format!("{}.{}", table.schema, table.name);
            let selected = current == Some(table.oid);
            let rows = if table.est_rows >= 0 {
                i18n::fmt(s.rows_est, &[&table.est_rows.to_string()])
            } else {
                String::new()
            };
            let info = table.clone();
            list = list.child(
                v_flex()
                    .id(SharedString::from(format!("table:{label}")))
                    .role(Role::ListItem)
                    .flex_shrink_0()
                    .aria_label(label.clone())
                    .aria_selected(selected)
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.list_active))
                    .hover(|st| st.bg(theme.muted))
                    .child(div().truncate().child(label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{rows}  ·  {}", format_size(table.total_bytes))),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_table(info.clone(), window, cx)
                    }))
                    .test_support(),
            );
        }

        let has_table = t.meta.is_some();
        let page_no = t.page_starts.len().max(1);
        let has_more = t.page.as_ref().is_some_and(|p| p.has_more);
        let filter_row = h_flex()
            .gap_2()
            .child(div().text_sm().child(s.filter))
            .child(
                Select::new(&t.filter_col)
                    .small()
                    .w(px(160.))
                    .placeholder("—")
                    .disabled(!has_table),
            )
            .child(
                Input::new(&t.filter_text)
                    .small()
                    .w(px(180.))
                    .disabled(!has_table),
            )
            .child(
                Button::new("filter-apply")
                    .small()
                    .label(s.apply)
                    .disabled(!has_table || t.loading)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.apply_filter(window, cx)
                    })),
            )
            .child(
                Button::new("filter-clear")
                    .small()
                    .ghost()
                    .label(s.clear)
                    .disabled(t.filter.is_none() || t.loading)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.clear_filter(window, cx)
                    })),
            );
        let page_row = h_flex()
            .gap_2()
            .child(
                Button::new("page-prev")
                    .small()
                    .label(s.prev_page)
                    .disabled(page_no < 2 || t.loading)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.prev_page(cx))),
            )
            .child(
                div()
                    .text_sm()
                    .child(i18n::fmt(s.page_n, &[&page_no.to_string()])),
            )
            .child(
                Button::new("page-next")
                    .small()
                    .label(s.next_page)
                    .disabled(!has_more || t.loading)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.next_page(cx))),
            )
            .child(
                Button::new("copy-csv")
                    .small()
                    .label(s.copy_csv)
                    .disabled(!has_table)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.copy_csv(cx))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(s.read_only),
            );
        let toolbar = v_flex()
            .gap_2()
            .p_2()
            .border_b_1()
            .border_color(theme.border)
            .child(filter_row)
            .child(page_row);

        let body: AnyElement = if has_table {
            DataTable::new(&t.grid)
                .stripe(true)
                .small()
                .into_any_element()
        } else {
            div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(if t.loading { "…" } else { s.select_table })
                .into_any_element()
        };
        let detail = div()
            .id("cell-detail")
            .h(px(110.))
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .overflow_y_scroll()
            .text_sm()
            .font_family(theme.mono_font_family.clone())
            .when(t.detail.is_none(), |d| d.text_color(theme.muted_foreground))
            .child(
                t.detail
                    .clone()
                    .unwrap_or_else(|| s.detail_hint.to_string()),
            );

        h_flex()
            .size_full()
            .items_start()
            .child(list)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(toolbar)
                    .child(div().flex_1().min_h_0().child(body))
                    .child(detail),
            )
            .into_any_element()
    }
}
