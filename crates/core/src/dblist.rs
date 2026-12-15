//! Listing databases.

use postgres::Client;

use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseInfo {
    pub name: String,
    /// `None` when we lack CONNECT privilege and the size cannot be read.
    pub size_bytes: Option<i64>,
    pub owner: String,
    pub encoding: String,
    /// Sessions connected to it, excluding our own.
    pub sessions: i64,
    pub allow_connections: bool,
}

/// All non-template databases except `hidden`, sorted by name.
pub fn list_databases(client: &mut Client, hidden: &[String]) -> Result<Vec<DatabaseInfo>> {
    let rows = client.query(
        "SELECT d.datname,
                CASE WHEN has_database_privilege(d.oid, 'CONNECT')
                     THEN pg_database_size(d.oid) END,
                pg_get_userbyid(d.datdba),
                pg_encoding_to_char(d.encoding),
                (SELECT count(*) FROM pg_stat_activity a
                  WHERE a.datid = d.oid AND a.pid <> pg_backend_pid()),
                d.datallowconn
           FROM pg_database d
          WHERE NOT d.datistemplate
          ORDER BY d.datname",
        &[],
    )?;
    Ok(rows
        .into_iter()
        .map(|r| DatabaseInfo {
            name: r.get(0),
            size_bytes: r.get(1),
            owner: r.get(2),
            encoding: r.get(3),
            sessions: r.get(4),
            allow_connections: r.get(5),
        })
        .filter(|d| !hidden.iter().any(|h| h == &d.name))
        .collect())
}

/// Size of one database, or `None` if it does not exist.
pub fn database_size(client: &mut Client, name: &str) -> Result<Option<i64>> {
    let row = client.query_opt(
        "SELECT pg_database_size(oid) FROM pg_database WHERE datname = $1",
        &[&name],
    )?;
    Ok(row.map(|r| r.get(0)))
}

pub fn database_exists(client: &mut Client, name: &str) -> Result<bool> {
    Ok(client
        .query_opt("SELECT 1 FROM pg_database WHERE datname = $1", &[&name])?
        .is_some())
}

/// Human-readable size: `512 B`, `1.5 MB`, ...
pub fn format_size(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes.max(0) as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes.max(0), UNITS[0])
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(5 * 1024 * 1024 * 1024), "5.0 GB");
    }
}
