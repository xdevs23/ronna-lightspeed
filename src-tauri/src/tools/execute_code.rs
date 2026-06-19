use tauri::Manager;
use tokio::task::JoinHandle;
use tracing::info;

use crate::deferred::Deferred;
use crate::llm::types::ToolDefinition;
use crate::reactive;
use crate::reactivity::ReadSignal;
use crate::runtime::{self, DenoRuntime, proxy::{AppProxyHandler, LspSdkHandler}};
use crate::search::SearchRegistry;
use crate::store::Store;

use super::{ToolContext, ToolHandler, ToolOutcome};

/// Enqueues code for the CER — does not execute it directly.
///
/// Inserts a `code_executions` row (pending). The CER independently picks
/// it up, runs it in Deno, and writes the result back as a tool_result block.
pub struct ExecuteCodeHandler;

#[async_trait::async_trait]
impl ToolHandler for ExecuteCodeHandler {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "execute_code".into(),
            description: "Execute TypeScript code in a sandboxed Deno runtime. \
                          The Ronna API is available as `Ronna.*` on globalThis (e.g. `Ronna.store`, `Ronna.web`, `Ronna.lsp`). \
                          Do NOT import API modules — they are globals, not packages. Only `@std/*` packages may be imported. \
                          Results are collected via `export default { ... }` or `Ronna.submit({ ... }, priority?)`. \
                          Multiple submits are merged recursively in order of priority (ascending), then call order. \
                          To list available modules, RETURN the result: `Ronna.submit(Ronna.enumerate())` (a bare expression is discarded — the output is `{}`). \
                          Then inspect a method's types with `Ronna.submit(Ronna.lsp.inspect(Ronna.web.search))` (pass the SDK reference, not a string). \
                          If execute_code behaves unexpectedly (empty results, async surprises), call the `read_manual` tool to read the harness manual."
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
            None => return ToolOutcome::Error("missing 'code' argument".to_string()),
        };

        let store = ctx.app.state::<Store>();
        match store.insert_code_execution(ctx.conversation_id, code, Some(ctx.tool_call_id.to_string()), Some(ctx.block_id)).await {
            Ok(_) => ToolOutcome::Pending,
            Err(e) => ToolOutcome::Error(format!("failed to enqueue: {e}")),
        }
    }

    fn spawn_reactor(&self, conv_id: i64, app: tauri::AppHandle, latched: ReadSignal<bool>) -> Option<JoinHandle<()>> {
        Some(tokio::spawn(run_executor(conv_id, app, latched)))
    }
}

/// Watches `code_executions` for pending rows, runs them in Deno, and
/// writes results back as tool_result/tool_error blocks.
async fn run_executor(conv_id: i64, app: tauri::AppHandle, latched: ReadSignal<bool>) {
    let store = app.state::<Store>();
    let db_changes = store.changes.watcher();
    let harness = runtime::harness_path(&app);
    let mut deno: Option<DenoRuntime> = None;
    let lsp = LspSdkHandler::new(harness);

    reactive! {
        db_changes.react();
        if !latched.get() {
            run_pending(conv_id, &app, &mut deno, &lsp).await;
        }
    }
}

pub(super) async fn run_pending(
    conv_id: i64,
    app: &tauri::AppHandle,
    deno: &mut Option<DenoRuntime>,
    lsp: &LspSdkHandler,
) {
    let store = app.state::<Store>();
    let harness = runtime::harness_path(app);

    let pending = match store.find_pending_executions(conv_id).await {
        Ok(p) if !p.is_empty() => p,
        _ => return,
    };

    if deno.is_none() {
        match DenoRuntime::spawn(&harness) {
            Ok(rt) => {
                info!(conversation_id = conv_id, "spawned deno runtime");
                *deno = Some(rt);
            }
            Err(e) => {
                tracing::error!(conversation_id = conv_id, error = %e, "failed to spawn deno runtime");
                // Fail all pending executions to prevent infinite retry
                let error_msg = e.to_string();
                for exec in &pending {
                    let _ = store.complete_code_execution(exec.id, 1, None, Some(e.to_string())).await;
                    if let Some(tool_call_id) = &exec.tool_call_id {
                        let _ = store.fail_tool_call_block(conv_id, tool_call_id.clone(), error_msg.clone(), exec.source_block_id.unwrap_or(0)).await;
                        super::clear_in_flight(conv_id, tool_call_id);
                    }
                }
                return;
            }
        }
    }
    let rt = deno.as_mut().unwrap();

    for exec in &pending {
        info!(conversation_id = conv_id, exec_id = exec.id, "executing code");
        if let Err(e) = lsp.open_agent_code(&exec.code).await {
            tracing::warn!(error = %e, "failed to open agent code in LSP");
        }
        let search_deferred = app.state::<Deferred<SearchRegistry>>();
        let search_registry = search_deferred.get().await;
        let search_key = store
            .find_conversation(conv_id)
            .await
            .ok()
            .flatten()
            .and_then(|c| c.search_provider_key);
        let file_store_deferred = app.state::<Deferred<std::sync::Arc<crate::file_store::FileStore>>>();
        let file_store = std::sync::Arc::clone(file_store_deferred.get().await);
        let proxy = AppProxyHandler::new(&store, conv_id, exec.source_block_id.unwrap_or(0), file_store, lsp.clone(), search_registry, search_key);
        let exec_id_str = exec.id.to_string();
        let result = rt.execute(&exec_id_str, &exec.code, &proxy).await;

        match &result {
            Ok(r) => {
                let exit_code = if r.ok { 0 } else { 1 };
                let result_json = serde_json::to_string(&r.value).ok();
                let _ = store.complete_code_execution(
                    exec.id,
                    exit_code,
                    result_json,
                    r.error.as_ref().map(|e| e.message.clone()),
                ).await;
                
                if let Some(tool_call_id) = &exec.tool_call_id {
                    if r.ok {
                        let _ = store.complete_tool_call_block(
                            conv_id,
                            tool_call_id.clone(),
                            r.value.to_string(),
                            exec.source_block_id.unwrap_or(0),
                        ).await;
                    } else {
                        tracing::warn!(
                            conversation_id = conv_id,
                            tool_call_id = %tool_call_id,
                            error = ?r.error,
                            value = ?r.value,
                            "code execution failed"
                        );
                        let error_msg = match r.error {
                            Some(ref err) if err.name == "PermissionDenied" => {
                                "Permission denied. Accessing environment variables, file system and the like is not allowed.".to_string()
                            }
                            Some(ref err) => {
                                let mut msg = format!("{}: {}", err.name, err.message);
                                if let Some(line) = err.line {
                                    msg.push_str(&format!(" (line {line}"));
                                    if let Some(col) = err.column {
                                        msg.push_str(&format!(":{col}"));
                                    }
                                    msg.push(')');
                                }
                                msg
                            }
                            None => "Code execution failed".to_string(),
                        };
                        let _ = store.fail_tool_call_block(
                            conv_id,
                            tool_call_id.clone(),
                            error_msg,
                            exec.source_block_id.unwrap_or(0),
                        ).await;
                    }
                    super::clear_in_flight(conv_id, tool_call_id);
                }
            }
            Err(e) => {
                let error_msg = e.to_string();
                let _ = store.complete_code_execution(exec.id, 1, None, Some(error_msg.clone())).await;
                if let Some(tool_call_id) = &exec.tool_call_id {
                    let _ = store.fail_tool_call_block(
                        conv_id,
                        tool_call_id.clone(),
                        error_msg,
                        exec.source_block_id.unwrap_or(0),
                    ).await;
                    super::clear_in_flight(conv_id, tool_call_id);
                }
            }
        }
    }

    info!(
        conversation_id = conv_id,
        exec_count = pending.len(),
        "code execution complete"
    );
}