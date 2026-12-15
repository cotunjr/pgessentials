//! `config.toml` in the OS config directory: recent connection fields and UI
//! choices. Never the password.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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
}
