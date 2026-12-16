# Features

**English** | [Türkçe](features.tr.md) · [Back to README](../README.md)

## Browser tree

pgAdmin-style tree with icons: server → databases → schemas → tables, views, materialized views, functions, sequences and types → columns, constraints, indexes, triggers and partitions; extensions, login/group roles and tablespaces. Children load on expand. Filter the loaded tree, or search a whole database with Alt+Shift+S.

Every node has a right-click menu: view data, count rows, query tool, CREATE/SELECT/INSERT/UPDATE/DELETE scripts, maintenance, back up a table, refresh a materialized view, copy names or the connection URL (never the password), truncate and drop (typed-name confirmation, table backup first by default).

![Overview](screenshots/overview.png)

## Databases

- List with size, connected sessions, owner and encoding
- Create and drop; drop needs the name typed exactly and takes a backup first

## Tables

Read-only, paged on the primary key (or `ctid` when there is none), so paging stays fast on million-row tables. Filter on a column, copy a page as CSV.

![Tables](screenshots/tables.png)

## SQL query tool

Tabs, one per database. Statements run in autocommit like pgAdmin's query tool; `BEGIN` … `COMMIT` works across runs, with an open-transaction badge and Commit/Rollback buttons.

| Key | Action |
|---|---|
| F5, Ctrl/Cmd+Enter | Run the selection, or everything |
| F7 / Shift+F7 | EXPLAIN / EXPLAIN ANALYZE |
| F8 | Save the result as CSV |

Syntax highlighting, results in a grid, in-memory history.

![SQL](screenshots/sql.png)

## Object panel

Properties, SQL (DDL built from the catalog), Statistics, Dependencies and Dependents for the selected node.

![Object](screenshots/object.png)

## Server dashboard and maintenance

- Live sessions with running time, waits, blocking sessions and locks; cancel a query or terminate a session
- VACUUM (ANALYZE), ANALYZE and REINDEX for a database or a table, with progress and cancel

![Server](screenshots/server.png)

## Backup and restore

- Back up to a portable single-entry `.zip` containing plain `pg_dump` SQL; optionally schema only, data only or chosen tables
- Restore from `.zip`, `.sql` or custom-format dumps. Restore always goes into a temporary database first and is then swapped in. The live database is never overwritten; the previous one is kept as `<name>_old_<time>`.

The PostgreSQL client tools (`pg_dump`, `psql`, `pg_restore`) come with every PostgreSQL server install. They are found automatically (Windows registry, standard install folders, `PATH`); a folder can also be chosen in the app. They must be at least as new as the server.

## Connections

Saved servers and SSL modes: disable, prefer, require, verify-full.

## Privacy

Passwords, connection strings, SQL text and cell values are never written to logs. Passwords and SQL text are never saved to disk.
