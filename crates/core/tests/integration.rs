//! Integration tests against a real server. They run only when
//! `PGESSENTIALS_TEST_URL` is set (libpq key/value string or URL) and skip
//! otherwise. The user needs CREATEDB.

use pgessentials_core::archive;
use pgessentials_core::backup::{self, BackupRequest};
use pgessentials_core::browse::{self, Browser, Filter};
use pgessentials_core::console::ConsoleSession;
use pgessentials_core::dbops::{self, DropRequest};
use pgessentials_core::discovery::{self, ClientTools};
use pgessentials_core::progress::{Phase, Progress};
use pgessentials_core::restore::{self, RestoreRequest, RestoreTarget};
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
    discovery::discover_tools(&[])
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
        options: Default::default(),
    };
    let out = backup::backup(
        &p,
        &tools,
        &req,
        &Cancel::new(),
        &log::new_operation_id(),
        &no_progress,
    )
    .unwrap();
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
        options: Default::default(),
    };
    let err = backup::backup(
        &p,
        &tools,
        &req,
        &Cancel::new(),
        &log::new_operation_id(),
        &no_progress,
    )
    .unwrap_err();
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
        options: Default::default(),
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

fn backup_of(
    p: &ConnParams,
    tools: &ClientTools,
    db: &str,
    dir: &std::path::Path,
) -> std::path::PathBuf {
    let req = BackupRequest {
        database: db.into(),
        dir: dir.into(),
        prefix: "it".into(),
        options: Default::default(),
    };
    backup::backup(
        p,
        tools,
        &req,
        &Cancel::new(),
        &log::new_operation_id(),
        &no_progress,
    )
    .unwrap()
    .path
}

fn restore_to(
    p: &ConnParams,
    tools: &ClientTools,
    file: &std::path::Path,
    target: RestoreTarget,
) -> Result<restore::RestoreOutcome, Error> {
    let req = RestoreRequest {
        file: file.into(),
        target,
    };
    restore::restore(
        p,
        tools,
        &req,
        &Cancel::new(),
        &log::new_operation_id(),
        &no_progress,
    )
}

fn databases_like(p: &ConnParams, prefix: &str) -> Vec<String> {
    dblist::list_databases(&mut p.connect().unwrap(), &[])
        .unwrap()
        .into_iter()
        .map(|d| d.name)
        .filter(|n| n.starts_with(prefix))
        .collect()
}

#[test]
fn backup_then_restore_as_new_database() {
    let p = require_server!();
    let tools = tools_for(&p);
    let src = unique("pge_rs");
    create_db(&p, &src);
    seed(&p, &src);
    let dir = scratch_dir();
    let zip = backup_of(&p, &tools, &src, &dir);

    let copy = format!("{src}_copy");
    let out = restore_to(&p, &tools, &zip, RestoreTarget::New(copy.clone())).unwrap();
    assert_eq!(out.database, copy);
    assert_eq!(out.old_database, None);
    assert_eq!(out.tables, 2);
    for (table, n) in [("item", 500), ("note", 2)] {
        let q = format!("SELECT count(*) FROM {table}");
        assert_eq!(count(&p, &src, &q), n);
        assert_eq!(count(&p, &copy, &q), n);
    }
    // No temporary database is left behind.
    assert!(databases_like(&p, &format!("{copy}_restore_")).is_empty());

    // Restoring onto an existing name in "new" mode is refused.
    let err = restore_to(&p, &tools, &zip, RestoreTarget::New(copy.clone())).unwrap_err();
    assert!(matches!(err, Error::DatabaseExists(_)), "{err:?}");

    drop_db(&p, &src);
    drop_db(&p, &copy);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn replace_keeps_old_database_intact() {
    let p = require_server!();
    let tools = tools_for(&p);
    let live = unique("pge_rp");
    create_db(&p, &live);
    seed(&p, &live);
    let dir = scratch_dir();
    let zip = backup_of(&p, &tools, &live, &dir);
    // Change the live data after the backup.
    exec(
        &p,
        &live,
        "DELETE FROM item WHERE id > 100; INSERT INTO note VALUES ('after')",
    );

    // A wrong typed name changes nothing.
    let err = restore_to(
        &p,
        &tools,
        &zip,
        RestoreTarget::Replace {
            name: live.clone(),
            typed: "nope".into(),
        },
    )
    .unwrap_err();
    assert!(matches!(err, Error::NameMismatch));
    assert_eq!(count(&p, &live, "SELECT count(*) FROM item"), 100);

    // A session connected to the target is terminated by the swap.
    let mut held = p.connect_to(&live).unwrap();
    let out = restore_to(
        &p,
        &tools,
        &zip,
        RestoreTarget::Replace {
            name: live.clone(),
            typed: live.clone(),
        },
    )
    .unwrap();
    assert!(held.simple_query("SELECT 1").is_err());
    let old = out.old_database.clone().unwrap();
    assert!(old.starts_with(&format!("{live}_old_")));
    assert_eq!(count(&p, &live, "SELECT count(*) FROM item"), 500);
    assert_eq!(count(&p, &live, "SELECT count(*) FROM note"), 2);
    assert_eq!(count(&p, &old, "SELECT count(*) FROM item"), 100);
    assert_eq!(count(&p, &old, "SELECT count(*) FROM note"), 3);
    assert!(databases_like(&p, &format!("{live}_restore_")).is_empty());

    drop_db(&p, &live);
    drop_db(&p, &old);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn broken_sql_leaves_live_database_untouched() {
    let p = require_server!();
    let tools = tools_for(&p);
    let live = unique("pge_br");
    create_db(&p, &live);
    seed(&p, &live);
    let dir = scratch_dir();
    let bad = dir.join("broken.sql");
    std::fs::write(
        &bad,
        "CREATE TABLE ok (id int);\nINSERT INTO ok VALUES (1);\nTHIS IS NOT SQL;\nCREATE TABLE never (id int);\n",
    )
    .unwrap();
    let err = restore_to(
        &p,
        &tools,
        &bad,
        RestoreTarget::Replace {
            name: live.clone(),
            typed: live.clone(),
        },
    )
    .unwrap_err();
    match &err {
        Error::ToolFailed { tool, .. } => assert_eq!(*tool, "psql"),
        other => panic!("{other:?}"),
    }
    assert_eq!(count(&p, &live, "SELECT count(*) FROM item"), 500);
    assert!(databases_like(&p, &format!("{live}_restore_")).is_empty());
    assert!(databases_like(&p, &format!("{live}_old_")).is_empty());

    // SQL that loads but creates no tables is rejected the same way.
    let empty = dir.join("empty.sql");
    std::fs::write(&empty, "SELECT 1;\n").unwrap();
    let err = restore_to(&p, &tools, &empty, RestoreTarget::New(format!("{live}_e"))).unwrap_err();
    assert!(matches!(err, Error::RestoreEmpty), "{err:?}");
    assert!(databases_like(&p, &format!("{live}_e")).is_empty());

    drop_db(&p, &live);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn restore_custom_format_dump() {
    let p = require_server!();
    let tools = tools_for(&p);
    let src = unique("pge_fc");
    create_db(&p, &src);
    seed(&p, &src);
    let dir = scratch_dir();
    // Named .backup on purpose: the format comes from the PGDMP magic.
    let dump = dir.join("custom.backup");
    let mut cmd = std::process::Command::new(tools.pg_dump());
    p.apply_to_tool(&mut cmd);
    let status = cmd
        .arg("-Fc")
        .arg("-f")
        .arg(&dump)
        .arg("-d")
        .arg(ident::dbname_conninfo(&src))
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        restore::inspect_input(&dump).unwrap().format,
        archive::InputFormat::Custom
    );
    let copy = format!("{src}_c");
    let out = restore_to(&p, &tools, &dump, RestoreTarget::New(copy.clone())).unwrap();
    assert_eq!(out.tables, 2);
    assert_eq!(count(&p, &copy, "SELECT count(*) FROM item"), 500);

    drop_db(&p, &src);
    drop_db(&p, &copy);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn multi_entry_zip_is_rejected_before_anything_happens() {
    let p = require_server!();
    let tools = tools_for(&p);
    let dir = scratch_dir();
    let z = dir.join("two.zip");
    {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::fs::File::create(&z).unwrap());
        for n in ["a.sql", "b.sql"] {
            w.start_file(n, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"CREATE TABLE t (id int);").unwrap();
        }
        w.finish().unwrap();
    }
    let name = unique("pge_mz");
    let err = restore_to(&p, &tools, &z, RestoreTarget::New(name.clone())).unwrap_err();
    assert!(
        matches!(
            err,
            Error::Archive(pgessentials_core::error::ArchiveProblem::MultipleEntries(2))
        ),
        "{err:?}"
    );
    assert!(databases_like(&p, &name).is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn create_database_rules() {
    let p = require_server!();
    let name = unique("pge_cr");
    dbops::create(&p, &name, "it").unwrap();
    assert!(dblist::database_exists(&mut p.connect().unwrap(), &name).unwrap());
    let enc: String = p
        .connect_to(&name)
        .unwrap()
        .query_one("SELECT pg_encoding_to_char(encoding) FROM pg_database WHERE datname = current_database()", &[])
        .unwrap()
        .get(0);
    assert_eq!(enc, "UTF8");
    assert!(matches!(
        dbops::create(&p, &name, "it"),
        Err(Error::DatabaseExists(_))
    ));
    assert!(matches!(
        dbops::create(&p, "Bad-Name", "it"),
        Err(Error::InvalidName)
    ));
    drop_db(&p, &name);
}

#[test]
fn drop_needs_typed_name_and_backs_up_first() {
    let p = require_server!();
    let tools = tools_for(&p);
    let name = unique("pge_dr");
    create_db(&p, &name);
    seed(&p, &name);
    let dir = scratch_dir();
    let backup_req = |dir: &std::path::Path| BackupRequest {
        database: name.clone(),
        dir: dir.into(),
        prefix: "it".into(),
        options: Default::default(),
    };

    // Typed name mismatch: nothing happens.
    let req = DropRequest {
        name: name.clone(),
        typed: format!("{name}x"),
        backup: Some(backup_req(&dir)),
    };
    let r = dbops::drop_database(&p, Some(&tools), &req, &Cancel::new(), "it", &no_progress);
    assert!(matches!(r, Err(Error::NameMismatch)));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    // Backup fails (target "folder" is a file): the drop is aborted.
    let not_a_dir = dir.join("file");
    std::fs::write(&not_a_dir, b"x").unwrap();
    let req = DropRequest {
        name: name.clone(),
        typed: name.clone(),
        backup: Some(backup_req(&not_a_dir)),
    };
    assert!(
        dbops::drop_database(&p, Some(&tools), &req, &Cancel::new(), "it", &no_progress).is_err()
    );
    assert!(dblist::database_exists(&mut p.connect().unwrap(), &name).unwrap());
    std::fs::remove_file(&not_a_dir).unwrap();

    // A connected session is listed, then forced out by the drop.
    let mut held = p.connect_to(&name).unwrap();
    let sessions = dbops::sessions(&mut p.connect().unwrap(), &name).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].application, "pgessentials-test");

    let req = DropRequest {
        name: name.clone(),
        typed: name.clone(),
        backup: Some(backup_req(&dir)),
    };
    let out =
        dbops::drop_database(&p, Some(&tools), &req, &Cancel::new(), "it", &no_progress).unwrap();
    let b = out.backup.unwrap();
    assert!(b.path.exists());
    assert!(!dblist::database_exists(&mut p.connect().unwrap(), &name).unwrap());
    assert!(held.simple_query("SELECT 1").is_err());

    // The backup taken before the drop restores the data.
    let back = format!("{name}_back");
    restore_to(&p, &tools, &b.path, RestoreTarget::New(back.clone())).unwrap();
    assert_eq!(count(&p, &back, "SELECT count(*) FROM item"), 500);
    drop_db(&p, &back);
    std::fs::remove_dir_all(&dir).unwrap();
}

fn all_pages(
    b: &mut Browser,
    meta: &browse::TableMeta,
    filter: Option<&Filter>,
) -> Vec<browse::Row> {
    let mut rows = Vec::new();
    let mut after: Option<Vec<String>> = None;
    loop {
        let page = b.page(meta, filter, after.as_deref()).unwrap();
        assert!(page.rows.len() <= browse::PAGE_SIZE);
        let more = page.has_more;
        after = page.rows.last().map(|r| r.key.clone());
        rows.extend(page.rows);
        if !more {
            break;
        }
    }
    rows
}

#[test]
fn browse_pages_with_keyset_and_ctid() {
    let p = require_server!();
    let db = unique("pge_bw");
    create_db(&p, &db);
    exec(
        &p,
        &db,
        "CREATE SCHEMA \"Satış\";
         CREATE TABLE \"Satış\".kalem (fis text, sira int, tutar numeric, foto bytea,
                                       PRIMARY KEY (fis, sira));
         INSERT INTO \"Satış\".kalem
              SELECT 'F' || (g / 25), g % 25, g * 1.5, '\\x00010203'::bytea
                FROM generate_series(1, 450) g;
         CREATE TABLE log (msg text);
         INSERT INTO log SELECT 'satır ' || g FROM generate_series(1, 250) g;
         ANALYZE;",
    );
    let mut b = Browser::open(&p, &db).unwrap();
    let tables = b.tables().unwrap();
    let names: Vec<_> = tables
        .iter()
        .map(|t| format!("{}.{}", t.schema, t.name))
        .collect();
    assert_eq!(names, vec!["Satış.kalem", "public.log"]);
    assert_eq!(tables[0].est_rows, 450);

    let kalem = b.meta(&tables[0]).unwrap();
    assert_eq!(
        kalem.key,
        browse::Key::Primary(vec![
            ("fis".into(), "text".into()),
            ("sira".into(), "integer".into())
        ])
    );
    let first = b.page(&kalem, None, None).unwrap();
    assert_eq!(first.rows.len(), 200);
    assert!(first.has_more);
    // bytea shows its size only.
    assert_eq!(first.rows[0].cells[3].as_deref(), Some("4"));
    let rows = all_pages(&mut b, &kalem, None);
    assert_eq!(rows.len(), 450);
    let mut keys: Vec<_> = rows.iter().map(|r| r.key.clone()).collect();
    keys.dedup();
    assert_eq!(keys.len(), 450);

    let f = Filter {
        column: 0,
        text: "f4".into(),
    };
    let filtered = all_pages(&mut b, &kalem, Some(&f));
    assert!(!filtered.is_empty());
    assert!(filtered.iter().all(|r| {
        r.cells[0]
            .as_deref()
            .unwrap()
            .to_lowercase()
            .starts_with("f4")
    }));

    let log = b.meta(&tables[1]).unwrap();
    assert_eq!(log.key, browse::Key::Ctid);
    let rows = all_pages(&mut b, &log, None);
    assert_eq!(rows.len(), 250);
    assert_eq!(rows[0].cells[0].as_deref(), Some("satır 1"));
    drop(b);

    // The browsing session is read-only.
    let mut ro = p
        .connect_with(&db, Some("-c default_transaction_read_only=on"))
        .unwrap();
    assert!(ro.batch_execute("DELETE FROM log").is_err());
    drop(ro);
    drop_db(&p, &db);
}

#[test]
fn console_autocommit_and_explicit_transactions() {
    let p = require_server!();
    let db = unique("pge_sq");
    create_db(&p, &db);
    seed(&p, &db);
    let mut s = ConsoleSession::new();
    let c = Cancel::new();
    let changed = "SELECT count(*) FROM item WHERE name = 'değişti'";

    // Autocommit: visible to other sessions right away.
    let out = s
        .run(&p, &db, "UPDATE item SET name = 'değişti' WHERE id <= 12; SELECT count(*) FROM item WHERE name = 'değişti'", &[], &c)
        .unwrap();
    assert_eq!(out.summary(), "UPDATE 12, SELECT 1");
    assert_eq!(
        out.statements[1].result.as_ref().unwrap().rows[0][0].as_deref(),
        Some("12")
    );
    assert_eq!(count(&p, &db, changed), 12);

    // An explicit transaction stays open across runs on the same session.
    s.run(
        &p,
        &db,
        "BEGIN; UPDATE item SET name = 'değişti' WHERE id <= 20",
        &[],
        &c,
    )
    .unwrap();
    assert_eq!(count(&p, &db, changed), 12);
    s.run(&p, &db, "ROLLBACK", &[], &c).unwrap();
    assert_eq!(count(&p, &db, changed), 12);
    s.run(&p, &db, "BEGIN; DELETE FROM note", &[], &c).unwrap();
    s.run(&p, &db, "COMMIT", &[], &c).unwrap();
    assert_eq!(count(&p, &db, "SELECT count(*) FROM note"), 0);

    // Switching database ends an open transaction without committing it.
    s.run(
        &p,
        &db,
        "BEGIN; INSERT INTO note VALUES ('kalmaz')",
        &[],
        &c,
    )
    .unwrap();
    s.run(&p, &p.dbname, "SELECT 1", &[], &c).unwrap();
    assert_eq!(s.database(), Some(p.dbname.as_str()));
    assert_eq!(count(&p, &db, "SELECT count(*) FROM note"), 0);
    drop(s);
    drop_db(&p, &db);
}

#[test]
fn console_errors_and_database_statements() {
    let p = require_server!();
    let db = unique("pge_sf");
    create_db(&p, &db);
    seed(&p, &db);
    let mut s = ConsoleSession::new();
    let c = Cancel::new();
    // Several statements in one run form one implicit transaction on the server.
    match s.run(
        &p,
        &db,
        "DELETE FROM note; INSERT INTO item VALUES (1, 'dup')",
        &[],
        &c,
    ) {
        Err(Error::Postgres { code, .. }) => assert_eq!(code, "23505"),
        other => panic!("{other:?}"),
    }
    assert_eq!(count(&p, &db, "SELECT count(*) FROM note"), 2);
    match s.run(&p, &db, "SELECT 1;\nSELEC 2", &[], &c) {
        Err(Error::Postgres { code, position, .. }) => {
            assert_eq!(code, "42601");
            assert_eq!(position, Some(11));
        }
        other => panic!("{other:?}"),
    }
    // The session survives errors.
    assert_eq!(
        s.run(&p, &db, "SELECT 1", &[], &c).unwrap().summary(),
        "SELECT 1"
    );
    assert!(matches!(
        s.run(&p, &db, "\\dt", &[], &c),
        Err(Error::SqlRejected(_))
    ));

    // CREATE/DROP DATABASE work as single statements, as in a query tool.
    let extra = format!("{db}_x");
    s.run(&p, &p.dbname, &format!("CREATE DATABASE {extra}"), &[], &c)
        .unwrap();
    assert!(dblist::database_exists(&mut p.connect().unwrap(), &extra).unwrap());
    s.run(&p, &p.dbname, &format!("DROP DATABASE {extra}"), &[], &c)
        .unwrap();
    drop(s);
    drop_db(&p, &db);
}

#[test]
fn console_limits_rows_and_cancels() {
    let p = require_server!();
    let mut s = ConsoleSession::new();
    let out = s
        .run(
            &p,
            &p.dbname,
            "SELECT g, 'x' FROM generate_series(1, 5000) g",
            &[],
            &Cancel::new(),
        )
        .unwrap();
    let rs = out.statements[0].result.as_ref().unwrap();
    assert_eq!(rs.total_rows, 5000);
    assert_eq!(rs.rows.len(), 1000);
    assert_eq!(out.summary(), "SELECT 5000");

    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        c2.cancel();
    });
    let started = std::time::Instant::now();
    let r = s.run(&p, &p.dbname, "SELECT pg_sleep(30)", &[], &cancel);
    t.join().unwrap();
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    // Still usable after a cancel.
    assert!(
        s.run(&p, &p.dbname, "SELECT 1", &[], &Cancel::new())
            .is_ok()
    );
}

#[test]
fn console_tx_status_and_explain() {
    use pgessentials_core::console::{Rejection, TxStatus};
    let p = require_server!();
    let db = unique("pge_sx");
    create_db(&p, &db);
    seed(&p, &db);
    let mut s = ConsoleSession::new();
    let c = Cancel::new();
    let items = "SELECT count(*) FROM item";
    assert_eq!(s.tx_status().unwrap(), TxStatus::Idle);
    s.run(&p, &db, "SELECT 1", &[], &c).unwrap();
    assert_eq!(s.tx_status().unwrap(), TxStatus::Idle);

    // EXPLAIN ANALYZE runs the statement and rolls it back.
    let plan = s
        .explain(&p, &db, "DELETE FROM item;", true, &[], &c)
        .unwrap();
    assert!(
        plan.iter().any(|l| l.contains("Delete on item")),
        "{plan:?}"
    );
    assert!(
        plan.iter().any(|l| l.contains("Execution Time")),
        "{plan:?}"
    );
    assert_eq!(count(&p, &db, items), 500);
    assert_eq!(s.tx_status().unwrap(), TxStatus::Idle);

    // Inside an open transaction it rolls back only itself.
    s.run(
        &p,
        &db,
        "BEGIN; UPDATE item SET name = 'x' WHERE id = 1",
        &[],
        &c,
    )
    .unwrap();
    assert_eq!(s.tx_status().unwrap(), TxStatus::Open);
    s.explain(&p, &db, "DELETE FROM item", true, &[], &c)
        .unwrap();
    assert_eq!(s.tx_status().unwrap(), TxStatus::Open);
    s.run(&p, &db, "COMMIT", &[], &c).unwrap();
    assert_eq!(s.tx_status().unwrap(), TxStatus::Idle);
    assert_eq!(count(&p, &db, items), 500);
    assert_eq!(
        count(&p, &db, "SELECT count(*) FROM item WHERE name = 'x'"),
        1
    );

    // Plain EXPLAIN only plans; a trailing comment is fine.
    let plan = s
        .explain(
            &p,
            &db,
            "SELECT * FROM item WHERE id = 1 -- one row",
            false,
            &[],
            &c,
        )
        .unwrap();
    assert!(plan.iter().any(|l| l.contains("item")), "{plan:?}");
    assert!(!plan.iter().any(|l| l.contains("Execution Time")));

    // A failing EXPLAIN ANALYZE leaves no transaction behind.
    assert!(
        s.explain(&p, &db, "SELECT * FROM missing_table", true, &[], &c)
            .is_err()
    );
    assert_eq!(s.tx_status().unwrap(), TxStatus::Idle);
    assert!(matches!(
        s.explain(&p, &db, "SELECT 1; SELECT 2", false, &[], &c),
        Err(Error::SqlRejected(Rejection::NotSingleStatement(2)))
    ));

    // A failed statement inside a transaction leaves it failed until ROLLBACK.
    s.run(&p, &db, "BEGIN", &[], &c).unwrap();
    assert!(s.run(&p, &db, "SELECT 1/0", &[], &c).is_err());
    assert_eq!(s.tx_status().unwrap(), TxStatus::Failed);
    s.run(&p, &db, "ROLLBACK", &[], &c).unwrap();
    assert_eq!(s.tx_status().unwrap(), TxStatus::Idle);
    drop(s);
    drop_db(&p, &db);
}

#[test]
fn catalog_objects_ddl_and_details() {
    use pgessentials_core::catalog::{self, ObjectKind};
    let p = require_server!();
    let db = unique("pge_cat");
    create_db(&p, &db);
    exec(
        &p,
        &db,
        "CREATE SCHEMA \"Satış\";
         CREATE SCHEMA bos;
         CREATE TABLE \"Satış\".\"fiş*\" (id int PRIMARY KEY, toplam numeric NOT NULL DEFAULT 0 CHECK (toplam >= 0));
         CREATE TABLE \"Satış\".\"fiş\" (id int);
         CREATE INDEX fis_toplam ON \"Satış\".\"fiş*\" (toplam);
         CREATE VIEW \"Satış\".buyuk AS SELECT * FROM \"Satış\".\"fiş*\" WHERE toplam > 100;
         CREATE MATERIALIZED VIEW \"Satış\".ozet AS SELECT count(*) FROM \"Satış\".\"fiş*\";
         CREATE SEQUENCE \"Satış\".sira START 5;
         CREATE FUNCTION \"Satış\".iki(x int, y text) RETURNS int LANGUAGE sql AS 'SELECT x * 2';
         CREATE TYPE \"Satış\".renk AS ENUM ('kırmızı', 'mavi');
         CREATE DOMAIN \"Satış\".tutar AS numeric CHECK (VALUE >= 0);",
    );
    let mut c = catalog::connect(&p, &db).unwrap();
    let tree = catalog::objects(&mut c).unwrap();
    assert!(
        tree.iter()
            .any(|s| s.schema == "bos" && s.objects.is_empty())
    );
    let s = tree.iter().find(|s| s.schema == "Satış").unwrap();
    let names = |k| s.of_kind(k).map(|o| o.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(ObjectKind::Table), ["fiş", "fiş*"]);
    assert_eq!(names(ObjectKind::View), ["buyuk"]);
    assert_eq!(names(ObjectKind::MaterializedView), ["ozet"]);
    assert_eq!(names(ObjectKind::Sequence), ["sira"]);
    assert_eq!(names(ObjectKind::Function), ["iki(x integer, y text)"]);
    assert_eq!(names(ObjectKind::Type), ["renk", "tutar"]);

    let find = |k, n: &str| s.of_kind(k).find(|o| o.name == n).unwrap().clone();
    let view = catalog::ddl(&mut c, &find(ObjectKind::View, "buyuk")).unwrap();
    assert!(
        view.starts_with("CREATE OR REPLACE VIEW \"Satış\".\"buyuk\" AS"),
        "{view}"
    );
    assert!(view.contains("toplam > 100"), "{view}");
    let func = catalog::ddl(
        &mut c,
        &find(ObjectKind::Function, "iki(x integer, y text)"),
    )
    .unwrap();
    assert!(func.contains("CREATE OR REPLACE FUNCTION"), "{func}");
    let table = catalog::ddl(&mut c, &find(ObjectKind::Table, "fiş*")).unwrap();
    assert!(
        table.starts_with("CREATE TABLE \"Satış\".\"fiş*\" ("),
        "{table}"
    );
    assert!(
        table.contains("\"toplam\" numeric DEFAULT 0 NOT NULL"),
        "{table}"
    );
    assert!(table.contains("PRIMARY KEY (id)"), "{table}");
    assert!(table.contains("CREATE INDEX fis_toplam"), "{table}");
    let seq = catalog::ddl(&mut c, &find(ObjectKind::Sequence, "sira")).unwrap();
    assert!(seq.contains("START WITH 5"), "{seq}");
    let renk = catalog::ddl(&mut c, &find(ObjectKind::Type, "renk")).unwrap();
    assert!(
        renk.contains("AS ENUM (\n    'kırmızı',\n    'mavi'\n)"),
        "{renk}"
    );
    let tutar = catalog::ddl(&mut c, &find(ObjectKind::Type, "tutar")).unwrap();
    assert!(
        tutar.starts_with("CREATE DOMAIN \"Satış\".tutar AS numeric"),
        "{tutar}"
    );

    let t = find(ObjectKind::Table, "fiş*");
    let desc = catalog::describe(&mut c, &t).unwrap();
    assert!(
        desc.dependents.iter().any(|d| d.kind == "view"),
        "{:?}",
        desc.dependents
    );
    assert!(desc.properties.iter().any(|p| p.key == "owner"));
    assert!(desc.statistics.iter().any(|p| p.key == "total_size"));
    let v = catalog::describe(&mut c, &find(ObjectKind::View, "buyuk")).unwrap();
    assert!(
        v.dependencies
            .iter()
            .any(|d| d.kind == "table column" && d.name.contains("\"fiş*\"")),
        "{:?}",
        v.dependencies
    );
    assert_eq!(catalog::count_rows(&mut c, &t).unwrap(), 0);
    let hits = catalog::search(&mut c, "toplam").unwrap();
    let idx = hits
        .iter()
        .find(|h| h.object.kind == ObjectKind::Index)
        .expect("index hit");
    assert_eq!(idx.object.name, "fis_toplam");
    assert_eq!(idx.parent.as_ref().map(|p| p.oid), Some(t.oid));
    assert!(catalog::search(&mut c, "%").unwrap().is_empty());
    assert!(!catalog::roles(&mut c).unwrap().is_empty());
    assert!(!catalog::tablespaces(&mut c).unwrap().is_empty());

    let d = catalog::table_details(&mut c, t.oid).unwrap();
    assert_eq!(d.primary_key, ["id"]);
    assert!(
        d.indexes
            .iter()
            .any(|i| i.name == "fis_toplam" && !i.constraint)
    );
    let cols: Vec<_> = d
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.type_name.as_str(), c.not_null))
        .collect();
    assert_eq!(cols, [("id", "integer", true), ("toplam", "numeric", true)]);
    assert_eq!(d.columns[1].default.as_deref(), Some("0"));
    let kinds: Vec<_> = d.constraints.iter().map(|c| c.kind.as_str()).collect();
    assert!(
        kinds.contains(&"PRIMARY KEY") && kinds.contains(&"CHECK"),
        "{kinds:?}"
    );
    assert_eq!(d.indexes.len(), 2);
    assert!(d.total_bytes >= d.table_bytes + d.index_bytes - 1);
    drop(c);
    drop_db(&p, &db);
}

#[test]
fn object_actions_check_names_and_back_up_tables() {
    use pgessentials_core::catalog::{self, ObjectKind};
    use pgessentials_core::objops::{self, Action, ObjectRequest};
    let p = require_server!();
    let tools = tools_for(&p);
    let db = unique("pge_obj");
    create_db(&p, &db);
    exec(
        &p,
        &db,
        "CREATE TABLE \"Ürün x\" (id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY, ad text);
         INSERT INTO \"Ürün x\" (ad) SELECT 'a' FROM generate_series(1, 5);
         CREATE MATERIALIZED VIEW ozet AS SELECT count(*) AS n FROM \"Ürün x\";
         CREATE FUNCTION iki(x int) RETURNS int LANGUAGE sql AS 'SELECT x * 2';",
    );
    let mut c = catalog::connect(&p, &db).unwrap();
    let tree = catalog::objects(&mut c).unwrap();
    drop(c);
    let public = tree.iter().find(|s| s.schema == "public").unwrap();
    let find = |k| public.of_kind(k).next().unwrap().clone();
    let table = find(ObjectKind::Table);
    let run = |object: &catalog::DbObject, action, typed: &str, backup| {
        let req = ObjectRequest {
            database: db.clone(),
            object: object.clone(),
            action,
            typed: typed.into(),
            backup,
        };
        objops::run(&p, Some(&tools), &req, &Cancel::new(), "it", &no_progress)
    };
    let truncate = Action::Truncate {
        cascade: false,
        restart_identity: true,
    };

    // A wrong name changes nothing.
    assert!(matches!(
        run(&table, truncate, "Ürün", None),
        Err(Error::NameMismatch)
    ));
    assert_eq!(count(&p, &db, "SELECT count(*) FROM \"Ürün x\""), 5);

    // Truncate backs the table up first; the backup holds the rows.
    let dir = scratch_dir();
    let backup = BackupRequest {
        database: db.clone(),
        dir: dir.clone(),
        prefix: "it".into(),
        options: pgessentials_core::backup::BackupOptions {
            tables: vec![(table.schema.clone(), table.name.clone())],
            ..Default::default()
        },
    };
    let b = run(&table, truncate, "Ürün x", Some(backup))
        .unwrap()
        .unwrap();
    assert!(zip_sql(&b.path).contains("COPY public.\"Ürün x\""));
    assert_eq!(count(&p, &db, "SELECT count(*) FROM \"Ürün x\""), 0);

    // Refresh needs no name; the materialized view sees the empty table.
    run(
        &find(ObjectKind::MaterializedView),
        Action::RefreshMaterializedView,
        "",
        None,
    )
    .unwrap();
    assert_eq!(count(&p, &db, "SELECT n FROM ozet"), 0);

    // A routine is confirmed by its name without arguments.
    let func = find(ObjectKind::Function);
    run(&func, Action::Drop { cascade: false }, "iki", None).unwrap();
    assert_eq!(
        count(
            &p,
            &db,
            "SELECT count(*) FROM pg_proc WHERE proname = 'iki'"
        ),
        0
    );
    // The oid is gone now.
    assert!(matches!(
        run(&func, Action::Drop { cascade: false }, "iki", None),
        Err(Error::ObjectNotFound(_))
    ));

    // Without CASCADE the dependent materialized view blocks the drop.
    let plain = run(&table, Action::Drop { cascade: false }, "Ürün x", None);
    assert!(matches!(plain, Err(Error::Postgres { ref code, .. }) if code == "2BP01"));
    run(&table, Action::Drop { cascade: true }, "Ürün x", None).unwrap();
    assert_eq!(
        count(
            &p,
            &db,
            "SELECT count(*) FROM pg_class WHERE relname = 'ozet'"
        ),
        0
    );
    std::fs::remove_dir_all(&dir).unwrap();
    drop_db(&p, &db);
}

#[test]
fn activity_shows_blocking_and_stops_sessions() {
    use pgessentials_core::activity::{self, Stop};
    let p = require_server!();
    let db = unique("pge_act");
    create_db(&p, &db);
    seed(&p, &db);
    let mut holder = p.connect_to(&db).unwrap();
    holder
        .batch_execute("BEGIN; LOCK TABLE item IN ACCESS EXCLUSIVE MODE")
        .unwrap();
    let holder_pid: i32 = holder
        .query_one("SELECT pg_backend_pid()", &[])
        .unwrap()
        .get(0);
    let mut waiter = p.connect_to(&db).unwrap();
    let waiter_pid: i32 = waiter
        .query_one("SELECT pg_backend_pid()", &[])
        .unwrap()
        .get(0);
    let blocked = std::thread::spawn(move || {
        waiter
            .query_one("SELECT count(*) FROM item /* bekleyen */", &[])
            .map(|_| ())
    });

    let mut admin = p.connect_to(&db).unwrap();
    let mut found = None;
    for _ in 0..50 {
        let list = activity::sessions(&mut admin).unwrap();
        if let Some(s) = list
            .iter()
            .find(|s| s.pid == waiter_pid && !s.blocked_by.is_empty())
        {
            found = Some(s.clone());
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let s = found.expect("the waiting session is listed as blocked");
    assert_eq!(s.blocked_by, [holder_pid]);
    assert_eq!(s.wait_event_type.as_deref(), Some("Lock"));
    assert!(s.is_active());
    assert!(s.query.contains("bekleyen"));
    assert_eq!(s.database.as_deref(), Some(db.as_str()));
    let own: i32 = admin
        .query_one("SELECT pg_backend_pid()", &[])
        .unwrap()
        .get(0);
    assert!(
        !activity::sessions(&mut admin)
            .unwrap()
            .iter()
            .any(|s| s.pid == own)
    );

    let waiting = activity::locks(&mut admin, waiter_pid).unwrap();
    assert!(
        waiting
            .iter()
            .any(|l| !l.granted && l.relation.as_deref() == Some("item")),
        "{waiting:?}"
    );
    let held = activity::locks(&mut admin, holder_pid).unwrap();
    assert!(
        held.iter()
            .any(|l| l.granted && l.mode == "AccessExclusiveLock")
    );

    // Cancel fails the waiting query; the session survives.
    assert!(activity::stop(&mut admin, waiter_pid, Stop::CancelQuery).unwrap());
    let err = blocked.join().unwrap().unwrap_err();
    assert_eq!(err.code().map(|c| c.code()), Some("57014"));

    // Terminate disconnects the lock holder.
    assert!(activity::stop(&mut admin, holder_pid, Stop::Terminate).unwrap());
    assert!(holder.batch_execute("SELECT 1").is_err());
    assert!(!activity::stop(&mut admin, 999_999, Stop::Terminate).unwrap());
    drop(admin);
    drop_db(&p, &db);
}

#[test]
fn maintenance_tasks_and_cancel() {
    use pgessentials_core::maintenance::{self, Target, Task};
    let p = require_server!();
    let db = unique("pge_mt");
    create_db(&p, &db);
    seed(&p, &db);
    let c = Cancel::new();
    let table = Target::Table {
        schema: "public".into(),
        name: "item".into(),
    };
    let phases = std::sync::Mutex::new(Vec::new());
    let sink = |pr: Progress| phases.lock().unwrap().push(pr.phase);
    for task in [Task::VacuumAnalyze, Task::Analyze, Task::Reindex] {
        maintenance::run(&p, &db, task, &table, &c, &sink).unwrap();
        maintenance::run(&p, &db, task, &Target::Database, &c, &sink).unwrap();
    }
    assert!(phases.lock().unwrap().contains(&Phase::Preparing));
    assert!(
        count(
            &p,
            &db,
            "SELECT count(*) FROM pg_stat_user_tables WHERE relname = 'item' AND last_vacuum IS NOT NULL AND last_analyze IS NOT NULL"
        ) == 1
    );

    // VACUUM waits behind a lock; cancelling ends it.
    let mut holder = p.connect_to(&db).unwrap();
    holder
        .batch_execute("BEGIN; LOCK TABLE item IN ACCESS EXCLUSIVE MODE")
        .unwrap();
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(800));
        c2.cancel();
    });
    let r = maintenance::run(&p, &db, Task::VacuumAnalyze, &table, &cancel, &no_progress);
    canceller.join().unwrap();
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    drop(holder);
    drop_db(&p, &db);
}

fn zip_sql(path: &std::path::Path) -> String {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    assert_eq!(z.len(), 1);
    let mut s = String::new();
    z.by_index(0).unwrap().read_to_string(&mut s).unwrap();
    s
}

#[test]
fn partial_backups_schema_data_and_tables() {
    use pgessentials_core::backup::{BackupOptions, Content};
    let p = require_server!();
    let tools = tools_for(&p);
    let db = unique("pge_pb");
    create_db(&p, &db);
    seed(&p, &db);
    let dir = scratch_dir();
    let run = |options: BackupOptions| {
        let req = BackupRequest {
            database: db.clone(),
            dir: dir.clone(),
            prefix: "it".into(),
            options,
        };
        backup::backup(&p, &tools, &req, &Cancel::new(), "op", &no_progress).unwrap()
    };
    let schema = run(BackupOptions {
        content: Content::SchemaOnly,
        tables: vec![],
    });
    assert!(schema.path.to_string_lossy().ends_with("_schema.zip"));
    let sql = zip_sql(&schema.path);
    assert!(sql.contains("CREATE TABLE public.item"));
    assert!(!sql.contains("ürün 1"));

    let data = run(BackupOptions {
        content: Content::DataOnly,
        tables: vec![],
    });
    let sql = zip_sql(&data.path);
    assert!(!sql.contains("CREATE TABLE"));
    assert!(sql.contains("ürün 1"));

    let one = run(BackupOptions {
        content: Content::Full,
        tables: vec![("public".into(), "note".into())],
    });
    assert!(one.path.to_string_lossy().ends_with("_tables.zip"));
    let sql = zip_sql(&one.path);
    assert!(sql.contains("CREATE TABLE public.note"));
    assert!(sql.contains("şeker"));
    assert!(!sql.contains("CREATE TABLE public.item"));
    drop_db(&p, &db);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Needs `PGESSENTIALS_TEST_TLS_URL`: a TCP server with `ssl=on` and a
/// self-signed certificate.
#[test]
fn tls_modes_against_a_self_signed_server() {
    use pgessentials_core::conn::SslMode;
    let Ok(url) = std::env::var("PGESSENTIALS_TEST_TLS_URL") else {
        eprintln!("PGESSENTIALS_TEST_TLS_URL not set; skipping");
        return;
    };
    let base = ConnParams::from_conn_str(&url, "pgessentials-test").unwrap();
    let encrypted = |ssl| {
        let p = ConnParams {
            ssl,
            ..base.clone()
        };
        p.connect().map(|mut c| {
            c.query_one(
                "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
                &[],
            )
            .unwrap()
            .get::<_, bool>(0)
        })
    };
    assert!(!encrypted(SslMode::Disable).unwrap());
    assert!(encrypted(SslMode::Prefer).unwrap());
    assert!(encrypted(SslMode::Require).unwrap());
    // The certificate is not trusted by the system.
    assert!(encrypted(SslMode::VerifyFull).is_err());

    // The console session and its cancel request use the same TLS mode.
    let p = ConnParams {
        ssl: SslMode::Require,
        ..base
    };
    let mut s = ConsoleSession::new();
    let out = s
        .run(
            &p,
            &p.dbname,
            "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
            &[],
            &Cancel::new(),
        )
        .unwrap();
    assert_eq!(
        out.statements[0].result.as_ref().unwrap().rows[0][0].as_deref(),
        Some("t")
    );
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        c2.cancel();
    });
    let r = s.run(&p, &p.dbname, "SELECT pg_sleep(10)", &[], &cancel);
    t.join().unwrap();
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
}
