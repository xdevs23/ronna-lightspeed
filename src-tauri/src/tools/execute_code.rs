use tauri::Manager;
use tokio::task::JoinHandle;
use tracing::info;

use crate::agency::BlockKind;
use crate::deferred::Deferred;
use crate::llm::types::ToolDefinition;
use crate::reactive;
use crate::reactivity::ReadSignal;
use crate::runtime::{self, DenoRuntime, proxy::{AppProxyHandler, LspSdkHandler}};
use crate::search::SearchRegistry;
use crate::store::{CodeExecution, ExecutionInsert, Store};

use super::{ToolContext, ToolHandler, ToolOutcome};

/// Enqueues code for the CER — does not execute it directly.
///
/// Inserts a `code_executions` row (pending). The CER independently picks
/// it up, runs it in Deno, and writes the result back as a tool_result block.
pub struct ExecuteCodeHandler;

#[async_trait::async_trait]
impl<R: tauri::Runtime> ToolHandler<R> for ExecuteCodeHandler {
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

    async fn execute(&self, input: &str, ctx: ToolContext<'_, R>) -> ToolOutcome {
        let code = match serde_json::from_str::<serde_json::Value>(input)
            .ok()
            .and_then(|v| v["code"].as_str().map(String::from))
        {
            Some(c) => c,
            None => return ToolOutcome::Error("missing 'code' argument".to_string()),
        };

        let store = ctx.app.state::<Store>();
        // The enqueue is idempotent per tool call — the DURABLE exactly-once
        // guard. A re-drive wakeup slipping past the in-memory IN_FLIGHT set
        // lands on AlreadyPresent and enqueues nothing; either way the call
        // stays Pending until the CER resolves the existing row.
        match store.insert_code_execution(ctx.conversation_id, code, Some(ctx.tool_call_id.to_string()), Some(ctx.block_id)).await {
            Ok(ExecutionInsert::Inserted(_)) => ToolOutcome::Pending,
            Ok(ExecutionInsert::AlreadyPresent(execution_id)) => {
                tracing::warn!(
                    conversation_id = ctx.conversation_id,
                    tool_call_id = ctx.tool_call_id,
                    execution_id,
                    "duplicate execute wakeup — the tool call's execution already exists"
                );
                ToolOutcome::Pending
            }
            Err(e) => ToolOutcome::Error(format!("failed to enqueue: {e}")),
        }
    }

    fn spawn_reactor(&self, conv_id: i64, app: tauri::AppHandle<R>, latched: ReadSignal<bool>) -> Option<JoinHandle<()>> {
        Some(tokio::spawn(run_executor(conv_id, app, latched)))
    }
}

/// Watches `code_executions` for pending rows, runs them in Deno, and
/// writes results back as tool_result/tool_error blocks.
async fn run_executor<R: tauri::Runtime>(conv_id: i64, app: tauri::AppHandle<R>, latched: ReadSignal<bool>) {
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

/// Is this pending execution's tool call ALREADY resolved in the ledger?
/// Defense-in-depth behind the idempotent enqueue: keyed on the call block
/// when `source_block_id` is recorded (model tool_call_ids can repeat across
/// turns), answered through the ToolCall kind's own resolution predicate.
async fn superseded_by_ledger(store: &Store, conv_id: i64, exec: &CodeExecution) -> bool {
    let Some(tool_call_id) = &exec.tool_call_id else {
        return false;
    };
    let Ok(ledger) = store.list_blocks(conv_id).await else {
        return false;
    };
    ledger
        .iter()
        .filter(|b| match exec.source_block_id {
            Some(source) => b.id == source,
            None => true,
        })
        .any(|b| match BlockKind::from_block(b) {
            BlockKind::ToolCall(call) => {
                call.tool_call_id == *tool_call_id && call.resolved_in(&ledger)
            }
            _ => false,
        })
}

pub(super) async fn run_pending<R: tauri::Runtime>(
    conv_id: i64,
    app: &tauri::AppHandle<R>,
    deno: &mut Option<DenoRuntime>,
    lsp: &LspSdkHandler,
) {
    let store = app.state::<Store>();
    let harness = runtime::harness_path(app);

    let all_pending = match store.find_pending_executions(conv_id).await {
        Ok(p) if !p.is_empty() => p,
        _ => return,
    };

    // Sweep superseded rows BEFORE touching Deno: a pending execution whose
    // tool call already has a result/error in the ledger never runs — it is
    // closed as superseded so it stops re-arming this loop.
    let mut pending = Vec::with_capacity(all_pending.len());
    for exec in all_pending {
        if superseded_by_ledger(&store, conv_id, &exec).await {
            tracing::info!(
                conversation_id = conv_id,
                exec_id = exec.id,
                tool_call_id = ?exec.tool_call_id,
                "pending execution superseded — its tool call is already resolved in the ledger"
            );
            if let Err(e) = store
                .complete_code_execution(exec.id, 0, None, Some("superseded: tool call already resolved".into()))
                .await
            {
                tracing::error!(conversation_id = conv_id, exec_id = exec.id, error = %e, "failed to close superseded execution");
            }
            if let Some(tool_call_id) = &exec.tool_call_id {
                super::clear_in_flight(conv_id, tool_call_id);
            }
            continue;
        }
        pending.push(exec);
    }
    if pending.is_empty() {
        return;
    }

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
#[cfg(test)]
mod dedupe_tests {
    use tauri::Manager;
    use tauri::test::MockRuntime;

    use crate::chat::Role;
    use crate::store::{ExecutionInsert, Store};
    use crate::tools::{ToolContext, ToolHandler, ToolOutcome};

    use super::*;

    async fn fixture() -> (Store, i64) {
        let store = Store::in_memory().unwrap();
        let conv = store
            .create_conversation("p".into(), "m".into(), "m".into(), "".into())
            .await
            .unwrap();
        (store, conv)
    }

    async fn execution_rows(store: &Store, conv: i64) -> Vec<crate::store::CodeExecution> {
        store.find_pending_executions(conv).await.unwrap()
    }

    /// The durable exactly-once guard at the store: a second insert for the
    /// same (conversation, tool_call_id) is a no-op that reports the
    /// existing row — pending OR finished.
    #[tokio::test]
    async fn insert_is_idempotent_per_tool_call() {
        let (store, conv) = fixture().await;

        let first = store
            .insert_code_execution(conv, "1 + 1".into(), Some("call-x".into()), None)
            .await
            .unwrap();
        let ExecutionInsert::Inserted(id) = first else {
            panic!("first enqueue inserts");
        };

        let second = store
            .insert_code_execution(conv, "1 + 1".into(), Some("call-x".into()), None)
            .await
            .unwrap();
        assert_eq!(second, ExecutionInsert::AlreadyPresent(id));
        assert_eq!(execution_rows(&store, conv).await.len(), 1);

        // A FINISHED row still blocks a re-insert — any prior row means this
        // call's execution already exists.
        store.complete_code_execution(id, 0, None, None).await.unwrap();
        let third = store
            .insert_code_execution(conv, "1 + 1".into(), Some("call-x".into()), None)
            .await
            .unwrap();
        assert_eq!(third, ExecutionInsert::AlreadyPresent(id));
    }

    /// The dedupe key is the ledger BLOCK, not the bare tool_call_id: a
    /// provider tool_call_id that repeats across turns (distinct call blocks)
    /// enqueues once PER block — otherwise the later call would starve behind
    /// the older finished row — while a re-drive of the SAME block (same
    /// stable block id) still collapses to one row.
    #[tokio::test]
    async fn reused_tool_call_id_on_a_new_block_enqueues_again() {
        let (store, conv) = fixture().await;

        // Two distinct call BLOCKS that happen to carry the same provider
        // tool_call_id "call-x" (the cross-turn reuse the sibling defense
        // names). source_block_id FKs into blocks, so these are real rows.
        let block_1 = store
            .insert_tool_call_block(conv, Role::Assistant, "call-x".into(), "execute_code".into(), "{}".into(), false, None)
            .await
            .unwrap();
        let block_2 = store
            .insert_tool_call_block(conv, Role::Assistant, "call-x".into(), "execute_code".into(), "{}".into(), false, None)
            .await
            .unwrap();

        // Turn 1: enqueue against block_1, then finish it.
        let first = store
            .insert_code_execution(conv, "1".into(), Some("call-x".into()), Some(block_1))
            .await
            .unwrap();
        let ExecutionInsert::Inserted(first_id) = first else { panic!("first enqueue inserts") };
        store.complete_code_execution(first_id, 0, None, None).await.unwrap();

        // A re-drive of the SAME block dedupes even though the row finished.
        let redrive = store
            .insert_code_execution(conv, "1".into(), Some("call-x".into()), Some(block_1))
            .await
            .unwrap();
        assert!(matches!(redrive, ExecutionInsert::AlreadyPresent(_)), "same block re-drive dedupes");

        // Turn 2: the provider reuses "call-x" on the DISTINCT block_2 — a
        // genuinely new call that must get its own execution, not starve
        // behind the older finished row.
        let second = store
            .insert_code_execution(conv, "1".into(), Some("call-x".into()), Some(block_2))
            .await
            .unwrap();
        assert!(matches!(second, ExecutionInsert::Inserted(_)), "a distinct call block enqueues again");
    }

    /// Keyless (manual) executions keep today's behavior: every insert lands.
    #[tokio::test]
    async fn keyless_executions_always_insert() {
        let (store, conv) = fixture().await;
        for _ in 0..2 {
            let inserted = store
                .insert_code_execution(conv, "2 + 2".into(), None, None)
                .await
                .unwrap();
            assert!(matches!(inserted, ExecutionInsert::Inserted(_)));
        }
        assert_eq!(execution_rows(&store, conv).await.len(), 2);
    }

    /// The live double-execution shape, through the REAL handler: two
    /// execute() calls for the same tool_call_id (the re-drive wakeup that
    /// slipped past IN_FLIGHT) yield exactly ONE code_executions row.
    #[tokio::test]
    async fn double_execute_enqueues_exactly_one_row() {
        let (store, conv) = fixture().await;
        let app = tokio::task::spawn_blocking(tauri::test::mock_app).await.unwrap();
        app.manage(store.clone());

        let call_block = store
            .insert_tool_call_block(conv, Role::Assistant, "call-dup".into(), "execute_code".into(), "{}".into(), false, None)
            .await
            .unwrap();

        let handler = ExecuteCodeHandler;
        for _ in 0..2 {
            let ctx = ToolContext::<MockRuntime> {
                conversation_id: conv,
                tool_call_id: "call-dup",
                block_id: call_block,
                app: app.handle(),
            };
            let outcome =
                ToolHandler::<MockRuntime>::execute(&handler, r#"{"code":"1"}"#, ctx).await;
            assert!(matches!(outcome, ToolOutcome::Pending));
        }

        assert_eq!(execution_rows(&store, conv).await.len(), 1, "one row, one execution");
    }

    /// CER defense-in-depth: a pending execution whose tool call is already
    /// resolved in the ledger is closed as superseded and NEVER run — the
    /// Deno runtime is not even spawned, and no new result block lands.
    #[tokio::test]
    async fn run_pending_supersedes_an_already_resolved_call() {
        let (store, conv) = fixture().await;
        let app = tokio::task::spawn_blocking(tauri::test::mock_app).await.unwrap();
        app.manage(store.clone());

        let call_block = store
            .insert_tool_call_block(conv, Role::Assistant, "call-done".into(), "execute_code".into(), "{}".into(), false, None)
            .await
            .unwrap();
        let ExecutionInsert::Inserted(exec_id) = store
            .insert_code_execution(conv, "1".into(), Some("call-done".into()), Some(call_block))
            .await
            .unwrap()
        else {
            panic!("enqueue inserts");
        };
        // The first execution's result already landed.
        store
            .complete_tool_call_block(conv, "call-done".into(), "42".into(), call_block)
            .await
            .unwrap();

        let mut deno = None;
        let lsp = LspSdkHandler::new(std::env::temp_dir());
        run_pending(conv, app.handle(), &mut deno, &lsp).await;

        assert!(deno.is_none(), "the superseded sweep never touches Deno");
        let exec = store.find_code_execution(exec_id).await.unwrap().unwrap();
        assert_eq!(exec.exit_code, Some(0), "closed, not left pending");
        assert!(exec.stderr.unwrap().contains("superseded"));
        assert!(execution_rows(&store, conv).await.is_empty());

        let results = store.list_blocks(conv).await.unwrap();
        assert_eq!(
            results.iter().filter(|b| b.block_type == "tool_result").count(),
            1,
            "no second result block — the body never ran"
        );
    }
}
