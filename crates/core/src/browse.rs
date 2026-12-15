//! Read-only table browsing: keyset paging on the primary key (or
//! `tableoid, ctid`), values as text, a single-column filter.

use postgres::Client;

use crate::conn::ConnParams;
use crate::error::Result;
use crate::ident::quote_ident;

pub const PAGE_SIZE: usize = 200;
/// Cells longer than this are shortened in the grid; the detail pane shows all.
pub const CELL_DISPLAY_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    /// `reltuples` estimate; negative when never analysed.
    pub est_rows: i64,
    pub total_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnInfo {
    pub name: String,
    /// `format_type()` output, e.g. `character varying(20)`.
    pub type_name: String,
    /// Shown as its size only.
    pub is_bytea: bool,
}

/// How rows are ordered and paged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    /// Primary key columns with their types, in index order.
    Primary(Vec<(String, String)>),
    /// No primary key: `(tableoid, ctid)`.
    Ctid,
}

impl Key {
    fn len(&self) -> usize {
        match self {
            Key::Primary(k) => k.len(),
            Key::Ctid => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableMeta {
    pub table: TableInfo,
    pub columns: Vec<ColumnInfo>,
    pub key: Key,
}

/// A text filter on one column: `"<col>"::text ILIKE $1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    /// Index into [`TableMeta::columns`].
    pub column: usize,
    pub text: String,
}

impl Filter {
    /// The ILIKE pattern: the text as typed when it contains `%`, else `%text%`.
    pub fn pattern(&self) -> String {
        if self.text.contains('%') {
            self.text.clone()
        } else {
            format!("%{}%", self.text)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Key values as text; the next page starts after the last row's key.
    pub key: Vec<String>,
    /// One value per column (`::text`; byte length for `bytea`).
    pub cells: Vec<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub rows: Vec<Row>,
    pub has_more: bool,
}

/// A read-only session on one database.
pub struct Browser {
    client: Client,
}

impl Browser {
    pub fn open(params: &ConnParams, database: &str) -> Result<Self> {
        let client = params.connect_with(
            database,
            Some("-c default_transaction_read_only=on -c statement_timeout=30s"),
        )?;
        Ok(Self { client })
    }

    pub fn tables(&mut self) -> Result<Vec<TableInfo>> {
        let rows = self.client.query(
            "SELECT c.oid, n.nspname::text, c.relname::text, c.reltuples::bigint,
                    pg_total_relation_size(c.oid)
               FROM pg_class c
               JOIN pg_namespace n ON n.oid = c.relnamespace
              WHERE c.relkind IN ('r', 'p', 'm')
                AND NOT c.relispartition
                AND n.nspname NOT IN ('pg_catalog', 'information_schema')
                AND n.nspname NOT LIKE 'pg_toast%'
                AND n.nspname NOT LIKE 'pg_temp%'
                AND has_table_privilege(c.oid, 'SELECT')
              ORDER BY 2, 3",
            &[],
        )?;
        Ok(rows
            .into_iter()
            .map(|r| TableInfo {
                oid: r.get(0),
                schema: r.get(1),
                name: r.get(2),
                est_rows: r.get(3),
                total_bytes: r.get(4),
            })
            .collect())
    }

    pub fn meta(&mut self, table: &TableInfo) -> Result<TableMeta> {
        let columns = self
            .client
            .query(
                "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod),
                        a.atttypid = 'bytea'::regtype
                   FROM pg_attribute a
                  WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
                  ORDER BY a.attnum",
                &[&table.oid],
            )?
            .into_iter()
            .map(|r| ColumnInfo {
                name: r.get(0),
                type_name: r.get(1),
                is_bytea: r.get(2),
            })
            .collect();
        let pk: Vec<(String, String)> = self
            .client
            .query(
                "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod)
                   FROM pg_index i
                   JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY (i.indkey)
                  WHERE i.indrelid = $1 AND i.indisprimary
                  ORDER BY array_position(i.indkey::int2[], a.attnum)",
                &[&table.oid],
            )?
            .into_iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        Ok(TableMeta {
            table: table.clone(),
            columns,
            key: if pk.is_empty() {
                Key::Ctid
            } else {
                Key::Primary(pk)
            },
        })
    }

    /// One page of up to [`PAGE_SIZE`] rows after `after` (a previous row's key).
    pub fn page(
        &mut self,
        meta: &TableMeta,
        filter: Option<&Filter>,
        after: Option<&[String]>,
    ) -> Result<Page> {
        let sql = page_sql(meta, filter, after.is_some(), PAGE_SIZE + 1);
        let pattern = filter.map(Filter::pattern);
        let mut params: Vec<&(dyn postgres::types::ToSql + Sync)> = Vec::new();
        if let Some(p) = &pattern {
            params.push(p);
        }
        if let Some(keys) = after {
            for k in keys {
                params.push(k);
            }
        }
        let rows = self.client.query(&sql, &params)?;
        let nkey = meta.key.len();
        let mut out: Vec<Row> = rows
            .iter()
            .map(|r| Row {
                key: (0..nkey)
                    .map(|i| r.get::<_, Option<String>>(i).unwrap_or_default())
                    .collect(),
                cells: (nkey..r.len()).map(|i| r.get(i)).collect(),
            })
            .collect();
        let has_more = out.len() > PAGE_SIZE;
        out.truncate(PAGE_SIZE);
        Ok(Page {
            rows: out,
            has_more,
        })
    }
}

/// The page query. Parameters: `$1` = filter pattern (when filtering), then
/// the key values of the previous page's last row (when `after`), as text.
pub fn page_sql(meta: &TableMeta, filter: Option<&Filter>, after: bool, limit: usize) -> String {
    let table = format!(
        "{}.{}",
        quote_ident(&meta.table.schema),
        quote_ident(&meta.table.name)
    );
    let key_cols: Vec<String> = match &meta.key {
        Key::Primary(k) => k
            .iter()
            .map(|(n, _)| format!("t.{}", quote_ident(n)))
            .collect(),
        Key::Ctid => vec!["t.tableoid".into(), "t.ctid".into()],
    };
    let key_types: Vec<&str> = match &meta.key {
        Key::Primary(k) => k.iter().map(|(_, t)| t.as_str()).collect(),
        Key::Ctid => vec!["oid", "tid"],
    };
    let mut select: Vec<String> = key_cols
        .iter()
        .map(|k| match meta.key {
            Key::Ctid if k == "t.tableoid" => "t.tableoid::oid::text".into(),
            _ => format!("{k}::text"),
        })
        .collect();
    select.extend(meta.columns.iter().map(|c| {
        let q = format!("t.{}", quote_ident(&c.name));
        if c.is_bytea {
            format!("octet_length({q})::text")
        } else {
            format!("{q}::text")
        }
    }));

    let mut conds = Vec::new();
    let mut n = 0;
    if let Some(f) = filter {
        n += 1;
        let col = &meta.columns[f.column];
        conds.push(format!("t.{}::text ILIKE ${n}", quote_ident(&col.name)));
    }
    if after {
        let placeholders: Vec<String> = key_types
            .iter()
            .map(|t| {
                n += 1;
                format!("${n}::text::{t}")
            })
            .collect();
        conds.push(format!(
            "({}) > ({})",
            key_cols.join(", "),
            placeholders.join(", ")
        ));
    }
    // Everything is qualified with `t.`: an unqualified ORDER BY name would
    // bind to the `::text` output column of the same name and sort as text.
    let mut sql = format!("SELECT {} FROM {table} AS t", select.join(", "));
    if !conds.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&conds.join(" AND "));
    }
    sql.push_str(&format!(" ORDER BY {} LIMIT {limit}", key_cols.join(", ")));
    sql
}

/// Shortens a value for the grid: at most [`CELL_DISPLAY_CHARS`] characters,
/// on one line.
pub fn display_cell(value: &str) -> String {
    let one_line: String = value
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .take(CELL_DISPLAY_CHARS + 1)
        .collect();
    if one_line.chars().count() > CELL_DISPLAY_CHARS {
        let mut s: String = one_line.chars().take(CELL_DISPLAY_CHARS).collect();
        s.push('…');
        s
    } else {
        one_line
    }
}

/// RFC 4180 CSV of the given rows (`NULL` as an empty field).
pub fn to_csv(headers: &[String], rows: &[Row]) -> String {
    cells_to_csv(headers, rows.iter().map(|r| r.cells.as_slice()))
}

/// RFC 4180 CSV of rows given as cell slices (`NULL` as an empty field).
pub fn cells_to_csv<'a>(
    headers: &[String],
    rows: impl IntoIterator<Item = &'a [Option<String>]>,
) -> String {
    fn field(out: &mut String, v: &str) {
        if v.contains([',', '"', '\n', '\r']) {
            out.push('"');
            out.push_str(&v.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(v);
        }
    }
    let mut out = String::new();
    for (i, h) in headers.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        field(&mut out, h);
    }
    out.push_str("\r\n");
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if let Some(v) = c {
                field(&mut out, v);
            }
        }
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(key: Key) -> TableMeta {
        TableMeta {
            table: TableInfo {
                oid: 1,
                schema: "public".into(),
                name: "Sipariş".into(),
                est_rows: 0,
                total_bytes: 0,
            },
            columns: vec![
                ColumnInfo {
                    name: "id".into(),
                    type_name: "integer".into(),
                    is_bytea: false,
                },
                ColumnInfo {
                    name: "photo".into(),
                    type_name: "bytea".into(),
                    is_bytea: true,
                },
            ],
            key,
        }
    }

    #[test]
    fn first_page_by_primary_key() {
        let m = meta(Key::Primary(vec![("id".into(), "integer".into())]));
        assert_eq!(
            page_sql(&m, None, false, 201),
            "SELECT t.\"id\"::text, t.\"id\"::text, octet_length(t.\"photo\")::text FROM \"public\".\"Sipariş\" AS t ORDER BY t.\"id\" LIMIT 201"
        );
    }

    #[test]
    fn keyset_and_filter_parameters() {
        let m = meta(Key::Primary(vec![
            ("a".into(), "integer".into()),
            ("b".into(), "character varying(10)".into()),
        ]));
        let f = Filter {
            column: 0,
            text: "4".into(),
        };
        let sql = page_sql(&m, Some(&f), true, 201);
        assert!(sql.contains("WHERE t.\"id\"::text ILIKE $1 AND (t.\"a\", t.\"b\") > ($2::text::integer, $3::text::character varying(10))"), "{sql}");
        assert!(sql.ends_with("ORDER BY t.\"a\", t.\"b\" LIMIT 201"));
    }

    #[test]
    fn ctid_fallback() {
        let sql = page_sql(&meta(Key::Ctid), None, true, 201);
        assert!(sql.starts_with("SELECT t.tableoid::oid::text, t.ctid::text, "));
        assert!(sql.contains("(t.tableoid, t.ctid) > ($1::text::oid, $2::text::tid)"));
        assert!(sql.ends_with("ORDER BY t.tableoid, t.ctid LIMIT 201"));
    }

    #[test]
    fn filter_pattern() {
        let f = |t: &str| Filter {
            column: 0,
            text: t.into(),
        };
        assert_eq!(f("çay").pattern(), "%çay%");
        assert_eq!(f("a%").pattern(), "a%");
    }

    #[test]
    fn cell_display() {
        assert_eq!(display_cell("a\nb"), "a b");
        let long = "ş".repeat(250);
        let d = display_cell(&long);
        assert_eq!(d.chars().count(), CELL_DISPLAY_CHARS + 1);
        assert!(d.ends_with('…'));
        assert_eq!(display_cell(&"x".repeat(200)).chars().count(), 200);
    }

    #[test]
    fn csv_quoting() {
        let rows = vec![
            Row {
                key: vec![],
                cells: vec![Some("1".into()), Some("a,\"b\"".into()), None],
            },
            Row {
                key: vec![],
                cells: vec![
                    Some("2".into()),
                    Some("line\nbreak".into()),
                    Some("ç".into()),
                ],
            },
        ];
        let csv = to_csv(&["id".into(), "text".into(), "x".into()], &rows);
        assert_eq!(
            csv,
            "id,text,x\r\n1,\"a,\"\"b\"\"\",\r\n2,\"line\nbreak\",ç\r\n"
        );
    }
}
