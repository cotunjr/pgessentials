//! JSON-lines log: `<dir>/<app_id>_<yyyyMMdd>.log`, kept 14 days.
//!
//! Callers must never pass passwords, connection strings, SQL text or cell
//! values. Database names, paths, sizes, exit codes and stderr tails are fine.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value, json};

const KEEP_DAYS: u64 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

struct Sink {
    dir: PathBuf,
    app_id: String,
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

/// Starts logging into `dir` and removes this app's log files older than 14 days.
/// Before `init` (and in tests) events are dropped.
pub fn init(dir: &Path, app_id: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    purge_old(dir, app_id, SystemTime::now());
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Sink {
        dir: dir.to_path_buf(),
        app_id: app_id.to_string(),
    });
    Ok(())
}

/// Path of today's log file, if logging is initialised.
pub fn current_file() -> Option<PathBuf> {
    let guard = SINK.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref().map(file_for_today)
}

/// Directory holding the log files, if logging is initialised.
pub fn dir() -> Option<PathBuf> {
    let guard = SINK.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref().map(|s| s.dir.clone())
}

fn file_for_today(s: &Sink) -> PathBuf {
    let day = jiff::ZonedDateTime::now().strftime("%Y%m%d").to_string();
    s.dir.join(format!("{}_{}.log", s.app_id, day))
}

fn purge_old(dir: &Path, app_id: &str, now: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let max_age = Duration::from_secs(KEEP_DAYS * 24 * 3600);
    let prefix = format!("{app_id}_");
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with(&prefix) && name.ends_with(".log")) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > max_age);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A new short operation id that ties together the events of one operation.
pub fn new_operation_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{:012x}",
        (nanos ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15)) & 0xFFFF_FFFF_FFFF
    )
}

/// One log event. Build it, then call [`Event::write`].
#[must_use]
pub struct Event {
    level: Level,
    source: &'static str,
    event_id: &'static str,
    operation_id: Option<String>,
    message: String,
    context: Map<String, Value>,
    exception: Option<String>,
}

pub fn info(source: &'static str, event_id: &'static str) -> Event {
    Event::new(Level::Info, source, event_id)
}

pub fn warn(source: &'static str, event_id: &'static str) -> Event {
    Event::new(Level::Warn, source, event_id)
}

pub fn error(source: &'static str, event_id: &'static str) -> Event {
    Event::new(Level::Error, source, event_id)
}

impl Event {
    fn new(level: Level, source: &'static str, event_id: &'static str) -> Self {
        Self {
            level,
            source,
            event_id,
            operation_id: None,
            message: String::new(),
            context: Map::new(),
            exception: None,
        }
    }

    pub fn op(mut self, operation_id: &str) -> Self {
        self.operation_id = Some(operation_id.to_string());
        self
    }

    pub fn msg(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }

    pub fn ctx(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.context.insert(key.to_string(), value.into());
        self
    }

    /// Records an error: its kind in the context and its English text as `exceptionFull`.
    pub fn err(mut self, e: &crate::Error) -> Self {
        self.context.insert("errorKind".into(), e.kind().into());
        if let Some(code) = e.sqlstate() {
            self.context.insert("sqlstate".into(), code.into());
        }
        self.exception = Some(e.to_string());
        self
    }

    fn to_json(&self) -> Value {
        let thread = std::thread::current();
        let thread = thread
            .name()
            .map(str::to_string)
            .unwrap_or_else(|| format!("{:?}", thread.id()));
        json!({
            "timestamp": jiff::ZonedDateTime::now().strftime("%Y-%m-%dT%H:%M:%S%.3f%:z").to_string(),
            "level": self.level.as_str(),
            "source": self.source,
            "eventId": self.event_id,
            "operationId": self.operation_id,
            "thread": thread,
            "message": self.message,
            "context": Value::Object(self.context.clone()),
            "exceptionFull": self.exception,
        })
    }

    pub fn write(self) {
        let guard = SINK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(sink) = guard.as_ref() else {
            return;
        };
        let mut line = self.to_json().to_string();
        line.push('\n');
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(file_for_today(sink))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

/// Keeps only the last `max_chars` characters of a child's stderr, with lines
/// that can echo SQL text or row values (`LINE n:`, the caret line under it,
/// `DETAIL:`, `CONTEXT:`) replaced by a marker.
pub fn stderr_tail_for_log(stderr: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut after_line_echo = false;
    for line in stderr.lines() {
        let t = line.trim_start();
        let sensitive = t.starts_with("LINE ")
            || t.starts_with("DETAIL:")
            || t.starts_with("CONTEXT:")
            || t.starts_with("QUERY:")
            || (after_line_echo && t.starts_with('^'));
        after_line_echo = t.starts_with("LINE ");
        if sensitive {
            out.push_str("[redacted]\n");
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    tail_chars(&out, max_chars).to_string()
}

/// The last `max_chars` characters of `s`.
pub fn tail_chars(s: &str, max_chars: usize) -> &str {
    let count = s.chars().count();
    if count <= max_chars {
        return s;
    }
    let skip = count - max_chars;
    let idx = s
        .char_indices()
        .nth(skip)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    &s[idx..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_has_all_fields() {
        let v = info("test", "DB_LIST")
            .op("abc")
            .msg("listed")
            .ctx("count", 3)
            .to_json();
        for key in [
            "timestamp",
            "level",
            "source",
            "eventId",
            "operationId",
            "thread",
            "message",
            "context",
            "exceptionFull",
        ] {
            assert!(v.get(key).is_some(), "{key}");
        }
        assert_eq!(v["context"]["count"], 3);
        assert_eq!(v["eventId"], "DB_LIST");
    }

    #[test]
    fn stderr_redaction() {
        let s = "psql:x.sql:3: ERROR:  syntax error at or near \"VALUS\"\nLINE 1: INSERT INTO t VALUS ('secret');\n                      ^\nDETAIL:  Key (id)=(5) already exists.\nCONTEXT:  COPY t, line 2: \"5\tsecret\"\n";
        let out = stderr_tail_for_log(s, 4000);
        assert!(!out.contains("secret"));
        assert!(out.contains("syntax error"));
        assert_eq!(out.matches("[redacted]").count(), 4);
    }

    #[test]
    fn tail_is_by_chars() {
        assert_eq!(tail_chars("çağrı", 3), "ğrı");
        assert_eq!(tail_chars("ab", 5), "ab");
    }

    #[test]
    fn old_files_are_purged() {
        let dir = std::env::temp_dir().join(format!("pge_log_{}", new_operation_id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("app_20200101.log");
        fs::write(&f, "{}\n").unwrap();
        let other = dir.join("unrelated.txt");
        fs::write(&other, "x").unwrap();
        let future = SystemTime::now() + Duration::from_secs(15 * 24 * 3600);
        purge_old(&dir, "app", future);
        assert!(!f.exists());
        assert!(other.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
