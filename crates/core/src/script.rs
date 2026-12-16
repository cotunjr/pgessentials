//! SQL templates the explorer puts into the query tool: SELECT, INSERT,
//! UPDATE and DELETE for a table. `?` marks a value to fill in; nothing here
//! runs by itself.

use crate::ident::quote_ident;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    Select,
    Insert,
    Update,
    Delete,
}

impl Script {
    pub const ALL: [Script; 4] = [
        Script::Select,
        Script::Insert,
        Script::Update,
        Script::Delete,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Script::Select => "SELECT",
            Script::Insert => "INSERT",
            Script::Update => "UPDATE",
            Script::Delete => "DELETE",
        }
    }
}

/// `WHERE` over the key columns, or a placeholder condition without a key.
fn where_clause(key: &[String]) -> String {
    if key.is_empty() {
        return " WHERE <condition>".to_string();
    }
    let parts: Vec<String> = key
        .iter()
        .map(|k| format!("{} = ?", quote_ident(k)))
        .collect();
    format!(" WHERE {}", parts.join("\n   AND "))
}

/// The template for `script` on `schema.name` with `columns`, keyed by the
/// primary key columns `key` for UPDATE and DELETE.
pub fn table_script(
    script: Script,
    schema: &str,
    name: &str,
    columns: &[String],
    key: &[String],
) -> String {
    let table = format!("{}.{}", quote_ident(schema), quote_ident(name));
    let cols: Vec<String> = columns.iter().map(|c| quote_ident(c)).collect();
    match script {
        Script::Select => {
            let list = if cols.is_empty() {
                "*".to_string()
            } else {
                cols.join(",\n       ")
            };
            format!("SELECT {list}\n  FROM {table}\n LIMIT 100;\n")
        }
        Script::Insert => {
            let marks = vec!["?"; cols.len()].join(", ");
            format!(
                "INSERT INTO {table} (\n    {}\n) VALUES (\n    {marks}\n);\n",
                cols.join(",\n    ")
            )
        }
        Script::Update => {
            let sets: Vec<String> = cols
                .iter()
                .filter(|c| !key.iter().any(|k| quote_ident(k) == **c))
                .map(|c| format!("{c} = ?"))
                .collect();
            format!(
                "UPDATE {table}\n   SET {}\n{};\n",
                sets.join(",\n       "),
                where_clause(key)
            )
        }
        Script::Delete => format!("DELETE FROM {table}\n{};\n", where_clause(key)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn templates_quote_names_and_use_the_key() {
        let cols = s(&["id", "Ad \"x\"", "fiyat"]);
        let key = s(&["id"]);
        assert_eq!(
            table_script(Script::Select, "Satış", "ürün", &cols, &key),
            "SELECT \"id\",\n       \"Ad \"\"x\"\"\",\n       \"fiyat\"\n  FROM \"Satış\".\"ürün\"\n LIMIT 100;\n"
        );
        assert_eq!(
            table_script(Script::Insert, "s", "t", &cols, &key),
            "INSERT INTO \"s\".\"t\" (\n    \"id\",\n    \"Ad \"\"x\"\"\",\n    \"fiyat\"\n) VALUES (\n    ?, ?, ?\n);\n"
        );
        assert_eq!(
            table_script(Script::Update, "s", "t", &cols, &key),
            "UPDATE \"s\".\"t\"\n   SET \"Ad \"\"x\"\"\" = ?,\n       \"fiyat\" = ?\n WHERE \"id\" = ?;\n"
        );
        assert_eq!(
            table_script(Script::Delete, "s", "t", &cols, &s(&["a", "b"])),
            "DELETE FROM \"s\".\"t\"\n WHERE \"a\" = ?\n   AND \"b\" = ?;\n"
        );
    }

    #[test]
    fn without_a_key_the_condition_is_left_to_fill() {
        let cols = s(&["a"]);
        assert_eq!(
            table_script(Script::Delete, "s", "t", &cols, &[]),
            "DELETE FROM \"s\".\"t\"\n WHERE <condition>;\n"
        );
    }
}
