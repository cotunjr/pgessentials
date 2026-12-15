//! Finding the local server port and the PostgreSQL client tools.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// One installation of `pg_dump`, `psql` and `pg_restore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientTools {
    pub bin_dir: PathBuf,
    pub major: u32,
    /// Full version as printed by `pg_dump --version`, e.g. `18.1`.
    pub version: String,
}

impl ClientTools {
    pub fn pg_dump(&self) -> PathBuf {
        self.bin_dir.join(exe("pg_dump"))
    }
    pub fn psql(&self) -> PathBuf {
        self.bin_dir.join(exe("psql"))
    }
    pub fn pg_restore(&self) -> PathBuf {
        self.bin_dir.join(exe("pg_restore"))
    }

    /// Backup and restore need tools at least as new as the server.
    pub fn supports_server(&self, server_major: u32) -> bool {
        self.major >= server_major
    }
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Directory patterns searched for client tools on this OS. A `*` stands for
/// one path component fragment (e.g. `postgresql@*`).
pub fn candidate_patterns() -> Vec<String> {
    if cfg!(windows) {
        vec![r"C:\Program Files\PostgreSQL\*\bin".into()]
    } else if cfg!(target_os = "macos") {
        vec![
            "/Library/PostgreSQL/*/bin".into(),
            "/Applications/Postgres.app/Contents/Versions/*/bin".into(),
            "/opt/homebrew/opt/postgresql@*/bin".into(),
            "/usr/local/opt/postgresql@*/bin".into(),
        ]
    } else {
        vec![
            "/usr/lib/postgresql/*/bin".into(),
            "/usr/pgsql-*/bin".into(),
        ]
    }
}

/// Expands a pattern with at most one `*` inside a single component.
pub fn expand_pattern(pattern: &str) -> Vec<PathBuf> {
    let path = Path::new(pattern);
    let comps: Vec<_> = path.components().collect();
    let Some(star) = comps
        .iter()
        .position(|c| c.as_os_str().to_string_lossy().contains('*'))
    else {
        return if path.is_dir() {
            vec![path.to_path_buf()]
        } else {
            Vec::new()
        };
    };
    let parent: PathBuf = comps[..star].iter().collect();
    let glob = comps[star].as_os_str().to_string_lossy().into_owned();
    let (pre, post) = glob.split_once('*').unwrap_or((&glob, ""));
    let rest: PathBuf = comps[star + 1..].iter().collect();
    let Ok(entries) = std::fs::read_dir(&parent) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.len() >= pre.len() + post.len() && name.starts_with(pre) && name.ends_with(post)
        })
        .map(|e| e.path().join(&rest))
        .filter(|p| p.is_dir())
        .collect();
    out.sort();
    out
}

/// Parses `pg_dump (PostgreSQL) 18.1` (or `... 16.4 (Ubuntu 16.4-1)`) into (major, version).
pub fn parse_tool_version(output: &str) -> Option<(u32, String)> {
    let line = output.lines().next()?;
    let after = line.split(')').nth(1)?.trim();
    let version = after.split_whitespace().next()?;
    let major = version
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    Some((major, version.to_string()))
}

fn probe(bin_dir: &Path) -> Option<ClientTools> {
    let dump = bin_dir.join(exe("pg_dump"));
    if !dump.is_file() || !bin_dir.join(exe("psql")).is_file() {
        return None;
    }
    let mut cmd = Command::new(&dump);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    crate::process::hide_window(&mut cmd);
    let out = cmd.output().ok()?;
    let (major, version) = parse_tool_version(&String::from_utf8_lossy(&out.stdout))?;
    Some(ClientTools {
        bin_dir: bin_dir.to_path_buf(),
        major,
        version,
    })
}

/// All client tool installations found, newest first. `extra` (e.g. a
/// folder chosen earlier by the user) is probed first.
pub fn discover_tools(extra: Option<&Path>) -> Vec<ClientTools> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(e) = extra {
        dirs.push(e.to_path_buf());
    }
    dirs.extend(registry::installation_bin_dirs());
    for p in candidate_patterns() {
        dirs.extend(expand_pattern(&p));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    let mut seen = BTreeSet::new();
    let mut found: Vec<ClientTools> = dirs
        .into_iter()
        .filter(|d| seen.insert(std::fs::canonicalize(d).unwrap_or_else(|_| d.clone())))
        .filter_map(|d| probe(&d))
        .collect();
    found.sort_by(|a, b| b.major.cmp(&a.major).then(b.version.cmp(&a.version)));
    found
}

/// Ports of locally installed servers. Windows reads the installer's registry
/// keys; elsewhere (or when nothing is registered) the default 5432.
pub fn discover_ports() -> Vec<u16> {
    let mut ports = registry::service_ports();
    ports.sort_unstable();
    ports.dedup();
    if ports.is_empty() {
        ports.push(5432);
    }
    ports
}

#[cfg(windows)]
mod registry {
    use std::path::PathBuf;
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    fn subkeys(path: &str) -> Vec<RegKey> {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let Ok(root) = hklm.open_subkey(path) else {
            return Vec::new();
        };
        root.enum_keys()
            .flatten()
            .filter_map(|k| root.open_subkey(k).ok())
            .collect()
    }

    pub fn installation_bin_dirs() -> Vec<PathBuf> {
        subkeys(r"SOFTWARE\PostgreSQL\Installations")
            .into_iter()
            .filter_map(|k| k.get_value::<String, _>("Base Directory").ok())
            .map(|base| PathBuf::from(base).join("bin"))
            .collect()
    }

    pub fn service_ports() -> Vec<u16> {
        subkeys(r"SOFTWARE\PostgreSQL\Services")
            .into_iter()
            .filter_map(|k| k.get_value::<u32, _>("Port").ok())
            .filter_map(|p| u16::try_from(p).ok())
            .collect()
    }
}

#[cfg(not(windows))]
mod registry {
    use std::path::PathBuf;

    pub fn installation_bin_dirs() -> Vec<PathBuf> {
        Vec::new()
    }

    pub fn service_ports() -> Vec<u16> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing() {
        assert_eq!(
            parse_tool_version("pg_dump (PostgreSQL) 18.1\n"),
            Some((18, "18.1".into()))
        );
        assert_eq!(
            parse_tool_version("pg_dump (PostgreSQL) 16.4 (Ubuntu 16.4-1.pgdg24.04+1)"),
            Some((16, "16.4".into()))
        );
        assert_eq!(
            parse_tool_version("pg_dump (PostgreSQL) 9.6.24"),
            Some((9, "9.6.24".into()))
        );
        assert_eq!(
            parse_tool_version("pg_dump (PostgreSQL) 19devel"),
            Some((19, "19devel".into()))
        );
        assert_eq!(parse_tool_version("garbage"), None);
    }

    #[test]
    fn patterns_cover_each_os() {
        let p = candidate_patterns();
        assert!(!p.is_empty());
        assert!(p.iter().all(|s| s.matches('*').count() == 1));
        if cfg!(target_os = "macos") {
            assert!(p.iter().any(|s| s.starts_with("/Library/PostgreSQL/")));
        }
    }

    #[test]
    fn expand_star_component() {
        let root =
            std::env::temp_dir().join(format!("pge_disc_{}", crate::log::new_operation_id()));
        for v in ["postgresql@15", "postgresql@17", "other"] {
            std::fs::create_dir_all(root.join(v).join("bin")).unwrap();
        }
        std::fs::create_dir_all(root.join("postgresql@16")).unwrap(); // no bin
        let pattern = format!("{}/postgresql@*/bin", root.display());
        let got = expand_pattern(&pattern);
        assert_eq!(
            got,
            vec![
                root.join("postgresql@15").join("bin"),
                root.join("postgresql@17").join("bin")
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn tool_version_gate() {
        let t = ClientTools {
            bin_dir: PathBuf::from("/x"),
            major: 16,
            version: "16.2".into(),
        };
        assert!(t.supports_server(15));
        assert!(t.supports_server(16));
        assert!(!t.supports_server(17));
    }
}
