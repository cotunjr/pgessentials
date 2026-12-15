use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type Canceller = Arc<dyn Fn() + Send + Sync>;

/// Cancellation handle shared between the UI and a running operation.
///
/// Child processes poll [`Cancel::is_cancelled`] and are killed; a query in
/// progress is cancelled on the server through the registered canceller
/// (a `CancelToken` call).
#[derive(Clone, Default)]
pub struct Cancel {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    flag: AtomicBool,
    canceller: Mutex<Option<Canceller>>,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation. Blocks for one network round trip when a
    /// query is registered.
    pub fn cancel(&self) {
        self.inner.flag.store(true, Ordering::SeqCst);
        let canceller = self
            .inner
            .canceller
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(c) = canceller {
            c();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.flag.load(Ordering::SeqCst)
    }

    /// `Err(Cancelled)` once cancellation was requested.
    pub fn check(&self) -> crate::Result<()> {
        if self.is_cancelled() {
            Err(crate::Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Registers how to interrupt the running query; `None` clears it.
    pub fn set_canceller(&self, canceller: Option<Canceller>) {
        *self
            .inner
            .canceller
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = canceller;
    }
}
