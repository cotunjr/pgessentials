# Kendi derlemeniz

[English](embedding.md) | **Türkçe** · [README'ye dön](../README.tr.md)

Ürünler, depoyu çatallamadan kendi markalı derlemelerini çıkarabilir: `pgessentials` crate'ine bir git etiketi üzerinden bağımlı olup bir `Profile` verin.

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

- `ConnectionDefaults::password` maskeli parola alanını doldurur (yalnız bellekte, kaydedilmez).
- `auto_connect(true)` pencere açılır açılmaz varsayılanlara bağlanır.
- `tool_dirs` istemci araç klasörü ekler (ör. programla birlikte dağıtılan araçlar).
