//! Backup: `pg_dump` plain SQL packed as the only entry of a `.zip`.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::archive;
use crate::cancel::Cancel;
use crate::conn::{self, ConnParams};
use crate::dblist;
use crate::discovery::ClientTools;
use crate::error::{Error, Result};
use crate::ident;
use crate::log;
use crate::process::{self, STDERR_TAIL_CHARS};
use crate::progress::{Phase, Progress, Reporter};

const SOURCE: &str = "backup";

#[derive(Debug, Clone)]
pub struct BackupRequest {
    pub database: String,
    pub dir: PathBuf,
    /// File name prefix: `<prefix>_<db>_<yyyyMMdd_HHmmss>.zip`.
    pub prefix: String,
    pub options: BackupOptions,
}

/// What `pg_dump` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Content {
    #[default]
    Full,
    SchemaOnly,
    DataOnly,
}

/// Partial backups. The default is a full backup of every table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BackupOptions {
    pub content: Content,
    /// Only these tables, as `(schema, name)`; empty means all.
    pub tables: Vec<(String, String)>,
}

impl BackupOptions {
    pub fn is_full(&self) -> bool {
        self.content == Content::Full && self.tables.is_empty()
    }

    /// Extra `pg_dump` arguments; table names match exactly.
    pub fn dump_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        match self.content {
            Content::Full => {}
            Content::SchemaOnly => args.push("--schema-only".to_string()),
            Content::DataOnly => args.push("--data-only".to_string()),
        }
        args.extend(
            self.tables
                .iter()
                .map(|(s, t)| format!("--table={}", crate::catalog::exact_table_pattern(s, t))),
        );
        args
    }

    /// Marks partial backups in the file name: `_schema`, `_data`, `_tables`.
    pub fn stem_suffix(&self) -> String {
        let mut s = String::new();
        match self.content {
            Content::Full => {}
            Content::SchemaOnly => s.push_str("_schema"),
            Content::DataOnly => s.push_str("_data"),
        }
        if !self.tables.is_empty() {
            s.push_str("_tables");
        }
        s
    }

    fn content_key(&self) -> &'static str {
        match self.content {
            Content::Full => "full",
            Content::SchemaOnly => "schema",
            Content::DataOnly => "data",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupOutcome {
    pub path: PathBuf,
    pub zip_bytes: u64,
    pub sql_bytes: u64,
}

/// File stem of a backup: `<prefix>_<db>_<ts>` with unsafe characters replaced.
pub fn backup_stem(prefix: &str, database: &str, ts: &str) -> String {
    archive::file_safe(&format!("{prefix}_{database}_{ts}"))
}

/// Removes the listed files on drop unless they were taken out.
struct Cleanup(Vec<PathBuf>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Runs the whole backup flow. Partial files are removed on failure or
/// cancellation; the finished archive appears only after verification.
pub fn backup(
    params: &ConnParams,
    tools: &ClientTools,
    req: &BackupRequest,
    cancel: &Cancel,
    op: &str,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<BackupOutcome> {
    let rep = Reporter::new(progress);
    log::info(SOURCE, "BACKUP_START")
        .op(op)
        .ctx("database", req.database.clone())
        .ctx("dir", req.dir.display().to_string())
        .ctx("content", req.options.content_key())
        .ctx("tables", req.options.tables.len())
        .write();
    let result = run(params, tools, req, cancel, op, &rep);
    match &result {
        Ok(o) => log::info(SOURCE, "BACKUP_OK")
            .op(op)
            .ctx("database", req.database.clone())
            .ctx("path", o.path.display().to_string())
            .ctx("zipBytes", o.zip_bytes)
            .ctx("sqlBytes", o.sql_bytes)
            .ctx("ms", rep.elapsed().as_millis() as u64)
            .write(),
        Err(Error::Cancelled) => log::warn(SOURCE, "BACKUP_CANCELLED")
            .op(op)
            .ctx("database", req.database.clone())
            .write(),
        Err(e) => {
            let mut ev = log::error(SOURCE, "BACKUP_FAILED")
                .op(op)
                .ctx("database", req.database.clone())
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
    req: &BackupRequest,
    cancel: &Cancel,
    op: &str,
    rep: &Reporter<'_>,
) -> Result<BackupOutcome> {
    rep.report(Phase::Preparing, 0, 0);
    let mut client = params.connect()?;
    let server_major = conn::server_major(&mut client)?;
    if !tools.supports_server(server_major) {
        return Err(Error::ToolsTooOld {
            tools: tools.major,
            server: server_major,
        });
    }
    let db_size = dblist::database_size(&mut client, &req.database)?
        .ok_or_else(|| Error::DatabaseNotFound(req.database.clone()))?
        .max(0) as u64;
    drop(client);

    std::fs::create_dir_all(&req.dir).map_err(|e| Error::io(req.dir.display().to_string(), e))?;
    archive::ensure_space(&req.dir, archive::backup_space_needed(db_size))?;

    let stem =
        backup_stem(&req.prefix, &req.database, &ident::timestamp()) + &req.options.stem_suffix();
    let entry = format!("{stem}.sql");
    let sql_tmp = req.dir.join(format!("{stem}.sql.partial"));
    let zip_tmp = req.dir.join(format!("{stem}.zip.tmp"));
    let final_path = req.dir.join(format!("{stem}.zip"));
    let _cleanup = Cleanup(vec![sql_tmp.clone(), zip_tmp.clone()]);

    cancel.check()?;
    let mut cmd = Command::new(tools.pg_dump());
    params.apply_to_tool(&mut cmd);
    cmd.args(req.options.dump_args());
    cmd.arg("-f")
        .arg(&sql_tmp)
        .arg("-d")
        .arg(ident::dbname_conninfo(&req.database));
    let stderr = process::run_tool(cmd, "pg_dump", cancel, || {
        rep.report(Phase::Dumping, file_len(&sql_tmp), db_size);
    })?;
    let sql_bytes = file_len(&sql_tmp);
    log::info(SOURCE, "BACKUP_DUMPED")
        .op(op)
        .ctx("sqlBytes", sql_bytes)
        .ctx("ms", rep.elapsed().as_millis() as u64)
        .ctx(
            "stderrTail",
            log::stderr_tail_for_log(&stderr, STDERR_TAIL_CHARS),
        )
        .write();

    archive::write_single(&sql_tmp, &zip_tmp, &entry, cancel, |d, t| {
        rep.report(Phase::Zipping, d, t)
    })?;
    rep.report(Phase::Verifying, 0, 0);
    archive::verify_single(&zip_tmp, &entry, sql_bytes)?;
    cancel.check()?;
    std::fs::rename(&zip_tmp, &final_path)
        .map_err(|e| Error::io(final_path.display().to_string(), e))?;
    Ok(BackupOutcome {
        zip_bytes: file_len(&final_path),
        path: final_path,
        sql_bytes,
    })
}

fn file_len(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem_is_file_safe() {
        assert_eq!(
            backup_stem("pgessentials", "shop", "20261215_093000"),
            "pgessentials_shop_20261215_093000"
        );
        assert_eq!(backup_stem("p", "a/b", "t"), "p_a_b_t");
    }

    #[test]
    fn options_args_and_suffix() {
        let full = BackupOptions::default();
        assert!(full.is_full());
        assert!(full.dump_args().is_empty());
        assert_eq!(full.stem_suffix(), "");
        let o = BackupOptions {
            content: Content::SchemaOnly,
            tables: vec![
                ("public".into(), "a*".into()),
                ("Satış".into(), "fiş".into()),
            ],
        };
        assert!(!o.is_full());
        assert_eq!(
            o.dump_args(),
            [
                "--schema-only",
                "--table=\"public\".\"a*\"",
                "--table=\"Satış\".\"fiş\""
            ]
        );
        assert_eq!(o.stem_suffix(), "_schema_tables");
        let d = BackupOptions {
            content: Content::DataOnly,
            tables: vec![],
        };
        assert_eq!(d.dump_args(), ["--data-only"]);
        assert_eq!(d.stem_suffix(), "_data");
    }
}
