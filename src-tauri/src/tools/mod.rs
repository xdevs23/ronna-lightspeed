mod execute_code;
mod read_manual;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use tauri::Manager;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::agency::{ApprovalRequest, BlockKind, GateDecision};
use crate::chat::{Block, BusEvent};
use crate::llm::types::ToolDefinition;
use crate::reactivity::ReadSignal;
use crate::store::Store;
use crate::turns::EventBus;

/// The outcome of a tool handler invocation.
pub enum ToolOutcome {
    /// Handler completed successfully. Result is ready.
    Done(String),
    /// Handler failed with an error message.
    Error(String),
    /// Handler enqueued work in a backing store. The backing system
    /// will call `complete_tool_call_block` when the work finishes.
    Pending,
}

/// Context passed to tool handlers for execution.
pub struct ToolContext<'a, R: tauri::Runtime = tauri::Wry> {
    pub conversation_id: i64,
    pub tool_call_id: &'a str,
    pub block_id: i64,
    pub app: &'a tauri::AppHandle<R>,
}

/// A tool handler knows how to execute one kind of tool call.
///
/// Handlers that need a per-conversation reactive loop (e.g. a background
/// executor) override `spawn_reactor` to return a `JoinHandle`. The
/// framework spawns these alongside its own generic loops. Generic over the
/// Tauri runtime (defaulting to the real one) so the runner chokepoint is
/// exercisable against a mock runtime in tests.
#[async_trait::async_trait]
pub trait ToolHandler<R: tauri::Runtime = tauri::Wry>: Send + Sync {
    /// The LLM-facing definition: name, description, and JSON Schema parameters.
    fn definition(&self) -> ToolDefinition;

    /// Whether executions of this tool pass through the approval chokepoint
    /// (docs/block-agency.md §7). Default: ungated.
    fn gated(&self) -> bool {
        false
    }

    /// Whether this tool's call awaits the HUMAN's chat reply instead of
    /// system execution (docs/block-agency.md §2.2). Stamped onto the call
    /// block at insert so the block answers who owes its move from its own
    /// data on replay — never a tool-name match. Default: not interactive.
    fn interactive(&self) -> bool {
        false
    }

    /// Vet one invocation at the runner chokepoint — consulted only for a
    /// gated tool whose call has no approval request yet. Proceed → execute
    /// now (a conditionally-gated tool that waives clearance); Refuse → the
    /// call resolves with a tool error carrying the reason; Defer → the
    /// runner appends the approval request block and parks the body until a
    /// human decides.
    async fn gate(&self, _input: &str) -> GateDecision {
        GateDecision::Proceed
    }

    async fn execute(&self, input: &str, ctx: ToolContext<'_, R>) -> ToolOutcome;

    /// Spawn a per-conversation reactive loop for this handler.
    /// Default: no loop needed.
    fn spawn_reactor(&self, _conv_id: i64, _app: tauri::AppHandle<R>, _latched: ReadSignal<bool>) -> Option<JoinHandle<()>> {
        None
    }
}

/// Registry of tool handlers keyed by tool name.
pub struct ToolRegistry<R: tauri::Runtime = tauri::Wry> {
    handlers: HashMap<String, Box<dyn ToolHandler<R>>>,
}

impl<R: tauri::Runtime> ToolRegistry<R> {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
        }
    }

    pub fn register(&mut self, name: impl Into<String>, handler: impl ToolHandler<R> + 'static) {
        self.handlers.insert(name.into(), Box::new(handler));
    }

    pub fn get(&self, name: &str) -> Option<&dyn ToolHandler<R>> {
        self.handlers.get(name).map(|h| h.as_ref())
    }

    /// Canonical tool names — used by MCP to build its alias map.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.handlers.keys().map(|s| s.as_str())
    }

    /// Collect LLM-facing tool definitions from all registered handlers.
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.handlers.values().map(|h| h.definition()).collect()
    }
}

impl ToolRegistry {
    /// Build a registry with all built-in tool handlers.
    pub fn with_builtins() -> Self {
        let mut reg = Self::new();
        reg.register("execute_code", execute_code::ExecuteCodeHandler);
        reg.register("read_manual", read_manual::ReadManualHandler);
        reg
    }
}

// ─── Tool call lifecycle ────────────────────────────────────────────────────
//
// Tool calls are tracked entirely via blocks:
//   - tool_call block exists → pending
//   - tool_result block exists (same tool_call_id) → success
//   - tool_error block exists (same tool_call_id) → failure
//
// The pickup decision lives on the block (docs/block-agency.md §6.1): an
// unresolved call's run() emits a ToolCallReady wakeup — at insert (the
// actor's live-tail drive) and on every cursor re-drive (the retry path).
// The runner subscribes and re-derives from the ledger; events carry IDs,
// never payloads-as-truth. It is the SINGLE place a tool body executes,
// and therefore the single §7 enforcement chokepoint — no emitter path can
// route around the approval check. IN_FLIGHT is the same-process
// concurrency guard; the ledger check is the correctness guard.

/// Global tracking of in-flight tool calls per conversation.
static IN_FLIGHT: once_cell::sync::Lazy<Arc<Mutex<HashMap<i64, HashSet<String>>>>> =
    once_cell::sync::Lazy::new(|| Arc::new(Mutex::new(HashMap::new())));

/// Try to mark a tool call as in-flight. Returns false if already being processed.
fn try_mark_in_flight(conv_id: i64, tool_call_id: &str) -> bool {
    let mut guard = IN_FLIGHT.lock().unwrap();
    guard.entry(conv_id).or_default().insert(tool_call_id.to_string())
}

/// Clear in-flight status after tool call completes.
fn clear_in_flight(conv_id: i64, tool_call_id: &str) {
    let mut guard = IN_FLIGHT.lock().unwrap();
    if let Some(set) = guard.get_mut(&conv_id) {
        set.remove(tool_call_id);
    }
}

/// Where a gated call stands with the human, read off the ledger.
enum ApprovalState {
    /// No approval request covers the call yet — the tool's gate speaks.
    Unrequested,
    /// A request exists with no decision — the body stays parked.
    Undecided,
    Approved,
    Denied,
}

fn approval_state(ledger: &[Block], call_block_id: i64) -> ApprovalState {
    let Some(request) = ApprovalRequest::covering(ledger, call_block_id) else {
        return ApprovalState::Unrequested;
    };
    match request.decision_in(ledger) {
        None => ApprovalState::Undecided,
        Some(decision) if decision.approved => ApprovalState::Approved,
        Some(_) => ApprovalState::Denied,
    }
}

/// Handle one `ToolCallReady` wakeup — the runner chokepoint (§6.1/§7).
///
/// Truth is the ledger, the wakeup is a prompt to re-derive: a call whose
/// result/error already follows it is a no-op, which is what collapses the
/// live-tail drive, cursor re-drives, and walk unwinds into exactly one
/// body execution. A gated body runs only when an approval request exists
/// for the call AND an approved decision covers it — a deferred call can
/// never run unapproved via any path.
pub(crate) async fn execute_ready_call<R: tauri::Runtime>(
    conv_id: i64,
    tool_call_id: &str,
    store: &Store,
    registry: &ToolRegistry<R>,
    app: &tauri::AppHandle<R>,
) {
    let ledger = match store.list_blocks(conv_id).await {
        Ok(ledger) => ledger,
        Err(e) => {
            warn!(conversation_id = conv_id, error = %e, "tool runner: list_blocks failed");
            return;
        }
    };

    let Some((call_block, call)) = ledger.iter().find_map(|b| match BlockKind::from_block(b) {
        BlockKind::ToolCall(call) if call.tool_call_id == tool_call_id => Some((b, call)),
        _ => None,
    }) else {
        return;
    };
    if call.resolved_in(&ledger) {
        return;
    }

    let name = call_block.fields.get("name").and_then(|v| v.as_str()).unwrap_or_default();
    let input = call_block
        .fields
        .get("input")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let Some(handler) = registry.get(name) else {
        warn!(name, "no handler registered for tool");
        let _ = store
            .fail_tool_call_block(
                conv_id,
                tool_call_id.to_string(),
                format!("unknown tool: {name}"),
                call.id,
            )
            .await;
        return;
    };

    if handler.gated() {
        match approval_state(&ledger, call.id) {
            ApprovalState::Approved => {}
            ApprovalState::Undecided | ApprovalState::Denied => return,
            ApprovalState::Unrequested => match handler.gate(&input).await {
                GateDecision::Proceed => {}
                GateDecision::Refuse { reason } => {
                    let _ = store
                        .fail_tool_call_block(conv_id, tool_call_id.to_string(), reason, call.id)
                        .await;
                    return;
                }
                GateDecision::Defer => {
                    // Insert-first is satisfied by construction: the call is
                    // already in the ledger, so the request records its REAL
                    // id. An open request short-circuits above (Undecided),
                    // making re-received wakeups append nothing.
                    let _ = store.insert_approval_request_block(conv_id, call.id).await;
                    return;
                }
            },
        }
    }

    // Same-process duplicate guard — a wakeup can re-arrive before the
    // result row commits (async handlers stay marked until their backing
    // system writes the result).
    if !try_mark_in_flight(conv_id, tool_call_id) {
        tracing::debug!(conversation_id = conv_id, tool_call_id, "tool call already in-flight, skipping");
        return;
    }

    let ctx = ToolContext {
        conversation_id: conv_id,
        tool_call_id,
        block_id: call.id,
        app,
    };

    info!(name, conv_id, "executing tool call");
    match handler.execute(&input, ctx).await {
        ToolOutcome::Done(result) => {
            let _ = store
                .complete_tool_call_block(conv_id, tool_call_id.to_string(), result, call.id)
                .await;
            clear_in_flight(conv_id, tool_call_id);
        }
        ToolOutcome::Error(error) => {
            let _ = store
                .fail_tool_call_block(conv_id, tool_call_id.to_string(), error, call.id)
                .await;
            clear_in_flight(conv_id, tool_call_id);
        }
        ToolOutcome::Pending => {}
    }
}

// ─── Reactive loops ─────────────────────────────────────────────────────────

/// Spawn the independent reactive loops that drive the tool pipeline for a
/// single conversation. Returns handles so the caller can abort on shutdown.
pub fn spawn_pipeline(conv_id: i64, app: tauri::AppHandle, latched: ReadSignal<bool>) -> Vec<JoinHandle<()>> {
    let registry = app.state::<ToolRegistry>();
    let mut handles = vec![
        tokio::spawn(run_executor(conv_id, app.clone(), latched.clone())),
    ];
    for handler in registry.handlers.values() {
        if let Some(h) = handler.spawn_reactor(conv_id, app.clone(), latched.clone()) {
            handles.push(h);
        }
    }
    handles
}

/// The runner's wakeup loop: subscribes to the bus and feeds every
/// `ToolCallReady` for this conversation to the chokepoint. A wakeup
/// delivered while latched is DROPPED, not deferred (§5 — the latch is a
/// full short-circuit): the parked call re-emits on the next unlatched
/// tick, the same recovery that covers a wakeup lost to lag; the ratchet is
/// the retry loop. Runtime-generic for the same reason as
/// `execute_ready_call` — the drop is pinned against a mock runtime.
async fn run_executor<R: tauri::Runtime>(
    conv_id: i64,
    app: tauri::AppHandle<R>,
    latched: ReadSignal<bool>,
) {
    let store = app.state::<Store>().inner().clone();
    let bus = app.state::<std::sync::Arc<EventBus>>().inner().clone();
    let mut rx = bus.subscribe_internal();

    loop {
        match rx.recv().await {
            Ok(BusEvent::ToolCallReady { conversation_id, tool_call_id })
                if conversation_id == conv_id =>
            {
                if latched.get() {
                    continue;
                }
                let registry = app.state::<ToolRegistry<R>>();
                execute_ready_call(conv_id, &tool_call_id, &store, &registry, &app).await;
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                warn!(conversation_id = conv_id, skipped = n, "tool runner lagged — wakeups dropped");
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}

#[cfg(test)]
mod gating_tests;
