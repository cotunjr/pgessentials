//! Identifier validation, quoting and generated database names.

use crate::error::{Error, Result};

/// PostgreSQL's identifier limit (NAMEDATALEN - 1), in bytes.
pub const MAX_IDENT_BYTES: usize = 63;

/// Validates a name for a database we create: `^[a-z_][a-z0-9_]{0,62}$`.
pub fn validate_new_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= MAX_IDENT_BYTES
        && (bytes[0].is_ascii_lowercase() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_');
    if ok { Ok(()) } else { Err(Error::InvalidName) }
}

/// Quotes an identifier for SQL: `"` + name with `"` doubled + `"`.
///
/// Used for names that already exist on the server, which may not satisfy
/// [`validate_new_name`] (upper case, spaces, quotes).
pub fn quote_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    for c in name.chars() {
        if c == '"' {
            out.push('"');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// A libpq connection string that selects only `dbname`, for passing a
/// database to `pg_dump`/`psql`/`pg_restore` without the name ever being
/// parsed as an option or a connection string of its own.
pub fn dbname_conninfo(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 10);
    out.push_str("dbname='");
    for c in name.chars() {
        if c == '\'' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// Local time stamp used in generated names: `yyyyMMdd_HHmmss`.
pub fn timestamp() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%Y%m%d_%H%M%S")
        .to_string()
}

/// `<target>_restore_<ts>`, shortened to 63 bytes.
pub fn restore_temp_name(target: &str, ts: &str) -> String {
    suffixed(target, &format!("_restore_{ts}"))
}

/// `<target>_old_<ts>`, shortened to 63 bytes.
pub fn old_name(target: &str, ts: &str) -> String {
    suffixed(target, &format!("_old_{ts}"))
}

/// Appends `suffix` to `base`, cutting `base` (on a character boundary) so the
/// result fits in [`MAX_IDENT_BYTES`]. The suffix is always kept whole.
fn suffixed(base: &str, suffix: &str) -> String {
    let room = MAX_IDENT_BYTES.saturating_sub(suffix.len());
    let mut cut = base.len().min(room);
    while !base.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = String::with_capacity(cut + suffix.len());
    out.push_str(&base[..cut]);
    out.push_str(suffix);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_name_rule() {
        for ok in ["a", "_", "shop_2024", "_x9", &"a".repeat(63)] {
            assert!(validate_new_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "9abc",
            "Abc",
            "a-b",
            "a b",
            "ağ",
            "a\"b",
            &"a".repeat(64),
        ] {
            assert!(validate_new_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_ident("plain"), "\"plain\"");
        assert_eq!(quote_ident("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(quote_ident("Çay Ocağı"), "\"Çay Ocağı\"");
        assert_eq!(dbname_conninfo("a'b\\c"), "dbname='a\\'b\\\\c'");
    }

    #[test]
    fn generated_names_fit() {
        let ts = "20261215_093000";
        assert_eq!(
            restore_temp_name("shop", ts),
            "shop_restore_20261215_093000"
        );
        assert_eq!(old_name("shop", ts), "shop_old_20261215_093000");

        let long = "x".repeat(63);
        let t = restore_temp_name(&long, ts);
        assert_eq!(t.len(), 63);
        assert!(t.ends_with("_restore_20261215_093000"));
        let o = old_name(&long, ts);
        assert_eq!(o.len(), 63);
        assert!(o.ends_with("_old_20261215_093000"));
    }

    #[test]
    fn cut_respects_char_boundaries() {
        // 'ş' is two bytes; the cut must not split it.
        let base = "ş".repeat(30);
        let t = restore_temp_name(&base, "20261215_093000");
        assert!(t.len() <= 63);
        assert!(t.ends_with("_restore_20261215_093000"));
        assert!(t.starts_with("ş"));
    }

    #[test]
    fn timestamp_shape() {
        let ts = timestamp();
        assert_eq!(ts.len(), 15);
        assert_eq!(&ts[8..9], "_");
        assert!(ts.chars().filter(|c| *c != '_').all(|c| c.is_ascii_digit()));
    }
}
