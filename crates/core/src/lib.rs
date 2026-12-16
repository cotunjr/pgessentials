//! pgessentials-core: everything except the UI.
//!
//! Discovery of servers and client tools, connections, database operations,
//! the backup archive format, the SQL console and the JSON-lines log.
//! Every function here is blocking; the UI calls them from worker threads.

pub mod activity;
pub mod archive;
pub mod backup;
pub mod browse;
pub mod cancel;
pub mod catalog;
pub mod config;
pub mod conn;
pub mod console;
pub mod dblist;
pub mod dbops;
pub mod discovery;
pub mod error;
pub mod ident;
pub mod log;
pub mod maintenance;
pub mod objops;
pub mod process;
pub mod progress;
pub mod restore;
pub mod script;
pub mod text;
pub mod worker;

pub use cancel::Cancel;
pub use conn::ConnParams;
pub use error::{Error, Result};
pub use text::Text;
