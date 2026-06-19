mod execute_code;
mod read_manual;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use tauri::Manager;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::llm::types::ToolDefinition;
use crate::reactive;
use crate::reactivity::ReadSignal;
use crate::store::Store;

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
pub struct ToolContext<'a> {
    pub conversation_id: i64,
    pub tool_call_id: &'a str,
    pub block_id: i64,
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
    fn spawn_reactor(&self, _conv_id: i64, _app: tauri::AppHandle, _latched: ReadSignal<bool>) -> Option<JoinHandle<()>> {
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
// The scheduler finds pending tool_call blocks and executes them.
// In-flight tracking prevents race conditions where the same tool call
// is executed multiple times.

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

/// Find and execute pending tool calls.
///
/// For each tool_call block without matching result/error, dispatches to the
/// appropriate handler. Synchronous results are written immediately. Async
/// handlers write results through their own reactive loops.
async fn execute_tool_calls(conv_id: i64, app: &tauri::AppHandle, registry: &ToolRegistry) {
    let store = app.state::<Store>();

    let pending = match store.find_pending_tool_calls(conv_id).await {
        Ok(p) if !p.is_empty() => p,
        _ => return,
    };

for tool_call in pending {
        // Skip if already in-flight (atomic check-and-mark)
        if !try_mark_in_flight(conv_id, &tool_call.tool_call_id) {
            tracing::debug!(conversation_id = conv_id, tool_call_id = %tool_call.tool_call_id, "tool call already in-flight, skipping");
            continue;
        }

        let handler = match registry.get(&tool_call.name) {
            Some(h) => h,
            None => {
                warn!(name = %tool_call.name, "no handler registered for tool");
                let _ = store.fail_tool_call_block(
                    tool_call.conversation_id,
                    tool_call.tool_call_id.clone(),
                    format!("unknown tool: {}", tool_call.name),
                    tool_call.block_id,
                ).await;
                clear_in_flight(conv_id, &tool_call.tool_call_id);
                continue;
            }
        };

        let ctx = ToolContext {
            conversation_id: tool_call.conversation_id,
            tool_call_id: &tool_call.tool_call_id,
            block_id: tool_call.block_id,
            app,
        };

        info!(name = %tool_call.name, conv_id, "executing tool call");
        let outcome = handler.execute(&tool_call.input, ctx).await;

        match outcome {
            ToolOutcome::Done(result) => {
                let _ = store.complete_tool_call_block(
                    tool_call.conversation_id,
                    tool_call.tool_call_id.clone(),
                    result,
                    tool_call.block_id,
                ).await;
                clear_in_flight(conv_id, &tool_call.tool_call_id);
            }
            ToolOutcome::Error(error) => {
                let _ = store.fail_tool_call_block(
                    tool_call.conversation_id,
                    tool_call.tool_call_id.clone(),
                    error,
                    tool_call.block_id,
                ).await;
                clear_in_flight(conv_id, &tool_call.tool_call_id);
            }
            ToolOutcome::Pending => {}
        }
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

async fn run_executor(conv_id: i64, app: tauri::AppHandle, latched: ReadSignal<bool>) {
    let store = app.state::<Store>();
    let registry = app.state::<ToolRegistry>();
    let db_changes = store.changes.watcher();

    reactive! {
        db_changes.react();
        if !latched.get() {
            execute_tool_calls(conv_id, &app, &registry).await;
        }
    }
}