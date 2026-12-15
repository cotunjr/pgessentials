//! The extension API: everything a downstream build can customise.

use std::path::PathBuf;
use std::sync::Arc;

use pgessentials_core::conn::SslMode;
use pgessentials_core::console::SqlRule;

/// Reads the backup folder from the selected database. Receives a connection
/// to that database and its name; `None` falls back to the other sources.
/// Runs on a worker thread.
pub type BackupDirFn = Arc<dyn Fn(&mut postgres::Client, &str) -> Option<PathBuf> + Send + Sync>;

/// Values that pre-fill the connection form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionDefaults {
    pub host: String,
    /// `None` uses the discovered port (Windows registry), else 5432.
    pub port: Option<u16>,
    pub user: String,
    pub database: String,
}

impl Default for ConnectionDefaults {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: None,
            user: "postgres".into(),
            database: "postgres".into(),
        }
    }
}

/// Branding and behaviour of one build. Start from [`Profile::default`] and
/// change what you need with the builder methods.
#[derive(Clone)]
pub struct Profile {
    pub(crate) app_name: String,
    pub(crate) app_id: String,
    pub(crate) icon_png: Option<Arc<[u8]>>,
    pub(crate) connection_defaults: ConnectionDefaults,
    pub(crate) backup_dir: Option<PathBuf>,
    pub(crate) backup_dir_fn: Option<BackupDirFn>,
    pub(crate) backup_prefix: String,
    pub(crate) guarded_processes: Vec<String>,
    pub(crate) hidden_databases: Vec<String>,
    pub(crate) sql_rules: Vec<SqlRule>,
    pub(crate) ssl_mode: SslMode,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            app_name: "pgessentials".into(),
            app_id: "pgessentials".into(),
            icon_png: None,
            connection_defaults: ConnectionDefaults::default(),
            backup_dir: None,
            backup_dir_fn: None,
            backup_prefix: "pgessentials".into(),
            guarded_processes: Vec::new(),
            hidden_databases: vec!["template0".into(), "template1".into()],
            sql_rules: Vec::new(),
            ssl_mode: SslMode::Prefer,
        }
    }
}

impl Profile {
    pub fn new() -> Self {
        Self::default()
    }

    /// Window title.
    pub fn app_name(mut self, name: impl Into<String>) -> Self {
        self.app_name = name.into();
        self
    }

    /// Name of the config and log directories and of the log files.
    pub fn app_id(mut self, id: impl Into<String>) -> Self {
        self.app_id = id.into();
        self
    }

    /// PNG window icon (used where the platform takes a runtime icon, X11).
    pub fn icon_png(mut self, png: impl Into<Arc<[u8]>>) -> Self {
        self.icon_png = Some(png.into());
        self
    }

    pub fn connection_defaults(mut self, defaults: ConnectionDefaults) -> Self {
        self.connection_defaults = defaults;
        self
    }

    /// Default backup folder (otherwise `<Documents>/<app_id>/backups`).
    pub fn backup_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.backup_dir = Some(dir.into());
        self
    }

    /// Callback that reads the backup folder from the selected database.
    /// Used unless the user picked a folder in this session.
    pub fn backup_dir_from_database(
        mut self,
        f: impl Fn(&mut postgres::Client, &str) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        self.backup_dir_fn = Some(Arc::new(f));
        self
    }

    /// Backup file name prefix: `<prefix>_<db>_<yyyyMMdd_HHmmss>.zip`.
    pub fn backup_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.backup_prefix = prefix.into();
        self
    }

    /// Process names (with or without `.exe`, case-insensitive) that trigger a
    /// "close it first" warning before drop and restore.
    pub fn guarded_processes<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.guarded_processes = names.into_iter().map(Into::into).collect();
        self
    }

    /// Databases hidden from the list (replaces the default `template0`, `template1`).
    pub fn hidden_databases<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.hidden_databases = names.into_iter().map(Into::into).collect();
        self
    }

    /// Extra SQL console checks on top of the built-in ones.
    pub fn sql_rules(mut self, rules: impl IntoIterator<Item = SqlRule>) -> Self {
        self.sql_rules = rules.into_iter().collect();
        self
    }

    /// SSL mode preselected until the user picks one (default `Prefer`).
    pub fn ssl_mode(mut self, mode: SslMode) -> Self {
        self.ssl_mode = mode;
        self
    }

    /// The configured or default backup folder.
    pub(crate) fn default_backup_dir(&self) -> PathBuf {
        self.backup_dir.clone().unwrap_or_else(|| {
            dirs::document_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(std::env::temp_dir)
                .join(&self.app_id)
                .join("backups")
        })
    }
}
