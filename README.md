# pgessentials

**English** | [Türkçe](README.tr.md)

The PostgreSQL essentials without pgAdmin: one small executable for Windows, macOS and Linux.

- Browse servers, databases, schemas and objects in a pgAdmin-style tree
- Run SQL in tabs, with real transactions, EXPLAIN and CSV export
- Back up to a portable `.zip` and restore safely: never over the live database
- Browse tables read-only, fast on million-row tables
- Watch sessions and locks, cancel queries, run VACUUM / ANALYZE / REINDEX

![Overview](docs/screenshots/overview.png)

## Download

Get the archive for your system from [Releases](https://github.com/cotunjr/pgessentials/releases) and check it against `SHA256SUMS`.

- **Windows:** not code-signed yet; if SmartScreen warns, choose *More info → Run anyway*. No administrator rights needed.
- **macOS:** unsigned; on first start right-click the binary and choose *Open*.
- **Linux:** needs Vulkan (`mesa-vulkan-drivers` on machines without a GPU driver).

Backup and restore use `pg_dump`, `psql` and `pg_restore` from any PostgreSQL install; they are found automatically.

## Documentation

- [Features](docs/features.md): everything the app does, safety rules, screenshots
- [Building](docs/building.md): build, tests, cross-compiling for Windows
- [Your own build](docs/embedding.md): ship a branded build with a `Profile`

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
