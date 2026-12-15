//! The extension API: everything a downstream build can customise.

use std::sync::Arc;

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
    pub(crate) hidden_databases: Vec<String>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            app_name: "pgessentials".into(),
            app_id: "pgessentials".into(),
            icon_png: None,
            connection_defaults: ConnectionDefaults::default(),
            hidden_databases: vec!["template0".into(), "template1".into()],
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

    /// Databases hidden from the list (replaces the default `template0`, `template1`).
    pub fn hidden_databases<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.hidden_databases = names.into_iter().map(Into::into).collect();
        self
    }
}
