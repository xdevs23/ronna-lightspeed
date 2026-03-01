use tauri::Manager;

use crate::runtime::proxy::AppProxyHandler;
use crate::runtime::{self, DenoRuntime};
use crate::store::Store;

use super::{ToolContext, ToolHandler, ToolResult};

pub struct ExecuteCodeHandler;

#[async_trait::async_trait]
impl ToolHandler for ExecuteCodeHandler {
    async fn execute(&self, input: &str, ctx: ToolContext<'_>) -> ToolResult {
        let code = match serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|v| v["code"].as_str().map(String::from))
        {
            Some(c) => c,
            None => {
                return ToolResult {
                    ok: false,
                    output: "missing 'code' argument".to_string(),
                }
            }
        };

        let harness = runtime::harness_path(ctx.app);
        let mut deno = match DenoRuntime::spawn(&harness) {
            Ok(rt) => rt,
            Err(e) => {
                return ToolResult {
                    ok: false,
                    output: format!("failed to spawn deno runtime: {e}"),
                }
            }
        };

        let store = ctx.app.state::<Store>();
        let proxy = AppProxyHandler::new(&store, ctx.conversation_id);
        let result = deno.execute(ctx.tool_call_id, &code, &proxy).await;

        match result {
            Ok(r) if r.ok => ToolResult {
                ok: true,
                output: format!("{}", r.value),
            },
            Ok(r) => {
                let err = r.error.unwrap_or_default();
                ToolResult {
                    ok: false,
                    output: format!("Error: {err}\nPartial output: {}", r.value),
                }
            }
            Err(e) => ToolResult {
                ok: false,
                output: format!("{e}"),
            },
        }
    }
}
