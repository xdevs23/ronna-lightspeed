//! Solid.js-style fine-grained reactivity for async Rust.
//!
//! # Primitives
//!
//! - [`Signal<T>`] via [`create_signal`]: Owned reactive value. Split into
//!   a [`ReadSignal`] (auto-tracks on `.get()`) and [`WriteSignal`]
//!   (notifies subscribers on `.set()`).
//! - [`DeferSignal`]: External change source with no owned value. Call
//!   `.react()` to declare a dependency; the producer calls the trigger
//!   closure to wake subscribers.
//! - [`reactive!`]: Macro that loops a closure, re-tracking dependencies
//!   each iteration and awaiting any change before re-running.

use std::sync::{Arc, Mutex, Weak};

use tokio::sync::Notify;

// ─── Subscriber list ────────────────────────────────────────────────────

type Subscribers = Arc<Mutex<Vec<Weak<Notify>>>>;

/// Add the current scope's Notify to a signal's subscriber list.
fn subscribe(subscribers: &Subscribers, scope: &Arc<Notify>) {
    subscribers.lock().unwrap().push(Arc::downgrade(scope));
}

/// Wake all live subscribers and prune dead ones.
fn wake(subscribers: &Subscribers) {
    let mut subs = subscribers.lock().unwrap();
    subs.retain(|weak| {
        if let Some(notify) = weak.upgrade() {
            notify.notify_one();
            true
        } else {
            false
        }
    });
}

// ─── Scope tracking ────────────────────────────────────────────────────

tokio::task_local! {
    /// The current reactive scope's Notify. Signals subscribe this when read.
    pub static SCOPE: Arc<Notify>;
}

/// Track a signal's subscriber list as a dependency of the current scope.
/// No-op outside a `reactive!` block.
fn track(subscribers: &Subscribers) {
    let _ = SCOPE.try_with(|scope| {
        subscribe(subscribers, scope);
    });
}

// ─── Signal<T> ──────────────────────────────────────────────────────────

struct SignalInner<T> {
    value: Mutex<T>,
    subscribers: Subscribers,
}

/// Readable half of a signal. `.get()` reads the value and auto-tracks
/// as a dependency of the enclosing `reactive!` scope.
pub struct ReadSignal<T> {
    inner: Arc<SignalInner<T>>,
}

/// Writable half of a signal. `.set()` updates the value and wakes all
/// reactive subscribers.
pub struct WriteSignal<T> {
    inner: Arc<SignalInner<T>>,
}

impl<T: Clone> ReadSignal<T> {
    pub fn get(&self) -> T {
        track(&self.inner.subscribers);
        self.inner.value.lock().unwrap().clone()
    }
}

impl<T> WriteSignal<T> {
    pub fn set(&self, value: T) {
        *self.inner.value.lock().unwrap() = value;
        wake(&self.inner.subscribers);
    }
}

impl<T: PartialEq> WriteSignal<T> {
    pub fn set_if_changed(&self, value: T) {
        let mut guard = self.inner.value.lock().unwrap();
        if *guard != value {
            *guard = value;
            drop(guard);
            wake(&self.inner.subscribers);
        }
    }
}

impl<T> Clone for ReadSignal<T> {
    fn clone(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }
}

impl<T> Clone for WriteSignal<T> {
    fn clone(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }
}

/// Create a signal with an initial value, returning `(reader, writer)`.
///
/// ```ignore
/// let (count, set_count) = create_signal(0);
/// set_count.set(1);
/// assert_eq!(count.get(), 1);
/// ```
pub fn create_signal<T>(initial: T) -> (ReadSignal<T>, WriteSignal<T>) {
    let inner = Arc::new(SignalInner {
        value: Mutex::new(initial),
        subscribers: Arc::new(Mutex::new(Vec::new())),
    });
    (
        ReadSignal { inner: Arc::clone(&inner) },
        WriteSignal { inner },
    )
}

// ─── DeferSignal ────────────────────────────────────────────────────────

/// A reactive dependency backed by an external source. Has no owned value.
/// The producer calls the trigger closure to wake subscribers; consumers
/// call `.react()` to declare a dependency.
pub struct DeferSignal {
    subscribers: Subscribers,
}

impl DeferSignal {
    /// Create a deferred signal. The `setup` closure receives a trigger
    /// callback — call it whenever the external source changes.
    ///
    /// ```ignore
    /// let db_changes = DeferSignal::new(|trigger| {
    ///     sqlite.update_hook(move |_, _, _, _| trigger());
    /// });
    /// ```
    pub fn new<F>(setup: F) -> Self
    where
        F: FnOnce(Arc<dyn Fn() + Send + Sync>),
    {
        let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
        let trigger = {
            let subs = Arc::clone(&subscribers);
            Arc::new(move || wake(&subs))
        };
        setup(trigger);
        Self { subscribers }
    }

    /// Declare a dependency without reading a value.
    pub fn react(&self) {
        track(&self.subscribers);
    }
}

impl Clone for DeferSignal {
    fn clone(&self) -> Self {
        Self { subscribers: Arc::clone(&self.subscribers) }
    }
}

// ─── reactive! ──────────────────────────────────────────────────────────

/// Run a reactive loop. The closure executes, and every `.get()` or
/// `.react()` call inside it subscribes the scope. After the closure
/// returns, the loop awaits any dependency change, then re-runs.
/// Dependencies are re-tracked each iteration.
///
/// ```ignore
/// reactive! {
///     if !latched.get() {
///         // do work
///     }
///     db_changes.react();
/// }
/// ```
#[macro_export]
macro_rules! reactive {
    ($($body:tt)*) => {
        loop {
            let scope = ::std::sync::Arc::new(::tokio::sync::Notify::new());
            // Run the body with scope tracking. Every .get() / .react()
            // subscribes this scope's Notify on the signal's subscriber list.
            $crate::reactivity::SCOPE
                .scope(::std::sync::Arc::clone(&scope), async {
                    $($body)*
                })
                .await;
            // Await any tracked dependency to fire.
            // notify_one() stores a permit, so signals that fire between
            // the closure finishing and this await are not lost.
            scope.notified().await;
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::time::{sleep, Duration};

    #[tokio::test]
    async fn signal_get_set() {
        let (count, set_count) = create_signal(0);
        assert_eq!(count.get(), 0);
        set_count.set(42);
        assert_eq!(count.get(), 42);
    }

    #[tokio::test]
    async fn set_if_changed_skips_same_value() {
        let (val, set_val) = create_signal(10);
        let runs = Arc::new(AtomicUsize::new(0));

        let runs_clone = Arc::clone(&runs);
        let val_clone = val.clone();
        let handle = tokio::spawn(async move {
            reactive! {
                let _ = val_clone.get();
                runs_clone.fetch_add(1, Ordering::SeqCst);
            }
        });

        sleep(Duration::from_millis(10)).await;
        let after_first = runs.load(Ordering::SeqCst);
        assert!(after_first >= 1);

        // Set same value — should NOT re-trigger.
        set_val.set_if_changed(10);
        sleep(Duration::from_millis(10)).await;
        assert_eq!(runs.load(Ordering::SeqCst), after_first);

        // Set different value — should re-trigger.
        set_val.set_if_changed(20);
        sleep(Duration::from_millis(10)).await;
        assert!(runs.load(Ordering::SeqCst) > after_first);

        handle.abort();
    }

    #[tokio::test]
    async fn reactive_reruns_on_signal_change() {
        let (count, set_count) = create_signal(0);
        let observed = Arc::new(Mutex::new(Vec::new()));

        let obs = Arc::clone(&observed);
        let count_clone = count.clone();
        let handle = tokio::spawn(async move {
            reactive! {
                let v = count_clone.get();
                obs.lock().unwrap().push(v);
            }
        });

        // Let the first iteration run.
        sleep(Duration::from_millis(10)).await;

        set_count.set(1);
        sleep(Duration::from_millis(10)).await;

        set_count.set(2);
        sleep(Duration::from_millis(10)).await;

        handle.abort();

        let values = observed.lock().unwrap().clone();
        assert_eq!(&values[..3], &[0, 1, 2]);
    }

    #[tokio::test]
    async fn defer_signal_wakes_reactive() {
        let trigger = Arc::new(std::sync::Mutex::new(None::<Arc<dyn Fn() + Send + Sync>>));
        let trigger_clone = Arc::clone(&trigger);

        let ds = DeferSignal::new(move |trigger_fn| {
            *trigger_clone.lock().unwrap() = Some(trigger_fn);
        });

        let runs = Arc::new(AtomicUsize::new(0));
        let runs_clone = Arc::clone(&runs);
        let ds_clone = ds.clone();
        let handle = tokio::spawn(async move {
            reactive! {
                ds_clone.react();
                runs_clone.fetch_add(1, Ordering::SeqCst);
            }
        });

        sleep(Duration::from_millis(10)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        // Fire the external trigger.
        let fire = trigger.lock().unwrap().clone().unwrap();
        fire();
        sleep(Duration::from_millis(10)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 2);

        fire();
        sleep(Duration::from_millis(10)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);

        handle.abort();
    }

    #[tokio::test]
    async fn mixed_signal_and_defer() {
        let (latched, set_latched) = create_signal(true);
        let trigger = Arc::new(std::sync::Mutex::new(None::<Arc<dyn Fn() + Send + Sync>>));
        let trigger_clone = Arc::clone(&trigger);
        let db = DeferSignal::new(move |trigger_fn| {
            *trigger_clone.lock().unwrap() = Some(trigger_fn);
        });

        let work_done = Arc::new(AtomicUsize::new(0));
        let wd = Arc::clone(&work_done);
        let latched_clone = latched.clone();
        let db_clone = db.clone();
        let handle = tokio::spawn(async move {
            reactive! {
                if !latched_clone.get() {
                    wd.fetch_add(1, Ordering::SeqCst);
                }
                db_clone.react();
            }
        });

        sleep(Duration::from_millis(10)).await;
        // Latched — no work done.
        assert_eq!(work_done.load(Ordering::SeqCst), 0);

        // DB trigger while latched — still no work.
        let fire = trigger.lock().unwrap().clone().unwrap();
        fire();
        sleep(Duration::from_millis(10)).await;
        assert_eq!(work_done.load(Ordering::SeqCst), 0);

        // Unlatch — work runs.
        set_latched.set(false);
        sleep(Duration::from_millis(10)).await;
        assert!(work_done.load(Ordering::SeqCst) >= 1);

        handle.abort();
    }
}
