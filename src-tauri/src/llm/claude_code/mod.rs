mod parse;
mod pool;
pub mod store;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::stream::{self, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_stream::wrappers::LinesStream;
use tracing::{info, warn};

use crate::chat::{Block, Role as ChatRole};
use crate::store::StoreError;

use super::provider_module::{ProviderModule, StreamContext, StreamOutput};
use super::types::*;

use pool::{AcquiredProcess, ProcessEntry, ProcessPool, StdinMessage, StdinUserContent, TurnStream};

const CC_TOOL_INSTRUCTIONS: &str = "\n\n\
# Tool execution

Results from execute_code are delivered **asynchronously** as follow-up messages, \
not inline in the tool call response. After calling execute_code, you MUST stop \
generating and end your turn. The result will arrive as the next message in the \
conversation. Never assume the tool failed just because you don't see an inline \
result — wait for the follow-up message.";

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
    pool: ProcessPool,
    mcp: Arc<crate::runtime::mcp::McpServer>,
    store: store::ClaudeCodeStore,
}

impl ClaudeCodeModule {
    pub async fn new(mcp: Arc<crate::runtime::mcp::McpServer>, tx: crate::store::StoreTx) -> Self {
        let store = store::ClaudeCodeStore::new(tx)
            .await
            .expect("claude_code domain migration failed");
        Self { pool: ProcessPool::new(), mcp, store }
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
            .rposition(|b| b.role == ChatRole::Assistant);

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
            let role = history[i].role;

            match role {
                ChatRole::User | ChatRole::Tool => {
                    // Collect contiguous user/tool blocks into one user message.
                    let mut parts: Vec<String> = Vec::new();
                    while i < history.len()
                        && (history[i].role == ChatRole::User
                            || history[i].role == ChatRole::Tool)
                    {
                        let block = &history[i];
                        let content = block
                            .fields
                            .get("content")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");

                        match block.block_type.as_str() {
                            "text" | "quote" | "code" => {
                                if !content.is_empty() {
                                    parts.push(content.to_string());
                                }
                            }
                            "tool_result" => {
                                if !content.is_empty() {
                                    parts.push(format!("[Tool result]\n{content}"));
                                }
                            }
                            "tool_error" => {
                                if !content.is_empty() {
                                    parts.push(format!("[Tool error]\n{content}"));
                                }
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                    if !parts.is_empty() {
                        let entry = serde_json::json!({
                            "type": "user",
                            "message": {
                                "role": "user",
                                "content": parts.join("\n\n"),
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
                    while i < history.len() && history[i].role == ChatRole::Assistant {
                        let block = &history[i];
                        let text = block
                            .fields
                            .get("content")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");

                        match block.block_type.as_str() {
                            "text" => {
                                if !text.is_empty() {
                                    content_blocks.push(serde_json::json!({
                                        "type": "text",
                                        "text": text,
                                    }));
                                }
                            }
                            // "streaming" is transient — skipped to avoid
                            // duplicating the finalized "text" block.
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

    /// Spawn a new Claude Code subprocess with bidirectional stream-json I/O.
    ///
    /// Conversation history is serialized to a JSONL file and loaded via
    /// `--resume <file.jsonl>`. Only the current user turn is sent via stdin.
    async fn spawn_process(
        &self,
        conversation_id: i64,
        ctx: &StreamContext,
    ) -> Result<AcquiredProcess, LlmError> {
        let binary = resolve_binary(&ctx.config)
            .ok_or_else(|| LlmError::Config("claude binary not found".into()))?;

        let runtime_base = runtime_dir();
        let workspace_dir = runtime_base.join("workspace");
        let plugins_dir = runtime_base.join("plugins");
        std::fs::create_dir_all(&workspace_dir).ok();
        std::fs::create_dir_all(&plugins_dir).ok();

        let thinking = ctx.config["thinking"].as_bool().unwrap_or(true);
        let effort = ctx.config["effort"].as_str().unwrap_or("high");
        let cli_settings = serde_json::json!({ "alwaysThinkingEnabled": thinking });
        let use_subscription = ctx.config["use_subscription"].as_bool().unwrap_or(true);

        let work_dir = ctx.config["work_dir"].as_str()
            .map(PathBuf::from)
            .unwrap_or(workspace_dir);

        // Register MCP token for this conversation
        self.mcp.revoke_tokens(conversation_id);
        let mcp_token = self.mcp.register_token(conversation_id);
        let mcp_config = serde_json::json!({
            "mcpServers": {
                "ronna": {
                    "type": "http",
                    "url": format!("http://127.0.0.1:{}/mcp", self.mcp.port()),
                    "headers": {
                        "Authorization": format!("Bearer {mcp_token}"),
                    }
                }
            }
        });

        // Write conversation history to JSONL for --resume
        let (jsonl_path, watermark) =
            Self::write_session_jsonl(&ctx.blocks, conversation_id)?;

        let mcp_tool_names = self.mcp.prefixed_tool_names();

        let mut args: Vec<String> = vec![
            "--print".into(),
            "--input-format".into(), "stream-json".into(),
            "--output-format".into(), "stream-json".into(),
            "--verbose".into(),
            "--tools".into(), mcp_tool_names.clone(),
            "--allowedTools".into(), mcp_tool_names,
            "--strict-mcp-config".into(),
            "--no-chrome".into(),
            "--include-partial-messages".into(),
            "--disable-slash-commands".into(),
            "--setting-sources".into(), String::new(),
            "--plugin-dir".into(), plugins_dir.to_string_lossy().into_owned(),
            "--effort".into(), effort.into(),
            "--settings".into(), cli_settings.to_string(),
            "--mcp-config".into(), mcp_config.to_string(),
            "--resume".into(), jsonl_path.to_string_lossy().into_owned(),
        ];

        args.push("--model".into());
        args.push(ctx.model.clone());

        // First system block becomes the system prompt.
        let first_system = ctx.blocks.iter()
            .find(|b| b.role == ChatRole::System)
            .and_then(|b| b.fields.get("content").and_then(|v| v.as_str()).map(String::from));

        {
            let mut prompt = first_system.unwrap_or_default();
            prompt.push_str(CC_TOOL_INSTRUCTIONS);
            args.push("--system-prompt".into());
            args.push(prompt);
        }

        if !use_subscription {
            if let Some(key) = ctx.config["api_key"].as_str() {
                args.push("--api-key".into());
                args.push(key.to_string());
            }
        }

        info!(
            binary = %binary.display(),
            model = %ctx.model,
            conversation_id,
            jsonl = %jsonl_path.display(),
            watermark,
            "spawning claude subprocess with JSONL history"
        );

        let mut child = Command::new(&binary)
            .args(&args)
            .current_dir(&work_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| LlmError::Config(format!("failed to spawn claude: {e}")))?;

        let stdin = child.stdin.take()
            .ok_or_else(|| LlmError::Stream("no stdin from claude process".into()))?;
        let stdout = child.stdout.take()
            .ok_or_else(|| LlmError::Stream("no stdout from claude process".into()))?;

        if let Some(stderr) = child.stderr.take() {
            let cid = conversation_id;
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        warn!(conversation_id = cid, line, "claude cli stderr");
                    }
                }
            });
        }

        let (tx, rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_flag = alive.clone();
        let cid = conversation_id;
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
            alive_flag.store(false, Ordering::Relaxed);
            info!(conversation_id = cid, "claude stdout reader ended");
        });

        let stdin_arc = Arc::new(tokio::sync::Mutex::new(stdin));

        self.pool.register(conversation_id, ProcessEntry {
            stdin: stdin_arc.clone(),
            line_rx: None, // taken — returned by TurnStream on drop
            last_activity: tokio::time::Instant::now(),
            model: ctx.model.clone(),
            alive,
            sent_block_id: watermark,
            _child: child,
        });

        Ok(AcquiredProcess {
            stdin: stdin_arc,
            line_rx: rx,
            sent_block_id: watermark,
        })
    }

    /// Build the stream-json stdin message for a user turn.
    /// Build stdin messages from unsent blocks. Returns one JSON line per
    /// message to write to CC's stdin. Tool result blocks become their own
    /// user message; regular user text blocks are grouped together.
    fn build_stdin_messages(blocks: &[Block], sent_block_id: i64) -> Vec<String> {
        let new_blocks: Vec<_> = blocks.iter()
            .filter(|b| b.id > sent_block_id && b.role != ChatRole::System && b.role != ChatRole::Assistant)
            .collect();

        if new_blocks.is_empty() {
            return vec![];
        }

        let escape_delimiters = |text: &str| -> String {
            text.replace("<|SYSTEM|>", "<|SYSTEM(escaped)|>")
                .replace("<|/SYSTEM|>", "<|/SYSTEM(escaped)|>")
        };

        let mut messages = Vec::new();

        // Group contiguous blocks: tool_result blocks always get their own message.
        let mut user_text_parts: Vec<String> = Vec::new();

        let flush_user_text = |parts: &mut Vec<String>, out: &mut Vec<String>| {
            if parts.is_empty() { return; }
            let content = parts.join("\n\n");
            let msg = StdinMessage::User {
                message: StdinUserContent { role: "user", content },
            };
            out.push(serde_json::to_string(&msg).unwrap());
            parts.clear();
        };

        for block in &new_blocks {
            let str_field = |key: &str| -> &str {
                block.fields.get(key).and_then(|v| v.as_str()).unwrap_or("")
            };
            match block.block_type.as_str() {
                "text" => {
                    user_text_parts.push(escape_delimiters(str_field("content")));
                }
                "tool_result" => {
                    flush_user_text(&mut user_text_parts, &mut messages);
                    let content = str_field("content");
                    let msg = StdinMessage::User {
                        message: StdinUserContent {
                            role: "user",
                            content: format!("[Tool result]\n{content}"),
                        },
                    };
                    messages.push(serde_json::to_string(&msg).unwrap());
                }
                "tool_error" => {
                    flush_user_text(&mut user_text_parts, &mut messages);
                    let content = str_field("content");
                    let msg = StdinMessage::User {
                        message: StdinUserContent {
                            role: "user",
                            content: format!("[Tool error]\n{content}"),
                        },
                    };
                    messages.push(serde_json::to_string(&msg).unwrap());
                }
                "quote" => {
                    user_text_parts.push(super::render::render_quote(str_field("text")));
                }
                "code" => {
                    let lang = block.fields.get("language").and_then(|v| v.as_str());
                    user_text_parts.push(super::render::render_code(lang, str_field("content")));
                }
                _ => {}
            }
        }
        flush_user_text(&mut user_text_parts, &mut messages);

        messages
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

            let mut prefix_events: Vec<Result<StreamEvent, LlmError>> = Vec::new();

            let acquired = if let Some(acq) = self.pool.acquire(conv_id, &ctx.model) {
                info!(conversation_id = conv_id, "reusing claude subprocess");
                acq
            } else {
                prefix_events.push(Ok(StreamEvent::ProviderStatus {
                    label: "Starting Claude Code…".into(),
                }));
                self.spawn_process(conv_id, &ctx).await?
            };

            prefix_events.push(Ok(StreamEvent::ProviderStatus {
                label: "Submitting message…".into(),
            }));

            let stdin_lines = Self::build_stdin_messages(&ctx.blocks, acquired.sent_block_id);
            if stdin_lines.is_empty() {
                // Nothing to send — return the receiver to the pool so the
                // process stays alive for the next turn.
                self.pool.return_receiver(conv_id, acquired.line_rx);
                return Err(LlmError::Stream("no new blocks to send".into()));
            }

            // Update watermark to highest block id (in-memory only)
            let max_block_id = ctx.blocks.iter().map(|b| b.id).max().unwrap_or(0);
            self.pool.update_sent_block_id(conv_id, max_block_id);

            info!(
                conversation_id = conv_id,
                message_count = stdin_lines.len(),
                sent_block_id = acquired.sent_block_id,
                new_watermark = max_block_id,
                "writing messages to claude stdin"
            );

            {
                let mut writer = acquired.stdin.lock().await;
                for line in &stdin_lines {
                    writer.write_all(line.as_bytes()).await
                        .map_err(|e| LlmError::Stream(format!("stdin write failed: {e}")))?;
                    writer.write_all(b"\n").await
                        .map_err(|e| LlmError::Stream(format!("stdin newline failed: {e}")))?;
                }
                writer.flush().await
                    .map_err(|e| LlmError::Stream(format!("stdin flush failed: {e}")))?;
            }

            let turn = TurnStream::new(acquired.line_rx, self.pool.clone(), conv_id);
            let prefix = stream::iter(prefix_events)
                .chain(stream::once(async { Ok(StreamEvent::Connected) }));
            let event_stream: EventStream = Box::pin(prefix.chain(turn));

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

    fn supports_interrupt(&self) -> bool {
        true
    }

    fn interrupt(&self, conversation_id: i64) -> Pin<Box<dyn Future<Output = Result<(), LlmError>> + Send + '_>> {
        Box::pin(async move {
            let msg = StdinMessage::ControlCancelRequest {};
            if self.pool.send_stdin(conversation_id, &msg).await {
                info!(conversation_id, "sent control_cancel_request to claude subprocess");
                Ok(())
            } else {
                Err(LlmError::Stream("no active claude process for this conversation".into()))
            }
        })
    }
}
