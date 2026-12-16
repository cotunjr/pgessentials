use std::path::PathBuf;

/// Errors of core operations. The UI renders them in the selected language;
/// `Display` is English and is what goes into the log.
///
/// No variant carries a password, a connection string, SQL text or cell values.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid database name")]
    InvalidName,
    #[error("database {0} already exists")]
    DatabaseExists(String),
    #[error("database {0} does not exist")]
    DatabaseNotFound(String),
    #[error("the typed name does not match")]
    NameMismatch,
    #[error("password required")]
    PasswordRequired,
    #[error("password authentication failed")]
    BadPassword,
    #[error("server {host}:{port} is unreachable: {detail}")]
    Unreachable {
        host: String,
        port: u16,
        detail: String,
    },
    #[error("PostgreSQL error {code}: {message}")]
    Postgres {
        code: String,
        message: String,
        /// 1-based character position in the submitted text, when PostgreSQL reports one.
        position: Option<u32>,
    },
    #[error("connection error: {0}")]
    Connection(String),
    #[error("PostgreSQL client tools (pg_dump, psql, pg_restore) were not found")]
    ToolsMissing,
    #[error("client tools {tools} are older than server {server}")]
    ToolsTooOld { tools: u32, server: u32 },
    #[error("{tool} failed with exit code {code:?}")]
    ToolFailed {
        tool: &'static str,
        code: Option<i32>,
        stderr_tail: String,
    },
    #[error("cancelled")]
    Cancelled,
    #[error("not enough free space in {path}: {needed} bytes needed, {available} available")]
    NotEnoughSpace {
        path: PathBuf,
        needed: u64,
        available: u64,
    },
    #[error("invalid backup archive: {0}")]
    Archive(#[from] ArchiveProblem),
    #[error("the restored database has no user tables")]
    RestoreEmpty,
    #[error("swap failed; {target} is unchanged: {message}")]
    SwapFailed { target: String, message: String },
    #[error("swap failed and could not be reverted; the original database is {old}: {message}")]
    SwapRevertFailed { old: String, message: String },
    #[error("SQL rejected")]
    SqlRejected(crate::console::Rejection),
    #[error("object {0} no longer exists or was renamed")]
    ObjectNotFound(String),
    #[error("not supported for this object")]
    Unsupported,
    #[error("another operation is running")]
    Busy,
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why a backup archive was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArchiveProblem {
    #[error("not a zip file")]
    NotZip,
    #[error("the archive is empty")]
    NoEntries,
    #[error("the archive has {0} entries; exactly one is expected")]
    MultipleEntries(usize),
    #[error("entry {0} is not a .sql file")]
    NotSql(String),
    #[error("entry {0} is empty")]
    EmptyEntry(String),
    #[error("verification failed")]
    VerifyFailed,
}

impl Error {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Error::Io {
            context: context.into(),
            source,
        }
    }

    /// Short event-friendly classification used in log context.
    pub fn kind(&self) -> &'static str {
        match self {
            Error::InvalidName => "invalid_name",
            Error::DatabaseExists(_) => "database_exists",
            Error::DatabaseNotFound(_) => "database_not_found",
            Error::NameMismatch => "name_mismatch",
            Error::PasswordRequired => "password_required",
            Error::BadPassword => "bad_password",
            Error::Unreachable { .. } => "unreachable",
            Error::Postgres { .. } => "postgres",
            Error::Connection(_) => "connection",
            Error::ToolsMissing => "tools_missing",
            Error::ToolsTooOld { .. } => "tools_too_old",
            Error::ToolFailed { .. } => "tool_failed",
            Error::Cancelled => "cancelled",
            Error::NotEnoughSpace { .. } => "not_enough_space",
            Error::Archive(_) => "archive",
            Error::RestoreEmpty => "restore_empty",
            Error::SwapFailed { .. } => "swap_failed",
            Error::SwapRevertFailed { .. } => "swap_revert_failed",
            Error::SqlRejected(_) => "sql_rejected",
            Error::ObjectNotFound(_) => "object_not_found",
            Error::Unsupported => "unsupported",
            Error::Busy => "busy",
            Error::Io { .. } => "io",
        }
    }

    /// The SQLSTATE, when the error came from the server.
    pub fn sqlstate(&self) -> Option<&str> {
        match self {
            Error::Postgres { code, .. } => Some(code),
            _ => None,
        }
    }
}

impl From<postgres::Error> for Error {
    fn from(e: postgres::Error) -> Self {
        if let Some(db) = e.as_db_error() {
            let position = match db.position() {
                Some(postgres::error::ErrorPosition::Original(p)) => Some(*p),
                _ => None,
            };
            return Error::Postgres {
                code: db.code().code().to_string(),
                message: db.message().to_string(),
                position,
            };
        }
        Error::Connection(e.to_string())
    }
}
