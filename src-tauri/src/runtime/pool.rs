use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::time::Instant;
use tracing::info;

use super::{DenoRuntime, RuntimeError};

const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);
const CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

struct PoolEntry {
    runtime: Option<DenoRuntime>,
    last_activity: Instant,
}

struct PoolInner {
    entries: std::sync::Mutex<HashMap<i64, PoolEntry>>,
    cleanup_started: AtomicBool,
    harness_path: PathBuf,
}

/// Per-conversation pool of Deno runtime processes.
///
/// Processes are spawned lazily on first use and reused across code
/// executions within the same conversation. Idle processes are cleaned
/// up after 5 minutes.
///
/// Uses an acquire/return pattern — the caller takes the `DenoRuntime`
/// out of the pool for the duration of a code execution, then returns
/// it. This avoids holding a lock across async boundaries.
#[derive(Clone)]
pub struct RuntimePool(Arc<PoolInner>);

impl RuntimePool {
    pub fn new(harness_path: PathBuf) -> Self {
        Self(Arc::new(PoolInner {
            entries: std::sync::Mutex::new(HashMap::new()),
            cleanup_started: AtomicBool::new(false),
            harness_path,
        }))
    }

    /// Take a Deno runtime out of the pool for exclusive use.
    /// Spawns a new one if none exists for this conversation.
    pub fn acquire(
        &self,
        conversation_id: i64,
        worktree: &Path,
    ) -> Result<DenoRuntime, RuntimeError> {
        self.ensure_cleanup();

        let mut entries = self.0.entries.lock().unwrap();
        let entry = entries.get_mut(&conversation_id);

        if let Some(entry) = entry {
            if let Some(runtime) = entry.runtime.take() {
                entry.last_activity = Instant::now();
                return Ok(runtime);
            }
        }

        // No existing runtime or it was already acquired — spawn new
        let runtime = DenoRuntime::spawn(&self.0.harness_path, worktree)?;
        entries.insert(
            conversation_id,
            PoolEntry {
                runtime: None, // taken immediately
                last_activity: Instant::now(),
            },
        );
        info!(conversation_id, "spawned new deno runtime");
        Ok(runtime)
    }

    /// Return a Deno runtime to the pool after use.
    pub fn release(&self, conversation_id: i64, runtime: DenoRuntime) {
        let mut entries = self.0.entries.lock().unwrap();
        if let Some(entry) = entries.get_mut(&conversation_id) {
            entry.runtime = Some(runtime);
            entry.last_activity = Instant::now();
        } else {
            entries.insert(
                conversation_id,
                PoolEntry {
                    runtime: Some(runtime),
                    last_activity: Instant::now(),
                },
            );
        }
    }

    /// Remove a conversation's runtime (e.g. on conversation delete).
    pub fn remove(&self, conversation_id: i64) {
        self.0.entries.lock().unwrap().remove(&conversation_id);
    }

    fn ensure_cleanup(&self) {
        if !self.0.cleanup_started.swap(true, Ordering::Relaxed) {
            let pool = self.clone();
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(CLEANUP_INTERVAL);
                loop {
                    interval.tick().await;
                    pool.cleanup_idle();
                }
            });
        }
    }

    fn cleanup_idle(&self) {
        let mut entries = self.0.entries.lock().unwrap();
        let now = Instant::now();
        entries.retain(|conv_id, entry| {
            // Only clean up entries that have a runtime sitting idle.
            // Entries with runtime=None are in active use.
            let idle = entry.runtime.is_some()
                && now.duration_since(entry.last_activity) > IDLE_TIMEOUT;
            if idle {
                info!(conversation_id = conv_id, "killing idle deno runtime (5m timeout)");
            }
            !idle
        });
    }
}
