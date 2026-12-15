//! `config.toml` in the OS config directory: recent connection fields and UI
//! choices. Never the password.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::conn::SslMode;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub database: Option<String>,
    /// `"en"` or `"tr"`; `None` follows the OS locale.
    pub language: Option<String>,
    pub last_backup_dir: Option<PathBuf>,
    /// Client tools folder chosen in the UI.
    pub tools_dir: Option<PathBuf>,
    pub ssl: Option<SslMode>,
    /// Saved servers, sorted by name. Never a password.
    pub servers: Vec<ServerProfile>,
}

/// A saved server: everything needed to connect except the password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerProfile {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    #[serde(default)]
    pub ssl: SslMode,
}

impl Config {
    pub fn server(&self, name: &str) -> Option<&ServerProfile> {
        self.servers.iter().find(|s| s.name == name)
    }

    /// Adds `profile`, replacing a saved server of the same name.
    pub fn upsert_server(&mut self, profile: ServerProfile) {
        self.servers.retain(|s| s.name != profile.name);
        self.servers.push(profile);
        self.servers.sort_by(|a, b| a.name.cmp(&b.name));
    }

    pub fn remove_server(&mut self, name: &str) -> bool {
        let before = self.servers.len();
        self.servers.retain(|s| s.name != name);
        self.servers.len() != before
    }
}

/// `<OS config dir>/<app_id>/config.toml`.
pub fn path(app_id: &str) -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join(app_id).join("config.toml"))
}

impl Config {
    /// Reads the file; a missing or unreadable file gives the defaults.
    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("pge_cfg_{}", crate::log::new_operation_id()));
        let p = dir.join("config.toml");
        assert_eq!(Config::load_from(&p), Config::default());
        let c = Config {
            host: Some("10.0.0.2".into()),
            port: Some(5433),
            user: Some("postgres".into()),
            language: Some("tr".into()),
            ..Config::default()
        };
        c.save_to(&p).unwrap();
        assert_eq!(Config::load_from(&p), c);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn server(name: &str, host: &str) -> ServerProfile {
        ServerProfile {
            name: name.into(),
            host: host.into(),
            port: 5432,
            user: "postgres".into(),
            database: "postgres".into(),
            ssl: SslMode::Require,
        }
    }

    #[test]
    fn saved_servers() {
        let mut c = Config::default();
        c.upsert_server(server("şube", "10.0.0.9"));
        c.upsert_server(server("merkez", "10.0.0.1"));
        c.upsert_server(server("şube", "10.0.0.10"));
        let names: Vec<&str> = c.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["merkez", "şube"]);
        assert_eq!(c.server("şube").unwrap().host, "10.0.0.10");
        assert!(c.remove_server("merkez"));
        assert!(!c.remove_server("merkez"));

        let dir = std::env::temp_dir().join(format!("pge_cfg_{}", crate::log::new_operation_id()));
        let p = dir.join("config.toml");
        c.ssl = Some(SslMode::VerifyFull);
        c.save_to(&p).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.to_lowercase().contains("password"));
        assert!(text.contains("verify-full"));
        assert_eq!(Config::load_from(&p), c);
        // Files written before saved servers existed still load.
        std::fs::write(&p, "host = \"h\"\nport = 1\n").unwrap();
        let old = Config::load_from(&p);
        assert_eq!(old.host.as_deref(), Some("h"));
        assert!(old.servers.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
