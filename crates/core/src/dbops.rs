//! Database-level statements. Names are always quoted with
//! [`ident::quote_ident`]; none of these run inside a transaction.

use std::thread;
use std::time::Duration;

use postgres::Client;
use postgres::error::SqlState;

use crate::conn::ConnParams;
use crate::error::{Error, Result};
use crate::ident::quote_ident;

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
