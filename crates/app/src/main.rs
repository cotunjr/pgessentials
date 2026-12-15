#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let profile = pgessentials::Profile::default();
    if std::env::args().any(|a| a == "--smoke-test") {
        pgessentials::run_smoke_test(profile);
    } else {
        pgessentials::run(profile);
    }
}
