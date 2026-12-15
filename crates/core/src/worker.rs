//! The single worker thread that runs mutating operations one at a time.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Runs submitted jobs sequentially on one dedicated thread.
#[derive(Clone)]
pub struct Worker {
    tx: mpsc::Sender<Job>,
    busy: Arc<AtomicBool>,
}

impl Worker {
    pub fn spawn(name: &str) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                for job in rx {
                    job();
                }
            })
            .expect("spawn worker thread");
        Self {
            tx,
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    /// True while a job submitted with [`Worker::submit`] runs.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Queues `f` unless another job is running; the result arrives on the
    /// returned channel. Returns `Err(Busy)` when a job is in progress.
    pub fn submit<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> crate::Result<async_channel::Receiver<T>> {
        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(crate::Error::Busy);
        }
        let (tx, rx) = async_channel::bounded(1);
        let busy = self.busy.clone();
        let job: Job = Box::new(move || {
            // A panicking job closes the channel instead of killing the worker.
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            busy.store(false, Ordering::SeqCst);
            if let Ok(out) = out {
                let _ = tx.send_blocking(out);
            }
        });
        if self.tx.send(job).is_err() {
            self.busy.store(false, Ordering::SeqCst);
            return Err(crate::Error::Busy);
        }
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_jobs_and_rejects_overlap() {
        let w = Worker::spawn("test-worker");
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let first = w
            .submit(move || {
                gate_rx.recv().unwrap();
                1
            })
            .unwrap();
        assert!(w.is_busy());
        assert!(matches!(w.submit(|| 2), Err(crate::Error::Busy)));
        gate_tx.send(()).unwrap();
        assert_eq!(first.recv_blocking().unwrap(), 1);
        assert!(!w.is_busy());
        let second = w.submit(|| 3).unwrap();
        assert_eq!(second.recv_blocking().unwrap(), 3);
    }
}
