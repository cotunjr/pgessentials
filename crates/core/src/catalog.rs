//! Object explorer: schemas and their objects, server-wide objects, object
//! DDL built from the catalog, properties, statistics, dependencies and
//! search. Read-only; catalog queries run on a read-only connection.

use postgres::Client;

use crate::conn::ConnParams;
use crate::error::Result;
use crate::ident::quote_ident;

/// Every kind of object the explorer shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectKind {
    Table,
    View,
    MaterializedView,
    Function,
    Sequence,
    Type,
    /// Children of a table.
    Index,
    Constraint,
    Trigger,
    Schema,
    Extension,
    /// Server-wide.
    Role,
    Tablespace,
}

impl ObjectKind {
    /// Kinds listed under a schema, in display order.
    pub const SCHEMA_KINDS: [ObjectKind; 6] = [
        ObjectKind::Table,
        ObjectKind::View,
        ObjectKind::MaterializedView,
        ObjectKind::Function,
        ObjectKind::Sequence,
        ObjectKind::Type,
    ];

    /// From the code the object query returns (`pg_class.relkind`, `F` for
    /// routines, `T` for types).
    pub fn from_code(code: &str) -> Option<Self> {
        Some(match code {
            "r" | "p" | "f" => ObjectKind::Table,
            "v" => ObjectKind::View,
            "m" => ObjectKind::MaterializedView,
            "S" => ObjectKind::Sequence,
            "i" | "I" => ObjectKind::Index,
            "F" => ObjectKind::Function,
            "T" => ObjectKind::Type,
            _ => return None,
        })
    }

    /// Relations with columns, whose children are loaded on expand.
    pub fn has_columns(self) -> bool {
        matches!(
            self,
            ObjectKind::Table | ObjectKind::View | ObjectKind::MaterializedView
        )
    }

    /// The catalog that holds objects of this kind, as `pg_depend.classid`
    /// names it.
    fn catalog(self) -> &'static str {
        match self {
            ObjectKind::Table
            | ObjectKind::View
            | ObjectKind::MaterializedView
            | ObjectKind::Sequence
            | ObjectKind::Index => "pg_class",
            ObjectKind::Function => "pg_proc",
            ObjectKind::Type => "pg_type",
            ObjectKind::Constraint => "pg_constraint",
            ObjectKind::Trigger => "pg_trigger",
            ObjectKind::Schema => "pg_namespace",
            ObjectKind::Extension => "pg_extension",
            ObjectKind::Role => "pg_authid",
            ObjectKind::Tablespace => "pg_tablespace",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DbObject {
    pub oid: u32,
    /// Empty for server-wide objects; the table's schema for table children;
    /// the schema itself for schemas.
    pub schema: String,
    /// Routines include their argument types: `f(integer, text)`.
    pub name: String,
    pub kind: ObjectKind,
}

impl DbObject {
    /// The name a user types to confirm a drop: routines without arguments.
    pub fn confirm_name(&self) -> &str {
        match self.kind {
            ObjectKind::Function => self.name.split('(').next().unwrap_or(&self.name),
            _ => &self.name,
        }
    }

    /// `"schema"."name"` for schema objects, `"name"` otherwise. Routines are
    /// not quoted as a whole: their names carry argument lists.
    pub fn qualified_name(&self) -> String {
        match self.kind {
            ObjectKind::Function => format!("{}.{}", quote_ident(&self.schema), self.name),
            ObjectKind::Schema
            | ObjectKind::Extension
            | ObjectKind::Role
            | ObjectKind::Tablespace
            | ObjectKind::Index
            | ObjectKind::Constraint
            | ObjectKind::Trigger => quote_ident(&self.name),
            _ => format!("{}.{}", quote_ident(&self.schema), quote_ident(&self.name)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaObjects {
    pub schema: String,
    pub oid: u32,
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
pub fn group_by_schema(
    schemas: Vec<(String, u32)>,
    mut objects: Vec<DbObject>,
) -> Vec<SchemaObjects> {
    objects.sort_by(|a, b| (&a.schema, a.kind, &a.name).cmp(&(&b.schema, b.kind, &b.name)));
    let mut out: Vec<SchemaObjects> = schemas
        .into_iter()
        .map(|(schema, oid)| SchemaObjects {
            schema,
            oid,
            objects: Vec::new(),
        })
        .collect();
    for o in objects {
        match out.iter_mut().find(|s| s.schema == o.schema) {
            Some(s) => s.objects.push(o),
            None => out.push(SchemaObjects {
                schema: o.schema.clone(),
                oid: 0,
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

/// Excludes objects that belong to an extension; `{cat}` and `{oid}` name
/// the catalog and the object's oid column.
fn not_extension_member(cat: &str, oid: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM pg_depend d
                      WHERE d.classid = '{cat}'::regclass
                        AND d.objid = {oid} AND d.deptype = 'e')"
    )
}

/// Standalone composite types, enums and domains.
const USER_TYPE: &str = "(t.typtype IN ('e', 'd')
    OR (t.typtype = 'c' AND EXISTS (SELECT 1 FROM pg_class r
                                     WHERE r.oid = t.typrelid AND r.relkind = 'c')))";

/// Schemas and their tables, views, functions, sequences and types,
/// without system schemas, partitions and objects that belong to extensions.
pub fn objects(client: &mut Client) -> Result<Vec<SchemaObjects>> {
    let schemas: Vec<(String, u32)> = client
        .query(
            &format!(
                "SELECT n.nspname::text, n.oid FROM pg_namespace n
                  WHERE {USER_SCHEMA} AND {}
                  ORDER BY 1",
                not_extension_member("pg_namespace", "n.oid")
            ),
            &[],
        )?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let rows = client.query(
        &format!(
            "SELECT n.nspname::text, c.relname::text, c.relkind::text, c.oid
               FROM pg_class c
               JOIN pg_namespace n ON n.oid = c.relnamespace
              WHERE c.relkind IN ('r', 'p', 'f', 'v', 'm', 'S')
                AND NOT c.relispartition
                AND {USER_SCHEMA} AND {}
             UNION ALL
             SELECT n.nspname::text,
                    p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')',
                    'F', p.oid
               FROM pg_proc p
               JOIN pg_namespace n ON n.oid = p.pronamespace
              WHERE p.prokind IN ('f', 'p')
                AND {USER_SCHEMA} AND {}
             UNION ALL
             SELECT n.nspname::text, t.typname::text, 'T', t.oid
               FROM pg_type t
               JOIN pg_namespace n ON n.oid = t.typnamespace
              WHERE {USER_TYPE} AND {USER_SCHEMA} AND {}",
            not_extension_member("pg_class", "c.oid"),
            not_extension_member("pg_proc", "p.oid"),
            not_extension_member("pg_type", "t.oid"),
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

/// Installed extensions; `schema` is the extension's schema.
pub fn extensions(client: &mut Client) -> Result<Vec<DbObject>> {
    Ok(client
        .query(
            "SELECT e.oid, n.nspname::text, e.extname::text
               FROM pg_extension e JOIN pg_namespace n ON n.oid = e.extnamespace
              ORDER BY 3",
            &[],
        )?
        .iter()
        .map(|r| DbObject {
            oid: r.get(0),
            schema: r.get(1),
            name: r.get(2),
            kind: ObjectKind::Extension,
        })
        .collect())
}

/// Login and group roles, without the built-in `pg_*` roles. Read from
/// `pg_roles`, which never exposes passwords.
pub fn roles(client: &mut Client) -> Result<Vec<DbObject>> {
    Ok(client
        .query(
            "SELECT oid, rolname::text FROM pg_roles WHERE rolname !~ '^pg_' ORDER BY 2",
            &[],
        )?
        .iter()
        .map(|r| DbObject {
            oid: r.get(0),
            schema: String::new(),
            name: r.get(1),
            kind: ObjectKind::Role,
        })
        .collect())
}

pub fn tablespaces(client: &mut Client) -> Result<Vec<DbObject>> {
    Ok(client
        .query(
            "SELECT oid, spcname::text FROM pg_tablespace ORDER BY 2",
            &[],
        )?
        .iter()
        .map(|r| DbObject {
            oid: r.get(0),
            schema: String::new(),
            name: r.get(1),
            kind: ObjectKind::Tablespace,
        })
        .collect())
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

/// The `pg_dump -t` pattern that matches exactly one relation: quoted
/// names match literally (wildcards and regex characters included).
pub fn exact_table_pattern(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnDetail {
    pub name: String,
    pub type_name: String,
    pub not_null: bool,
    /// The default, or the expression of a generated column.
    pub default: Option<String>,
    /// `ALWAYS` or `BY DEFAULT` for identity columns.
    pub identity: Option<&'static str>,
    pub generated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintDetail {
    pub oid: u32,
    pub name: String,
    /// `PRIMARY KEY`, `FOREIGN KEY`, `UNIQUE`, `CHECK`, `EXCLUDE`, `NOT NULL`.
    pub kind: String,
    pub definition: String,
    /// Defined on this table, not inherited from a parent.
    pub local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDetail {
    pub oid: u32,
    pub name: String,
    pub definition: String,
    pub bytes: i64,
    /// Backs a primary key, unique or exclusion constraint.
    pub constraint: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerDetail {
    pub oid: u32,
    pub name: String,
    pub definition: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDetails {
    pub columns: Vec<ColumnDetail>,
    pub constraints: Vec<ConstraintDetail>,
    pub indexes: Vec<IndexDetail>,
    pub triggers: Vec<TriggerDetail>,
    /// Partitions of a partitioned table.
    pub partitions: Vec<DbObject>,
    /// Primary key columns in key order; empty without one.
    pub primary_key: Vec<String>,
    /// `RANGE (x)` for a partitioned table.
    pub partition_key: Option<String>,
    /// Parent (quoted) and bound (`FOR VALUES …`) of a partition.
    pub partition_of: Option<(String, String)>,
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

/// Columns, constraints, indexes, triggers, partitions and sizes of a table,
/// view or materialized view.
pub fn table_details(client: &mut Client, oid: u32) -> Result<TableDetails> {
    let columns = client
        .query(
            "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), a.attnotnull,
                    pg_get_expr(d.adbin, d.adrelid), a.attidentity::text, a.attgenerated::text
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
            identity: match r.get::<_, &str>(4) {
                "a" => Some("ALWAYS"),
                "d" => Some("BY DEFAULT"),
                _ => None,
            },
            generated: !r.get::<_, &str>(5).is_empty(),
        })
        .collect();
    let constraints = client
        .query(
            "SELECT oid, conname::text, contype::text, pg_get_constraintdef(oid, true), conislocal
               FROM pg_constraint
              WHERE conrelid = $1 AND contype <> 'n'
              ORDER BY contype, conname",
            &[&oid],
        )?
        .iter()
        .map(|r| ConstraintDetail {
            oid: r.get(0),
            name: r.get(1),
            kind: constraint_kind(r.get(2)).to_string(),
            definition: r.get(3),
            local: r.get(4),
        })
        .collect();
    let indexes = client
        .query(
            "SELECT i.indexrelid, c.relname::text, pg_get_indexdef(i.indexrelid),
                    pg_relation_size(i.indexrelid),
                    EXISTS (SELECT 1 FROM pg_constraint k
                             WHERE k.conindid = i.indexrelid AND k.conrelid = i.indrelid
                               AND k.contype IN ('p', 'u', 'x'))
               FROM pg_index i
               JOIN pg_class c ON c.oid = i.indexrelid
              WHERE i.indrelid = $1
              ORDER BY 2",
            &[&oid],
        )?
        .iter()
        .map(|r| IndexDetail {
            oid: r.get(0),
            name: r.get(1),
            definition: r.get(2),
            bytes: r.get(3),
            constraint: r.get(4),
        })
        .collect();
    let triggers = client
        .query(
            "SELECT oid, tgname::text, pg_get_triggerdef(oid, true), tgenabled <> 'D'
               FROM pg_trigger WHERE tgrelid = $1 AND NOT tgisinternal ORDER BY 2",
            &[&oid],
        )?
        .iter()
        .map(|r| TriggerDetail {
            oid: r.get(0),
            name: r.get(1),
            definition: r.get(2),
            enabled: r.get(3),
        })
        .collect();
    let partitions = client
        .query(
            "SELECT c.oid, n.nspname::text, c.relname::text
               FROM pg_inherits i
               JOIN pg_class c ON c.oid = i.inhrelid
               JOIN pg_namespace n ON n.oid = c.relnamespace
              WHERE i.inhparent = $1 AND c.relispartition
              ORDER BY 3",
            &[&oid],
        )?
        .iter()
        .map(|r| DbObject {
            oid: r.get(0),
            schema: r.get(1),
            name: r.get(2),
            kind: ObjectKind::Table,
        })
        .collect();
    let primary_key = client
        .query(
            "SELECT a.attname::text
               FROM pg_index i
               CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(attnum, ord)
               JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
              WHERE i.indrelid = $1 AND i.indisprimary
              ORDER BY k.ord",
            &[&oid],
        )?
        .iter()
        .map(|r| r.get(0))
        .collect();
    let row = client.query_one(
        "SELECT c.reltuples::bigint, pg_table_size(c.oid), pg_indexes_size(c.oid),
                pg_total_relation_size(c.oid),
                CASE WHEN c.relkind = 'p' THEN pg_get_partkeydef(c.oid) END,
                CASE WHEN c.relispartition THEN
                    (SELECT i.inhparent::regclass::text FROM pg_inherits i WHERE i.inhrelid = c.oid)
                END,
                CASE WHEN c.relispartition THEN pg_get_expr(c.relpartbound, c.oid) END
           FROM pg_class c WHERE c.oid = $1",
        &[&oid],
    )?;
    let parent: Option<String> = row.get(5);
    let bound: Option<String> = row.get(6);
    Ok(TableDetails {
        columns,
        constraints,
        indexes,
        triggers,
        partitions,
        primary_key,
        partition_key: row.get(4),
        partition_of: parent.zip(bound),
        est_rows: row.get(0),
        table_bytes: row.get(1),
        index_bytes: row.get(2),
        total_bytes: row.get(3),
    })
}

/// `CREATE TABLE` with columns and local constraints, followed by the
/// indexes that back no constraint and the triggers.
pub fn table_ddl(schema: &str, name: &str, d: &TableDetails) -> String {
    let table = format!("{}.{}", quote_ident(schema), quote_ident(name));
    let mut out = match &d.partition_of {
        Some((parent, bound)) => format!("CREATE TABLE {table} PARTITION OF {parent}\n    {bound}"),
        None => {
            let mut lines: Vec<String> = d
                .columns
                .iter()
                .map(|c| {
                    let mut l = format!("    {} {}", quote_ident(&c.name), c.type_name);
                    if c.generated {
                        if let Some(e) = &c.default {
                            l.push_str(&format!(" GENERATED ALWAYS AS ({e}) STORED"));
                        }
                    } else if let Some(e) = &c.default {
                        l.push_str(&format!(" DEFAULT {e}"));
                    }
                    if c.not_null {
                        l.push_str(" NOT NULL");
                    }
                    if let Some(id) = c.identity {
                        l.push_str(&format!(" GENERATED {id} AS IDENTITY"));
                    }
                    l
                })
                .collect();
            lines.extend(
                d.constraints
                    .iter()
                    .filter(|c| c.local)
                    .map(|c| format!("    CONSTRAINT {} {}", quote_ident(&c.name), c.definition)),
            );
            format!("CREATE TABLE {table} (\n{}\n)", lines.join(",\n"))
        }
    };
    if let Some(key) = &d.partition_key {
        out.push_str(&format!(" PARTITION BY {key}"));
    }
    out.push_str(";\n");
    for i in d.indexes.iter().filter(|i| !i.constraint) {
        out.push_str(&format!("\n{};\n", i.definition));
    }
    for t in &d.triggers {
        out.push_str(&format!("\n{};\n", t.definition));
    }
    out
}

/// Settings of a sequence, from `pg_sequence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceDef {
    pub type_name: String,
    pub start: i64,
    pub increment: i64,
    pub min: i64,
    pub max: i64,
    pub cache: i64,
    pub cycle: bool,
}

pub fn sequence_ddl(schema: &str, name: &str, s: &SequenceDef) -> String {
    format!(
        "CREATE SEQUENCE {}.{}\n    AS {}\n    START WITH {}\n    INCREMENT BY {}\n    MINVALUE {}\n    MAXVALUE {}\n    CACHE {}{};\n",
        quote_ident(schema),
        quote_ident(name),
        s.type_name,
        s.start,
        s.increment,
        s.min,
        s.max,
        s.cache,
        if s.cycle { "\n    CYCLE" } else { "" }
    )
}

/// One server-side `format()` call that yields the DDL of `oid`.
fn query_text(client: &mut Client, sql: &str, oid: u32) -> Result<String> {
    Ok(client
        .query_opt(sql, &[&oid])?
        .and_then(|r| r.get::<_, Option<String>>(0))
        .unwrap_or_default())
}

/// DDL of any explorer object, built from the catalog.
pub fn ddl(client: &mut Client, object: &DbObject) -> Result<String> {
    let oid = object.oid;
    Ok(match object.kind {
        ObjectKind::Table => {
            let d = table_details(client, oid)?;
            table_ddl(&object.schema, &object.name, &d)
        }
        ObjectKind::View | ObjectKind::MaterializedView => {
            let def: String = client
                .query_one("SELECT pg_get_viewdef($1::oid, true)", &[&oid])?
                .get(0);
            let mut out = view_ddl(
                &object.schema,
                &object.name,
                object.kind == ObjectKind::MaterializedView,
                &def,
            );
            for i in table_details(client, oid)?.indexes {
                out.push_str(&format!("\n{};\n", i.definition));
            }
            out
        }
        ObjectKind::Function => {
            let def: String = client
                .query_one("SELECT pg_get_functiondef($1::oid)", &[&oid])?
                .get(0);
            format!("{};\n", def.trim_end())
        }
        ObjectKind::Index => {
            format!("{};\n", query_text(client, "SELECT pg_get_indexdef($1::oid)", oid)?)
        }
        ObjectKind::Trigger => format!(
            "{};\n",
            query_text(client, "SELECT pg_get_triggerdef($1::oid, true)", oid)?
        ),
        ObjectKind::Constraint => query_text(
            client,
            "SELECT format(E'ALTER TABLE %s\\n    ADD CONSTRAINT %I %s;\\n',
                           conrelid::regclass, conname, pg_get_constraintdef(oid, true))
               FROM pg_constraint WHERE oid = $1",
            oid,
        )?,
        ObjectKind::Sequence => {
            let r = client.query_one(
                "SELECT format_type(seqtypid, NULL), seqstart, seqincrement, seqmin, seqmax,
                        seqcache, seqcycle
                   FROM pg_sequence WHERE seqrelid = $1",
                &[&oid],
            )?;
            let def = SequenceDef {
                type_name: r.get(0),
                start: r.get(1),
                increment: r.get(2),
                min: r.get(3),
                max: r.get(4),
                cache: r.get(5),
                cycle: r.get(6),
            };
            sequence_ddl(&object.schema, &object.name, &def)
        }
        ObjectKind::Type => query_text(
            client,
            "SELECT CASE t.typtype
                 WHEN 'e' THEN format(E'CREATE TYPE %s AS ENUM (\\n    %s\\n);\\n', t.oid::regtype,
                     (SELECT string_agg(quote_literal(e.enumlabel), E',\\n    ' ORDER BY e.enumsortorder)
                        FROM pg_enum e WHERE e.enumtypid = t.oid))
                 WHEN 'd' THEN format(E'CREATE DOMAIN %s AS %s%s%s%s;\\n', t.oid::regtype,
                     format_type(t.typbasetype, t.typtypmod),
                     CASE WHEN t.typdefault IS NOT NULL THEN ' DEFAULT ' || t.typdefault ELSE '' END,
                     CASE WHEN t.typnotnull THEN ' NOT NULL' ELSE '' END,
                     COALESCE((SELECT string_agg(format(E'\\n    CONSTRAINT %I %s', c.conname,
                                                        pg_get_constraintdef(c.oid, true)), '' ORDER BY c.conname)
                                 FROM pg_constraint c WHERE c.contypid = t.oid), ''))
                 ELSE format(E'CREATE TYPE %s AS (\\n    %s\\n);\\n', t.oid::regtype,
                     (SELECT string_agg(format('%I %s', a.attname, format_type(a.atttypid, a.atttypmod)),
                                        E',\\n    ' ORDER BY a.attnum)
                        FROM pg_attribute a
                       WHERE a.attrelid = t.typrelid AND a.attnum > 0 AND NOT a.attisdropped))
               END
               FROM pg_type t WHERE t.oid = $1",
            oid,
        )?,
        ObjectKind::Schema => query_text(
            client,
            "SELECT format(E'CREATE SCHEMA %I AUTHORIZATION %I;\\n', nspname, pg_get_userbyid(nspowner))
               FROM pg_namespace WHERE oid = $1",
            oid,
        )?,
        ObjectKind::Extension => query_text(
            client,
            "SELECT format(E'CREATE EXTENSION IF NOT EXISTS %I WITH SCHEMA %I VERSION %L;\\n',
                           e.extname, n.nspname, e.extversion)
               FROM pg_extension e JOIN pg_namespace n ON n.oid = e.extnamespace
              WHERE e.oid = $1",
            oid,
        )?,
        ObjectKind::Role => query_text(
            client,
            "SELECT format(E'CREATE ROLE %I WITH\\n    %s\\n    %s\\n    %s\\n    %s\\n    %s\\n    %s\\n    CONNECTION LIMIT %s%s;\\n%s',
                    r.rolname,
                    CASE WHEN r.rolcanlogin THEN 'LOGIN' ELSE 'NOLOGIN' END,
                    CASE WHEN r.rolsuper THEN 'SUPERUSER' ELSE 'NOSUPERUSER' END,
                    CASE WHEN r.rolcreatedb THEN 'CREATEDB' ELSE 'NOCREATEDB' END,
                    CASE WHEN r.rolcreaterole THEN 'CREATEROLE' ELSE 'NOCREATEROLE' END,
                    CASE WHEN r.rolinherit THEN 'INHERIT' ELSE 'NOINHERIT' END,
                    CASE WHEN r.rolreplication THEN 'REPLICATION' ELSE 'NOREPLICATION' END,
                    r.rolconnlimit,
                    CASE WHEN r.rolvaliduntil IS NOT NULL
                         THEN format(E'\\n    VALID UNTIL %L', r.rolvaliduntil) ELSE '' END,
                    COALESCE((SELECT string_agg(format(E'\\nGRANT %I TO %I;', g.rolname, r.rolname), '' ORDER BY g.rolname)
                                FROM pg_auth_members m JOIN pg_roles g ON g.oid = m.roleid
                               WHERE m.member = r.oid), ''))
               FROM pg_roles r WHERE r.oid = $1",
            oid,
        )?,
        ObjectKind::Tablespace => query_text(
            client,
            "SELECT format(E'CREATE TABLESPACE %I OWNER %I LOCATION %L;\\n',
                           spcname, pg_get_userbyid(spcowner), pg_tablespace_location(oid))
               FROM pg_tablespace WHERE oid = $1",
            oid,
        )?,
    })
}

/// A property or statistic value; the UI formats it.
#[derive(Debug, Clone, PartialEq)]
pub enum PropValue {
    Text(String),
    Bool(bool),
    Bytes(i64),
    Number(i64),
    /// NULL in the catalog: never, none, unknown.
    Missing,
}

/// A named value; `key` is a stable id the UI translates.
#[derive(Debug, Clone, PartialEq)]
pub struct Prop {
    pub key: &'static str,
    pub value: PropValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// `pg_identify_object` type: `table`, `view`, `function`, …
    pub kind: String,
    /// `pg_describe_object` text.
    pub name: String,
    /// `n` normal, `a` auto, `e` extension.
    pub deptype: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Description {
    pub ddl: String,
    pub properties: Vec<Prop>,
    pub statistics: Vec<Prop>,
    pub dependencies: Vec<Dependency>,
    pub dependents: Vec<Dependency>,
    /// Columns, constraints and indexes of tables and views.
    pub table: Option<TableDetails>,
}

/// Reads `keys.len()` columns of the one row `sql` returns into props, typed
/// by the key's kind letter: `t` text, `b` bool, `s` size, `n` number.
fn props(
    client: &mut Client,
    sql: &str,
    oid: u32,
    keys: &[(&'static str, char)],
) -> Result<Vec<Prop>> {
    let Some(row) = client.query_opt(sql, &[&oid])? else {
        return Ok(Vec::new());
    };
    Ok(keys
        .iter()
        .enumerate()
        .map(|(i, &(key, kind))| {
            let value = match kind {
                'b' => row.get::<_, Option<bool>>(i).map(PropValue::Bool),
                's' => row.get::<_, Option<i64>>(i).map(PropValue::Bytes),
                'n' => row.get::<_, Option<i64>>(i).map(PropValue::Number),
                _ => row.get::<_, Option<String>>(i).map(PropValue::Text),
            };
            Prop {
                key,
                value: value.unwrap_or(PropValue::Missing),
            }
        })
        .collect())
}

fn properties(client: &mut Client, object: &DbObject) -> Result<Vec<Prop>> {
    let oid = object.oid;
    match object.kind {
        ObjectKind::Table | ObjectKind::View | ObjectKind::MaterializedView | ObjectKind::Sequence => props(
            client,
            "SELECT c.oid::bigint, pg_get_userbyid(c.relowner)::text, t.spcname::text,
                    c.relpersistence = 'u', c.relkind = 'p', c.relrowsecurity,
                    c.relacl::text, obj_description(c.oid, 'pg_class')
               FROM pg_class c LEFT JOIN pg_tablespace t ON t.oid = c.reltablespace
              WHERE c.oid = $1",
            oid,
            &[
                ("oid", 'n'),
                ("owner", 't'),
                ("tablespace", 't'),
                ("unlogged", 'b'),
                ("partitioned", 'b'),
                ("row_security", 'b'),
                ("acl", 't'),
                ("comment", 't'),
            ],
        ),
        ObjectKind::Index => props(
            client,
            "SELECT c.oid::bigint, i.indrelid::regclass::text, am.amname::text, i.indisunique,
                    i.indisprimary, i.indisvalid, pg_get_indexdef(i.indexrelid),
                    obj_description(c.oid, 'pg_class')
               FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
               JOIN pg_am am ON am.oid = c.relam
              WHERE i.indexrelid = $1",
            oid,
            &[
                ("oid", 'n'),
                ("table", 't'),
                ("access_method", 't'),
                ("unique", 'b'),
                ("primary", 'b'),
                ("valid", 'b'),
                ("definition", 't'),
                ("comment", 't'),
            ],
        ),
        ObjectKind::Function => props(
            client,
            "SELECT p.oid::bigint, pg_get_userbyid(p.proowner)::text,
                    CASE p.prokind WHEN 'p' THEN 'PROCEDURE' ELSE 'FUNCTION' END,
                    l.lanname::text, pg_get_function_arguments(p.oid),
                    pg_get_function_result(p.oid),
                    CASE p.provolatile WHEN 'i' THEN 'IMMUTABLE' WHEN 's' THEN 'STABLE' ELSE 'VOLATILE' END,
                    p.prosecdef, p.proisstrict, obj_description(p.oid, 'pg_proc')
               FROM pg_proc p JOIN pg_language l ON l.oid = p.prolang WHERE p.oid = $1",
            oid,
            &[
                ("oid", 'n'),
                ("owner", 't'),
                ("routine_kind", 't'),
                ("language", 't'),
                ("arguments", 't'),
                ("returns", 't'),
                ("volatility", 't'),
                ("security_definer", 'b'),
                ("strict", 'b'),
                ("comment", 't'),
            ],
        ),
        ObjectKind::Type => props(
            client,
            "SELECT t.oid::bigint, pg_get_userbyid(t.typowner)::text,
                    CASE t.typtype WHEN 'e' THEN 'ENUM' WHEN 'd' THEN 'DOMAIN' ELSE 'COMPOSITE' END,
                    obj_description(t.oid, 'pg_type')
               FROM pg_type t WHERE t.oid = $1",
            oid,
            &[("oid", 'n'), ("owner", 't'), ("type_kind", 't'), ("comment", 't')],
        ),
        ObjectKind::Constraint => props(
            client,
            "SELECT c.oid::bigint, c.conrelid::regclass::text, c.contype::text,
                    pg_get_constraintdef(c.oid, true), c.condeferrable, c.convalidated,
                    obj_description(c.oid, 'pg_constraint')
               FROM pg_constraint c WHERE c.oid = $1",
            oid,
            &[
                ("oid", 'n'),
                ("table", 't'),
                ("constraint_kind", 't'),
                ("definition", 't'),
                ("deferrable", 'b'),
                ("validated", 'b'),
                ("comment", 't'),
            ],
        )
        .map(|mut p| {
            if let Some(Prop {
                value: PropValue::Text(code),
                ..
            }) = p.get_mut(2)
            {
                *code = constraint_kind(code).to_string();
            }
            p
        }),
        ObjectKind::Trigger => props(
            client,
            "SELECT t.oid::bigint, t.tgrelid::regclass::text, t.tgenabled <> 'D',
                    pg_get_triggerdef(t.oid, true), obj_description(t.oid, 'pg_trigger')
               FROM pg_trigger t WHERE t.oid = $1",
            oid,
            &[
                ("oid", 'n'),
                ("table", 't'),
                ("enabled", 'b'),
                ("definition", 't'),
                ("comment", 't'),
            ],
        ),
        ObjectKind::Schema => props(
            client,
            "SELECT n.oid::bigint, pg_get_userbyid(n.nspowner)::text, n.nspacl::text,
                    obj_description(n.oid, 'pg_namespace')
               FROM pg_namespace n WHERE n.oid = $1",
            oid,
            &[("oid", 'n'), ("owner", 't'), ("acl", 't'), ("comment", 't')],
        ),
        ObjectKind::Extension => props(
            client,
            "SELECT e.oid::bigint, e.extversion::text, n.nspname::text, e.extrelocatable,
                    obj_description(e.oid, 'pg_extension')
               FROM pg_extension e JOIN pg_namespace n ON n.oid = e.extnamespace
              WHERE e.oid = $1",
            oid,
            &[
                ("oid", 'n'),
                ("version", 't'),
                ("schema", 't'),
                ("relocatable", 'b'),
                ("comment", 't'),
            ],
        ),
        ObjectKind::Role => props(
            client,
            "SELECT r.oid::bigint, r.rolcanlogin, r.rolsuper, r.rolcreatedb, r.rolcreaterole,
                    r.rolinherit, r.rolreplication, r.rolconnlimit::bigint, r.rolvaliduntil::text,
                    (SELECT string_agg(g.rolname, ', ' ORDER BY g.rolname)
                       FROM pg_auth_members m JOIN pg_roles g ON g.oid = m.roleid
                      WHERE m.member = r.oid),
                    shobj_description(r.oid, 'pg_authid')
               FROM pg_roles r WHERE r.oid = $1",
            oid,
            &[
                ("oid", 'n'),
                ("can_login", 'b'),
                ("superuser", 'b'),
                ("create_db", 'b'),
                ("create_role", 'b'),
                ("inherit", 'b'),
                ("replication", 'b'),
                ("connection_limit", 'n'),
                ("valid_until", 't'),
                ("member_of", 't'),
                ("comment", 't'),
            ],
        ),
        ObjectKind::Tablespace => props(
            client,
            "SELECT t.oid::bigint, pg_get_userbyid(t.spcowner)::text, pg_tablespace_location(t.oid),
                    CASE WHEN has_tablespace_privilege(t.oid, 'CREATE') OR t.spcname IN ('pg_default', 'pg_global')
                         THEN pg_tablespace_size(t.oid) END,
                    t.spcacl::text, shobj_description(t.oid, 'pg_tablespace')
               FROM pg_tablespace t WHERE t.oid = $1",
            oid,
            &[
                ("oid", 'n'),
                ("owner", 't'),
                ("location", 't'),
                ("size", 's'),
                ("acl", 't'),
                ("comment", 't'),
            ],
        ),
    }
}

fn statistics(client: &mut Client, object: &DbObject) -> Result<Vec<Prop>> {
    let oid = object.oid;
    match object.kind {
        ObjectKind::Table | ObjectKind::MaterializedView => props(
            client,
            "SELECT c.reltuples::bigint, s.n_live_tup, s.n_dead_tup, s.seq_scan, s.seq_tup_read,
                    s.idx_scan, s.n_tup_ins, s.n_tup_upd, s.n_tup_del, s.n_tup_hot_upd,
                    s.last_vacuum::text, s.last_autovacuum::text, s.last_analyze::text,
                    s.last_autoanalyze::text, s.vacuum_count, s.autovacuum_count,
                    s.analyze_count, s.autoanalyze_count,
                    pg_table_size(c.oid), pg_indexes_size(c.oid), pg_total_relation_size(c.oid)
               FROM pg_class c LEFT JOIN pg_stat_all_tables s ON s.relid = c.oid
              WHERE c.oid = $1",
            oid,
            &[
                ("rows_estimate", 'n'),
                ("live_tuples", 'n'),
                ("dead_tuples", 'n'),
                ("seq_scans", 'n'),
                ("seq_tuples_read", 'n'),
                ("index_scans", 'n'),
                ("tuples_inserted", 'n'),
                ("tuples_updated", 'n'),
                ("tuples_deleted", 'n'),
                ("tuples_hot_updated", 'n'),
                ("last_vacuum", 't'),
                ("last_autovacuum", 't'),
                ("last_analyze", 't'),
                ("last_autoanalyze", 't'),
                ("vacuum_count", 'n'),
                ("autovacuum_count", 'n'),
                ("analyze_count", 'n'),
                ("autoanalyze_count", 'n'),
                ("table_size", 's'),
                ("indexes_size", 's'),
                ("total_size", 's'),
            ],
        ),
        ObjectKind::Index => props(
            client,
            "SELECT s.idx_scan, s.idx_tup_read, s.idx_tup_fetch, pg_relation_size(c.oid)
               FROM pg_class c LEFT JOIN pg_stat_all_indexes s ON s.indexrelid = c.oid
              WHERE c.oid = $1",
            oid,
            &[
                ("index_scans", 'n'),
                ("index_tuples_read", 'n'),
                ("index_tuples_fetched", 'n'),
                ("size", 's'),
            ],
        ),
        ObjectKind::Function => props(
            client,
            "SELECT s.calls, s.total_time::bigint, s.self_time::bigint
               FROM pg_proc p LEFT JOIN pg_stat_user_functions s ON s.funcid = p.oid
              WHERE p.oid = $1",
            oid,
            &[("calls", 'n'), ("total_ms", 'n'), ("self_ms", 'n')],
        ),
        ObjectKind::Sequence => props(
            client,
            "SELECT CASE WHEN has_sequence_privilege(c.oid, 'SELECT')
                         THEN pg_sequence_last_value(c.oid) END
               FROM pg_class c WHERE c.oid = $1",
            oid,
            &[("last_value", 'n')],
        ),
        _ => Ok(Vec::new()),
    }
}

/// What the object depends on (`reverse = false`) or what depends on it.
/// A view's rewrite rule stands for the view on both sides, and the object
/// itself and internal dependencies are left out.
fn dependencies(client: &mut Client, object: &DbObject, reverse: bool) -> Result<Vec<Dependency>> {
    if matches!(object.kind, ObjectKind::Role | ObjectKind::Tablespace) {
        return Ok(Vec::new());
    }
    let (mine, other) = if reverse { ("ref", "") } else { ("", "ref") };
    let sql = format!(
        "WITH d AS (
            SELECT CASE WHEN d.{other}classid = 'pg_rewrite'::regclass THEN 'pg_class'::regclass
                        ELSE d.{other}classid END AS classid,
                   CASE WHEN d.{other}classid = 'pg_rewrite'::regclass
                        THEN (SELECT r.ev_class FROM pg_rewrite r WHERE r.oid = d.{other}objid)
                        ELSE d.{other}objid END AS objid,
                   CASE WHEN d.{other}classid = 'pg_rewrite'::regclass THEN 0
                        ELSE d.{other}objsubid END AS objsubid,
                   d.deptype
              FROM pg_depend d
             WHERE d.deptype IN ('n', 'a', 'e')
               AND ((d.{mine}classid = $1::text::regclass AND d.{mine}objid = $2)
                    OR (d.{mine}classid = 'pg_rewrite'::regclass AND $1 = 'pg_class'
                        AND d.{mine}objid IN (SELECT r.oid FROM pg_rewrite r WHERE r.ev_class = $2)))
         )
         SELECT DISTINCT (pg_identify_object(classid, objid, objsubid)).type,
                pg_describe_object(classid, objid, objsubid), deptype::text
           FROM d
          WHERE objid IS NOT NULL AND NOT (classid = $1::text::regclass AND objid = $2)
          ORDER BY 1, 2"
    );
    Ok(client
        .query(&sql, &[&object.kind.catalog(), &object.oid])?
        .iter()
        .map(|r| Dependency {
            kind: r.get::<_, Option<String>>(0).unwrap_or_default(),
            name: r.get::<_, Option<String>>(1).unwrap_or_default(),
            deptype: r.get(2),
        })
        .collect())
}

/// DDL, properties, statistics and dependencies of one object.
pub fn describe(client: &mut Client, object: &DbObject) -> Result<Description> {
    Ok(Description {
        ddl: ddl(client, object)?,
        properties: properties(client, object)?,
        statistics: statistics(client, object)?,
        dependencies: dependencies(client, object, false)?,
        dependents: dependencies(client, object, true)?,
        table: if object.kind.has_columns() {
            Some(table_details(client, object.oid)?)
        } else {
            None
        },
    })
}

/// Exact `count(*)` of a table, view or materialized view.
pub fn count_rows(client: &mut Client, object: &DbObject) -> Result<i64> {
    Ok(client
        .query_one(
            &format!(
                "SELECT count(*) FROM {}.{}",
                quote_ident(&object.schema),
                quote_ident(&object.name)
            ),
            &[],
        )?
        .get(0))
}

/// An `ILIKE` pattern that matches `text` anywhere, with `%`, `_` and `\`
/// taken literally.
pub fn contains_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('%');
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// The shortest search text; shorter texts match too much.
pub const SEARCH_MIN_CHARS: usize = 3;
const SEARCH_LIMIT: i64 = 500;

/// An object found by [`search`]; children (indexes, constraints,
/// triggers) carry their table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub object: DbObject,
    pub parent: Option<DbObject>,
}

/// Objects whose name contains `text` (case-insensitive), at most 500.
pub fn search(client: &mut Client, text: &str) -> Result<Vec<SearchHit>> {
    let pattern = contains_pattern(text.trim());
    let sql = format!(
        "SELECT * FROM (
            SELECT n.nspname::text AS schema, c.relname::text AS name, c.relkind::text AS code,
                   c.oid, NULL::oid AS poid, NULL::text AS pname, NULL::text AS pcode
              FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE c.relkind IN ('r', 'p', 'f', 'v', 'm', 'S') AND c.relname ILIKE $1
               AND {USER_SCHEMA} AND {rel}
            UNION ALL
            SELECT n.nspname::text, c.relname::text, 'i', c.oid, t.oid, t.relname::text, t.relkind::text
              FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid
              JOIN pg_class t ON t.oid = i.indrelid
              JOIN pg_namespace n ON n.oid = t.relnamespace
             WHERE c.relname ILIKE $1 AND {USER_SCHEMA} AND {rel_t}
            UNION ALL
            SELECT n.nspname::text,
                   p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')',
                   'F', p.oid, NULL, NULL, NULL
              FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
             WHERE p.prokind IN ('f', 'p') AND p.proname ILIKE $1 AND {USER_SCHEMA} AND {proc}
            UNION ALL
            SELECT n.nspname::text, t.typname::text, 'T', t.oid, NULL, NULL, NULL
              FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
             WHERE {USER_TYPE} AND t.typname ILIKE $1 AND {USER_SCHEMA} AND {typ}
            UNION ALL
            SELECT n.nspname::text, k.conname::text, 'K', k.oid, t.oid, t.relname::text, t.relkind::text
              FROM pg_constraint k JOIN pg_class t ON t.oid = k.conrelid
              JOIN pg_namespace n ON n.oid = t.relnamespace
             WHERE k.contype <> 'n' AND k.conname ILIKE $1 AND {USER_SCHEMA} AND {rel_t}
            UNION ALL
            SELECT n.nspname::text, g.tgname::text, 'G', g.oid, t.oid, t.relname::text, t.relkind::text
              FROM pg_trigger g JOIN pg_class t ON t.oid = g.tgrelid
              JOIN pg_namespace n ON n.oid = t.relnamespace
             WHERE NOT g.tgisinternal AND g.tgname ILIKE $1 AND {USER_SCHEMA} AND {rel_t}
         ) s ORDER BY lower(name), schema LIMIT {SEARCH_LIMIT}",
        rel = not_extension_member("pg_class", "c.oid"),
        rel_t = not_extension_member("pg_class", "t.oid"),
        proc = not_extension_member("pg_proc", "p.oid"),
        typ = not_extension_member("pg_type", "t.oid"),
    );
    Ok(client
        .query(&sql, &[&pattern])?
        .iter()
        .filter_map(|r| {
            let schema: String = r.get(0);
            let code: &str = r.get(2);
            let kind = match code {
                "K" => ObjectKind::Constraint,
                "G" => ObjectKind::Trigger,
                c => ObjectKind::from_code(c)?,
            };
            let parent = match (r.get::<_, Option<u32>>(4), r.get::<_, Option<String>>(5)) {
                (Some(oid), Some(name)) => Some(DbObject {
                    oid,
                    schema: schema.clone(),
                    name,
                    kind: ObjectKind::from_code(r.get::<_, Option<&str>>(6).unwrap_or("r"))?,
                }),
                _ => None,
            };
            Some(SearchHit {
                object: DbObject {
                    oid: r.get(3),
                    schema,
                    name: r.get(1),
                    kind,
                },
                parent,
            })
        })
        .collect())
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

    fn col(name: &str, ty: &str) -> ColumnDetail {
        ColumnDetail {
            name: name.into(),
            type_name: ty.into(),
            not_null: false,
            default: None,
            identity: None,
            generated: false,
        }
    }

    fn details(columns: Vec<ColumnDetail>) -> TableDetails {
        TableDetails {
            columns,
            constraints: Vec::new(),
            indexes: Vec::new(),
            triggers: Vec::new(),
            partitions: Vec::new(),
            primary_key: Vec::new(),
            partition_key: None,
            partition_of: None,
            est_rows: -1,
            table_bytes: 0,
            index_bytes: 0,
            total_bytes: 0,
        }
    }

    #[test]
    fn kinds_from_codes() {
        assert_eq!(ObjectKind::from_code("p"), Some(ObjectKind::Table));
        assert_eq!(ObjectKind::from_code("I"), Some(ObjectKind::Index));
        assert_eq!(ObjectKind::from_code("F"), Some(ObjectKind::Function));
        assert_eq!(ObjectKind::from_code("T"), Some(ObjectKind::Type));
        assert_eq!(ObjectKind::from_code("c"), None);
    }

    #[test]
    fn grouping_keeps_empty_schemas_and_sorts() {
        let g = group_by_schema(
            vec![("public".into(), 1), ("empty".into(), 2)],
            vec![
                obj("public", "z_type", ObjectKind::Type),
                obj("public", "b", ObjectKind::Table),
                obj("other", "v", ObjectKind::View),
                obj("public", "a", ObjectKind::Table),
            ],
        );
        let names: Vec<&str> = g.iter().map(|s| s.schema.as_str()).collect();
        assert_eq!(names, ["empty", "other", "public"]);
        assert!(g[0].objects.is_empty());
        assert_eq!(g[0].oid, 2);
        let public: Vec<&str> = g[2].objects.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(public, ["a", "b", "z_type"]);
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
    fn table_ddl_has_columns_constraints_indexes_and_triggers() {
        let mut id = col("id", "integer");
        id.not_null = true;
        id.identity = Some("ALWAYS");
        let mut total = col("toplam", "numeric");
        total.not_null = true;
        total.default = Some("0".into());
        let mut kdv = col("kdv", "numeric");
        kdv.generated = true;
        kdv.default = Some("(toplam * 0.2)".into());
        let mut d = details(vec![id, total, kdv]);
        d.constraints = vec![
            ConstraintDetail {
                oid: 2,
                name: "fiş_pkey".into(),
                kind: "PRIMARY KEY".into(),
                definition: "PRIMARY KEY (id)".into(),
                local: true,
            },
            ConstraintDetail {
                oid: 3,
                name: "inherited".into(),
                kind: "CHECK".into(),
                definition: "CHECK (true)".into(),
                local: false,
            },
        ];
        d.indexes = vec![
            IndexDetail {
                oid: 4,
                name: "fiş_pkey".into(),
                definition: "CREATE UNIQUE INDEX ...".into(),
                bytes: 0,
                constraint: true,
            },
            IndexDetail {
                oid: 5,
                name: "fis_toplam".into(),
                definition: "CREATE INDEX fis_toplam ON s.t USING btree (toplam)".into(),
                bytes: 0,
                constraint: false,
            },
        ];
        d.triggers = vec![TriggerDetail {
            oid: 6,
            name: "tg".into(),
            definition: "CREATE TRIGGER tg BEFORE INSERT ON s.t FOR EACH ROW EXECUTE FUNCTION f()"
                .into(),
            enabled: true,
        }];
        assert_eq!(
            table_ddl("Satış", "fiş", &d),
            "CREATE TABLE \"Satış\".\"fiş\" (\n    \"id\" integer NOT NULL GENERATED ALWAYS AS IDENTITY,\n    \"toplam\" numeric DEFAULT 0 NOT NULL,\n    \"kdv\" numeric GENERATED ALWAYS AS ((toplam * 0.2)) STORED,\n    CONSTRAINT \"fiş_pkey\" PRIMARY KEY (id)\n);\n\nCREATE INDEX fis_toplam ON s.t USING btree (toplam);\n\nCREATE TRIGGER tg BEFORE INSERT ON s.t FOR EACH ROW EXECUTE FUNCTION f();\n"
        );
    }

    #[test]
    fn partition_ddl_names_parent_and_key() {
        let mut d = details(vec![col("id", "integer")]);
        d.partition_of = Some(("s.parent".into(), "FOR VALUES FROM (1) TO (10)".into()));
        assert_eq!(
            table_ddl("s", "p1", &d),
            "CREATE TABLE \"s\".\"p1\" PARTITION OF s.parent\n    FOR VALUES FROM (1) TO (10);\n"
        );
        let mut d = details(vec![col("id", "integer")]);
        d.partition_key = Some("RANGE (id)".into());
        assert!(table_ddl("s", "p", &d).ends_with(") PARTITION BY RANGE (id);\n"));
    }

    #[test]
    fn sequence_ddl_lists_settings() {
        let s = SequenceDef {
            type_name: "bigint".into(),
            start: 5,
            increment: 1,
            min: 1,
            max: 9,
            cache: 1,
            cycle: true,
        };
        assert_eq!(
            sequence_ddl("s", "sira", &s),
            "CREATE SEQUENCE \"s\".\"sira\"\n    AS bigint\n    START WITH 5\n    INCREMENT BY 1\n    MINVALUE 1\n    MAXVALUE 9\n    CACHE 1\n    CYCLE;\n"
        );
    }

    #[test]
    fn search_pattern_escapes_wildcards() {
        assert_eq!(contains_pattern("fiş"), "%fiş%");
        assert_eq!(contains_pattern("a_b%c\\"), "%a\\_b\\%c\\\\%");
    }

    #[test]
    fn names_for_confirmation_and_sql() {
        let f = obj("s", "iki(x integer, y text)", ObjectKind::Function);
        assert_eq!(f.confirm_name(), "iki");
        assert_eq!(f.qualified_name(), "\"s\".iki(x integer, y text)");
        assert_eq!(
            obj("Satış", "fiş*", ObjectKind::Table).qualified_name(),
            "\"Satış\".\"fiş*\""
        );
        assert_eq!(
            obj("public", "Şema", ObjectKind::Schema).qualified_name(),
            "\"Şema\""
        );
    }

    #[test]
    fn constraint_kinds() {
        assert_eq!(constraint_kind("p"), "PRIMARY KEY");
        assert_eq!(constraint_kind("f"), "FOREIGN KEY");
    }
}
