//! Integration tests against a real server. They run only when
//! `PGESSENTIALS_TEST_URL` is set (libpq key/value string or URL) and skip
//! otherwise. The user needs CREATEDB.

use pgessentials_core::ConnParams;
use pgessentials_core::dblist;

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
