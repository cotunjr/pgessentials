//! The backup archive: a `.zip` whose only entry is a plain `.sql` dump.
//! Also input format detection and free-space checks.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::cancel::Cancel;
use crate::error::{ArchiveProblem, Error, Result};

const CHUNK: usize = 1024 * 1024;

/// What a restore input file contains, judged by its first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFormat {
    /// A zip archive (`PK\x03\x04`).
    Zip,
    /// `pg_dump` custom format (`PGDMP`), restored with `pg_restore`.
    Custom,
    /// Anything else is treated as plain SQL for `psql`.
    PlainSql,
}

/// Detects the format from the magic bytes (not the extension).
pub fn detect_format(path: &Path) -> Result<InputFormat> {
    let mut f = File::open(path).map_err(|e| Error::io(path.display().to_string(), e))?;
    let mut head = [0u8; 5];
    let mut n = 0;
    while n < head.len() {
        match f.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => return Err(Error::io(path.display().to_string(), e)),
        }
    }
    Ok(classify_magic(&head[..n]))
}

pub fn classify_magic(head: &[u8]) -> InputFormat {
    if head.starts_with(b"PK\x03\x04") {
        InputFormat::Zip
    } else if head.starts_with(b"PGDMP") {
        InputFormat::Custom
    } else {
        InputFormat::PlainSql
    }
}

/// The single entry of a backup archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// Uncompressed size in bytes.
    pub size: u64,
}

fn open_zip(path: &Path) -> Result<ZipArchive<BufReader<File>>> {
    let f = File::open(path).map_err(|e| Error::io(path.display().to_string(), e))?;
    ZipArchive::new(BufReader::new(f)).map_err(|_| Error::Archive(ArchiveProblem::NotZip))
}

/// Checks the single-entry rules: exactly one entry, a non-empty `.sql` file.
pub fn inspect(path: &Path) -> Result<Entry> {
    let mut zip = open_zip(path)?;
    match zip.len() {
        0 => return Err(ArchiveProblem::NoEntries.into()),
        1 => {}
        n => return Err(ArchiveProblem::MultipleEntries(n).into()),
    }
    let entry = zip
        .by_index(0)
        .map_err(|_| Error::Archive(ArchiveProblem::NotZip))?;
    let name = entry
        .name()
        .map(|n| n.into_owned())
        .unwrap_or_else(|_| String::from_utf8_lossy(entry.name_raw()).into_owned());
    if entry.is_dir() || !name.to_ascii_lowercase().ends_with(".sql") {
        return Err(ArchiveProblem::NotSql(name).into());
    }
    if entry.size() == 0 {
        return Err(ArchiveProblem::EmptyEntry(name).into());
    }
    Ok(Entry {
        name,
        size: entry.size(),
    })
}

/// Extracts the single `.sql` entry of a checked archive to `dest`.
/// `progress(done, total)` reports uncompressed bytes.
pub fn extract_sql(
    path: &Path,
    dest: &Path,
    cancel: &Cancel,
    mut progress: impl FnMut(u64, u64),
) -> Result<u64> {
    let info = inspect(path)?;
    let mut zip = open_zip(path)?;
    let mut entry = zip
        .by_index(0)
        .map_err(|_| Error::Archive(ArchiveProblem::NotZip))?;
    let out = File::create(dest).map_err(|e| Error::io(dest.display().to_string(), e))?;
    let mut out = BufWriter::new(out);
    let copied = copy_chunks(&mut entry, &mut out, cancel, |d| progress(d, info.size)).map_err(
        |e| match e {
            Error::Io { source, .. } if source.kind() == std::io::ErrorKind::InvalidData => {
                Error::Archive(ArchiveProblem::VerifyFailed)
            }
            other => other,
        },
    )?;
    out.flush()
        .map_err(|e| Error::io(dest.display().to_string(), e))?;
    if copied != info.size {
        return Err(ArchiveProblem::VerifyFailed.into());
    }
    Ok(copied)
}

/// Writes `src` into a new archive at `dest` as its only entry `entry_name`
/// (Deflate). `progress(done, total)` reports bytes read from `src`.
pub fn write_single(
    src: &Path,
    dest: &Path,
    entry_name: &str,
    cancel: &Cancel,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    let total = std::fs::metadata(src)
        .map_err(|e| Error::io(src.display().to_string(), e))?
        .len();
    let input = File::open(src).map_err(|e| Error::io(src.display().to_string(), e))?;
    let out = File::create(dest).map_err(|e| Error::io(dest.display().to_string(), e))?;
    let mut zip = ZipWriter::new(BufWriter::new(out));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(total >= u64::from(u32::MAX));
    let zip_err =
        |e: zip::result::ZipError| Error::io(dest.display().to_string(), std::io::Error::other(e));
    zip.start_file(entry_name, options).map_err(zip_err)?;
    copy_chunks(&mut BufReader::new(input), &mut zip, cancel, |d| {
        progress(d, total)
    })?;
    let mut inner = zip.finish().map_err(zip_err)?;
    inner
        .flush()
        .map_err(|e| Error::io(dest.display().to_string(), e))?;
    inner
        .into_inner()
        .map_err(|e| Error::io(dest.display().to_string(), e.into_error()))?
        .sync_all()
        .map_err(|e| Error::io(dest.display().to_string(), e))
}

/// Reopens an archive and checks it holds exactly `entry_name` with
/// `expected_size` uncompressed bytes.
pub fn verify_single(path: &Path, entry_name: &str, expected_size: u64) -> Result<()> {
    let entry = inspect(path)?;
    if entry.name != entry_name || entry.size != expected_size {
        return Err(ArchiveProblem::VerifyFailed.into());
    }
    Ok(())
}

fn copy_chunks(
    r: &mut impl Read,
    w: &mut impl Write,
    cancel: &Cancel,
    mut progress: impl FnMut(u64),
) -> Result<u64> {
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0u64;
    loop {
        cancel.check()?;
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::io("read", e)),
        };
        w.write_all(&buf[..n]).map_err(|e| Error::io("write", e))?;
        done += n as u64;
        progress(done);
    }
    Ok(done)
}

/// Free space needed to back up a database of `db_size` bytes.
pub fn backup_space_needed(db_size: u64) -> u64 {
    db_size
}

/// Free space needed to restore: 2 × uncompressed SQL + current database size.
pub fn restore_space_needed(sql_size: u64, db_size: u64) -> u64 {
    sql_size.saturating_mul(2).saturating_add(db_size)
}

/// `Err(NotEnoughSpace)` unless the volume holding `dir` has `needed` bytes free.
/// When the free space cannot be read, the check passes.
pub fn ensure_space(dir: &Path, needed: u64) -> Result<()> {
    let Ok(available) = fs4::available_space(dir) else {
        return Ok(());
    };
    if available < needed {
        return Err(Error::NotEnoughSpace {
            path: dir.to_path_buf(),
            needed,
            available,
        });
    }
    Ok(())
}

/// Replaces characters that are not allowed in file names on any OS.
pub fn file_safe(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect()
}

/// A per-operation scratch directory under the OS temp dir, removed on drop.
pub struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    pub fn new(operation_id: &str) -> Result<Self> {
        let path = std::env::temp_dir().join("pgessentials").join(operation_id);
        std::fs::create_dir_all(&path).map_err(|e| Error::io(path.display().to_string(), e))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pge_arc_{}", crate::log::new_operation_id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
        let mut z = ZipWriter::new(File::create(path).unwrap());
        for (name, data) in entries {
            if name.ends_with('/') {
                z.add_directory(*name, SimpleFileOptions::default())
                    .unwrap();
            } else {
                z.start_file(*name, SimpleFileOptions::default()).unwrap();
                z.write_all(data).unwrap();
            }
        }
        z.finish().unwrap();
    }

    #[test]
    fn single_entry_rules() {
        let p = tmp("a.zip");
        zip_with(&p, &[]);
        assert!(matches!(
            inspect(&p),
            Err(Error::Archive(ArchiveProblem::NoEntries))
        ));

        zip_with(&p, &[("a.sql", b"select 1;"), ("b.sql", b"select 2;")]);
        assert!(matches!(
            inspect(&p),
            Err(Error::Archive(ArchiveProblem::MultipleEntries(2)))
        ));

        zip_with(&p, &[("readme.txt", b"hi")]);
        assert!(matches!(
            inspect(&p),
            Err(Error::Archive(ArchiveProblem::NotSql(_)))
        ));

        zip_with(&p, &[("dump/", b"")]);
        assert!(matches!(
            inspect(&p),
            Err(Error::Archive(ArchiveProblem::NotSql(_)))
        ));

        zip_with(&p, &[("empty.sql", b"")]);
        assert!(matches!(
            inspect(&p),
            Err(Error::Archive(ArchiveProblem::EmptyEntry(_)))
        ));

        zip_with(&p, &[("DUMP.SQL", b"select 1;")]);
        assert_eq!(
            inspect(&p).unwrap(),
            Entry {
                name: "DUMP.SQL".into(),
                size: 9
            }
        );

        let not_zip = tmp("x.zip");
        std::fs::write(&not_zip, b"hello").unwrap();
        assert!(matches!(
            inspect(&not_zip),
            Err(Error::Archive(ArchiveProblem::NotZip))
        ));
    }

    #[test]
    fn write_verify_extract_round_trip() {
        let src = tmp("dump.sql");
        let body = "CREATE TABLE çay (id int);\n".repeat(50_000);
        std::fs::write(&src, &body).unwrap();
        let z = src.with_file_name("out.zip.tmp");
        let mut last = (0, 0);
        write_single(
            &src,
            &z,
            "shop_20261215_093000.sql",
            &Cancel::new(),
            |d, t| last = (d, t),
        )
        .unwrap();
        assert_eq!(last, (body.len() as u64, body.len() as u64));
        verify_single(&z, "shop_20261215_093000.sql", body.len() as u64).unwrap();
        assert!(verify_single(&z, "other.sql", body.len() as u64).is_err());
        assert!(std::fs::metadata(&z).unwrap().len() < body.len() as u64 / 10);

        let back = src.with_file_name("restore.sql");
        let n = extract_sql(&z, &back, &Cancel::new(), |_, _| {}).unwrap();
        assert_eq!(n, body.len() as u64);
        assert_eq!(std::fs::read_to_string(&back).unwrap(), body);
    }

    #[test]
    fn cancel_stops_copy() {
        let src = tmp("dump.sql");
        std::fs::write(&src, vec![b'x'; 3 * CHUNK]).unwrap();
        let c = Cancel::new();
        c.cancel();
        let r = write_single(&src, &src.with_file_name("o.zip"), "o.sql", &c, |_, _| {});
        assert!(matches!(r, Err(Error::Cancelled)));
    }

    #[test]
    fn magic_detection() {
        assert_eq!(classify_magic(b"PGDMP\x01"), InputFormat::Custom);
        assert_eq!(classify_magic(b"PK\x03\x04x"), InputFormat::Zip);
        assert_eq!(classify_magic(b"--\n-- PostgreSQL"), InputFormat::PlainSql);
        assert_eq!(classify_magic(b""), InputFormat::PlainSql);
        let p = tmp("weird.backup");
        std::fs::write(&p, b"PGDMP rest").unwrap();
        assert_eq!(detect_format(&p).unwrap(), InputFormat::Custom);
    }

    #[test]
    fn space_math() {
        assert_eq!(backup_space_needed(10), 10);
        assert_eq!(restore_space_needed(100, 30), 230);
        assert_eq!(restore_space_needed(u64::MAX, 1), u64::MAX);
        let dir = std::env::temp_dir();
        assert!(ensure_space(&dir, 1).is_ok());
        assert!(matches!(
            ensure_space(&dir, u64::MAX),
            Err(Error::NotEnoughSpace { .. })
        ));
    }

    #[test]
    fn file_names() {
        assert_eq!(file_safe("a/b:c*?\"<>|d"), "a_b_c______d");
        assert_eq!(file_safe("çay_ocağı"), "çay_ocağı");
    }
}
