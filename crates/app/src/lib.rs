//! pgessentials: a small desktop tool for everyday PostgreSQL chores.
//!
//! The generic tool is `pgessentials::run(Profile::default())`. A downstream
//! product ships its own build by depending on this crate (through a git
//! tag) and passing a customised [`Profile`].

mod i18n;
mod profile;
mod ui;

pub use pgessentials_core as core;
pub use pgessentials_core::Text;
pub use pgessentials_core::conn::SslMode;
pub use pgessentials_core::console::{SqlRule, Statement as SqlStatement};
pub use postgres;
pub use profile::{BackupDirFn, ConnectionDefaults, Profile};

/// Opens the main window and runs until it is closed.
pub fn run(profile: Profile) {
    ui::run(profile, false);
}

/// Opens the window, waits for the first rendered frame and exits with code
/// 0, or with 1 when the window could not be created. Used by CI to check the
/// renderer on machines without a GPU driver.
pub fn run_smoke_test(profile: Profile) {
    ui::run(profile, true);
}
