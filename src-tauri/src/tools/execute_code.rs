use tauri::Manager;

use crate::store::Store;

use super::{ToolContext, ToolHandler, ToolOutcome};

/// Enqueues code for the CER — does not execute it directly.
///
/// Inserts a `code_executions` row (pending). The CER independently picks
/// it up, runs it in Deno, and writes the result back. The framework
/// closes the loop by draining completed executions into tool results.
pub struct ExecuteCodeHandler;

#[async_trait::async_trait]
impl ToolHandler for ExecuteCodeHandler {
    async fn execute(&self, input: &str, ctx: ToolContext<'_>) -> ToolOutcome {
        let code = match serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|v| v["code"].as_str().map(String::from))
        {
            Some(c) => c,
            None => return ToolOutcome::Done("missing 'code' argument".to_string()),
        };

        let store = ctx.app.state::<Store>();
        match store.insert_code_execution(ctx.conversation_id, &code) {
            Ok(_) => ToolOutcome::Pending,
            Err(e) => ToolOutcome::Done(format!("failed to enqueue: {e}")),
        }
    }
}
