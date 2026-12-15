# pgessentials

The PostgreSQL essentials, without pgAdmin: one small executable for Windows, macOS and Linux.

- List databases with size and connected sessions
- Create and drop databases (typed-name confirmation, automatic backup before drop)
- Back up to a portable single-entry `.zip` containing plain `pg_dump` SQL
- Restore safely: always into a temporary database first, then swapped in. The live database is never overwritten.
- Browse tables read-only, paged, fast on million-row tables
- SQL console where every run is one transaction: **Try** rolls back, **Commit** keeps it

Passwords, SQL text and cell values are never written to logs or disk.

> Status: **in development**.

## Türkçe

pgAdmin kurmadan PostgreSQL'in temel işleri, tek ve küçük bir exe ile: veritabanlarını listeleme, oluşturma, silme, yedek alma, güvenli geri yükleme, tabloya salt-okunur bakma ve tek transaction içinde SQL çalıştırma. Arayüz Türkçe ve İngilizce.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
