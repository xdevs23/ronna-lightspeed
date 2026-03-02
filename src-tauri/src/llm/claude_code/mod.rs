mod parse;
mod pool;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::stream::{self, StreamExt};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_stream::wrappers::LinesStream;
use tracing::{info, warn};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthStatus {
    Authenticated,
    NotAuthenticated,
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
}

impl ClaudeCodeModule {
    pub fn new(mcp: Arc<crate::runtime::mcp::McpServer>) -> Self {
        Self { pool: ProcessPool::new(), mcp }
    }

    /// Spawn a new Claude Code subprocess with bidirectional stream-json I/O.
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

        let session_id = ctx.session_id.clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let is_resume = ctx.session_id.is_some();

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
        ];

        if is_resume {
            args.push("--resume".into());
            args.push(session_id.clone());
        } else {
            args.push("--session-id".into());
            args.push(session_id.clone());
        }

        args.push("--model".into());
        args.push(ctx.model.clone());

        // First system block becomes the system prompt.
        let first_system = ctx.blocks.iter()
            .find(|b| b.role == crate::chat::Role::System)
            .and_then(|b| match &b.content {
                crate::chat::BlockContent::Text { content } => Some(content.clone()),
                _ => None,
            });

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

        let session_mode = if is_resume { "resume" } else { "new" };
        info!(
            binary = %binary.display(),
            model = %ctx.model,
            session = session_mode,
            session_id = %session_id,
            conversation_id,
            "spawning persistent claude subprocess"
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
            session_id: session_id.clone(),
            model: ctx.model.clone(),
            alive,
            sent_block_id: 0,
            _child: child,
        });

        Ok(AcquiredProcess {
            stdin: stdin_arc,
            line_rx: rx,
            session_id,
            sent_block_id: 0,
        })
    }

    /// Build the stream-json stdin message for a user turn.
    /// Build stdin messages from unsent blocks. Returns one JSON line per
    /// message to write to CC's stdin. Tool result blocks become their own
    /// user message; regular user text blocks are grouped together.
    fn build_stdin_messages(blocks: &[crate::chat::Block], sent_block_id: i64) -> Vec<String> {
        use crate::chat::{BlockContent, Role as ChatRole};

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
            match &block.content {
                BlockContent::Text { content } => {
                    user_text_parts.push(escape_delimiters(content));
                }
                BlockContent::ToolResult { content, .. } => {
                    flush_user_text(&mut user_text_parts, &mut messages);
                    let msg = StdinMessage::User {
                        message: StdinUserContent {
                            role: "user",
                            content: format!("[Tool result]\n{content}"),
                        },
                    };
                    messages.push(serde_json::to_string(&msg).unwrap());
                }
                BlockContent::Quote { text, .. } => {
                    user_text_parts.push(super::render::render_quote(text));
                }
                BlockContent::Code { language, content, .. } => {
                    user_text_parts.push(super::render::render_code(language.as_deref(), content));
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

    fn initialize_storage(&self, conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS provider_claude_code (
                provider_id      TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
                source           TEXT NOT NULL DEFAULT 'auto_detect',
                flake_url        TEXT,
                binary_path      TEXT,
                use_subscription INTEGER NOT NULL DEFAULT 1,
                api_key          TEXT
            );

            CREATE TABLE IF NOT EXISTS provider_claude_code_sessions (
                conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
                provider_id     TEXT NOT NULL REFERENCES provider_instances(id) ON DELETE CASCADE,
                session_id      TEXT NOT NULL,
                created_at      TEXT NOT NULL DEFAULT (datetime('now'))
            );",
        )?;
        Ok(())
    }

    fn summary(&self, conn: &Connection, provider_id: &str) -> Result<Option<String>, StoreError> {
        let config = self.get_config(conn, provider_id)?;
        if config.is_null() {
            return Ok(None);
        }

        let binary = config["binary_path"].as_str();
        let auth = check_auth(binary);

        let mut parts = Vec::new();
        if let Some(path) = binary {
            if let Some(version) = cli_version(path) {
                parts.push(version);
            }
        }
        match auth {
            AuthStatus::Authenticated => parts.push("Authenticated".into()),
            AuthStatus::NotAuthenticated => parts.push("Not authenticated".into()),
            AuthStatus::CliNotFound => parts.push("CLI not found".into()),
        }
        Ok(if parts.is_empty() { None } else { Some(parts.join(" · ")) })
    }

    fn get_config(&self, conn: &Connection, provider_id: &str) -> Result<Value, StoreError> {
        let result = conn
            .prepare(
                "SELECT source, flake_url, binary_path, use_subscription, api_key
                 FROM provider_claude_code WHERE provider_id = ?1",
            )?
            .query_row([provider_id], |row| {
                let binary_path: Option<String> = row.get(2)?;
                let auth_status = check_auth(binary_path.as_deref());

                Ok(serde_json::json!({
                    "source": row.get::<_, String>(0)?,
                    "flake_url": row.get::<_, Option<String>>(1)?,
                    "binary_path": binary_path,
                    "use_subscription": row.get::<_, i64>(3)? != 0,
                    "api_key": row.get::<_, Option<String>>(4)?,
                    "auth_status": auth_status,
                }))
            })
            .optional()?;
        Ok(result.unwrap_or(Value::Null))
    }

    fn save_config(
        &self,
        conn: &Connection,
        provider_id: &str,
        config: Value,
    ) -> Result<(), StoreError> {
        let source = config["source"].as_str().unwrap_or("auto_detect");
        let flake_url = config["flake_url"].as_str();
        let binary_path = config["binary_path"].as_str();
        let use_subscription = if config["use_subscription"].as_bool().unwrap_or(true) {
            1
        } else {
            0
        };
        let api_key = config["api_key"].as_str();

        conn.execute(
            "INSERT INTO provider_claude_code
                (provider_id, source, flake_url, binary_path, use_subscription, api_key)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(provider_id) DO UPDATE SET
                 source = excluded.source,
                 flake_url = excluded.flake_url,
                 binary_path = excluded.binary_path,
                 use_subscription = excluded.use_subscription,
                 api_key = excluded.api_key",
            (provider_id, source, flake_url, binary_path, use_subscription, api_key),
        )?;
        Ok(())
    }

    fn delete_config(&self, conn: &Connection, provider_id: &str) -> Result<(), StoreError> {
        conn.execute(
            "DELETE FROM provider_claude_code WHERE provider_id = ?1",
            [provider_id],
        )?;
        Ok(())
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
                return Err(LlmError::Stream("no new blocks to send".into()));
            }

            // Update watermark to highest block id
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
                session_id: Some(acquired.session_id),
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
