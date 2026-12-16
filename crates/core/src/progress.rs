use std::time::{Duration, Instant};

/// Step of a long operation, for the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    /// `pg_dump` writing; `total` is the database size (approximate).
    Dumping,
    Zipping,
    Verifying,
    Extracting,
    /// `psql`/`pg_restore` loading into the temporary database.
    Loading,
    Validating,
    Swapping,
    Dropping,
    Truncating,
    /// `REFRESH MATERIALIZED VIEW`.
    Refreshing,
    /// Maintenance; `done`/`total` are bytes of the relation being processed.
    Vacuuming,
    Analyzing,
    Reindexing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done: u64,
    /// 0 when unknown.
    pub total: u64,
    pub elapsed: Duration,
}

impl Progress {
    /// Fraction 0..=1 when `total` is known.
    pub fn fraction(&self) -> Option<f32> {
        (self.total > 0).then(|| (self.done as f64 / self.total as f64).min(1.0) as f32)
    }
}

/// Sends progress updates stamped with the time since the operation started.
pub struct Reporter<'a> {
    start: Instant,
    sink: &'a (dyn Fn(Progress) + Sync),
}

impl<'a> Reporter<'a> {
    pub fn new(sink: &'a (dyn Fn(Progress) + Sync)) -> Self {
        Self {
            start: Instant::now(),
            sink,
        }
    }

    pub fn report(&self, phase: Phase, done: u64, total: u64) {
        (self.sink)(Progress {
            phase,
            done,
            total,
            elapsed: self.start.elapsed(),
        });
    }

    pub fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }
}
