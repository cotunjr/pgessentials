# pgessentials

The PostgreSQL essentials, without pgAdmin: one small executable for Windows, macOS and Linux.

- List databases with size, connected sessions, owner and encoding
- Create and drop databases (typed-name confirmation, automatic backup before drop)
- Back up to a portable single-entry `.zip` containing plain `pg_dump` SQL
- Restore safely from `.zip`, `.sql` or custom-format dumps: always into a temporary database first, then swapped in. The live database is never overwritten; the previous one is kept as `<name>_old_<time>`.
- Browse tables read-only, paged on the primary key, fast on million-row tables
- SQL query tool: statements run in autocommit like pgAdmin's query tool; `BEGIN` … `COMMIT` works across runs

Passwords, connection strings, SQL text and cell values are never written to logs or disk.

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

## Your own build

Products can ship a branded build without forking: depend on the `pgessentials` crate through a git tag and pass a `Profile`.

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
            .sql_rules([SqlRule::forbid_prefix(&["TRUNCATE"], Text::new("TRUNCATE is disabled.", "TRUNCATE kapalı."))]),
    );
}
```

## Türkçe

pgAdmin kurmadan PostgreSQL'in temel işleri, tek ve küçük bir exe ile: veritabanlarını listeleme, oluşturma, silme (önce otomatik yedek), tek dosyalık `.zip` yedek alma, güvenli geri yükleme (önce geçici veritabanına yüklenir, eski veritabanı `_old_` adıyla saklanır), tabloya salt-okunur bakma ve pgAdmin sorgu aracı gibi SQL çalıştırma. Arayüz Türkçe ve İngilizce.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
