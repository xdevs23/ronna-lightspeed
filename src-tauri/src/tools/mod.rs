mod execute_code;

use std::collections::HashMap;

/// The result of a tool handler execution.
pub struct ToolResult {
    pub ok: bool,
    pub output: String,
}

/// Context passed to tool handlers for execution.
pub struct ToolContext<'a> {
    pub conversation_id: i64,
    pub tool_call_id: &'a str,
    pub app: &'a tauri::AppHandle,
}

/// A tool handler knows how to execute one kind of tool call.
#[async_trait::async_trait]
pub trait ToolHandler: Send + Sync {
    async fn execute(&self, input: &str, ctx: ToolContext<'_>) -> ToolResult;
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

    /// Build a registry with all built-in tool handlers.
    pub fn with_builtins() -> Self {
        let mut reg = Self::new();
        reg.register("execute_code", execute_code::ExecuteCodeHandler);
        reg
    }
}
