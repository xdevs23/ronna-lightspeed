use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};

use futures::Stream;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::llm::types::{LlmError, StreamEvent};

use super::parse::NdjsonParser;

// --- Stdin protocol types ---

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum StdinMessage {
    User { message: StdinUserContent },
    ControlCancelRequest {},
}

#[derive(serde::Serialize)]
pub(super) struct StdinUserContent {
    pub role: &'static str,
    pub content: String,
}

// --- Subprocess pool ---

const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);
const CLEANUP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

pub(super) struct ProcessEntry {
    pub stdin: Arc<tokio::sync::Mutex<tokio::process::ChildStdin>>,
    /// Stdout line receiver. `None` when a turn is in progress (taken by TurnStream).
    pub line_rx: Option<mpsc::UnboundedReceiver<String>>,
    pub last_activity: tokio::time::Instant,
    pub session_id: String,
    pub model: String,
    /// Set to false by the stdout reader task when the process exits.
    pub alive: Arc<AtomicBool>,
    /// Highest block ID that has been sent to CC's stdin. Blocks with id > this
    /// are new and need to be sent. 0 means nothing has been sent yet.
    pub sent_block_id: i64,
    pub _child: tokio::process::Child,
}

pub(super) struct AcquiredProcess {
    pub stdin: Arc<tokio::sync::Mutex<tokio::process::ChildStdin>>,
    pub line_rx: mpsc::UnboundedReceiver<String>,
    pub session_id: String,
    pub sent_block_id: i64,
}

struct PoolInner {
    processes: std::sync::Mutex<HashMap<i64, ProcessEntry>>,
    cleanup_started: AtomicBool,
}

#[derive(Clone)]
pub(super) struct ProcessPool(Arc<PoolInner>);

impl ProcessPool {
    pub fn new() -> Self {
        Self(Arc::new(PoolInner {
            processes: std::sync::Mutex::new(HashMap::new()),
            cleanup_started: AtomicBool::new(false),
        }))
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

    /// Acquire an existing live process. Returns `None` if no process exists,
    /// the process died, or the model changed (requiring a respawn).
    pub fn acquire(&self, conversation_id: i64, model: &str) -> Option<AcquiredProcess> {
        let mut map = self.0.processes.lock().unwrap();
        let entry = map.get_mut(&conversation_id)?;

        if !entry.alive.load(Ordering::Relaxed) {
            info!(conversation_id, "removing dead claude subprocess");
            map.remove(&conversation_id);
            return None;
        }

        if entry.model != model {
            info!(
                conversation_id,
                old_model = %entry.model,
                new_model = model,
                "model changed, killing subprocess for respawn"
            );
            map.remove(&conversation_id);
            return None;
        }

        let rx = entry.line_rx.take()?;
        entry.last_activity = tokio::time::Instant::now();

        Some(AcquiredProcess {
            stdin: entry.stdin.clone(),
            line_rx: rx,
            session_id: entry.session_id.clone(),
            sent_block_id: entry.sent_block_id,
        })
    }

    pub fn register(&self, conversation_id: i64, entry: ProcessEntry) {
        self.ensure_cleanup();
        self.0.processes.lock().unwrap().insert(conversation_id, entry);
    }

    /// Return the line receiver after a turn completes.
    pub fn return_receiver(&self, conversation_id: i64, rx: mpsc::UnboundedReceiver<String>) {
        let mut map = self.0.processes.lock().unwrap();
        if let Some(entry) = map.get_mut(&conversation_id) {
            entry.line_rx = Some(rx);
            entry.last_activity = tokio::time::Instant::now();
        }
    }

    /// Update the watermark of the highest block ID sent to CC.
    pub fn update_sent_block_id(&self, conversation_id: i64, block_id: i64) {
        let mut map = self.0.processes.lock().unwrap();
        if let Some(entry) = map.get_mut(&conversation_id) {
            entry.sent_block_id = block_id;
        }
    }

    /// Write a message to stdin of a running process. Used for mid-turn
    /// signals like `control_cancel_request`. Returns false if no process
    /// exists for this conversation.
    pub async fn send_stdin(&self, conversation_id: i64, msg: &StdinMessage) -> bool {
        let stdin = {
            let map = self.0.processes.lock().unwrap();
            match map.get(&conversation_id) {
                Some(entry) if entry.alive.load(Ordering::Relaxed) => entry.stdin.clone(),
                _ => return false,
            }
        };

        let mut line = match serde_json::to_string(msg) {
            Ok(json) => json,
            Err(e) => {
                warn!(conversation_id, error = %e, "failed to serialize stdin message");
                return false;
            }
        };
        line.push('\n');

        let mut guard = stdin.lock().await;
        if let Err(e) = guard.write_all(line.as_bytes()).await {
            warn!(conversation_id, error = %e, "failed to write stdin message");
            return false;
        }
        if let Err(e) = guard.flush().await {
            warn!(conversation_id, error = %e, "failed to flush stdin");
            return false;
        }
        true
    }

    fn cleanup_idle(&self) {
        let mut map = self.0.processes.lock().unwrap();
        let now = tokio::time::Instant::now();
        map.retain(|conv_id, entry| {
            let idle = entry.line_rx.is_some()
                && now.duration_since(entry.last_activity) > IDLE_TIMEOUT;
            let dead = !entry.alive.load(Ordering::Relaxed);
            if idle {
                info!(conversation_id = conv_id, "killing idle claude subprocess (5m timeout)");
            } else if dead {
                info!(conversation_id = conv_id, "removing dead claude subprocess");
            }
            !idle && !dead
        });
    }
}

/// Stream adapter that reads NDJSON lines from a persistent subprocess,
/// parses them into StreamEvents, and returns the line receiver to the
/// pool when the turn completes (via Drop).
pub(super) struct TurnStream {
    line_rx: Option<mpsc::UnboundedReceiver<String>>,
    pool: ProcessPool,
    conversation_id: i64,
    parser: NdjsonParser,
    buffer: VecDeque<Result<StreamEvent, LlmError>>,
    done: bool,
}

impl TurnStream {
    pub fn new(
        line_rx: mpsc::UnboundedReceiver<String>,
        pool: ProcessPool,
        conversation_id: i64,
    ) -> Self {
        Self {
            line_rx: Some(line_rx),
            pool,
            conversation_id,
            parser: NdjsonParser::new(),
            buffer: VecDeque::new(),
            done: false,
        }
    }
}

impl Stream for TurnStream {
    type Item = Result<StreamEvent, LlmError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();

        if let Some(event) = this.buffer.pop_front() {
            return Poll::Ready(Some(event));
        }

        if this.done {
            return Poll::Ready(None);
        }

        let rx = match this.line_rx.as_mut() {
            Some(rx) => rx,
            None => return Poll::Ready(None),
        };

        match rx.poll_recv(cx) {
            Poll::Ready(Some(line)) => {
                if !line.is_empty() {
                    let events = this.parser.parse(&line);
                    for event in events {
                        this.buffer.push_back(event);
                    }
                    if this.parser.ended {
                        this.done = true;
                    }
                }
                if let Some(event) = this.buffer.pop_front() {
                    Poll::Ready(Some(event))
                } else {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            }
            Poll::Ready(None) => {
                this.done = true;
                Poll::Ready(Some(Err(LlmError::Stream(
                    "claude subprocess exited unexpectedly".into(),
                ))))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for TurnStream {
    fn drop(&mut self) {
        if let Some(rx) = self.line_rx.take() {
            self.pool.return_receiver(self.conversation_id, rx);
        }
    }
}
