use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use postgres::{CancelToken, NoTls};

/// Cancellation handle shared between the UI and a running operation.
///
/// Child processes poll [`Cancel::is_cancelled`] and are killed; a query in
/// progress is cancelled on the server through its registered `CancelToken`.
#[derive(Clone, Default)]
pub struct Cancel {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    flag: AtomicBool,
    token: Mutex<Option<CancelToken>>,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.flag.store(true, Ordering::SeqCst);
        let token = self
            .inner
            .token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(token) = token {
            let _ = token.cancel_query(NoTls);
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

    /// Registers the query that [`Cancel::cancel`] should interrupt; `None` clears it.
    pub fn set_token(&self, token: Option<CancelToken>) {
        *self.inner.token.lock().unwrap_or_else(|e| e.into_inner()) = token;
    }
}
