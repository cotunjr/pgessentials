# Your own build

**English** | [Türkçe](embedding.tr.md) · [Back to README](../README.md)

Products can ship a branded build without forking: depend on the `pgessentials` crate through a git tag and pass a `Profile`.

```toml
[dependencies]
pgessentials = { git = "https://github.com/cotunjr/pgessentials", tag = "v0.4.0" }
```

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

- `ConnectionDefaults::password` pre-fills the masked password field (memory only, never saved).
- `auto_connect(true)` connects to the defaults as soon as the window opens.
- `tool_dirs` adds client tool folders, e.g. tools shipped next to your program.
