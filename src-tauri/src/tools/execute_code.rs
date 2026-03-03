use tauri::Manager;
use tokio::task::JoinHandle;
use tracing::info;

use crate::llm::types::ToolDefinition;
use crate::reactive;
use crate::runtime::{self, DenoRuntime, proxy::AppProxyHandler};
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
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "execute_code".into(),
            description: "Execute TypeScript code in a sandboxed Deno runtime. \
                          Returns the result of the last expression."
                .into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "code": {
                        "type": "string",
                        "description": "The TypeScript code to execute"
                    }
                },
                "required": ["code"]
            }),
        }
    }

    async fn execute(&self, input: &str, ctx: ToolContext<'_>) -> ToolOutcome {
        let code = match serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|v| v["code"].as_str().map(String::from))
        {
            Some(c) => c,
            None => return ToolOutcome::Done("missing 'code' argument".to_string()),
        };

        let store = ctx.app.state::<Store>();
        match store.insert_code_execution(ctx.conversation_id, code, Some(ctx.pending_tool_call_id)).await {
            Ok(_) => ToolOutcome::Pending,
            Err(e) => ToolOutcome::Done(format!("failed to enqueue: {e}")),
        }
    }

    fn spawn_reactor(&self, conv_id: i64, app: tauri::AppHandle) -> Option<JoinHandle<()>> {
        Some(tokio::spawn(run_executor(conv_id, app)))
    }
}

/// Watches `code_executions` for pending rows, runs them in Deno, and
/// bridges results back to `pending_tool_calls`.
async fn run_executor(conv_id: i64, app: tauri::AppHandle) {
    let store = app.state::<Store>();
    let db_changes = store.changes.clone();
    let mut deno: Option<DenoRuntime> = None;

    reactive! {
        db_changes.react();
        run_pending(conv_id, &app, &mut deno).await;
    }
}

/// Run all pending code executions and persist results.
///
/// After completing each execution, bridges the result back to the
/// `pending_tool_calls` row (if linked). The framework's `drain_completed`
/// then moves results into the chat as tool_result blocks.
pub(super) async fn run_pending(
    conv_id: i64,
    app: &tauri::AppHandle,
    deno: &mut Option<DenoRuntime>,
) {
    let store = app.state::<Store>();

    let pending = match store.find_pending_executions(conv_id).await {
        Ok(p) if !p.is_empty() => p,
        _ => return,
    };

    if deno.is_none() {
        let harness = runtime::harness_path(app);
        match DenoRuntime::spawn(&harness) {
            Ok(rt) => {
                info!(conversation_id = conv_id, "spawned deno runtime");
                *deno = Some(rt);
            }
            Err(e) => {
                tracing::error!(conversation_id = conv_id, error = %e, "failed to spawn deno runtime");
                // Fail all pending executions to prevent infinite retry
                let error_msg = format!("[Code execution error]\n{e}");
                for exec in &pending {
                    let _ = store.complete_code_execution(exec.id, 1, None, Some(e.to_string())).await;
                    if let Some(ptc_id) = exec.pending_tool_call_id {
                        let _ = store.complete_tool_call(ptc_id, error_msg.clone()).await;
                    }
                }
                return;
            }
        }
    }
    let rt = deno.as_mut().unwrap();

    for exec in &pending {
        info!(conversation_id = conv_id, exec_id = exec.id, "executing code");
        let proxy = AppProxyHandler::new(&store, conv_id);
        let exec_id_str = exec.id.to_string();
        let result = rt.execute(&exec_id_str, &exec.code, &proxy).await;

        let result_text = match &result {
            Ok(r) => {
                let exit_code = if r.ok { 0 } else { 1 };
                let result_json = serde_json::to_string(&r.value).ok();
                let _ = store.complete_code_execution(
                    exec.id,
                    exit_code,
                    result_json,
                    r.error.clone(),
                ).await;
                if r.ok {
                    format!("[Code execution completed]\nResult: {}", r.value)
                } else {
                    "[Code execution failed] Try to be less invasive. \
                     Accessing environment variables, file system and the like is not allowed."
                        .to_string()
                }
            }
            Err(e) => {
                let _ = store.complete_code_execution(exec.id, 1, None, Some(e.to_string())).await;
                format!("[Code execution error]\n{e}")
            }
        };

        if let Some(ptc_id) = exec.pending_tool_call_id {
            let _ = store.complete_tool_call(ptc_id, result_text).await;
        }
    }

    info!(
        conversation_id = conv_id,
        exec_count = pending.len(),
        "code execution complete"
    );
}
