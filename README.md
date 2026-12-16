# pgessentials

**English** | [Türkçe](README.tr.md)

The PostgreSQL essentials, without pgAdmin: one small executable for Windows, macOS and Linux.

- List databases with size, connected sessions, owner and encoding
- Create and drop databases (typed-name confirmation, automatic backup before drop)
- Back up to a portable single-entry `.zip` containing plain `pg_dump` SQL; optionally schema only, data only or chosen tables
- Restore safely from `.zip`, `.sql` or custom-format dumps: always into a temporary database first, then swapped in. The live database is never overwritten; the previous one is kept as `<name>_old_<time>`.
- Browse tables read-only, paged on the primary key, fast on million-row tables
- SQL query tool in tabs, one per database: statements run in autocommit like pgAdmin's query tool; `BEGIN` … `COMMIT` works across runs, with an open-transaction badge and Commit/Rollback buttons. F5 or Ctrl/Cmd+Enter runs the selection (or everything), F7 / Shift+F7 explains, F8 saves the result as CSV; syntax highlighting, results in a grid, in-memory history
- pgAdmin-style browser tree with icons: server → databases → schemas → tables, views, materialized views, functions, sequences and types → columns, constraints, indexes, triggers and partitions; extensions, login/group roles and tablespaces. Children load on expand; filter the loaded tree or search a whole database (Alt+Shift+S)
- Right-click menus on every node: view data, count rows, query tool, CREATE/SELECT/INSERT/UPDATE/DELETE scripts, maintenance, back up a table, refresh a materialized view, copy names or the connection URL (never the password), truncate and drop (typed-name confirmation, table backup first by default)
- Object panel: Properties, SQL (DDL built from the catalog), Statistics, Dependencies and Dependents
- Server dashboard: live sessions with running time, waits, blocking sessions and locks; cancel a query or terminate a session
- Maintenance: VACUUM (ANALYZE), ANALYZE and REINDEX for a database or a table, with progress and cancel
- Saved servers and SSL modes (disable, prefer, require, verify-full)

Passwords, connection strings, SQL text and cell values are never written to logs. Passwords and SQL text are never saved to disk.

![Overview](docs/screenshots/overview.png)
![Tables](docs/screenshots/tables.png)
![SQL](docs/screenshots/sql.png)

## Download

Get the archive for your system from [Releases](https://github.com/cotunjr/pgessentials/releases) and check it against `SHA256SUMS`.

- **Windows:** the exe is not code-signed yet, so SmartScreen may warn on first start: choose *More info → Run anyway*. It runs without administrator rights.
- **macOS:** unsigned; on first start right-click the binary and choose *Open*.
- **Linux:** needs Vulkan. On machines without a GPU driver (VMs), install Mesa's software driver (`mesa-vulkan-drivers`, lavapipe).

Backup and restore use the PostgreSQL client tools (`pg_dump`, `psql`, `pg_restore`), which come with every PostgreSQL server install. They are found automatically (Windows registry, standard install folders, `PATH`); a folder can also be chosen in the app. They must be at least as new as the server.

## Build

```sh
cargo build --release -p pgessentials
cargo test
# integration tests against a server where the user may create databases:
PGESSENTIALS_TEST_URL="host=127.0.0.1 port=5432 user=postgres dbname=postgres" cargo test -p pgessentials-core --test integration
```

Windows release builds embed D3D11 shaders compiled by `fxc.exe`, which runs only on Windows. To cross-compile from macOS or Linux (`cargo xwin build --release`), unpack `gpui_renderer_d3d11-<version>-shaders.zip` from a release (the version must match `gpui_renderer_d3d11` in your `Cargo.lock`) and set `GPUI_SHADERS_DIR` to that folder.

## Your own build

Products can ship a branded build without forking: depend on the `pgessentials` crate through a git tag and pass a `Profile`. `ConnectionDefaults::password` pre-fills the masked password field (memory only, never saved); `auto_connect(true)` connects to the defaults as soon as the window opens; `tool_dirs` adds client tool folders, e.g. tools shipped next to your program.

```rust
use pgessentials::{ConnectionDefaults, Profile, SqlRule, Text};

fn main() {
    pgessentials::run(
        Profile::new()
            .app_name("My DB Tool")
            .app_id("my-db-tool")
            .connection_defaults(ConnectionDefaults { port: Some(5433), ..Default::default() })
            .backup_prefix("mytool")
            .guarded_processes(["MyApp.exe"])
            .tool_dirs(["pg/bin"])
            .auto_connect(true)
            .ssl_mode(pgessentials::SslMode::Require)
            .sql_rules([SqlRule::forbid_prefix(&["TRUNCATE"], Text::new("TRUNCATE is disabled.", "TRUNCATE kapalı."))]),
    );
}
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
