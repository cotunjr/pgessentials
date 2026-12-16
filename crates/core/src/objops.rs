//! Changes to single objects from the explorer: DROP, TRUNCATE and
//! REFRESH MATERIALIZED VIEW. Drop and truncate need the object's name typed
//! exactly; a table can be backed up first, and a failed backup aborts.
//!
//! Statements name the object through its oid on the server
//! (`oid::regclass`, `::regprocedure`, `::regtype`, `quote_ident`), after
//! checking that the oid still belongs to an object with the expected name.

use std::sync::Arc;

use postgres::Client;

use crate::backup::{self, BackupOutcome, BackupRequest};
use crate::cancel::Cancel;
use crate::catalog::{DbObject, ObjectKind};
use crate::conn::ConnParams;
use crate::discovery::ClientTools;
use crate::error::{Error, Result};
use crate::ident::quote_ident;
use crate::log;
use crate::progress::{Phase, Progress, Reporter};

const SOURCE: &str = "objops";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Drop {
        cascade: bool,
    },
    Truncate {
        cascade: bool,
        restart_identity: bool,
    },
    RefreshMaterializedView,
}

impl Action {
    /// Whether the user must type the object's name.
    pub fn needs_confirmation(self) -> bool {
        !matches!(self, Action::RefreshMaterializedView)
    }

    /// Log event ids: start, ok, cancelled, failed.
    fn events(self) -> [&'static str; 4] {
        match self {
            Action::Drop { .. } => [
                "OBJECT_DROP_START",
                "OBJECT_DROP_OK",
                "OBJECT_DROP_CANCELLED",
                "OBJECT_DROP_FAILED",
            ],
            Action::Truncate { .. } => [
                "OBJECT_TRUNCATE_START",
                "OBJECT_TRUNCATE_OK",
                "OBJECT_TRUNCATE_CANCELLED",
                "OBJECT_TRUNCATE_FAILED",
            ],
            Action::RefreshMaterializedView => [
                "MATVIEW_REFRESH_START",
                "MATVIEW_REFRESH_OK",
                "MATVIEW_REFRESH_CANCELLED",
                "MATVIEW_REFRESH_FAILED",
            ],
        }
    }

    fn phase(self) -> Phase {
        match self {
            Action::Drop { .. } => Phase::Dropping,
            Action::Truncate { .. } => Phase::Truncating,
            Action::RefreshMaterializedView => Phase::Refreshing,
        }
    }
}

/// Whether `action` applies to objects of `kind`.
pub fn supports(kind: ObjectKind, action: Action) -> bool {
    match action {
        Action::Drop { .. } => !matches!(kind, ObjectKind::Role | ObjectKind::Tablespace),
        Action::Truncate { .. } => kind == ObjectKind::Table,
        Action::RefreshMaterializedView => kind == ObjectKind::MaterializedView,
    }
}

#[derive(Debug, Clone)]
pub struct ObjectRequest {
    pub database: String,
    pub object: DbObject,
    pub action: Action,
    /// Must equal [`DbObject::confirm_name`] when the action needs confirmation.
    pub typed: String,
    /// Back up the table first; only for tables.
    pub backup: Option<BackupRequest>,
}

/// The name of `object` as the server sees it now, or `None` when the oid
/// no longer exists.
fn current_name(client: &mut Client, object: &DbObject) -> Result<Option<String>> {
    let sql = match object.kind {
        ObjectKind::Table
        | ObjectKind::View
        | ObjectKind::MaterializedView
        | ObjectKind::Sequence
        | ObjectKind::Index => "SELECT relname::text FROM pg_class WHERE oid = $1",
        ObjectKind::Function => {
            "SELECT proname || '(' || pg_get_function_identity_arguments(oid) || ')'
               FROM pg_proc WHERE oid = $1"
        }
        ObjectKind::Type => "SELECT typname::text FROM pg_type WHERE oid = $1",
        ObjectKind::Constraint => "SELECT conname::text FROM pg_constraint WHERE oid = $1",
        ObjectKind::Trigger => "SELECT tgname::text FROM pg_trigger WHERE oid = $1",
        ObjectKind::Schema => "SELECT nspname::text FROM pg_namespace WHERE oid = $1",
        ObjectKind::Extension => "SELECT extname::text FROM pg_extension WHERE oid = $1",
        ObjectKind::Role => "SELECT rolname::text FROM pg_roles WHERE oid = $1",
        ObjectKind::Tablespace => "SELECT spcname::text FROM pg_tablespace WHERE oid = $1",
    };
    Ok(client.query_opt(sql, &[&object.oid])?.map(|r| r.get(0)))
}

/// The statement for `action` on `object`, with names produced by the server
/// from the oid.
fn statement(client: &mut Client, object: &DbObject, action: Action) -> Result<String> {
    let oid = object.oid;
    let one = |client: &mut Client, sql: &str| -> Result<String> {
        Ok(client.query_one(sql, &[&oid])?.get(0))
    };
    let (base, cascade) = match action {
        Action::RefreshMaterializedView => {
            let target = one(client, "SELECT $1::oid::regclass::text")?;
            return Ok(format!("REFRESH MATERIALIZED VIEW {target}"));
        }
        Action::Truncate {
            cascade,
            restart_identity,
        } => {
            let target = one(client, "SELECT $1::oid::regclass::text")?;
            let restart = if restart_identity {
                " RESTART IDENTITY"
            } else {
                ""
            };
            (format!("TRUNCATE TABLE {target}{restart}"), cascade)
        }
        Action::Drop { cascade } => {
            let base = match object.kind {
                ObjectKind::Table => format!("DROP TABLE {}", one(client, "SELECT $1::oid::regclass::text")?),
                ObjectKind::View => format!("DROP VIEW {}", one(client, "SELECT $1::oid::regclass::text")?),
                ObjectKind::MaterializedView => format!(
                    "DROP MATERIALIZED VIEW {}",
                    one(client, "SELECT $1::oid::regclass::text")?
                ),
                ObjectKind::Sequence => {
                    format!("DROP SEQUENCE {}", one(client, "SELECT $1::oid::regclass::text")?)
                }
                ObjectKind::Index => format!("DROP INDEX {}", one(client, "SELECT $1::oid::regclass::text")?),
                ObjectKind::Function => format!(
                    "DROP ROUTINE {}",
                    one(client, "SELECT $1::oid::regprocedure::text")?
                ),
                ObjectKind::Type => one(
                    client,
                    "SELECT CASE WHEN typtype = 'd' THEN 'DROP DOMAIN ' ELSE 'DROP TYPE ' END
                            || oid::regtype::text
                       FROM pg_type WHERE oid = $1",
                )?,
                ObjectKind::Constraint => one(
                    client,
                    "SELECT format('ALTER TABLE %s DROP CONSTRAINT %I', conrelid::regclass, conname)
                       FROM pg_constraint WHERE oid = $1",
                )?,
                ObjectKind::Trigger => one(
                    client,
                    "SELECT format('DROP TRIGGER %I ON %s', tgname, tgrelid::regclass)
                       FROM pg_trigger WHERE oid = $1",
                )?,
                ObjectKind::Schema => format!("DROP SCHEMA {}", quote_ident(&object.name)),
                ObjectKind::Extension => format!("DROP EXTENSION {}", quote_ident(&object.name)),
                ObjectKind::Role | ObjectKind::Tablespace => {
                    return Err(Error::Unsupported);
                }
            };
            (base, cascade)
        }
    };
    Ok(if cascade {
        format!("{base} CASCADE")
    } else {
        base
    })
}

/// Runs `req`: checks, optional table backup, then the statement on its own
/// connection with a 10 s lock timeout. Returns the backup, if one was taken.
pub fn run(
    params: &ConnParams,
    tools: Option<&ClientTools>,
    req: &ObjectRequest,
    cancel: &Cancel,
    op: &str,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Option<BackupOutcome>> {
    let [start, ok, cancelled, failed] = req.action.events();
    let label = format!("{}.{}", req.object.schema, req.object.name);
    log::info(SOURCE, start)
        .op(op)
        .ctx("database", req.database.clone())
        .ctx("object", label.clone())
        .ctx("kind", format!("{:?}", req.object.kind))
        .ctx("action", format!("{:?}", req.action))
        .ctx("backupFirst", req.backup.is_some())
        .write();
    let result = execute(params, tools, req, cancel, op, progress);
    let ev = match &result {
        Ok(_) => log::info(SOURCE, ok),
        Err(Error::Cancelled) => log::warn(SOURCE, cancelled),
        Err(e) => log::warn(SOURCE, failed).err(e),
    };
    ev.op(op)
        .ctx("database", req.database.clone())
        .ctx("object", label)
        .ctx(
            "backup",
            result
                .as_ref()
                .ok()
                .and_then(|b| b.as_ref())
                .map(|b| b.path.display().to_string()),
        )
        .write();
    result
}

fn execute(
    params: &ConnParams,
    tools: Option<&ClientTools>,
    req: &ObjectRequest,
    cancel: &Cancel,
    op: &str,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Option<BackupOutcome>> {
    if !supports(req.object.kind, req.action) {
        return Err(Error::Unsupported);
    }
    if req.action.needs_confirmation() && req.typed != req.object.confirm_name() {
        return Err(Error::NameMismatch);
    }
    if req.backup.is_some() && req.object.kind != ObjectKind::Table {
        return Err(Error::Unsupported);
    }
    let mut client = params.connect_to(&req.database)?;
    if current_name(&mut client, &req.object)?.as_deref() != Some(req.object.name.as_str()) {
        return Err(Error::ObjectNotFound(req.object.name.clone()));
    }
    let backup = match &req.backup {
        Some(b) => {
            let tools = tools.ok_or(Error::ToolsMissing)?;
            Some(backup::backup(params, tools, b, cancel, op, progress)?)
        }
        None => None,
    };
    cancel.check()?;
    Reporter::new(progress).report(req.action.phase(), 0, 0);
    let sql = statement(&mut client, &req.object, req.action)?;
    client.batch_execute("SET lock_timeout = '10s'")?;
    let token = client.cancel_token();
    let tls = params.ssl.connector()?;
    cancel.set_canceller(Some(Arc::new(move || {
        let _ = token.cancel_query(tls.clone());
    })));
    // A cancel requested before the canceller was set is caught here.
    let result = cancel
        .check()
        .and_then(|()| client.batch_execute(&sql).map_err(Error::from));
    cancel.set_canceller(None);
    match result {
        Err(Error::Postgres { code, .. }) if code == "57014" && cancel.is_cancelled() => {
            Err(Error::Cancelled)
        }
        Err(e) => Err(e),
        Ok(()) => Ok(backup),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_apply_to_their_kinds() {
        let drop = Action::Drop { cascade: false };
        let trunc = Action::Truncate {
            cascade: false,
            restart_identity: false,
        };
        assert!(supports(ObjectKind::Function, drop));
        assert!(!supports(ObjectKind::Role, drop));
        assert!(supports(ObjectKind::Table, trunc));
        assert!(!supports(ObjectKind::View, trunc));
        assert!(supports(
            ObjectKind::MaterializedView,
            Action::RefreshMaterializedView
        ));
        assert!(!Action::RefreshMaterializedView.needs_confirmation());
        assert!(trunc.needs_confirmation());
    }
}
