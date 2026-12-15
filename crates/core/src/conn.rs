//! Connection parameters, connecting, and the environment for client tools.

use std::fmt;
use std::process::Command;
use std::str::FromStr;
use std::time::Duration;

use postgres::config::Host;
use postgres::error::SqlState;
use postgres::{Client, Config, NoTls};

use crate::error::{Error, Result};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Where and as whom to connect. The password lives in memory only and is
/// redacted from `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnParams {
    /// Host name, IP address, or (Unix) a socket directory starting with `/`.
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    /// Database used for the session that lists and manages databases.
    pub dbname: String,
    /// `application_name` shown in `pg_stat_activity`.
    pub application_name: String,
}

impl fmt::Debug for ConnParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnParams")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("dbname", &self.dbname)
            .finish()
    }
}

impl ConnParams {
    /// Parses a libpq key/value string or a `postgresql://` URL (used by the
    /// integration tests). Only the first host is used.
    pub fn from_conn_str(s: &str, application_name: &str) -> Result<Self> {
        let cfg = Config::from_str(s).map_err(|e| Error::Connection(e.to_string()))?;
        let host = match cfg.get_hosts().first() {
            Some(Host::Tcp(h)) => h.clone(),
            #[cfg(unix)]
            Some(Host::Unix(p)) => p.to_string_lossy().into_owned(),
            None => "127.0.0.1".to_string(),
        };
        let user = cfg
            .get_user()
            .map(str::to_string)
            .ok_or_else(|| Error::Connection("user missing".into()))?;
        Ok(Self {
            host,
            port: cfg.get_ports().first().copied().unwrap_or(5432),
            user,
            password: cfg
                .get_password()
                .map(|p| String::from_utf8_lossy(p).into_owned()),
            dbname: cfg.get_dbname().unwrap_or("postgres").to_string(),
            application_name: application_name.to_string(),
        })
    }

    /// True when the server runs on this machine (loopback or Unix socket).
    pub fn is_local(&self) -> bool {
        let h = self.host.trim();
        h.starts_with('/')
            || h.eq_ignore_ascii_case("localhost")
            || h.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    fn config(&self, dbname: &str) -> Config {
        Config::from(self.async_config(dbname))
    }

    /// The same settings for an async (`tokio-postgres`) connection.
    pub fn async_config(&self, dbname: &str) -> tokio_postgres::Config {
        let mut cfg = tokio_postgres::Config::new();
        cfg.host(&self.host)
            .port(self.port)
            .user(&self.user)
            .dbname(dbname)
            .application_name(&self.application_name)
            .connect_timeout(CONNECT_TIMEOUT);
        if let Some(pw) = &self.password {
            cfg.password(pw);
        }
        cfg
    }

    /// Connects to the configured database.
    pub fn connect(&self) -> Result<Client> {
        self.connect_to(&self.dbname)
    }

    /// Connects to `dbname` with the same server and credentials.
    pub fn connect_to(&self, dbname: &str) -> Result<Client> {
        self.connect_with(dbname, None)
    }

    /// Connects with extra server options (`-c name=value ...`).
    pub fn connect_with(&self, dbname: &str, options: Option<&str>) -> Result<Client> {
        let mut cfg = self.config(dbname);
        if let Some(o) = options {
            cfg.options(o);
        }
        cfg.connect(NoTls).map_err(|e| self.classify(e, dbname))
    }

    /// A maintenance database other than `avoid` (`postgres`, else `template1`).
    pub fn maintenance_db(avoid: &str) -> &'static str {
        if avoid == "postgres" {
            "template1"
        } else {
            "postgres"
        }
    }

    pub(crate) fn classify(&self, e: postgres::Error, dbname: &str) -> Error {
        if let Some(code) = e.code() {
            if *code == SqlState::INVALID_PASSWORD {
                return Error::BadPassword;
            }
            if *code == SqlState::INVALID_CATALOG_NAME {
                return Error::DatabaseNotFound(dbname.to_string());
            }
            return Error::from(e);
        }
        let text = e.to_string();
        if text.contains("password missing") {
            return Error::PasswordRequired;
        }
        let io = std::error::Error::source(&e)
            .and_then(|s| s.downcast_ref::<std::io::Error>())
            .is_some();
        if io || text.contains("timed out") || text.contains("error connecting") {
            return Error::Unreachable {
                host: self.host.clone(),
                port: self.port,
                detail: text,
            };
        }
        Error::Connection(text)
    }

    /// Adds host, port, user and `-w` to a client-tool command and passes the
    /// password through `PGPASSWORD` only. Never puts it on the command line.
    pub fn apply_to_tool(&self, cmd: &mut Command) {
        cmd.arg("-h")
            .arg(&self.host)
            .arg("-p")
            .arg(self.port.to_string())
            .arg("-U")
            .arg(&self.user)
            .arg("-w")
            .env("PGCONNECT_TIMEOUT", "10")
            .env("PGAPPNAME", &self.application_name)
            .env_remove("PGPASSWORD")
            .env_remove("PGDATABASE")
            .env_remove("PGSERVICE");
        if let Some(pw) = &self.password {
            cmd.env("PGPASSWORD", pw);
        }
    }
}

/// The server's major version (`server_version_num / 10000`).
pub fn server_major(client: &mut Client) -> Result<u32> {
    let row = client.query_one("SELECT current_setting('server_version_num')::int", &[])?;
    let num: i32 = row.get(0);
    Ok((num / 10000) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_key_value_and_url() {
        let p = ConnParams::from_conn_str("host=/tmp/s port=55448 user=me dbname=postgres", "t")
            .unwrap();
        assert_eq!(p.host, "/tmp/s");
        assert_eq!(p.port, 55448);
        assert_eq!(p.user, "me");
        assert!(p.password.is_none());
        assert!(p.is_local());

        let p = ConnParams::from_conn_str("postgresql://u:pw@10.0.0.5:5433/shop", "t").unwrap();
        assert_eq!(p.host, "10.0.0.5");
        assert_eq!(p.port, 5433);
        assert_eq!(p.password.as_deref(), Some("pw"));
        assert_eq!(p.dbname, "shop");
        assert!(!p.is_local());
    }

    #[test]
    fn debug_hides_password() {
        let p = ConnParams::from_conn_str("postgresql://u:hunter2@h/db", "t").unwrap();
        let s = format!("{p:?}");
        assert!(!s.contains("hunter2"));
    }

    #[test]
    fn tool_command_keeps_password_off_argv() {
        let p = ConnParams::from_conn_str("postgresql://u:hunter2@h:5/db", "t").unwrap();
        let mut cmd = Command::new("pg_dump");
        p.apply_to_tool(&mut cmd);
        assert!(cmd.get_args().all(|a| a != "hunter2"));
        let pw = cmd
            .get_envs()
            .find(|(k, _)| *k == "PGPASSWORD")
            .and_then(|(_, v)| v);
        assert_eq!(pw.unwrap(), "hunter2");
    }
}
