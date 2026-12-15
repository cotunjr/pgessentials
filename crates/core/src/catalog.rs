//! Object explorer: schemas and their objects, object DDL and table details.
//! Read-only; catalog queries run on a read-only connection.

use std::process::Command;

use postgres::Client;

use crate::cancel::Cancel;
use crate::conn::ConnParams;
use crate::discovery::ClientTools;
use crate::error::{Error, Result};
use crate::ident::{self, quote_ident};
use crate::process;

/// Kinds shown in the explorer, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectKind {
    Table,
    View,
    MaterializedView,
    Function,
    Sequence,
    Index,
}

impl ObjectKind {
    pub const ALL: [ObjectKind; 6] = [
        ObjectKind::Table,
        ObjectKind::View,
        ObjectKind::MaterializedView,
        ObjectKind::Function,
        ObjectKind::Sequence,
        ObjectKind::Index,
    ];

    /// From the code the object query returns (`pg_class.relkind`, or `F`
    /// for routines).
    pub fn from_code(code: &str) -> Option<Self> {
        Some(match code {
            "r" | "p" | "f" => ObjectKind::Table,
            "v" => ObjectKind::View,
            "m" => ObjectKind::MaterializedView,
            "S" => ObjectKind::Sequence,
            "i" | "I" => ObjectKind::Index,
            "F" => ObjectKind::Function,
            _ => return None,
        })
    }

    /// Whether the DDL comes from `pg_dump` (tables, sequences) rather than a
    /// `pg_get_*def` function.
    pub fn ddl_from_dump(self) -> bool {
        matches!(self, ObjectKind::Table | ObjectKind::Sequence)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DbObject {
    pub oid: u32,
    pub schema: String,
    /// Routines include their argument types: `f(integer, text)`.
    pub name: String,
    pub kind: ObjectKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaObjects {
    pub schema: String,
    /// Sorted by kind, then name.
    pub objects: Vec<DbObject>,
}

impl SchemaObjects {
    pub fn of_kind(&self, kind: ObjectKind) -> impl Iterator<Item = &DbObject> {
        self.objects.iter().filter(move |o| o.kind == kind)
    }
}

/// Groups objects under their schemas. Every schema in `schemas` appears,
/// even without objects; objects are sorted by kind, then name.
pub fn group_by_schema(schemas: Vec<String>, mut objects: Vec<DbObject>) -> Vec<SchemaObjects> {
    objects.sort_by(|a, b| (&a.schema, a.kind, &a.name).cmp(&(&b.schema, b.kind, &b.name)));
    let mut out: Vec<SchemaObjects> = schemas
        .into_iter()
        .map(|schema| SchemaObjects {
            schema,
            objects: Vec::new(),
        })
        .collect();
    for o in objects {
        match out.iter_mut().find(|s| s.schema == o.schema) {
            Some(s) => s.objects.push(o),
            None => out.push(SchemaObjects {
                schema: o.schema.clone(),
                objects: vec![o],
            }),
        }
    }
    out.sort_by(|a, b| a.schema.cmp(&b.schema));
    out
}

/// A read-only connection for catalog queries.
pub fn connect(params: &ConnParams, database: &str) -> Result<Client> {
    params.connect_with(
        database,
        Some("-c default_transaction_read_only=on -c statement_timeout=30s"),
    )
}

const USER_SCHEMA: &str = "n.nspname NOT IN ('pg_catalog', 'information_schema')
    AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%'";

/// Schemas and their tables, views, functions, sequences and indexes,
/// without system schemas and objects that belong to extensions.
pub fn objects(client: &mut Client) -> Result<Vec<SchemaObjects>> {
    let schemas: Vec<String> = client
        .query(
            &format!(
                "SELECT n.nspname::text FROM pg_namespace n
                  WHERE {USER_SCHEMA}
                    AND NOT EXISTS (SELECT 1 FROM pg_depend d
                                     WHERE d.classid = 'pg_namespace'::regclass
                                       AND d.objid = n.oid AND d.deptype = 'e')
                  ORDER BY 1"
            ),
            &[],
        )?
        .iter()
        .map(|r| r.get(0))
        .collect();
    let rows = client.query(
        &format!(
            "SELECT n.nspname::text, c.relname::text, c.relkind::text, c.oid
               FROM pg_class c
               JOIN pg_namespace n ON n.oid = c.relnamespace
              WHERE c.relkind IN ('r', 'p', 'f', 'v', 'm', 'S', 'i', 'I')
                AND NOT c.relispartition
                AND {USER_SCHEMA}
                AND NOT EXISTS (SELECT 1 FROM pg_depend d
                                 WHERE d.classid = 'pg_class'::regclass
                                   AND d.objid = c.oid AND d.deptype = 'e')
             UNION ALL
             SELECT n.nspname::text,
                    p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')',
                    'F', p.oid
               FROM pg_proc p
               JOIN pg_namespace n ON n.oid = p.pronamespace
              WHERE p.prokind IN ('f', 'p')
                AND {USER_SCHEMA}
                AND NOT EXISTS (SELECT 1 FROM pg_depend d
                                 WHERE d.classid = 'pg_proc'::regclass
                                   AND d.objid = p.oid AND d.deptype = 'e')"
        ),
        &[],
    )?;
    let objects = rows
        .iter()
        .filter_map(|r| {
            Some(DbObject {
                schema: r.get(0),
                name: r.get(1),
                kind: ObjectKind::from_code(r.get(2))?,
                oid: r.get(3),
            })
        })
        .collect();
    Ok(group_by_schema(schemas, objects))
}

/// `CREATE VIEW` / `CREATE MATERIALIZED VIEW` from `pg_get_viewdef` output.
pub fn view_ddl(schema: &str, name: &str, materialized: bool, definition: &str) -> String {
    let body = definition.trim().trim_end_matches(';').trim_end();
    let what = if materialized {
        "MATERIALIZED VIEW"
    } else {
        "OR REPLACE VIEW"
    };
    format!(
        "CREATE {what} {}.{} AS\n{body};\n",
        quote_ident(schema),
        quote_ident(name)
    )
}

/// DDL of a view, materialized view, routine or index from the catalog;
/// `None` for tables and sequences, whose DDL comes from [`dump_ddl`].
pub fn catalog_ddl(client: &mut Client, object: &DbObject) -> Result<Option<String>> {
    Ok(Some(match object.kind {
        ObjectKind::View | ObjectKind::MaterializedView => {
            let def: String = client
                .query_one("SELECT pg_get_viewdef($1::oid, true)", &[&object.oid])?
                .get(0);
            let name: String = client
                .query_one(
                    "SELECT relname::text FROM pg_class WHERE oid = $1",
                    &[&object.oid],
                )?
                .get(0);
            view_ddl(
                &object.schema,
                &name,
                object.kind == ObjectKind::MaterializedView,
                &def,
            )
        }
        ObjectKind::Function => {
            let def: String = client
                .query_one("SELECT pg_get_functiondef($1::oid)", &[&object.oid])?
                .get(0);
            format!("{};\n", def.trim_end())
        }
        ObjectKind::Index => {
            let def: String = client
                .query_one("SELECT pg_get_indexdef($1::oid)", &[&object.oid])?
                .get(0);
            format!("{def};\n")
        }
        ObjectKind::Table | ObjectKind::Sequence => return Ok(None),
    }))
}

/// The `pg_dump -t` pattern that matches exactly one relation: quoted
/// names match literally (wildcards and regex characters included).
pub fn exact_table_pattern(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

/// Drops session settings, comments and psql meta lines from `pg_dump`
/// output and collapses blank-line runs, leaving the DDL.
pub fn clean_dump(dump: &str) -> String {
    let mut out = String::with_capacity(dump.len());
    let mut blank = true;
    for line in dump.lines() {
        let noise = line.starts_with("--")
            || line.starts_with("SET ")
            || line.starts_with("SELECT pg_catalog.set_config(")
            || line.starts_with('\\');
        if noise {
            continue;
        }
        if line.trim().is_empty() {
            if !blank {
                out.push('\n');
            }
            blank = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
        blank = false;
    }
    out.trim_end().to_string() + "\n"
}

/// Schema-only `pg_dump -t` of one table or sequence, cleaned.
pub fn dump_ddl(
    params: &ConnParams,
    tools: &ClientTools,
    database: &str,
    schema: &str,
    name: &str,
    cancel: &Cancel,
) -> Result<String> {
    let dir = std::env::temp_dir().join("pgessentials");
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display().to_string(), e))?;
    let file = dir.join(format!("ddl_{}.sql", crate::log::new_operation_id()));
    let mut cmd = Command::new(tools.pg_dump());
    params.apply_to_tool(&mut cmd);
    // A table locked by someone else would otherwise block the pane indefinitely.
    cmd.arg("--schema-only")
        .arg("--lock-wait-timeout=10s")
        .arg(format!("--table={}", exact_table_pattern(schema, name)))
        .arg("-f")
        .arg(&file)
        .arg("-d")
        .arg(ident::dbname_conninfo(database));
    let result = process::run_tool(cmd, "pg_dump", cancel, || {}).and_then(|_| {
        std::fs::read_to_string(&file).map_err(|e| Error::io(file.display().to_string(), e))
    });
    let _ = std::fs::remove_file(&file);
    Ok(clean_dump(&result?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnDetail {
    pub name: String,
    pub type_name: String,
    pub not_null: bool,
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintDetail {
    pub name: String,
    /// `PRIMARY KEY`, `FOREIGN KEY`, `UNIQUE`, `CHECK`, `EXCLUDE`, `NOT NULL`.
    pub kind: String,
    pub definition: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDetail {
    pub name: String,
    pub definition: String,
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDetails {
    pub columns: Vec<ColumnDetail>,
    pub constraints: Vec<ConstraintDetail>,
    pub indexes: Vec<IndexDetail>,
    /// Planner estimate; -1 when never analyzed.
    pub est_rows: i64,
    /// Heap with TOAST and free-space/visibility maps.
    pub table_bytes: i64,
    pub index_bytes: i64,
    pub total_bytes: i64,
}

pub fn constraint_kind(code: &str) -> &'static str {
    match code {
        "p" => "PRIMARY KEY",
        "f" => "FOREIGN KEY",
        "u" => "UNIQUE",
        "c" => "CHECK",
        "x" => "EXCLUDE",
        "n" => "NOT NULL",
        "t" => "TRIGGER",
        _ => "?",
    }
}

pub fn table_details(client: &mut Client, oid: u32) -> Result<TableDetails> {
    let columns = client
        .query(
            "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), a.attnotnull,
                    pg_get_expr(d.adbin, d.adrelid)
               FROM pg_attribute a
               LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
              WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped
              ORDER BY a.attnum",
            &[&oid],
        )?
        .iter()
        .map(|r| ColumnDetail {
            name: r.get(0),
            type_name: r.get(1),
            not_null: r.get(2),
            default: r.get(3),
        })
        .collect();
    let constraints = client
        .query(
            "SELECT conname::text, contype::text, pg_get_constraintdef(oid, true)
               FROM pg_constraint
              WHERE conrelid = $1 AND contype <> 'n'
              ORDER BY contype, conname",
            &[&oid],
        )?
        .iter()
        .map(|r| ConstraintDetail {
            name: r.get(0),
            kind: constraint_kind(r.get(1)).to_string(),
            definition: r.get(2),
        })
        .collect();
    let indexes = client
        .query(
            "SELECT c.relname::text, pg_get_indexdef(i.indexrelid), pg_relation_size(i.indexrelid)
               FROM pg_index i
               JOIN pg_class c ON c.oid = i.indexrelid
              WHERE i.indrelid = $1
              ORDER BY 1",
            &[&oid],
        )?
        .iter()
        .map(|r| IndexDetail {
            name: r.get(0),
            definition: r.get(1),
            bytes: r.get(2),
        })
        .collect();
    let sizes = client.query_one(
        "SELECT c.reltuples::bigint, pg_table_size(c.oid), pg_indexes_size(c.oid),
                pg_total_relation_size(c.oid)
           FROM pg_class c WHERE c.oid = $1",
        &[&oid],
    )?;
    Ok(TableDetails {
        columns,
        constraints,
        indexes,
        est_rows: sizes.get(0),
        table_bytes: sizes.get(1),
        index_bytes: sizes.get(2),
        total_bytes: sizes.get(3),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(schema: &str, name: &str, kind: ObjectKind) -> DbObject {
        DbObject {
            oid: 1,
            schema: schema.into(),
            name: name.into(),
            kind,
        }
    }

    #[test]
    fn kinds_from_codes() {
        assert_eq!(ObjectKind::from_code("p"), Some(ObjectKind::Table));
        assert_eq!(ObjectKind::from_code("I"), Some(ObjectKind::Index));
        assert_eq!(ObjectKind::from_code("F"), Some(ObjectKind::Function));
        assert_eq!(ObjectKind::from_code("c"), None);
        assert!(ObjectKind::Sequence.ddl_from_dump());
        assert!(!ObjectKind::View.ddl_from_dump());
    }

    #[test]
    fn grouping_keeps_empty_schemas_and_sorts() {
        let g = group_by_schema(
            vec!["public".into(), "empty".into()],
            vec![
                obj("public", "z_idx", ObjectKind::Index),
                obj("public", "b", ObjectKind::Table),
                obj("other", "v", ObjectKind::View),
                obj("public", "a", ObjectKind::Table),
            ],
        );
        let names: Vec<&str> = g.iter().map(|s| s.schema.as_str()).collect();
        assert_eq!(names, ["empty", "other", "public"]);
        assert!(g[0].objects.is_empty());
        let public: Vec<&str> = g[2].objects.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(public, ["a", "b", "z_idx"]);
        assert_eq!(g[2].of_kind(ObjectKind::Table).count(), 2);
    }

    #[test]
    fn view_ddl_quotes_and_terminates() {
        assert_eq!(
            view_ddl("public", "Pahalı", false, " SELECT 1;"),
            "CREATE OR REPLACE VIEW \"public\".\"Pahalı\" AS\nSELECT 1;\n"
        );
        assert!(
            view_ddl("s", "m", true, "SELECT 1")
                .starts_with("CREATE MATERIALIZED VIEW \"s\".\"m\" AS")
        );
    }

    #[test]
    fn table_pattern_is_exact() {
        assert_eq!(exact_table_pattern("public", "urun"), "\"public\".\"urun\"");
        assert_eq!(exact_table_pattern("a b", "x*\"y"), "\"a b\".\"x*\"\"y\"");
    }

    #[test]
    fn dump_noise_is_removed() {
        let dump = "--\n-- PostgreSQL database dump\n--\n\\restrict abc\n\nSET statement_timeout = 0;\nSELECT pg_catalog.set_config('search_path', '', false);\n\n\nCREATE TABLE public.t (\n    id integer\n);\n\n\nALTER TABLE public.t OWNER TO u;\n\n\\unrestrict abc\n\n";
        assert_eq!(
            clean_dump(dump),
            "CREATE TABLE public.t (\n    id integer\n);\n\nALTER TABLE public.t OWNER TO u;\n"
        );
    }

    #[test]
    fn constraint_kinds() {
        assert_eq!(constraint_kind("p"), "PRIMARY KEY");
        assert_eq!(constraint_kind("f"), "FOREIGN KEY");
    }
}
