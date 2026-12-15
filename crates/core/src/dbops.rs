//! Database-level statements. Names are always quoted with
//! [`ident::quote_ident`]; none of these run inside a transaction.

use std::thread;
use std::time::Duration;

use postgres::Client;
use postgres::error::SqlState;

use crate::backup::{self, BackupOutcome, BackupRequest};
use crate::cancel::Cancel;
use crate::conn::ConnParams;
use crate::dblist;
use crate::discovery::ClientTools;
use crate::error::{Error, Result};
use crate::ident::{self, quote_ident};
use crate::log;
use crate::progress::{Phase, Progress, Reporter};

const SOURCE: &str = "dbops";

/// A connection for managing `avoid`: the configured database unless that is
/// `avoid` itself (a database cannot be renamed or dropped from inside).
pub fn admin_client(params: &ConnParams, avoid: &str) -> Result<Client> {
    if params.dbname != avoid {
        params.connect()
    } else {
        params.connect_to(ConnParams::maintenance_db(avoid))
    }
}

/// `CREATE DATABASE "<name>" WITH ENCODING 'UTF8' TEMPLATE template0`.
pub fn create_database(client: &mut Client, name: &str) -> Result<()> {
    let sql = format!(
        "CREATE DATABASE {} WITH ENCODING 'UTF8' TEMPLATE template0",
        quote_ident(name)
    );
    client.batch_execute(&sql).map_err(|e| {
        if e.code() == Some(&SqlState::DUPLICATE_DATABASE) {
            Error::DatabaseExists(name.to_string())
        } else {
            e.into()
        }
    })
}

/// `DROP DATABASE IF EXISTS "<name>" WITH (FORCE)`.
pub fn drop_database_force(client: &mut Client, name: &str) -> Result<()> {
    client.batch_execute(&format!(
        "DROP DATABASE IF EXISTS {} WITH (FORCE)",
        quote_ident(name)
    ))?;
    Ok(())
}

/// Terminates every other session connected to `name`; returns how many.
pub fn terminate_sessions(client: &mut Client, name: &str) -> Result<i64> {
    let row = client.query_one(
        "SELECT count(pg_terminate_backend(pid))
           FROM pg_stat_activity
          WHERE datname = $1 AND pid <> pg_backend_pid()",
        &[&name],
    )?;
    Ok(row.get(0))
}

/// Renames a database after terminating its sessions. Retries a few times
/// when a client reconnects in between (`55006 object_in_use`).
pub fn rename_database(client: &mut Client, from: &str, to: &str) -> Result<()> {
    let sql = format!(
        "ALTER DATABASE {} RENAME TO {}",
        quote_ident(from),
        quote_ident(to)
    );
    let mut attempt = 0;
    loop {
        terminate_sessions(client, from)?;
        match client.batch_execute(&sql) {
            Ok(()) => return Ok(()),
            Err(e) if e.code() == Some(&SqlState::OBJECT_IN_USE) && attempt < 4 => {
                attempt += 1;
                thread::sleep(Duration::from_millis(300));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Number of user tables (ordinary and partitioned) in the connected database.
pub fn user_table_count(client: &mut Client) -> Result<i64> {
    let row = client.query_one(
        "SELECT count(*)
           FROM pg_class c
           JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE c.relkind IN ('r', 'p')
            AND n.nspname NOT IN ('pg_catalog', 'information_schema')
            AND n.nspname NOT LIKE 'pg_toast%'
            AND n.nspname NOT LIKE 'pg_temp%'",
        &[],
    )?;
    Ok(row.get(0))
}

/// Creates a database with a validated name (`DB_CREATE_*` events).
pub fn create(params: &ConnParams, name: &str, op: &str) -> Result<()> {
    let result = (|| {
        ident::validate_new_name(name)?;
        let mut client = params.connect()?;
        if dblist::database_exists(&mut client, name)? {
            return Err(Error::DatabaseExists(name.to_string()));
        }
        create_database(&mut client, name)
    })();
    match &result {
        Ok(()) => log::info(SOURCE, "DB_CREATE_OK")
            .op(op)
            .ctx("database", name.to_string())
            .write(),
        Err(e) => log::warn(SOURCE, "DB_CREATE_FAILED")
            .op(op)
            .ctx("database", name.to_string())
            .err(e)
            .write(),
    }
    result
}

/// A session connected to a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub pid: i32,
    pub user: Option<String>,
    pub application: String,
    /// `None` for Unix-socket connections.
    pub client_addr: Option<String>,
    pub state: Option<String>,
}

/// Other sessions connected to `name` (LAN clients included).
pub fn sessions(client: &mut Client, name: &str) -> Result<Vec<Session>> {
    let rows = client.query(
        "SELECT pid, usename::text, application_name, host(client_addr), state
           FROM pg_stat_activity
          WHERE datname = $1 AND pid <> pg_backend_pid()
          ORDER BY backend_start",
        &[&name],
    )?;
    Ok(rows
        .into_iter()
        .map(|r| Session {
            pid: r.get(0),
            user: r.get(1),
            application: r.get::<_, Option<String>>(2).unwrap_or_default(),
            client_addr: r.get(3),
            state: r.get(4),
        })
        .collect())
}

/// True when a running process named `process` is one of `guarded`
/// (case-insensitive, `.exe` optional on either side).
pub fn is_guarded(process: &str, guarded: &[String]) -> bool {
    fn stem(s: &str) -> String {
        let lower = s.trim().to_ascii_lowercase();
        lower
            .strip_suffix(".exe")
            .map(str::to_string)
            .unwrap_or(lower)
    }
    let p = stem(process);
    !p.is_empty() && guarded.iter().any(|g| stem(g) == p)
}

/// Names of locally running guarded processes, deduplicated.
pub fn running_guarded(guarded: &[String]) -> Vec<String> {
    if guarded.is_empty() {
        return Vec::new();
    }
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let mut found: Vec<String> = sys
        .processes()
        .values()
        .map(|p| p.name().to_string_lossy().into_owned())
        .filter(|n| is_guarded(n, guarded))
        .collect();
    found.sort();
    found.dedup();
    found
}

#[derive(Debug, Clone)]
pub struct DropRequest {
    pub name: String,
    /// Must equal `name`.
    pub typed: String,
    /// Back up first (on by default in the UI). A failed backup aborts the drop.
    pub backup: Option<BackupRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropOutcome {
    pub backup: Option<BackupOutcome>,
}

/// Drops a database: typed name check, optional backup first, then
/// `DROP DATABASE ... WITH (FORCE)` from another database.
pub fn drop_database(
    params: &ConnParams,
    tools: Option<&ClientTools>,
    req: &DropRequest,
    cancel: &Cancel,
    op: &str,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<DropOutcome> {
    log::info(SOURCE, "DB_DROP_START")
        .op(op)
        .ctx("database", req.name.clone())
        .ctx("backupFirst", req.backup.is_some())
        .write();
    let result = (|| {
        if req.typed != req.name {
            return Err(Error::NameMismatch);
        }
        let mut admin = admin_client(params, &req.name)?;
        if !dblist::database_exists(&mut admin, &req.name)? {
            return Err(Error::DatabaseNotFound(req.name.clone()));
        }
        drop(admin);
        let backup = match &req.backup {
            Some(b) => {
                let tools = tools.ok_or(Error::ToolsMissing)?;
                match backup::backup(params, tools, b, cancel, op, progress) {
                    Ok(o) => Some(o),
                    Err(e) => {
                        log::warn(SOURCE, "DB_DROP_ABORTED")
                            .op(op)
                            .ctx("database", req.name.clone())
                            .ctx("reason", "backup failed")
                            .write();
                        return Err(e);
                    }
                }
            }
            None => None,
        };
        cancel.check()?;
        Reporter::new(progress).report(Phase::Dropping, 0, 0);
        let mut admin = admin_client(params, &req.name)?;
        admin.batch_execute(&format!(
            "DROP DATABASE {} WITH (FORCE)",
            quote_ident(&req.name)
        ))?;
        Ok(DropOutcome { backup })
    })();
    match &result {
        Ok(o) => log::info(SOURCE, "DB_DROP_OK")
            .op(op)
            .ctx("database", req.name.clone())
            .ctx(
                "backup",
                o.backup.as_ref().map(|b| b.path.display().to_string()),
            )
            .write(),
        Err(e) => log::warn(SOURCE, "DB_DROP_FAILED")
            .op(op)
            .ctx("database", req.name.clone())
            .err(e)
            .write(),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_names() {
        let g = vec!["PosApp.exe".to_string(), "sync-agent".to_string()];
        assert!(is_guarded("posapp.exe", &g));
        assert!(is_guarded("PosApp", &g));
        assert!(is_guarded("SYNC-AGENT.EXE", &g));
        assert!(!is_guarded("posapp2.exe", &g));
        assert!(!is_guarded("", &g));
        assert!(!is_guarded("anything", &[]));
    }
}
