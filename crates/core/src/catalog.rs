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
pub fn group_by_schema(schemas: Vec<String>, mut objects: Vec<DbObject>) -> Vec<SchemaObjects> {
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
    fn constraint_kinds() {
        assert_eq!(constraint_kind("p"), "PRIMARY KEY");
        assert_eq!(constraint_kind("f"), "FOREIGN KEY");
    }
}
