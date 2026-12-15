//! Integration tests against a real server. They run only when
//! `PGESSENTIALS_TEST_URL` is set (libpq key/value string or URL) and skip
//! otherwise. The user needs CREATEDB.

use pgessentials_core::archive;
use pgessentials_core::backup::{self, BackupRequest};
use pgessentials_core::discovery::{self, ClientTools};
use pgessentials_core::progress::{Phase, Progress};
use pgessentials_core::{Cancel, ConnParams, Error, dblist, ident, log};

fn params() -> Option<ConnParams> {
    let url = std::env::var("PGESSENTIALS_TEST_URL").ok()?;
    Some(ConnParams::from_conn_str(&url, "pgessentials-test").expect("PGESSENTIALS_TEST_URL"))
}

macro_rules! require_server {
    () => {
        match params() {
            Some(p) => p,
            None => {
                eprintln!("PGESSENTIALS_TEST_URL not set; skipping");
                return;
            }
        }
    };
}

#[test]
fn connect_and_list() {
    let p = require_server!();
    let mut c = p.connect().unwrap();
    assert!(pgessentials_core::conn::server_major(&mut c).unwrap() >= 12);
    let all = dblist::list_databases(&mut c, &[]).unwrap();
    assert!(all.iter().any(|d| d.name == "postgres"));
    let hidden = dblist::list_databases(&mut c, &["postgres".into()]).unwrap();
    assert!(!hidden.iter().any(|d| d.name == "postgres"));
    assert!(all.iter().all(|d| d.size_bytes.is_some()));
}

#[test]
fn wrong_database_is_typed_error() {
    let p = require_server!();
    let Err(err) = p.connect_to("pge_does_not_exist_xyz") else {
        panic!("connected to a missing database");
    };
    assert!(
        matches!(&err, pgessentials_core::Error::DatabaseNotFound(n) if n == "pge_does_not_exist_xyz"),
        "{err:?}"
    );
}

// ---- helpers --------------------------------------------------------------

fn tools_for(p: &ConnParams) -> ClientTools {
    let mut c = p.connect().unwrap();
    let major = pgessentials_core::conn::server_major(&mut c).unwrap();
    discovery::discover_tools(None)
        .into_iter()
        .find(|t| t.supports_server(major))
        .expect("client tools at least as new as the server")
}

fn unique(prefix: &str) -> String {
    format!("{prefix}_{}", log::new_operation_id())
}

fn exec(p: &ConnParams, db: &str, sql: &str) {
    p.connect_to(db).unwrap().batch_execute(sql).unwrap();
}

fn create_db(p: &ConnParams, name: &str) {
    exec(
        p,
        &p.dbname,
        &format!(
            "CREATE DATABASE {} WITH ENCODING 'UTF8' TEMPLATE template0",
            ident::quote_ident(name)
        ),
    );
}

fn drop_db(p: &ConnParams, name: &str) {
    let _ = p.connect().unwrap().batch_execute(&format!(
        "DROP DATABASE IF EXISTS {} WITH (FORCE)",
        ident::quote_ident(name)
    ));
}

fn count(p: &ConnParams, db: &str, sql: &str) -> i64 {
    p.connect_to(db)
        .unwrap()
        .query_one(sql, &[])
        .unwrap()
        .get(0)
}

fn seed(p: &ConnParams, db: &str) {
    exec(
        p,
        db,
        "CREATE TABLE item (id int PRIMARY KEY, name text NOT NULL);
         INSERT INTO item SELECT g, 'ürün ' || g FROM generate_series(1, 500) g;
         CREATE TABLE note (body text);
         INSERT INTO note VALUES ('çay'), ('şeker');",
    );
}

fn scratch_dir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(unique("pge_it"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn no_progress(_: Progress) {}

#[test]
fn backup_creates_verified_single_entry_zip() {
    let p = require_server!();
    let tools = tools_for(&p);
    let db = unique("pge_bk");
    create_db(&p, &db);
    seed(&p, &db);
    assert_eq!(count(&p, &db, "SELECT count(*) FROM item"), 500);
    let dir = scratch_dir();
    let req = BackupRequest {
        database: db.clone(),
        dir: dir.clone(),
        prefix: "pgessentials".into(),
    };
    let out = backup::backup(&p, &tools, &req, &Cancel::new(), "it", &no_progress).unwrap();
    drop_db(&p, &db);

    let name = out.path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with(&format!("pgessentials_{db}_")) && name.ends_with(".zip"));
    let entry = archive::inspect(&out.path).unwrap();
    assert_eq!(entry.name, name.replace(".zip", ".sql"));
    assert_eq!(entry.size, out.sql_bytes);
    // Only the archive is left behind.
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
    assert_eq!(files.len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn backup_of_missing_database_fails_cleanly() {
    let p = require_server!();
    let tools = tools_for(&p);
    let dir = scratch_dir();
    let req = BackupRequest {
        database: "pge_missing_db_xyz".into(),
        dir: dir.clone(),
        prefix: "p".into(),
    };
    let err = backup::backup(&p, &tools, &req, &Cancel::new(), "it", &no_progress).unwrap_err();
    assert!(matches!(err, Error::DatabaseNotFound(_)), "{err:?}");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cancelled_backup_leaves_no_files() {
    let p = require_server!();
    let tools = tools_for(&p);
    let db = unique("pge_bc");
    create_db(&p, &db);
    seed(&p, &db);
    let dir = scratch_dir();
    let req = BackupRequest {
        database: db.clone(),
        dir: dir.clone(),
        prefix: "p".into(),
    };
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let r = backup::backup(&p, &tools, &req, &cancel, "it", &move |pr: Progress| {
        if pr.phase != Phase::Preparing {
            c2.cancel();
        }
    });
    drop_db(&p, &db);
    // A tiny database can finish before the first tick; either way nothing partial remains.
    match r {
        Err(Error::Cancelled) => assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0),
        Ok(o) => assert!(o.path.exists()),
        Err(e) => panic!("{e:?}"),
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
