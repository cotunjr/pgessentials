//! Server dashboard: live sessions from `pg_stat_activity`, their locks, and
//! cancelling or terminating a backend. Query texts are returned for display
//! only and never logged.

use postgres::Client;

use crate::error::{Error, Result};
use crate::log;

const SOURCE: &str = "activity";

#[derive(Debug, Clone, PartialEq)]
pub struct SessionActivity {
    pub pid: i32,
    pub database: Option<String>,
    pub user: Option<String>,
    pub application: String,
    /// Client address; `None` for a Unix socket.
    pub client: Option<String>,
    /// `active`, `idle`, `idle in transaction`, ...
    pub state: Option<String>,
    pub wait_event_type: Option<String>,
    pub wait_event: Option<String>,
    /// Seconds since the current (or last) query started.
    pub query_seconds: Option<f64>,
    /// Seconds since the open transaction started.
    pub xact_seconds: Option<f64>,
    /// The current or last query; for display only.
    pub query: String,
    /// Sessions this one waits for.
    pub blocked_by: Vec<i32>,
}

impl SessionActivity {
    pub fn is_active(&self) -> bool {
        self.state.as_deref() == Some("active")
    }

    /// `Lock: relation`, or empty when not waiting.
    pub fn wait(&self) -> String {
        match (&self.wait_event_type, &self.wait_event) {
            (Some(t), Some(e)) => format!("{t}: {e}"),
            (Some(t), None) => t.clone(),
            _ => String::new(),
        }
    }
}

/// Client sessions other than the caller's own, longest-running first.
pub fn sessions(client: &mut Client) -> Result<Vec<SessionActivity>> {
    let rows = client.query(
        "SELECT a.pid, a.datname::text, a.usename::text, coalesce(a.application_name, ''),
                host(a.client_addr), a.state, a.wait_event_type, a.wait_event,
                CASE WHEN a.query_start IS NOT NULL
                     THEN extract(epoch FROM clock_timestamp() - a.query_start)::float8 END,
                CASE WHEN a.xact_start IS NOT NULL
                     THEN extract(epoch FROM clock_timestamp() - a.xact_start)::float8 END,
                coalesce(a.query, ''), pg_blocking_pids(a.pid)
           FROM pg_stat_activity a
          WHERE a.backend_type = 'client backend' AND a.pid <> pg_backend_pid()
          ORDER BY (a.state = 'active') DESC, a.query_start NULLS LAST, a.pid",
        &[],
    )?;
    Ok(rows
        .iter()
        .map(|r| SessionActivity {
            pid: r.get(0),
            database: r.get(1),
            user: r.get(2),
            application: r.get(3),
            client: r.get(4),
            state: r.get(5),
            wait_event_type: r.get(6),
            wait_event: r.get(7),
            query_seconds: r.get(8),
            xact_seconds: r.get(9),
            query: r.get(10),
            blocked_by: r.get(11),
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockInfo {
    pub locktype: String,
    /// Relation name when it is in the current database, else its oid.
    pub relation: Option<String>,
    pub mode: String,
    pub granted: bool,
}

/// Locks held or awaited by `pid`, waiting ones first.
pub fn locks(client: &mut Client, pid: i32) -> Result<Vec<LockInfo>> {
    let rows = client.query(
        "SELECT l.locktype, CASE WHEN l.relation IS NOT NULL THEN
                    CASE WHEN l.database = (SELECT oid FROM pg_database
                                             WHERE datname = current_database())
                         THEN l.relation::regclass::text ELSE l.relation::text END END,
                l.mode, l.granted
           FROM pg_locks l
          WHERE l.pid = $1 AND l.locktype NOT IN ('virtualxid')
          ORDER BY l.granted, l.locktype, 2",
        &[&pid],
    )?;
    Ok(rows
        .iter()
        .map(|r| LockInfo {
            locktype: r.get(0),
            relation: r.get(1),
            mode: r.get(2),
            granted: r.get(3),
        })
        .collect())
}

/// How to stop another session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// `pg_cancel_backend`: the running query fails, the session stays.
    CancelQuery,
    /// `pg_terminate_backend`: the session is disconnected.
    Terminate,
}

/// Cancels the query of, or terminates, session `pid`. `false` when the
/// server found no such session.
pub fn stop(client: &mut Client, pid: i32, how: Stop) -> Result<bool> {
    let (sql, event) = match how {
        Stop::CancelQuery => ("SELECT pg_cancel_backend($1)", "SESSION_CANCEL"),
        Stop::Terminate => ("SELECT pg_terminate_backend($1)", "SESSION_TERMINATE"),
    };
    let result = client
        .query_one(sql, &[&pid])
        .map(|r| r.get::<_, bool>(0))
        .map_err(Error::from);
    match &result {
        Ok(found) => log::info(SOURCE, event)
            .ctx("pid", pid)
            .ctx("found", *found)
            .write(),
        Err(e) => log::warn(SOURCE, event).ctx("pid", pid).err(e).write(),
    }
    result
}

/// `0.4s`, `12s`, `3m 05s`, `2h 01m`.
pub fn format_seconds(secs: f64) -> String {
    if secs < 10.0 {
        return format!("{secs:.1}s");
    }
    let s = secs as u64;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(format_seconds(0.04), "0.0s");
        assert_eq!(format_seconds(0.44), "0.4s");
        assert_eq!(format_seconds(12.7), "12s");
        assert_eq!(format_seconds(185.0), "3m 05s");
        assert_eq!(format_seconds(7265.0), "2h 01m");
    }

    #[test]
    fn wait_text() {
        let mut s = SessionActivity {
            pid: 1,
            database: None,
            user: None,
            application: String::new(),
            client: None,
            state: Some("active".into()),
            wait_event_type: None,
            wait_event: None,
            query_seconds: None,
            xact_seconds: None,
            query: String::new(),
            blocked_by: vec![],
        };
        assert_eq!(s.wait(), "");
        assert!(s.is_active());
        s.wait_event_type = Some("Lock".into());
        s.wait_event = Some("relation".into());
        assert_eq!(s.wait(), "Lock: relation");
    }
}
