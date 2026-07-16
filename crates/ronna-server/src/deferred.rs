use std::sync::Arc;
use tokio::sync::{Notify, OnceCell};

/// Async-initialized state container. Constructed empty in sync context,
/// populated later from an async task. Callers `.get().await` suspends
/// until the value is available, resolves instantly if already set.
pub struct Deferred<T: Send + Sync + 'static> {
    cell: Arc<OnceCell<T>>,
    ready: Arc<Notify>,
}

/// Clones share the same underlying cell and readiness notifier, so a value
/// `set` through any handle is visible to every clone. This is what lets
/// `AppContext` hold a `Deferred` and the desktop shell manage a sibling clone
/// as Tauri state — both observe the one deferred init.
impl<T: Send + Sync + 'static> Clone for Deferred<T> {
    fn clone(&self) -> Self {
        Self {
            cell: Arc::clone(&self.cell),
            ready: Arc::clone(&self.ready),
        }
    }
}

impl<T: Send + Sync + 'static> Deferred<T> {
    pub fn new() -> Self {
        Self {
            cell: Arc::new(OnceCell::new()),
            ready: Arc::new(Notify::new()),
        }
    }

    /// Await the value. Suspends until set, resolves instantly if already set.
    pub async fn get(&self) -> &T {
        if let Some(val) = self.cell.get() {
            return val;
        }
        // Register *before* re-checking to avoid missed wakeup.
        let notified = self.ready.notified();
        if let Some(val) = self.cell.get() {
            return val;
        }
        notified.await;
        self.cell.get().expect("Deferred notified but value not set")
    }

    /// Non-blocking readiness check — true once `set` has run. The server's
    /// `/.well-known/ronna/environment` probe derives `ready` from this
    /// without suspending the probe on a cold boot.
    pub fn is_set(&self) -> bool {
        self.cell.get().is_some()
    }

    /// Clone the inner state for moving into the async init task.
    pub fn handle(&self) -> DeferredHandle<T> {
        DeferredHandle {
            cell: Arc::clone(&self.cell),
            ready: Arc::clone(&self.ready),
        }
    }
}

/// Owned handle for populating a Deferred from an async task.
pub struct DeferredHandle<T: Send + Sync + 'static> {
    cell: Arc<OnceCell<T>>,
    ready: Arc<Notify>,
}

impl<T: Send + Sync + 'static> DeferredHandle<T> {
    pub fn set(self, value: T) {
        let _ = self.cell.set(value);
        self.ready.notify_waiters();
    }
}
