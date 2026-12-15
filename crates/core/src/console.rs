//! SQL console, like pgAdmin's query tool: statements run in autocommit on a
//! session that stays open between runs, so an explicit `BEGIN` ... `COMMIT`
//! may span several runs.
//!
//! The text is checked before it reaches the server, after removing string
//! literals, quoted identifiers, dollar-quoted bodies and comments.

use std::collections::VecDeque;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use futures_util::{StreamExt, pin_mut};
use sha2::{Digest, Sha256};
use tokio_postgres::SimpleQueryMessage;

use crate::cancel::Cancel;
use crate::conn::ConnParams;
use crate::error::{Error, Result};
use crate::log;
use crate::text::Text;

const SOURCE: &str = "console";
/// Rows kept per result set; the rest are only counted.
pub const MAX_ROWS: usize = 1000;
/// Characters per cell in the text table.
pub const MAX_CELL_CHARS: usize = 60;

// ---- validation ----------------------------------------------------------

/// One statement of the submitted text, as seen by the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// The statement with literals, quoted identifiers, dollar bodies and
    /// comments replaced by placeholders (`''`, `"x"`, `$$`).
    pub stripped: String,
    /// Upper-cased words of `stripped`, in order.
    pub words: Vec<String>,
}

impl Statement {
    fn new(stripped: &str) -> Self {
        let words = stripped
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .filter(|w| !w.is_empty())
            .map(str::to_uppercase)
            .collect();
        Self {
            stripped: stripped.trim().to_string(),
            words,
        }
    }

    /// True when the statement begins with these words (upper case).
    pub fn starts_with(&self, words: &[&str]) -> bool {
        words.len() <= self.words.len() && words.iter().zip(&self.words).all(|(a, b)| a == b)
    }

    /// Short statement kind such as `UPDATE` or `CREATE TABLE`.
    pub fn kind(&self) -> String {
        let Some(first) = self.words.first() else {
            return String::new();
        };
        match first.as_str() {
            "CREATE" | "DROP" | "ALTER" => {
                const SKIP: [&str; 9] = [
                    "OR",
                    "REPLACE",
                    "UNIQUE",
                    "TEMP",
                    "TEMPORARY",
                    "UNLOGGED",
                    "GLOBAL",
                    "LOCAL",
                    "MATERIALIZED",
                ];
                match self.words[1..].iter().find(|w| !SKIP.contains(&w.as_str())) {
                    Some(obj) => format!("{first} {obj}"),
                    None => first.clone(),
                }
            }
            "WITH" => self
                .words
                .iter()
                .rev()
                .find(|w| matches!(w.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE"))
                .cloned()
                .unwrap_or_else(|| "SELECT".into()),
            _ => first.clone(),
        }
    }
}

/// A profile-supplied check run on each statement. Returning a message
/// rejects the whole text before execution.
type RuleFn = dyn Fn(&Statement) -> Option<Text> + Send + Sync;

#[derive(Clone)]
pub struct SqlRule {
    check: Arc<RuleFn>,
}

impl SqlRule {
    pub fn new(check: impl Fn(&Statement) -> Option<Text> + Send + Sync + 'static) -> Self {
        Self {
            check: Arc::new(check),
        }
    }

    /// Rejects statements that begin with `words` (case-insensitive), e.g.
    /// `&["TRUNCATE"]` or `&["DELETE", "FROM", "AUDIT_LOG"]`.
    pub fn forbid_prefix(words: &[&str], message: Text) -> Self {
        let words: Vec<String> = words.iter().map(|w| w.to_uppercase()).collect();
        Self::new(move |st| {
            let refs: Vec<&str> = words.iter().map(String::as_str).collect();
            st.starts_with(&refs).then(|| message.clone())
        })
    }

    pub fn check(&self, statement: &Statement) -> Option<Text> {
        (self.check)(statement)
    }
}

impl fmt::Debug for SqlRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SqlRule")
    }
}

/// Why a text was not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    Empty,
    /// A psql meta command such as `\dt`, with an equivalent catalog query
    /// when there is one.
    MetaCommand {
        command: String,
        suggestion: Option<&'static str>,
    },
    /// A profile rule.
    Rule(Text),
    /// EXPLAIN takes exactly one statement; the text has this many.
    NotSingleStatement(usize),
}

impl Rejection {
    fn kind(&self) -> &'static str {
        match self {
            Rejection::Empty => "empty",
            Rejection::MetaCommand { .. } => "meta_command",
            Rejection::Rule(_) => "profile_rule",
            Rejection::NotSingleStatement(_) => "not_single_statement",
        }
    }
}

/// The text a run executes: the selection when it holds more than
/// whitespace, else the whole text. `selection` is a byte range; one outside
/// the text or off character boundaries counts as no selection.
pub fn run_text(all: &str, selection: Range<usize>) -> &str {
    match all.get(selection) {
        Some(sel) if !sel.trim().is_empty() => sel,
        _ => all,
    }
}

/// Entries kept by [`History`].
pub const HISTORY_LEN: usize = 50;

/// Texts run in this session, newest first. Lives in memory only: SQL text is
/// never written to disk.
#[derive(Debug, Clone, Default)]
pub struct History {
    entries: VecDeque<String>,
}

impl History {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a run. Blank texts are skipped; running an entry again moves
    /// it to the front instead of adding a duplicate.
    pub fn push(&mut self, sql: &str) {
        let sql = sql.trim();
        if sql.is_empty() {
            return;
        }
        if let Some(i) = self.entries.iter().position(|e| e == sql) {
            self.entries.remove(i);
        }
        self.entries.push_front(sql.to_string());
        self.entries.truncate(HISTORY_LEN);
    }

    pub fn get(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(String::as_str)
    }

    /// Newest first.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A one-line preview of a text: whitespace collapsed, cut at `max_chars`.
pub fn one_line(sql: &str, max_chars: usize) -> String {
    let joined = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() > max_chars {
        let mut s: String = joined.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        joined
    }
}

/// The EXPLAIN statement for one statement; the plan comes back as text.
/// `analyze` runs the statement (the session rolls its effects back).
pub fn explain_sql(statement: &str, analyze: bool) -> String {
    let body = statement.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let body = body.trim_start();
    if analyze {
        format!("EXPLAIN (ANALYZE, BUFFERS) {body}")
    } else {
        format!("EXPLAIN {body}")
    }
}

/// Whether the session is inside an explicit transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TxStatus {
    /// Autocommit: nothing is pending.
    #[default]
    Idle,
    /// After `BEGIN`: changes wait for `COMMIT` or `ROLLBACK`.
    Open,
    /// A statement failed inside the transaction; only `ROLLBACK` helps.
    Failed,
}

/// Inside a transaction block `now()` is the time of `BEGIN`, while
/// `statement_timestamp()` is the time of this query.
const TX_PROBE: &str = "SELECT now() <> statement_timestamp()";
const EXPLAIN_SAVEPOINT: &str = "pgessentials_explain";

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Replaces string literals with `''`, quoted identifiers with `"x"`,
/// dollar-quoted bodies with `$$` and comments with a space.
pub fn strip(sql: &str) -> String {
    let s: Vec<char> = sql.chars().collect();
    let n = s.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    while i < n {
        let c = s[i];
        let next = s.get(i + 1).copied();
        let prev = if i > 0 { Some(s[i - 1]) } else { None };
        if c == '-' && next == Some('-') {
            while i < n && s[i] != '\n' {
                i += 1;
            }
            out.push(' ');
        } else if c == '/' && next == Some('*') {
            let mut depth = 1;
            i += 2;
            while i < n && depth > 0 {
                if s[i] == '/' && s.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if s[i] == '*' && s.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.push(' ');
        } else if c == '\'' {
            // E'...' strings take backslash escapes.
            let escapes = matches!(prev, Some('e' | 'E')) && (i < 2 || !is_ident_char(s[i - 2]));
            i += 1;
            while i < n {
                if escapes && s[i] == '\\' {
                    i += 2;
                } else if s[i] == '\'' {
                    if s.get(i + 1) == Some(&'\'') {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            out.push_str("''");
        } else if c == '"' {
            i += 1;
            while i < n {
                if s[i] == '"' {
                    if s.get(i + 1) == Some(&'"') {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            out.push_str("\"x\"");
        } else if c == '$' && !prev.is_some_and(is_ident_char) {
            // $tag$ ... $tag$; `$1` is a parameter, not a quote.
            let mut j = i + 1;
            while j < n
                && (s[j].is_alphanumeric() || s[j] == '_')
                && !(j == i + 1 && s[j].is_ascii_digit())
            {
                j += 1;
            }
            if j < n && s[j] == '$' {
                let tag: Vec<char> = s[i..=j].to_vec();
                let mut k = j + 1;
                let mut end = n;
                while k + tag.len() <= n {
                    if s[k..k + tag.len()] == tag[..] {
                        end = k + tag.len();
                        break;
                    }
                    k += 1;
                }
                i = end;
                out.push_str("$$");
            } else {
                out.push(c);
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// Splits stripped text into statements on top-level `;`, keeping
/// `BEGIN ATOMIC ... END` function bodies whole.
pub fn split_statements(stripped: &str) -> Vec<Statement> {
    let mut out: Vec<Statement> = Vec::new();
    let mut pending: Option<String> = None;
    for seg in stripped.split(';') {
        if let Some(mut body) = pending.take() {
            body.push(';');
            body.push_str(seg);
            if Statement::new(seg).starts_with(&["END"]) {
                out.push(Statement::new(&body));
            } else {
                pending = Some(body);
            }
            continue;
        }
        let st = Statement::new(seg);
        if st.words.is_empty() {
            continue;
        }
        let atomic = st
            .words
            .windows(2)
            .any(|w| w[0] == "BEGIN" && w[1] == "ATOMIC");
        if atomic {
            pending = Some(seg.to_string());
        } else {
            out.push(st);
        }
    }
    if let Some(body) = pending {
        out.push(Statement::new(&body));
    }
    out
}

fn meta_suggestion(command: &str) -> Option<&'static str> {
    Some(match command {
        "\\dt" | "\\dt+" => {
            "SELECT schemaname, tablename FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema') ORDER BY 1, 2;"
        }
        "\\d" | "\\d+" => {
            "SELECT column_name, data_type, is_nullable FROM information_schema.columns WHERE table_name = 'table_name' ORDER BY ordinal_position;"
        }
        "\\l" | "\\l+" | "\\list" => "SELECT datname FROM pg_database ORDER BY 1;",
        "\\dn" | "\\dn+" => "SELECT nspname FROM pg_namespace ORDER BY 1;",
        "\\du" | "\\du+" | "\\dg" => {
            "SELECT rolname, rolsuper, rolcreatedb FROM pg_roles ORDER BY 1;"
        }
        "\\dv" | "\\dv+" => {
            "SELECT schemaname, viewname FROM pg_views WHERE schemaname NOT IN ('pg_catalog', 'information_schema') ORDER BY 1, 2;"
        }
        "\\di" | "\\di+" => {
            "SELECT schemaname, tablename, indexname FROM pg_indexes ORDER BY 1, 2, 3;"
        }
        "\\df" | "\\df+" => {
            "SELECT n.nspname, p.proname FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') ORDER BY 1, 2;"
        }
        _ => return None,
    })
}

/// Checks the text and returns its statements, or why it must not run.
pub fn validate(sql: &str, rules: &[SqlRule]) -> std::result::Result<Vec<Statement>, Rejection> {
    let stripped = strip(sql);
    for line in stripped.lines() {
        let t = line.trim_start();
        if t.starts_with('\\') {
            let command = t.split_whitespace().next().unwrap_or("\\").to_string();
            let suggestion = meta_suggestion(&command);
            return Err(Rejection::MetaCommand {
                command,
                suggestion,
            });
        }
    }
    let statements = split_statements(&stripped);
    if statements.is_empty() {
        return Err(Rejection::Empty);
    }
    for st in &statements {
        for rule in rules {
            if let Some(msg) = rule.check(st) {
                return Err(Rejection::Rule(msg));
            }
        }
    }
    Ok(statements)
}

// ---- running -------------------------------------------------------------
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultSet {
    pub columns: Vec<String>,
    /// At most [`MAX_ROWS`] rows.
    pub rows: Vec<Vec<Option<String>>>,
    /// All rows the statement returned.
    pub total_rows: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementOutcome {
    pub kind: String,
    /// Rows affected or returned.
    pub count: u64,
    pub result: Option<ResultSet>,
}

impl StatementOutcome {
    /// `UPDATE 12`, `SELECT 3`, `CREATE TABLE`.
    pub fn tag(&self) -> String {
        let counted = self.result.is_some()
            || matches!(
                self.kind.as_str(),
                "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "SELECT" | "COPY" | "FETCH" | "MOVE"
            );
        if counted {
            format!("{} {}", self.kind, self.count)
        } else {
            self.kind.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleOutput {
    pub statements: Vec<StatementOutcome>,
}

impl ConsoleOutput {
    /// `UPDATE 12, SELECT 3`.
    pub fn summary(&self) -> String {
        self.statements
            .iter()
            .map(StatementOutcome::tag)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// First 16 hex characters of the SHA-256 of the text; the only trace of the
/// text in the log.
pub fn text_hash(sql: &str) -> String {
    let digest = Sha256::digest(sql.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

struct Live {
    database: String,
    /// For the cancel request, which opens its own connection.
    tls: postgres_native_tls::MakeTlsConnector,
    client: tokio_postgres::Client,
    task: tokio::task::JoinHandle<std::result::Result<(), tokio_postgres::Error>>,
}

/// A query-tool session: one connection per database, kept open between
/// runs. Statements run in autocommit unless the text opens a transaction.
#[derive(Default)]
pub struct ConsoleSession {
    rt: Option<tokio::runtime::Runtime>,
    live: Option<Live>,
}

impl ConsoleSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// The database the open connection belongs to.
    pub fn database(&self) -> Option<&str> {
        self.live.as_ref().map(|l| l.database.as_str())
    }

    /// Closes the connection; an open transaction is rolled back by the server.
    pub fn close(&mut self) {
        if let (Some(rt), Some(live)) = (&self.rt, self.live.take()) {
            drop(live.client);
            let _ = rt.block_on(live.task);
        }
    }

    /// Validates and runs `sql` on `database`.
    pub fn run(
        &mut self,
        params: &ConnParams,
        database: &str,
        sql: &str,
        rules: &[SqlRule],
        cancel: &Cancel,
    ) -> Result<ConsoleOutput> {
        let hash = text_hash(sql);
        let statements = match validate(sql, rules) {
            Ok(s) => s,
            Err(r) => {
                log::warn(SOURCE, "SQL_CONSOLE_REJECTED")
                    .ctx("reason", r.kind())
                    .ctx("sha", hash)
                    .write();
                return Err(Error::SqlRejected(r));
            }
        };
        let result = self.execute(params, database, sql, &statements, cancel);
        match &result {
            Ok(out) => log::info(SOURCE, "SQL_CONSOLE_RUN")
                .ctx("database", database.to_string())
                .ctx(
                    "kinds",
                    out.statements
                        .iter()
                        .map(|s| s.kind.clone())
                        .collect::<Vec<_>>(),
                )
                .ctx(
                    "rows",
                    out.statements.iter().map(|s| s.count).collect::<Vec<_>>(),
                )
                .ctx("sha", hash)
                .write(),
            Err(e) => log_error(database, hash, e),
        }
        result
    }

    /// Whether the open connection is inside a transaction block; `Idle`
    /// when no connection is open.
    pub fn tx_status(&mut self) -> Result<TxStatus> {
        let (Some(rt), Some(live)) = (&self.rt, &self.live) else {
            return Ok(TxStatus::Idle);
        };
        match rt.block_on(live.client.simple_query(TX_PROBE)) {
            Ok(messages) => {
                let open = messages
                    .iter()
                    .any(|m| matches!(m, SimpleQueryMessage::Row(r) if r.get(0) == Some("t")));
                Ok(if open { TxStatus::Open } else { TxStatus::Idle })
            }
            Err(e) => match Error::from(e) {
                Error::Postgres { code, .. } if code == "25P02" => Ok(TxStatus::Failed),
                other => Err(other),
            },
        }
    }

    /// Validates one statement and returns its plan as text lines.
    /// `analyze` executes the statement inside a transaction (or a savepoint
    /// when one is already open) that is always rolled back.
    pub fn explain(
        &mut self,
        params: &ConnParams,
        database: &str,
        sql: &str,
        analyze: bool,
        rules: &[SqlRule],
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        let hash = text_hash(sql);
        let checked = validate(sql, rules).and_then(|st| match st.len() {
            1 => Ok(()),
            n => Err(Rejection::NotSingleStatement(n)),
        });
        if let Err(r) = checked {
            log::warn(SOURCE, "SQL_CONSOLE_REJECTED")
                .ctx("reason", r.kind())
                .ctx("sha", hash)
                .write();
            return Err(Error::SqlRejected(r));
        }
        let explain = explain_sql(sql, analyze);
        self.connect_live(params, database)?;
        let wrap = if analyze {
            match self.tx_status()? {
                TxStatus::Idle => Some(("BEGIN".to_string(), "ROLLBACK".to_string())),
                TxStatus::Open => Some((
                    format!("SAVEPOINT {EXPLAIN_SAVEPOINT}"),
                    format!(
                        "ROLLBACK TO SAVEPOINT {EXPLAIN_SAVEPOINT}; RELEASE SAVEPOINT {EXPLAIN_SAVEPOINT}"
                    ),
                )),
                // The server refuses anything but ROLLBACK; let it say so.
                TxStatus::Failed => None,
            }
        } else {
            None
        };
        let text = match &wrap {
            // Newlines end a trailing `--` comment of the statement.
            Some((open, close)) => format!("{open};\n{explain}\n;\n{close}"),
            None => explain,
        };
        let statements = split_statements(&strip(&text));
        let result = self.run_live(&text, &statements, cancel);
        if result.is_err()
            && let Some((_, close)) = &wrap
        {
            // The block is aborted (or still open after a cancel): undo it.
            let none = Cancel::new();
            let _ = self.run_live(close, &split_statements(close), &none);
        }
        match &result {
            Ok(_) => log::info(SOURCE, "SQL_CONSOLE_EXPLAIN")
                .ctx("database", database.to_string())
                .ctx("analyze", analyze)
                .ctx("sha", hash)
                .write(),
            Err(e) => log_error(database, hash, e),
        }
        let out = result?;
        Ok(out
            .statements
            .iter()
            .filter_map(|s| s.result.as_ref())
            .flat_map(|rs| rs.rows.iter())
            .map(|row| row.first().cloned().flatten().unwrap_or_default())
            .collect())
    }

    fn execute(
        &mut self,
        params: &ConnParams,
        database: &str,
        sql: &str,
        statements: &[Statement],
        cancel: &Cancel,
    ) -> Result<ConsoleOutput> {
        self.connect_live(params, database)?;
        self.run_live(sql, statements, cancel)
    }

    /// Opens (or reuses) the connection to `database`.
    fn connect_live(&mut self, params: &ConnParams, database: &str) -> Result<()> {
        let stale = self
            .live
            .as_ref()
            .is_some_and(|l| l.database != database || l.client.is_closed());
        if stale {
            self.close();
        }
        if self.rt.is_none() {
            self.rt = Some(
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| Error::io("console runtime", e))?,
            );
        }
        let rt = self.rt.as_ref().expect("runtime");
        if self.live.is_none() {
            let cfg = params.async_config(database);
            let tls = params.ssl.connector()?;
            let connector = tls.clone();
            let (client, task) = rt.block_on(async {
                let (client, connection) = cfg
                    .connect(connector)
                    .await
                    .map_err(|e| params.classify(e, database))?;
                Ok::<_, Error>((client, tokio::spawn(connection)))
            })?;
            self.live = Some(Live {
                database: database.to_string(),
                tls,
                client,
                task,
            });
        }
        Ok(())
    }

    /// Runs `sql` on the open connection.
    fn run_live(
        &mut self,
        sql: &str,
        statements: &[Statement],
        cancel: &Cancel,
    ) -> Result<ConsoleOutput> {
        let (Some(rt), Some(live)) = (&self.rt, &self.live) else {
            return Err(Error::Connection("connection closed".into()));
        };
        let token = live.client.cancel_token();
        let tls = live.tls.clone();
        cancel.set_canceller(Some(Arc::new(move || {
            // Runs on the cancelling thread, outside the session runtime.
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                let _ = rt.block_on(token.cancel_query(tls.clone()));
            }
        })));
        let result = if cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            rt.block_on(collect(&live.client, sql, statements))
                .map(|statements| ConsoleOutput { statements })
        };
        cancel.set_canceller(None);
        if live.client.is_closed() {
            self.close();
        }
        result.map_err(|e| match e {
            Error::Postgres { code, .. } if code == "57014" && cancel.is_cancelled() => {
                Error::Cancelled
            }
            other => other,
        })
    }
}

impl Drop for ConsoleSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Logs a failed run: only the SQLSTATE and position, because server
/// messages can quote values.
fn log_error(database: &str, hash: String, e: &Error) {
    match e {
        Error::Postgres { code, position, .. } => log::warn(SOURCE, "SQL_CONSOLE_POSTGRES_ERROR")
            .ctx("database", database.to_string())
            .ctx("sqlstate", code.clone())
            .ctx("position", *position)
            .ctx("sha", hash)
            .write(),
        other => log::warn(SOURCE, "SQL_CONSOLE_FAILED")
            .ctx("database", database.to_string())
            .ctx("errorKind", other.kind())
            .ctx("sha", hash)
            .write(),
    }
}

async fn collect(
    client: &tokio_postgres::Client,
    sql: &str,
    statements: &[Statement],
) -> Result<Vec<StatementOutcome>> {
    let stream = client.simple_query_raw(sql).await?;
    pin_mut!(stream);
    let mut outcomes = Vec::new();
    let mut current: Option<ResultSet> = None;
    while let Some(msg) = stream.next().await {
        match msg? {
            SimpleQueryMessage::RowDescription(cols) => {
                current = Some(ResultSet {
                    columns: cols.iter().map(|c| c.name().to_string()).collect(),
                    rows: Vec::new(),
                    total_rows: 0,
                });
            }
            SimpleQueryMessage::Row(row) => {
                if let Some(rs) = &mut current {
                    rs.total_rows += 1;
                    if rs.rows.len() < MAX_ROWS {
                        rs.rows.push(
                            (0..row.len())
                                .map(|i| row.get(i).map(str::to_string))
                                .collect(),
                        );
                    }
                }
            }
            SimpleQueryMessage::CommandComplete(n) => {
                let kind = statements
                    .get(outcomes.len())
                    .map(Statement::kind)
                    .unwrap_or_else(|| "?".into());
                let result = current.take();
                let kind = if result.is_some()
                    && !matches!(kind.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")
                {
                    "SELECT".to_string()
                } else {
                    kind
                };
                outcomes.push(StatementOutcome {
                    kind,
                    count: n,
                    result,
                });
            }
            _ => {}
        }
    }
    Ok(outcomes)
}

/// The result set as an aligned text table (cells cut at [`MAX_CELL_CHARS`]).
pub fn format_table(rs: &ResultSet, null: &str) -> String {
    fn cut(v: &str) -> String {
        let one: String = v
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if one.chars().count() > MAX_CELL_CHARS {
            let mut s: String = one.chars().take(MAX_CELL_CHARS - 1).collect();
            s.push('…');
            s
        } else {
            one
        }
    }
    let cells: Vec<Vec<String>> = rs
        .rows
        .iter()
        .map(|r| {
            r.iter()
                .map(|c| cut(c.as_deref().unwrap_or(null)))
                .collect()
        })
        .collect();
    let headers: Vec<String> = rs.columns.iter().map(|c| cut(c)).collect();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in &cells {
        for (i, c) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(c.chars().count());
            }
        }
    }
    let line = |vals: &[String]| -> String {
        vals.iter()
            .enumerate()
            .map(|(i, v)| {
                let pad = widths[i].saturating_sub(v.chars().count());
                format!("{v}{}", " ".repeat(pad))
            })
            .collect::<Vec<_>>()
            .join(" | ")
            .trim_end()
            .to_string()
    };
    let mut out = line(&headers);
    out.push('\n');
    out.push_str(
        &widths
            .iter()
            .map(|w| "-".repeat(*w))
            .collect::<Vec<_>>()
            .join("-+-"),
    );
    for row in &cells {
        out.push('\n');
        out.push_str(&line(row));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected(sql: &str) -> Rejection {
        validate(sql, &[]).unwrap_err()
    }

    #[test]
    fn empty_and_comment_only() {
        assert_eq!(rejected(""), Rejection::Empty);
        assert_eq!(rejected("  ;; -- nothing\n/* still */"), Rejection::Empty);
    }

    #[test]
    fn meta_commands() {
        match rejected("\\dt") {
            Rejection::MetaCommand {
                command,
                suggestion,
            } => {
                assert_eq!(command, "\\dt");
                assert!(suggestion.unwrap().contains("pg_tables"));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            rejected("SELECT 1;\n  \\q"),
            Rejection::MetaCommand {
                suggestion: None,
                ..
            }
        ));
        // A backslash inside a string is not a meta command.
        assert!(validate("SELECT '\n\\dt'", &[]).is_ok());
    }

    #[test]
    fn transaction_and_database_statements_pass_through() {
        // Like a query tool: the server decides, nothing is rewritten.
        for sql in [
            "BEGIN",
            "update t set a = 1; commit;",
            "ROLLBACK",
            "savepoint s1",
            "start transaction",
            "create database x",
            "DROP DATABASE x",
        ] {
            assert!(validate(sql, &[]).is_ok(), "{sql}");
        }
    }

    #[test]
    fn keywords_inside_strings_comments_and_bodies() {
        let ok = [
            "SELECT 'commit; begin'",
            "SELECT E'it\\'s; commit'",
            "SELECT \"commit\" FROM t",
            "SELECT 1 -- ; commit\n",
            "SELECT /* ; rollback /* nested */ ; */ 1",
            "DO $$ BEGIN PERFORM 1; END $$",
            "CREATE FUNCTION f() RETURNS int LANGUAGE plpgsql AS $fn$ BEGIN RETURN 1; END $fn$",
            "CREATE FUNCTION g() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; SELECT 2; END",
            "SELECT $1",
            "SELECT 'create database x'",
        ];
        // Rules see the text without literals, comments and bodies.
        let rules = [
            SqlRule::forbid_prefix(&["COMMIT"], Text::new("x", "x")),
            SqlRule::forbid_prefix(&["ROLLBACK"], Text::new("x", "x")),
            SqlRule::forbid_prefix(&["CREATE", "DATABASE"], Text::new("x", "x")),
            SqlRule::forbid_prefix(&["END"], Text::new("x", "x")),
        ];
        for sql in ok {
            assert!(validate(sql, &rules).is_ok(), "{sql}");
        }
        assert!(validate("SELECT 1; commit", &rules).is_err());
        let st = validate(
            "CREATE FUNCTION g() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; END; SELECT 2",
            &[],
        )
        .unwrap();
        assert_eq!(st.len(), 2);
        assert_eq!(st[0].kind(), "CREATE FUNCTION");
    }

    #[test]
    fn custom_rules() {
        let rule = SqlRule::forbid_prefix(&["truncate"], Text::new("no truncate", "truncate yok"));
        let rules = vec![rule];
        assert_eq!(
            validate("select 1; TRUNCATE sales", &rules).unwrap_err(),
            Rejection::Rule(Text::new("no truncate", "truncate yok"))
        );
        assert!(validate("SELECT 'truncate'", &rules).is_ok());
        let only_where = SqlRule::new(|st| {
            (st.starts_with(&["DELETE"]) && !st.words.iter().any(|w| w == "WHERE"))
                .then(|| Text::new("DELETE needs WHERE", "DELETE için WHERE gerekli"))
        });
        assert!(validate("DELETE FROM t", std::slice::from_ref(&only_where)).is_err());
        assert!(validate("DELETE FROM t WHERE id = 1", &[only_where]).is_ok());
    }

    #[test]
    fn statement_kinds_and_tags() {
        let kinds: Vec<String> = validate(
            "insert into t values (1); create or replace view v as select 1; with x as (select 1) update t set a = 1; select 1",
            &[],
        )
        .unwrap()
        .iter()
        .map(Statement::kind)
        .collect();
        assert_eq!(kinds, ["INSERT", "CREATE VIEW", "UPDATE", "SELECT"]);
        let out = ConsoleOutput {
            statements: vec![
                StatementOutcome {
                    kind: "UPDATE".into(),
                    count: 12,
                    result: None,
                },
                StatementOutcome {
                    kind: "CREATE TABLE".into(),
                    count: 0,
                    result: None,
                },
                StatementOutcome {
                    kind: "SELECT".into(),
                    count: 3,
                    result: Some(ResultSet {
                        columns: vec![],
                        rows: vec![],
                        total_rows: 3,
                    }),
                },
            ],
        };
        assert_eq!(out.summary(), "UPDATE 12, CREATE TABLE, SELECT 3");
    }

    #[test]
    fn run_text_prefers_a_non_blank_selection() {
        let all = "SELECT 1;\nSELECT 'ç';";
        assert_eq!(run_text(all, 0..0), all);
        assert_eq!(run_text(all, 0..8), "SELECT 1");
        assert_eq!(run_text(all, 9..10), all, "only a newline");
        let start = all.find("SELECT 'ç'").unwrap();
        assert_eq!(run_text(all, start..all.len()), "SELECT 'ç';");
        // Out of range or inside the two-byte 'ç': whole text.
        assert_eq!(run_text(all, 3..99), all);
        let c = all.find('ç').unwrap();
        assert_eq!(run_text(all, start..c + 1), all);
    }

    #[test]
    fn history_is_newest_first_without_duplicates() {
        let mut h = History::new();
        h.push("  ");
        assert!(h.is_empty());
        h.push("select 1");
        h.push("select 2\n");
        h.push("  select 1 ");
        assert_eq!(h.iter().collect::<Vec<_>>(), ["select 1", "select 2"]);
        for i in 0..HISTORY_LEN + 5 {
            h.push(&format!("select {i}"));
        }
        assert_eq!(h.len(), HISTORY_LEN);
        assert_eq!(
            h.get(0),
            Some(format!("select {}", HISTORY_LEN + 4).as_str())
        );
    }

    #[test]
    fn one_line_preview() {
        assert_eq!(
            one_line("select *\n  from t\twhere a = 1", 80),
            "select * from t where a = 1"
        );
        assert_eq!(one_line("abcdef", 4), "abc…");
        assert_eq!(one_line("abcd", 4), "abcd");
    }

    #[test]
    fn explain_wraps_one_statement() {
        assert_eq!(explain_sql("  select 1 ;\n ", false), "EXPLAIN select 1");
        assert_eq!(
            explain_sql("update t set a = 1;", true),
            "EXPLAIN (ANALYZE, BUFFERS) update t set a = 1"
        );
    }

    #[test]
    fn hash_is_stable_prefix() {
        let h = text_hash("select 1");
        assert_eq!(h.len(), 16);
        assert_eq!(h, text_hash("select 1"));
        assert_ne!(h, text_hash("select 2"));
    }

    #[test]
    fn text_table() {
        let rs = ResultSet {
            columns: vec!["id".into(), "ad".into()],
            rows: vec![
                vec![Some("1".into()), Some("çay".into())],
                vec![Some("22".into()), None],
                vec![Some("3".into()), Some("x".repeat(80))],
            ],
            total_rows: 3,
        };
        let t = format_table(&rs, "NULL");
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines[0], format!("id | ad{}", " ".repeat(58)).trim_end());
        assert_eq!(lines[1], format!("---+-{}", "-".repeat(60)));
        assert_eq!(lines[2], "1  | çay");
        assert_eq!(lines[3], "22 | NULL");
        assert!(lines[4].ends_with('…'));
        assert_eq!(lines[4].chars().count(), 5 + 60);
    }
}
