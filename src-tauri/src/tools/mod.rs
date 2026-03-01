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

/// Dispatch pending queue rows to tool handlers.
///
/// For each pending row, calls the handler. If the handler completes
/// synchronously (`Done`), writes the result to the queue immediately.
/// If `Pending`, leaves the row — the handler's backing system will
/// write the result later.
pub async fn dispatch_pending(conv_id: i64, app: &tauri::AppHandle, registry: &ToolRegistry) {
    let store = app.state::<Store>();

    let pending = match store.find_pending_tool_call_queue(conv_id) {
        Ok(p) if !p.is_empty() => p,
        _ => return,
    };

    for (id, tool_call_id, name, input) in pending {
        let handler = match registry.get(&name) {
            Some(h) => h,
            None => {
                warn!(name, "no handler registered for tool");
                let _ = store.complete_tool_call(id, &format!("unknown tool: {name}"));
                continue;
            }
        };

        let ctx = ToolContext {
            conversation_id: conv_id,
            tool_call_id: &tool_call_id,
            pending_tool_call_id: id,
            app,
        };

        info!(name, conv_id, "dispatching tool call");
        let outcome = handler.execute(&input, ctx).await;

        if let ToolOutcome::Done(result) = outcome {
            let _ = store.complete_tool_call(id, &result);
        }
    }
}

/// Drain completed queue rows into chat tool_result blocks.
///
/// For each completed row, atomically inserts a tool_result_block
/// on a user message and deletes the queue row.
pub fn drain_completed(conv_id: i64, app: &tauri::AppHandle) {
    let store = app.state::<Store>();
    let bus = app.state::<EventBus>();

    let completed = match store.find_completed_tool_calls(conv_id) {
        Ok(c) if !c.is_empty() => c,
        _ => return,
    };

    for call in &completed {
        let message_id = match store.insert_message(conv_id, "user", "") {
            Ok(id) => id,
            Err(e) => {
                warn!(error = %e, "failed to insert tool result message");
                continue;
            }
        };

        let _ = store.insert_tool_result_block(message_id, 0, &call.tool_call_id, &call.result);
        let _ = store.delete_pending_tool_call(call.id);

        bus.send(BusEvent::MessageCreated {
            conversation_id: conv_id,
            message_id,
        });
    }

    info!(conv_id, count = completed.len(), "drained tool results");
}

// ─── Reactive loops ─────────────────────────────────────────────────────────

/// Spawn the independent reactive loops that drive the tool pipeline for a
/// single conversation. Returns handles so the caller can abort on shutdown.
///
/// Generic framework loops (dispatcher + drainer) live here. Handler-specific
/// loops are spawned by querying each registered handler's `spawn_reactor`.
pub fn spawn_pipeline(conv_id: i64, app: tauri::AppHandle) -> Vec<JoinHandle<()>> {
    let registry = app.state::<ToolRegistry>();
    let mut handles = vec![
        tokio::spawn(run_dispatcher(conv_id, app.clone())),
        tokio::spawn(run_drainer(conv_id, app.clone())),
    ];
    for handler in registry.handlers.values() {
        if let Some(h) = handler.spawn_reactor(conv_id, app.clone()) {
            handles.push(h);
        }
    }
    handles
}

/// Watches `pending_tool_calls` for unhandled rows and dispatches them to
/// registered tool handlers.
async fn run_dispatcher(conv_id: i64, app: tauri::AppHandle) {
    let store = app.state::<Store>();
    let registry = app.state::<ToolRegistry>();
    let db_changes = store.changes.clone();

    reactive! {
        db_changes.react();
        dispatch_pending(conv_id, &app, &registry).await;
    }
}

/// Watches `pending_tool_calls` for completed rows and moves results into
/// the chat as tool_result blocks.
async fn run_drainer(conv_id: i64, app: tauri::AppHandle) {
    let store = app.state::<Store>();
    let db_changes = store.changes.clone();

    reactive! {
        db_changes.react();
        drain_completed(conv_id, &app);
    }
}
