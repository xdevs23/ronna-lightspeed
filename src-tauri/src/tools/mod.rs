mod execute_code;

use std::collections::HashMap;

use tauri::Manager;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::chat::BusEvent;
use crate::llm::types::ToolDefinition;
use crate::reactive;
use crate::store::Store;
use crate::turns::EventBus;

/// The outcome of a tool handler invocation.
pub enum ToolOutcome {
    /// Handler completed synchronously. Result is ready.
    Done(String),
    /// Handler enqueued work in a backing store. The backing system
    /// will call `complete_tool_call` when the work finishes.
    Pending,
}

/// Context passed to tool handlers for execution.
pub struct ToolContext<'a> {
    pub conversation_id: i64,
    pub tool_call_id: &'a str,
    pub pending_tool_call_id: i64,
    pub app: &'a tauri::AppHandle,
}

/// A tool handler knows how to execute one kind of tool call.
///
/// Handlers that need a per-conversation reactive loop (e.g. a background
/// executor) override `spawn_reactor` to return a `JoinHandle`. The
/// framework spawns these alongside its own generic loops.
#[async_trait::async_trait]
pub trait ToolHandler: Send + Sync {
    /// The LLM-facing definition: name, description, and JSON Schema parameters.
    fn definition(&self) -> ToolDefinition;

    async fn execute(&self, input: &str, ctx: ToolContext<'_>) -> ToolOutcome;

    /// Spawn a per-conversation reactive loop for this handler.
    /// Default: no loop needed.
    fn spawn_reactor(&self, _conv_id: i64, _app: tauri::AppHandle) -> Option<JoinHandle<()>> {
        None
    }
}

/// Registry of tool handlers keyed by tool name.
pub struct ToolRegistry {
    handlers: HashMap<String, Box<dyn ToolHandler>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
        }
    }

    pub fn register(&mut self, name: impl Into<String>, handler: impl ToolHandler + 'static) {
        self.handlers.insert(name.into(), Box::new(handler));
    }

    pub fn get(&self, name: &str) -> Option<&dyn ToolHandler> {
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

    /// Build a registry with all built-in tool handlers.
    pub fn with_builtins() -> Self {
        let mut reg = Self::new();
        reg.register("execute_code", execute_code::ExecuteCodeHandler);
        reg
    }
}

// ─── Tool call lifecycle ────────────────────────────────────────────────────
//
// Phase 1 (accept):    new row (started_at IS NULL) → persist block_tool_call → set started_at
// Phase 2 (execute):   in-progress row → handler executes → write result/error + completed_at
// Phase 3 (finalize):  finished row → persist block_tool_result → delete row

/// Phase 1: Accept new tool calls.
///
/// For each new pending row, persists a `block_tool_call` on the assistant
/// message so the UI can show the tool call was initiated, then marks the
/// row as started.
fn accept_new_tool_calls(conv_id: i64, app: &tauri::AppHandle) {
    let store = app.state::<Store>();

    let rows = match store.find_new_tool_calls(conv_id) {
        Ok(r) if !r.is_empty() => r,
        _ => return,
    };

    for row in &rows {
        let assistant_id = match store.find_latest_assistant_message(conv_id) {
            Ok(Some(id)) => id,
            Ok(None) => {
                warn!(conv_id, "no assistant message found for tool call block");
                continue;
            }
            Err(e) => {
                warn!(error = %e, conv_id, "failed to find assistant message");
                continue;
            }
        };

        let _ = store.insert_tool_call_block(assistant_id, &row.tool_call_id, &row.name, &row.input);

        if let Err(e) = store.mark_tool_call_started(row.id) {
            warn!(error = %e, id = row.id, "failed to mark tool call started");
        } else {
            info!(conv_id, name = %row.name, id = row.id, "tool call accepted");
        }
    }
}

/// Phase 2: Execute in-progress tool calls.
///
/// For each started-but-not-completed row, dispatches to the appropriate
/// handler. Synchronous results are written immediately. Async handlers
/// write results through their own reactive loops.
async fn execute_tool_calls(conv_id: i64, app: &tauri::AppHandle, registry: &ToolRegistry) {
    let store = app.state::<Store>();

    let rows = match store.find_in_progress_tool_calls(conv_id) {
        Ok(r) if !r.is_empty() => r,
        _ => return,
    };

    for row in rows {
        let handler = match registry.get(&row.name) {
            Some(h) => h,
            None => {
                warn!(name = %row.name, "no handler registered for tool");
                let _ = store.fail_tool_call(row.id, &format!("unknown tool: {}", row.name));
                continue;
            }
        };

        let ctx = ToolContext {
            conversation_id: conv_id,
            tool_call_id: &row.tool_call_id,
            pending_tool_call_id: row.id,
            app,
        };

        info!(name = %row.name, conv_id, "executing tool call");
        let outcome = handler.execute(&row.input, ctx).await;

        if let ToolOutcome::Done(result) = outcome {
            let _ = store.complete_tool_call(row.id, &result);
        }
    }
}

/// Phase 3: Finalize completed tool calls.
///
/// For each finished row (result or error), persists a `block_tool_result`
/// on a user message, emits `MessageCreated`, and deletes the pending row.
fn finalize_tool_calls(conv_id: i64, app: &tauri::AppHandle) {
    let store = app.state::<Store>();
    let bus = app.state::<std::sync::Arc<EventBus>>();

    let rows = match store.find_finished_tool_calls(conv_id) {
        Ok(r) if !r.is_empty() => r,
        _ => return,
    };

    for row in &rows {
        let content = row.result.as_deref()
            .or(row.error.as_deref())
            .unwrap_or("");

        let message_id = match store.insert_message(conv_id, "user", "") {
            Ok(id) => id,
            Err(e) => {
                warn!(error = %e, "failed to insert tool result message");
                continue;
            }
        };

        let _ = store.insert_tool_result_block(message_id, &row.tool_call_id, content);
        let _ = store.delete_pending_tool_call(row.id);

        bus.send(BusEvent::MessageCreated {
            conversation_id: conv_id,
            message_id,
        });
    }

    info!(conv_id, count = rows.len(), "finalized tool calls");
}

// ─── Reactive loops ─────────────────────────────────────────────────────────

/// Spawn the independent reactive loops that drive the tool pipeline for a
/// single conversation. Returns handles so the caller can abort on shutdown.
pub fn spawn_pipeline(conv_id: i64, app: tauri::AppHandle) -> Vec<JoinHandle<()>> {
    let registry = app.state::<ToolRegistry>();
    let mut handles = vec![
        tokio::spawn(run_acceptor(conv_id, app.clone())),
        tokio::spawn(run_executor(conv_id, app.clone())),
        tokio::spawn(run_finalizer(conv_id, app.clone())),
    ];
    for handler in registry.handlers.values() {
        if let Some(h) = handler.spawn_reactor(conv_id, app.clone()) {
            handles.push(h);
        }
    }
    handles
}

async fn run_acceptor(conv_id: i64, app: tauri::AppHandle) {
    let store = app.state::<Store>();
    let db_changes = store.changes.clone();

    reactive! {
        db_changes.react();
        accept_new_tool_calls(conv_id, &app);
    }
}

async fn run_executor(conv_id: i64, app: tauri::AppHandle) {
    let store = app.state::<Store>();
    let registry = app.state::<ToolRegistry>();
    let db_changes = store.changes.clone();

    reactive! {
        db_changes.react();
        execute_tool_calls(conv_id, &app, &registry).await;
    }
}

async fn run_finalizer(conv_id: i64, app: tauri::AppHandle) {
    let store = app.state::<Store>();
    let db_changes = store.changes.clone();

    reactive! {
        db_changes.react();
        finalize_tool_calls(conv_id, &app);
    }
}
