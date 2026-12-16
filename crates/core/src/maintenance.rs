//! VACUUM (ANALYZE), ANALYZE and REINDEX on a database or one table, with
//! progress from the `pg_stat_progress_*` views and cancellation.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::cancel::Cancel;
use crate::conn::ConnParams;
use crate::error::{Error, Result};
use crate::ident::quote_ident;
use crate::log;
use crate::progress::{Phase, Progress, Reporter};

const SOURCE: &str = "maintenance";
const POLL: Duration = Duration::from_millis(300);
/// Progress views count blocks; the UI shows bytes.
const BLOCK_BYTES: u64 = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    VacuumAnalyze,
    Analyze,
    Reindex,
}

impl Task {
    pub fn label(self) -> &'static str {
        match self {
            Task::VacuumAnalyze => "VACUUM (ANALYZE)",
            Task::Analyze => "ANALYZE",
            Task::Reindex => "REINDEX",
        }
    }

    fn phase(self) -> Phase {
        match self {
            Task::VacuumAnalyze => Phase::Vacuuming,
            Task::Analyze => Phase::Analyzing,
            Task::Reindex => Phase::Reindexing,
        }
    }
}

/// What a task runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Every table of the database.
    Database,
    Table {
        schema: String,
        name: String,
    },
    /// One index; only REINDEX applies.
    Index {
        schema: String,
        name: String,
    },
}

/// The statement for `task` on `target` in `database`; names are quoted.
pub fn command_sql(task: Task, target: &Target, database: &str) -> String {
    let (table, what) = match target {
        Target::Database => (None, "DATABASE"),
        Target::Table { schema, name } => (
            Some(format!("{}.{}", quote_ident(schema), quote_ident(name))),
            "TABLE",
        ),
        // VACUUM and ANALYZE reject an index; the server says so.
        Target::Index { schema, name } => (
            Some(format!("{}.{}", quote_ident(schema), quote_ident(name))),
            "INDEX",
        ),
    };
    match (task, table) {
        (Task::VacuumAnalyze, None) => "VACUUM (ANALYZE)".into(),
        (Task::VacuumAnalyze, Some(t)) => format!("VACUUM (ANALYZE) {t}"),
        (Task::Analyze, None) => "ANALYZE".into(),
        (Task::Analyze, Some(t)) => format!("ANALYZE {t}"),
        (Task::Reindex, None) => format!("REINDEX DATABASE {}", quote_ident(database)),
        (Task::Reindex, Some(t)) => format!("REINDEX {what} {t}"),
    }
}

impl Target {
    /// `schema.name` of a table or index; `None` for the whole database.
    pub fn label(&self) -> Option<String> {
        match self {
            Target::Database => None,
            Target::Table { schema, name } | Target::Index { schema, name } => {
                Some(format!("{schema}.{name}"))
            }
        }
    }
}

/// Blocks done and total of the relation the backend is working on.
const PROGRESS_SQL: &str = "
    SELECT heap_blks_scanned, heap_blks_total FROM pg_stat_progress_vacuum WHERE pid = $1
    UNION ALL
    SELECT sample_blks_scanned, sample_blks_total FROM pg_stat_progress_analyze WHERE pid = $1
    UNION ALL
    SELECT blocks_done, blocks_total FROM pg_stat_progress_create_index WHERE pid = $1";

/// Runs `task` and reports progress until it finishes or is cancelled.
pub fn run(
    params: &ConnParams,
    database: &str,
    task: Task,
    target: &Target,
    cancel: &Cancel,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<()> {
    let rep = Reporter::new(progress);
    let table = target.label();
    log::info(SOURCE, "MAINTENANCE_START")
        .ctx("database", database.to_string())
        .ctx("task", task.label())
        .ctx("table", table.clone())
        .write();
    let result = execute(params, database, task, target, cancel, &rep);
    let ev = match &result {
        Ok(()) => log::info(SOURCE, "MAINTENANCE_OK"),
        Err(Error::Cancelled) => log::warn(SOURCE, "MAINTENANCE_CANCELLED"),
        Err(e) => log::warn(SOURCE, "MAINTENANCE_FAILED").err(e),
    };
    ev.ctx("database", database.to_string())
        .ctx("task", task.label())
        .ctx("table", table)
        .ctx("ms", rep.elapsed().as_millis() as u64)
        .write();
    result
}

fn execute(
    params: &ConnParams,
    database: &str,
    task: Task,
    target: &Target,
    cancel: &Cancel,
    rep: &Reporter<'_>,
) -> Result<()> {
    rep.report(Phase::Preparing, 0, 0);
    let mut client = params.connect_to(database)?;
    let pid: i32 = client.query_one("SELECT pg_backend_pid()", &[])?.get(0);
    let mut monitor = params.connect_to(database)?;
    let token = client.cancel_token();
    let tls = params.ssl.connector()?;
    cancel.set_canceller(Some(Arc::new(move || {
        let _ = token.cancel_query(tls.clone());
    })));
    cancel.check()?;
    let sql = command_sql(task, target, database);
    let worker = thread::spawn(move || client.batch_execute(&sql).map_err(Error::from));
    while !worker.is_finished() {
        let blocks = monitor.query(PROGRESS_SQL, &[&pid]).ok().and_then(|rows| {
            rows.first()
                .map(|r| (r.get::<_, i64>(0), r.get::<_, i64>(1)))
        });
        let (done, total) = blocks.unwrap_or((0, 0));
        rep.report(
            task.phase(),
            done.max(0) as u64 * BLOCK_BYTES,
            total.max(0) as u64 * BLOCK_BYTES,
        );
        thread::sleep(POLL);
    }
    cancel.set_canceller(None);
    let result = worker
        .join()
        .unwrap_or_else(|_| Err(Error::Connection("maintenance thread panicked".into())));
    match result {
        Err(Error::Postgres { code, .. }) if code == "57014" && cancel.is_cancelled() => {
            Err(Error::Cancelled)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_quote_names() {
        let t = Target::Table {
            schema: "Satış".into(),
            name: "fiş\"x".into(),
        };
        assert_eq!(
            command_sql(Task::VacuumAnalyze, &t, "db"),
            "VACUUM (ANALYZE) \"Satış\".\"fiş\"\"x\""
        );
        assert_eq!(
            command_sql(Task::Analyze, &t, "db"),
            "ANALYZE \"Satış\".\"fiş\"\"x\""
        );
        assert_eq!(
            command_sql(Task::Reindex, &t, "db"),
            "REINDEX TABLE \"Satış\".\"fiş\"\"x\""
        );
        assert_eq!(
            command_sql(Task::VacuumAnalyze, &Target::Database, "db"),
            "VACUUM (ANALYZE)"
        );
        assert_eq!(
            command_sql(Task::Analyze, &Target::Database, "db"),
            "ANALYZE"
        );
        assert_eq!(
            command_sql(Task::Reindex, &Target::Database, "My DB"),
            "REINDEX DATABASE \"My DB\""
        );
        let i = Target::Index {
            schema: "s".into(),
            name: "İx".into(),
        };
        assert_eq!(
            command_sql(Task::Reindex, &i, "db"),
            "REINDEX INDEX \"s\".\"İx\""
        );
    }
}
