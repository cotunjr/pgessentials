//! Restore: always into a temporary database, validated, then renamed into
//! place. A live database is never written to.

use std::path::{Path, PathBuf};
use std::process::Command;

use postgres::Client;

use crate::archive::{self, InputFormat, ScratchDir};
use crate::cancel::Cancel;
use crate::conn::{self, ConnParams};
use crate::dblist;
use crate::dbops;
use crate::discovery::ClientTools;
use crate::error::{Error, Result};
use crate::ident;
use crate::log;
use crate::process::{self, STDERR_TAIL_CHARS};
use crate::progress::{Phase, Progress, Reporter};

const SOURCE: &str = "restore";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreTarget {
    /// Restore as a new database with this name.
    New(String),
    /// Replace an existing database. `typed` must equal `name` (the second
    /// typed-name confirmation).
    Replace { name: String, typed: String },
}

impl RestoreTarget {
    pub fn name(&self) -> &str {
        match self {
            RestoreTarget::New(n) | RestoreTarget::Replace { name: n, .. } => n,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RestoreRequest {
    pub file: PathBuf,
    pub target: RestoreTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOutcome {
    pub database: String,
    /// The previous database, kept under its `_old_` name (replace mode).
    pub old_database: Option<String>,
    pub tables: i64,
}

/// What a file would be restored from, for showing before the restore starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputInfo {
    pub format: InputFormat,
    /// The `.sql` entry name for zip input.
    pub entry: Option<String>,
    /// Uncompressed SQL size (zip), or the file size.
    pub size: u64,
}

/// Detects the format and, for zip input, applies the single-entry rules.
pub fn inspect_input(file: &Path) -> Result<InputInfo> {
    let format = archive::detect_format(file)?;
    match format {
        InputFormat::Zip => {
            let e = archive::inspect(file)?;
            Ok(InputInfo {
                format,
                entry: Some(e.name),
                size: e.size,
            })
        }
        _ => Ok(InputInfo {
            format,
            entry: None,
            size: std::fs::metadata(file)
                .map_err(|e| Error::io(file.display().to_string(), e))?
                .len(),
        }),
    }
}

pub fn restore(
    params: &ConnParams,
    tools: &ClientTools,
    req: &RestoreRequest,
    cancel: &Cancel,
    op: &str,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<RestoreOutcome> {
    let rep = Reporter::new(progress);
    let target = req.target.name().to_string();
    log::info(SOURCE, "RESTORE_START")
        .op(op)
        .ctx("file", req.file.display().to_string())
        .ctx("target", target.clone())
        .ctx(
            "mode",
            match req.target {
                RestoreTarget::New(_) => "new",
                RestoreTarget::Replace { .. } => "replace",
            },
        )
        .write();
    let result = run(params, tools, req, cancel, op, &rep);
    match &result {
        Ok(o) => log::info(SOURCE, "RESTORE_OK")
            .op(op)
            .ctx("database", o.database.clone())
            .ctx("oldDatabase", o.old_database.clone())
            .ctx("tables", o.tables)
            .ctx("ms", rep.elapsed().as_millis() as u64)
            .write(),
        Err(Error::Cancelled) => log::warn(SOURCE, "RESTORE_CANCELLED")
            .op(op)
            .ctx("target", target)
            .write(),
        Err(e) => {
            let mut ev = log::error(SOURCE, "RESTORE_FAILED")
                .op(op)
                .ctx("target", target)
                .err(e);
            if let Error::ToolFailed {
                code, stderr_tail, ..
            } = e
            {
                ev = ev.ctx("exitCode", *code).ctx(
                    "stderrTail",
                    log::stderr_tail_for_log(stderr_tail, STDERR_TAIL_CHARS),
                );
            }
            ev.write();
        }
    }
    result
}

fn run(
    params: &ConnParams,
    tools: &ClientTools,
    req: &RestoreRequest,
    cancel: &Cancel,
    op: &str,
    rep: &Reporter<'_>,
) -> Result<RestoreOutcome> {
    rep.report(Phase::Preparing, 0, 0);
    let target = req.target.name();
    let mut admin = dbops::admin_client(params, target)?;
    let server_major = conn::server_major(&mut admin)?;
    if !tools.supports_server(server_major) {
        return Err(Error::ToolsTooOld {
            tools: tools.major,
            server: server_major,
        });
    }

    let target_size = match &req.target {
        RestoreTarget::New(name) => {
            ident::validate_new_name(name)?;
            if dblist::database_exists(&mut admin, name)? {
                return Err(Error::DatabaseExists(name.clone()));
            }
            0
        }
        RestoreTarget::Replace { name, typed } => {
            if typed != name {
                return Err(Error::NameMismatch);
            }
            dblist::database_size(&mut admin, name)?
                .ok_or_else(|| Error::DatabaseNotFound(name.clone()))?
                .max(0) as u64
        }
    };

    let input = inspect_input(&req.file)?;
    let scratch = ScratchDir::new(op)?;
    // Zip input is extracted locally. For a local server the data directory
    // is assumed to share this machine's disk, so the whole estimate applies.
    let needed = if params.is_local() {
        archive::restore_space_needed(input.size, target_size)
    } else if input.format == InputFormat::Zip {
        input.size
    } else {
        0
    };
    archive::ensure_space(scratch.path(), needed)?;

    let ts = ident::timestamp();
    let temp = ident::restore_temp_name(target, &ts);
    dbops::create_database(&mut admin, &temp)?;
    log::info(SOURCE, "RESTORE_TEMP_CREATED")
        .op(op)
        .ctx("temp", temp.clone())
        .write();

    let loaded = load_and_validate(params, tools, req, &input, &scratch, &temp, cancel, op, rep);
    drop(scratch);
    let tables = match loaded {
        Ok(t) => t,
        Err(e) => {
            discard_temp(&mut admin, &temp, op);
            return Err(e);
        }
    };
    if let Err(e) = cancel.check() {
        discard_temp(&mut admin, &temp, op);
        return Err(e);
    }

    rep.report(Phase::Swapping, 0, 0);
    match &req.target {
        RestoreTarget::New(name) => {
            if let Err(e) = dbops::rename_database(&mut admin, &temp, name) {
                discard_temp(&mut admin, &temp, op);
                return Err(e);
            }
            Ok(RestoreOutcome {
                database: name.clone(),
                old_database: None,
                tables,
            })
        }
        RestoreTarget::Replace { name, .. } => {
            let old = ident::old_name(name, &ts);
            swap(&mut admin, name, &temp, &old, op)?;
            Ok(RestoreOutcome {
                database: name.clone(),
                old_database: Some(old),
                tables,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn load_and_validate(
    params: &ConnParams,
    tools: &ClientTools,
    req: &RestoreRequest,
    input: &InputInfo,
    scratch: &ScratchDir,
    temp: &str,
    cancel: &Cancel,
    op: &str,
    rep: &Reporter<'_>,
) -> Result<i64> {
    let file: PathBuf = if input.format == InputFormat::Zip {
        let out = scratch.path().join("restore.sql");
        archive::extract_sql(&req.file, &out, cancel, |d, t| {
            rep.report(Phase::Extracting, d, t)
        })?;
        out
    } else {
        req.file.clone()
    };

    let (tool, mut cmd) = match input.format {
        InputFormat::Custom => {
            let mut cmd = Command::new(tools.pg_restore());
            params.apply_to_tool(&mut cmd);
            cmd.arg("--no-owner")
                .arg("--exit-on-error")
                .arg("-d")
                .arg(ident::dbname_conninfo(temp))
                .arg(&file);
            ("pg_restore", cmd)
        }
        InputFormat::Zip | InputFormat::PlainSql => {
            let mut cmd = Command::new(tools.psql());
            params.apply_to_tool(&mut cmd);
            cmd.arg("-X")
                .arg("-q")
                .arg("-v")
                .arg("ON_ERROR_STOP=1")
                .arg("-d")
                .arg(ident::dbname_conninfo(temp))
                .arg("-f")
                .arg(&file);
            ("psql", cmd)
        }
    };
    cmd.env("PGOPTIONS", "-c client_min_messages=warning");
    let stderr = process::run_tool(cmd, tool, cancel, || rep.report(Phase::Loading, 0, 0))?;
    log::info(SOURCE, "RESTORE_LOADED")
        .op(op)
        .ctx("tool", tool)
        .ctx("ms", rep.elapsed().as_millis() as u64)
        .ctx(
            "stderrTail",
            log::stderr_tail_for_log(&stderr, STDERR_TAIL_CHARS),
        )
        .write();

    rep.report(Phase::Validating, 0, 0);
    let mut client = params.connect_to(temp)?;
    let tables = dbops::user_table_count(&mut client)?;
    drop(client);
    if tables == 0 {
        return Err(Error::RestoreEmpty);
    }
    Ok(tables)
}

fn discard_temp(admin: &mut Client, temp: &str, op: &str) {
    let r = dbops::drop_database_force(admin, temp);
    let mut ev = log::info(SOURCE, "RESTORE_TEMP_DROPPED")
        .op(op)
        .ctx("temp", temp.to_string());
    if let Err(e) = &r {
        ev = log::error(SOURCE, "RESTORE_TEMP_DROP_FAILED")
            .op(op)
            .ctx("temp", temp.to_string())
            .err(e);
    }
    ev.write();
}

/// `target → old`, then `temp → target`; the first rename is reverted if the
/// second fails.
fn swap(admin: &mut Client, target: &str, temp: &str, old: &str, op: &str) -> Result<()> {
    log::info(SOURCE, "RESTORE_SWAP_START")
        .op(op)
        .ctx("target", target.to_string())
        .ctx("temp", temp.to_string())
        .ctx("old", old.to_string())
        .write();
    if let Err(e) = dbops::rename_database(admin, target, old) {
        log::error(SOURCE, "RESTORE_SWAP_FAILED")
            .op(op)
            .err(&e)
            .write();
        discard_temp(admin, temp, op);
        return Err(Error::SwapFailed {
            target: target.to_string(),
            message: e.to_string(),
        });
    }
    if let Err(e) = dbops::rename_database(admin, temp, target) {
        log::error(SOURCE, "RESTORE_SWAP_FAILED")
            .op(op)
            .err(&e)
            .write();
        return match dbops::rename_database(admin, old, target) {
            Ok(()) => {
                log::warn(SOURCE, "RESTORE_SWAP_REVERTED").op(op).write();
                discard_temp(admin, temp, op);
                Err(Error::SwapFailed {
                    target: target.to_string(),
                    message: e.to_string(),
                })
            }
            Err(e2) => {
                log::error(SOURCE, "RESTORE_SWAP_REVERT_FAILED")
                    .op(op)
                    .err(&e2)
                    .write();
                Err(Error::SwapRevertFailed {
                    old: old.to_string(),
                    message: e.to_string(),
                })
            }
        };
    }
    log::info(SOURCE, "RESTORE_SWAP_OK")
        .op(op)
        .ctx("target", target.to_string())
        .ctx("old", old.to_string())
        .write();
    Ok(())
}
