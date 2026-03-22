mod actor;
mod parse;
pub mod store;

/// Instructions appended to the system prompt for CC sessions.
/// Teaches the model how to use the execute_code tool correctly.
const TOOL_INSTRUCTIONS: &str = "\n\n\
# Tool usage: execute_code

Your only tool is `execute_code`, which runs TypeScript in a sandboxed Deno runtime. \
Results are ONLY returned via `export default { ... }` or `Ronna.submit({ ... })`. \
Bare expressions return nothing — you will get an empty `{}` back. \
Always capture and return results explicitly.\n\n\
Discovery workflow:\n\
1. `export default Ronna.enumerate()` — lists available SDK modules\n\
2. `export default await Ronna.lsp.inspect(Ronna.someModule.someMethod)` — returns type signature and docs\n\n\
Example — web search:\n\
```ts\n\
const snippets = [];\n\
for await (const result of Ronna.web.search(\"query\")) {\n\
  snippets.push(result);\n\
  if (snippets.length >= 5) break;\n\
}\n\
export default { snippets };\n\
```\n\n\
Example — fetch and extract:\n\
```ts\n\
const page = await Ronna.web.fetch(\"https://example.com\");\n\
const matches = await page.findSnippets(\"search term\");\n\
export default { title: page.title, matches };\n\
```\n\n\
IMPORTANT: Never guess at property names or method signatures. \
If you are unsure what an object or module exposes, use `Ronna.lsp.inspect()` first.";

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_stream::wrappers::LinesStream;
use tokio_stream::StreamExt as _;
use tracing::{info, warn};

use crate::chat::{Block, Role as ChatRole};
use crate::store::StoreError;

use super::provider_module::{ProviderModule, StreamContext, StreamOutput};
use super::types::*;

// --- Auth status ---

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthStatus {
    Authenticated,
    NotAuthenticated,
    #[default]
    CliNotFound,
}

fn check_auth(binary_path: Option<&str>) -> AuthStatus {
    match binary_path {
        None => AuthStatus::CliNotFound,
        Some(_) => {
            let home = std::env::var("HOME").unwrap_or_default();
            let credentials = Path::new(&home).join(".claude/.credentials.json");
            if credentials.exists() {
                AuthStatus::Authenticated
            } else {
                AuthStatus::NotAuthenticated
            }
        }
    }
}

const ALLOWED_VARS: &[&str] = &[
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
];

/// Resolve the runtime base directory: `$XDG_RUNTIME_DIR/ronna`.
/// Falls back to `/tmp/ronna` if the env var is unset (unlikely on systemd).
fn runtime_dir() -> PathBuf {
    std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"))
        .join("ronna")
}


fn expand_path_vars(input: &str) -> String {
    let mut result = input.to_string();
    for key in ALLOWED_VARS {
        if let Ok(value) = std::env::var(key) {
            result = result.replace(&format!("${key}"), &value);
            result = result.replace(&format!("${{{key}}}"), &value);
        }
    }
    result
}

fn probe_system() -> Value {
    let cli_path = which::which("claude")
        .ok()
        .map(|p| p.to_string_lossy().into_owned());

    let nix_available = which::which("nix").is_ok();

    let auth_status = check_auth(cli_path.as_deref());

    serde_json::json!({
        "cli_path": cli_path,
        "nix_available": nix_available,
        "auth_status": auth_status,
    })
}

// --- Binary resolution ---

fn resolve_binary(config: &Value) -> Option<PathBuf> {
    let source = config["source"].as_str().unwrap_or("auto_detect");

    if let Some(cached) = config["binary_path"].as_str() {
        let path = PathBuf::from(cached);
        if path.exists() {
            return Some(path);
        }
    }

    match source {
        "auto_detect" => which::which("claude").ok(),
        "absolute_path" => config["binary_path"].as_str().map(PathBuf::from),
        "nix_flake" => config["binary_path"].as_str().map(PathBuf::from),
        _ => None,
    }
}

// --- Nix build ---

async fn nix_build(flake_url: &str) -> Result<PathBuf, LlmError> {
    let output = Command::new("nix")
        .args(["build", flake_url, "--impure", "--no-link", "--print-out-paths"])
        .env("NIXPKGS_ALLOW_UNFREE", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| LlmError::Config(format!("nix build failed to start: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(LlmError::Config(format!("nix build failed: {stderr}")));
    }

    let store_path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let binary = PathBuf::from(format!("{store_path}/bin/claude"));

    if !binary.exists() {
        return Err(LlmError::Config(format!(
            "claude binary not found at {}",
            binary.display()
        )));
    }

    Ok(binary)
}

/// Like `nix_build` but streams stderr lines to a progress callback.
async fn nix_build_with_progress(
    flake_url: &str,
    progress: &(dyn Fn(String) + Send + Sync),
) -> Result<PathBuf, LlmError> {
    let mut child = Command::new("nix")
        .args(["build", flake_url, "--impure", "--no-link", "--print-out-paths"])
        .env("NIXPKGS_ALLOW_UNFREE", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| LlmError::Config(format!("nix build failed to start: {e}")))?;

    if let Some(stderr) = child.stderr.take() {
        let reader = BufReader::new(stderr);
        let mut lines = LinesStream::new(reader.lines());
        while let Some(Ok(line)) = lines.next().await {
            if !line.trim().is_empty() {
                progress(line);
            }
        }
    }

    let output = child
        .wait_with_output()
        .await
        .map_err(|e| LlmError::Config(format!("nix build failed: {e}")))?;

    if !output.status.success() {
        return Err(LlmError::Config("nix build failed".into()));
    }

    let store_path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let binary = PathBuf::from(format!("{store_path}/bin/claude"));

    if !binary.exists() {
        return Err(LlmError::Config(format!(
            "claude binary not found at {}",
            binary.display()
        )));
    }

    Ok(binary)
}

// --- Module ---

fn cli_version(binary: &str) -> Option<String> {
    let output = std::process::Command::new(binary)
        .arg("--version")
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let raw = String::from_utf8_lossy(&output.stdout);
    let version = raw.lines().next()?.trim().to_string();
    if version.is_empty() { None } else { Some(version) }
}

pub struct ClaudeCodeModule {
    actors: actor::ActorRegistry,
    mcp: Arc<crate::runtime::mcp::McpServer>,
    provider_bus: Arc<crate::provider_bus::ProviderBus>,
    store: store::ClaudeCodeStore,
}

impl ClaudeCodeModule {
    pub async fn new(
        mcp: Arc<crate::runtime::mcp::McpServer>,
        provider_bus: Arc<crate::provider_bus::ProviderBus>,
        tx: crate::store::StoreTx,
    ) -> Self {
        let store = store::ClaudeCodeStore::new(tx)
            .await
            .expect("claude_code domain migration failed");
        Self { actors: actor::new_registry(), mcp, provider_bus, store }
    }

    /// Write conversation history as a CC-compatible JSONL file for `--resume`.
    ///
    /// Returns `(path, watermark)` where watermark is the highest block ID
    /// included in the file. Blocks from the current user turn (after the
    /// last assistant block) are excluded — those go via stdin.
    fn write_session_jsonl(
        blocks: &[Block],
        conv_id: i64,
    ) -> Result<(PathBuf, i64), LlmError> {
        let sessions_dir = runtime_dir().join("sessions");
        std::fs::create_dir_all(&sessions_dir)
            .map_err(|e| LlmError::Config(format!("failed to create sessions dir: {e}")))?;

        let path = sessions_dir.join(format!("{conv_id}.jsonl"));

        // Find the split point: everything up to and including the last
        // assistant block is history; the trailing user/tool blocks are the
        // new turn that will be sent via stdin.
        let last_assistant_idx = blocks
            .iter()
            .rposition(|b| b.role == Some(ChatRole::Assistant));

        let history_end = match last_assistant_idx {
            Some(idx) => idx + 1,
            None => 0, // no assistant blocks — first message, JSONL is empty
        };

        let history = &blocks[..history_end];
        let watermark = history.last().map(|b| b.id).unwrap_or(0);

        use std::io::Write;
        let file = std::fs::File::create(&path)
            .map_err(|e| LlmError::Config(format!("failed to create session JSONL: {e}")))?;
        let mut writer = std::io::BufWriter::new(file);

        // Group contiguous same-role blocks into single JSONL entries.
        let mut i = 0;
        while i < history.len() {
            let role = match history[i].role {
                Some(r) => r,
                None => { i += 1; continue; }
            };

            match role {
                ChatRole::User | ChatRole::Tool => {
                    // Collect contiguous user/tool blocks into one user message.
                    // Mixes plain text parts and MCP tool_result content blocks.
                    let mut content_parts: Vec<Value> = Vec::new();
                    while i < history.len()
                        && (history[i].role == Some(ChatRole::User)
                            || history[i].role == Some(ChatRole::Tool))
                    {
                        let block = &history[i];
                        match block.block_type.as_str() {
                            "text" | "quote" | "code" => {
                                let text = block.fields.get("content")
                                    .and_then(|v| v.as_str()).unwrap_or("");
                                if !text.is_empty() {
                                    content_parts.push(serde_json::json!({
                                        "type": "text",
                                        "text": text,
                                    }));
                                }
                            }
                            "tool_result" => {
                                let tool_call_id = block.fields.get("tool_call_id")
                                    .and_then(|v| v.as_str()).unwrap_or("");
                                let result = block.fields.get("content")
                                    .and_then(|v| v.as_str()).unwrap_or("");
                                content_parts.push(serde_json::json!({
                                    "type": "tool_result",
                                    "tool_use_id": tool_call_id,
                                    "content": [{ "type": "text", "text": result }],
                                }));
                            }
                            "tool_error" => {
                                let tool_call_id = block.fields.get("tool_call_id")
                                    .and_then(|v| v.as_str()).unwrap_or("");
                                let error = block.fields.get("error")
                                    .and_then(|v| v.as_str()).unwrap_or("");
                                content_parts.push(serde_json::json!({
                                    "type": "tool_result",
                                    "tool_use_id": tool_call_id,
                                    "is_error": true,
                                    "content": [{ "type": "text", "text": error }],
                                }));
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                    if !content_parts.is_empty() {
                        let entry = serde_json::json!({
                            "type": "user",
                            "message": {
                                "role": "user",
                                "content": content_parts,
                            }
                        });
                        serde_json::to_writer(&mut writer, &entry)
                            .map_err(|e| LlmError::Config(format!("jsonl write error: {e}")))?;
                        writeln!(writer)
                            .map_err(|e| LlmError::Config(format!("jsonl write error: {e}")))?;
                    }
                }
                ChatRole::Assistant => {
                    // Collect contiguous assistant blocks into one assistant
                    // message with array-format content.
                    let mut content_blocks: Vec<Value> = Vec::new();
                    while i < history.len() && history[i].role == Some(ChatRole::Assistant) {
                        let block = &history[i];
                        match block.block_type.as_str() {
                            "text" => {
                                let text = block.fields.get("content")
                                    .and_then(|v| v.as_str()).unwrap_or("");
                                if !text.is_empty() {
                                    content_blocks.push(serde_json::json!({
                                        "type": "text",
                                        "text": text,
                                    }));
                                }
                            }
                            "tool_call" => {
                                let tool_call_id = block.fields.get("tool_call_id")
                                    .and_then(|v| v.as_str()).unwrap_or("");
                                let name = block.fields.get("name")
                                    .and_then(|v| v.as_str()).unwrap_or("");
                                let input_str = block.fields.get("input")
                                    .and_then(|v| v.as_str()).unwrap_or("{}");
                                let input: Value = serde_json::from_str(input_str)
                                    .unwrap_or(Value::Object(Default::default()));
                                content_blocks.push(serde_json::json!({
                                    "type": "tool_use",
                                    "id": tool_call_id,
                                    "name": name,
                                    "input": input,
                                }));
                            }
                            // Transient/streaming blocks are skipped to avoid
                            // duplicating finalized blocks.
                            "streaming" | "streaming_tool_call"
                            | "streaming_thinking" | "thinking" | "status" => {}
                            _ => {}
                        }
                        i += 1;
                    }
                    if !content_blocks.is_empty() {
                        let entry = serde_json::json!({
                            "type": "assistant",
                            "message": {
                                "role": "assistant",
                                "content": content_blocks,
                            }
                        });
                        serde_json::to_writer(&mut writer, &entry)
                            .map_err(|e| LlmError::Config(format!("jsonl write error: {e}")))?;
                        writeln!(writer)
                            .map_err(|e| LlmError::Config(format!("jsonl write error: {e}")))?;
                    }
                }
                ChatRole::System => {
                    // System blocks are passed via --system-prompt, skip.
                    i += 1;
                }
            }
        }

        writer.flush()
            .map_err(|e| LlmError::Config(format!("jsonl flush error: {e}")))?;

        info!(
            conversation_id = conv_id,
            path = %path.display(),
            history_blocks = history.len(),
            watermark,
            "wrote session JSONL"
        );

        Ok((path, watermark))
    }

}

impl ProviderModule for ClaudeCodeModule {
    fn type_id(&self) -> &'static str {
        "claude_code"
    }

    fn display_name(&self) -> &'static str {
        "Claude Code"
    }

    fn description(&self) -> &'static str {
        "Claude via CLI subprocess with OAuth"
    }

    fn cheapest_model(&self) -> Option<&'static str> {
        Some("claude-haiku-4-5-20251001")
    }

    fn summary(&self, provider_id: String) -> Pin<Box<dyn Future<Output = Result<Option<String>, StoreError>> + Send + '_>> {
        Box::pin(async move { self.store.summary(provider_id).await })
    }

    fn get_config(&self, provider_id: String) -> Pin<Box<dyn Future<Output = Result<Option<Value>, StoreError>> + Send + '_>> {
        Box::pin(async move {
            let config = self.store.get_config(provider_id).await?;
            Ok(config.map(|c| {
                let auth_status = check_auth(c.binary_path.as_deref());
                let mut val = serde_json::to_value(c).unwrap();
                val["auth_status"] = serde_json::to_value(auth_status).unwrap();
                val
            }))
        })
    }

    fn save_config(&self, provider_id: String, config: Value) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + '_>> {
        Box::pin(async move {
            tracing::info!(provider_id, config = %config, "cc save_config: deserializing");
            let typed: store::ClaudeCodeConfig = serde_json::from_value(config)
                .map_err(|e| {
                    tracing::error!(error = %e, "cc save_config: deserialization failed");
                    StoreError::Other(e.to_string())
                })?;
            tracing::info!(provider_id, "cc save_config: writing to store");
            self.store.save_config(provider_id, typed).await?;
            tracing::info!("cc save_config: done");
            Ok(())
        })
    }

    fn delete_config(&self, provider_id: String) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + '_>> {
        Box::pin(async move { self.store.delete_config(provider_id).await })
    }

    fn probe(&self) -> Pin<Box<dyn Future<Output = Result<Value, LlmError>> + Send + '_>> {
        Box::pin(async { Ok(probe_system()) })
    }

    fn stream(
        &self,
        ctx: StreamContext,
    ) -> Pin<Box<dyn Future<Output = Result<StreamOutput, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let conv_id = ctx.conversation_id;

            let handle = actor::ensure_actor(&self.actors, conv_id, self.mcp.clone(), self.provider_bus.clone());

            // Lifecycle channel — content events go directly to the ProviderBus
            // from the stdout reader task. This channel exists only to keep the
            // provider_actor's stream alive until the turn completes.
            let (lifecycle_tx, lifecycle_rx) = mpsc::unbounded_channel();

            handle.tx.send(actor::WorkItem::Turn { ctx, _lifecycle_tx: lifecycle_tx })
                .map_err(|_| LlmError::Stream("cc actor channel closed".into()))?;

            let event_stream: EventStream = Box::pin(
                tokio_stream::wrappers::UnboundedReceiverStream::new(lifecycle_rx),
            );

            Ok(StreamOutput {
                events: event_stream,
            })
        })
    }

    fn list_models(
        &self,
        config: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ModelInfo>, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let binary = resolve_binary(&config)
                .ok_or_else(|| LlmError::Config("claude binary not found".into()))?;

            let use_subscription = config["use_subscription"].as_bool().unwrap_or(true);

            let schema = serde_json::json!({
                "type": "object",
                "properties": {
                    "models": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "name": { "type": "string" }
                            },
                            "required": ["id", "name"]
                        }
                    }
                },
                "required": ["models"]
            });
            let schema_str = schema.to_string();

            let mut args: Vec<&str> = vec![
                "--print",
                "List available Claude models with their API IDs and display names.",
                "--tools", "",
                "--model", "haiku",
                "--output-format", "json",
                "--json-schema", &schema_str,
                "--setting-sources", "",
            ];

            let api_key_owned;
            if !use_subscription {
                if let Some(key) = config["api_key"].as_str() {
                    api_key_owned = key.to_string();
                    args.push("--api-key");
                    args.push(&api_key_owned);
                }
            }

            info!(binary = %binary.display(), "querying claude cli for available models");

            let child = Command::new(&binary)
                .args(&args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| LlmError::Config(format!("failed to spawn claude: {e}")))?;

            let output = tokio::time::timeout(
                std::time::Duration::from_secs(30),
                child.wait_with_output(),
            )
            .await
            .map_err(|_| {
                warn!("claude model query timed out after 30s");
                LlmError::Config("claude model query timed out (30s)".into())
            })?
            .map_err(|e| LlmError::Config(format!("failed to run claude: {e}")))?;

            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.is_empty() {
                warn!(stderr = %stderr, "claude model query stderr");
            }

            if !output.status.success() {
                return Err(LlmError::Config(format!("claude model query failed: {stderr}")));
            }

            let stdout = String::from_utf8_lossy(&output.stdout);
            info!(stdout_len = stdout.len(), "claude model query completed");
            let result: Value = serde_json::from_str(&stdout)
                .map_err(LlmError::Json)?;

            let entries = result["structured_output"]["models"]
                .as_array()
                .ok_or_else(|| LlmError::Stream(
                    "claude cli returned no structured_output.models".into(),
                ))?;

            let models = entries
                .iter()
                .filter_map(|v| {
                    let id = v["id"].as_str()?;
                    let name = v["name"].as_str().unwrap_or(id);
                    Some(ModelInfo {
                        id: id.to_string(),
                        name: name.to_string(),
                        vendor: "Anthropic".to_string(),
                    })
                })
                .collect();

            Ok(models)
        })
    }

    fn preflight(
        &self,
        config: Value,
        progress: Box<dyn Fn(String) + Send + Sync>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let source = config["source"].as_str().unwrap_or("auto_detect");
            let mut result = config.clone();

            match source {
                "auto_detect" => {
                    progress("Detecting claude binary...".into());
                    match which::which("claude") {
                        Ok(path) => {
                            let path_str = path.to_string_lossy().to_string();
                            progress(format!("Found: {path_str}"));
                            result["binary_path"] = Value::String(path_str);
                        }
                        Err(_) => {
                            return Err(LlmError::Config(
                                "claude binary not found in PATH".into(),
                            ));
                        }
                    }
                }
                "nix_flake" => {
                    let raw_url = config["flake_url"]
                        .as_str()
                        .ok_or_else(|| LlmError::Config("flake_url required for nix_flake source".into()))?;
                    let flake_url = expand_path_vars(raw_url);

                    progress(format!("Building {flake_url}..."));
                    let binary = nix_build_with_progress(&flake_url, &*progress).await?;
                    let path_str = binary.to_string_lossy().to_string();
                    progress(format!("Built: {path_str}"));
                    result["binary_path"] = Value::String(path_str);
                }
                "absolute_path" => {
                    let path = config["binary_path"]
                        .as_str()
                        .ok_or_else(|| LlmError::Config("binary_path required".into()))?;

                    progress(format!("Verifying {path}..."));
                    if !Path::new(path).exists() {
                        return Err(LlmError::Config(format!(
                            "binary not found at {path}"
                        )));
                    }
                    progress(format!("Verified: {path}"));
                }
                other => {
                    return Err(LlmError::Config(format!("unknown source: {other}")));
                }
            }

            Ok(result)
        })
    }

    fn startup_init(&self, config: Value) -> Pin<Box<dyn Future<Output = Result<Value, LlmError>> + Send + '_>> {
        Box::pin(async move {
            let source = config["source"].as_str().unwrap_or("auto_detect");
            if source != "nix_flake" {
                return Ok(config);
            }

            let raw_url = match config["flake_url"].as_str() {
                Some(u) => u,
                None => return Ok(config),
            };
            let flake_url = expand_path_vars(raw_url);

            info!(flake_url = %flake_url, "startup: building claude code from nix flake");

            match nix_build(&flake_url).await {
                Ok(binary) => {
                    let path_str = binary.to_string_lossy().to_string();
                    info!(binary = %path_str, "startup: nix build succeeded");
                    let mut updated = config.clone();
                    updated["binary_path"] = Value::String(path_str);
                    Ok(updated)
                }
                Err(e) => {
                    warn!(error = %e, "startup: nix build failed, keeping cached binary_path");
                    Ok(config)
                }
            }
        })
    }

}
