//! Per-conversation CC actor.
//!
//! Event-driven actor with a single flat select loop. Three spawned tasks
//! per subprocess handle I/O independently:
//!
//! - **Stdout reader**: reads lines, parses with NdjsonParser, emits
//!   `ProviderEvent::Stream` directly to the ProviderBus.
//! - **Stdin writer**: drains a channel and writes to ChildStdin.
//! - **Stderr reader**: logs warnings.
//!
//! The actor loop itself only dispatches — it never does I/O inline.

use std::sync::Arc;

use dashmap::DashMap;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::chat::{Block, Role as ChatRole};
use crate::llm::types::*;
use crate::provider_bus::ProviderBus;

use super::parse::NdjsonParser;

// ─── Stdin protocol ──────────────────────────────────────────────────────

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum StdinMessage {
    User { message: StdinUserContent },
}

#[derive(serde::Serialize)]
pub(super) struct StdinUserContent {
    pub role: &'static str,
    pub content: String,
}

// ─── Work item ───────────────────────────────────────────────────────────

/// A unit of work sent to the per-conversation actor.
pub(super) enum WorkItem {
    /// Process a turn: ensure subprocess, send new blocks to CC.
    Turn {
        ctx: super::super::provider_module::StreamContext,
        /// Lifecycle channel — kept open while the turn is active.
        /// Dropping signals the provider_actor that the stream is done.
        _lifecycle_tx: mpsc::UnboundedSender<Result<StreamEvent, LlmError>>,
    },
}

// ─── Process state ───────────────────────────────────────────────────────

struct ProcessState {
    /// Channel to the stdin writer task.
    stdin_tx: mpsc::UnboundedSender<String>,
    model: String,
    sent_block_id: i64,
    _child: Child,
}

// ─── Actor ───────────────────────────────────────────────────────────────

/// Handle to a per-conversation actor. Cloneable, send work via `tx`.
pub(super) struct ConversationHandle {
    pub tx: mpsc::UnboundedSender<WorkItem>,
}

/// Registry of per-conversation actors, keyed by conversation_id.
pub(super) type ActorRegistry = Arc<DashMap<i64, ConversationHandle>>;

pub(super) fn new_registry() -> ActorRegistry {
    Arc::new(DashMap::new())
}

/// Get or spawn the actor for a conversation.
pub(super) fn ensure_actor(
    registry: &ActorRegistry,
    conversation_id: i64,
    mcp: Arc<crate::runtime::mcp::McpServer>,
    provider_bus: Arc<ProviderBus>,
) -> ConversationHandle {
    // Fast path: actor already exists and is alive.
    if let Some(entry) = registry.get(&conversation_id) {
        if !entry.tx.is_closed() {
            return ConversationHandle { tx: entry.tx.clone() };
        }
    }

    // Spawn a new actor.
    let (tx, rx) = mpsc::unbounded_channel();
    let reg = registry.clone();
    tokio::spawn(run_actor(conversation_id, rx, mcp, provider_bus, reg));
    let handle = ConversationHandle { tx: tx.clone() };
    registry.insert(conversation_id, ConversationHandle { tx });
    handle
}

/// The actor loop. Flat select on work channel and provider bus.
/// Never does I/O inline — only dispatches to spawned tasks.
async fn run_actor(
    conversation_id: i64,
    mut work_rx: mpsc::UnboundedReceiver<WorkItem>,
    mcp: Arc<crate::runtime::mcp::McpServer>,
    provider_bus: Arc<ProviderBus>,
    registry: ActorRegistry,
) {
    info!(conversation_id, "cc actor started");

    let mut bus_rx = provider_bus.subscribe();
    let mut process: Option<ProcessState> = None;

    loop {
        tokio::select! {
            item = work_rx.recv() => {
                match item {
                    Some(WorkItem::Turn { ctx, _lifecycle_tx }) => {
                        handle_turn(conversation_id, &mut process, &ctx, &mcp, &provider_bus).await;
                    }
                    None => break,
                }
            }
            event = bus_rx.recv() => {
                match event {
                    Ok(ProviderEvent::Interrupt { conversation_id: cid, .. }) if cid == conversation_id => {
                        // Kill the process entirely. The Child has kill_on_drop(true),
                        // so dropping it terminates the subprocess. Next turn will
                        // spawn a fresh process with a new JSONL session.
                        if process.take().is_some() {
                            info!(conversation_id, "killed claude subprocess (interrupt)");
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        }
    }

    info!(conversation_id, "cc actor stopped");
    registry.remove(&conversation_id);
}

/// Handle a Turn work item: ensure process exists, format and send stdin messages.
/// All I/O goes through the stdin_tx channel — never blocks the actor loop.
async fn handle_turn(
    conversation_id: i64,
    process: &mut Option<ProcessState>,
    ctx: &super::super::provider_module::StreamContext,
    mcp: &crate::runtime::mcp::McpServer,
    provider_bus: &Arc<ProviderBus>,
) {
    let needs_spawn = match process {
        Some(ps) => ps.model != ctx.model,
        None => true,
    };

    if needs_spawn {
        provider_bus.send(ProviderEvent::Stream {
            conversation_id,
            event: StreamEvent::ProviderStatus { label: "Starting Claude Code…".into() },
        });
        match spawn_process(conversation_id, ctx, mcp, Arc::clone(provider_bus)).await {
            Ok(ps) => *process = Some(ps),
            Err(e) => {
                provider_bus.send(ProviderEvent::StreamError {
                    conversation_id,
                    error: e.to_string(),
                });
                return;
            }
        }
    }

    let ps = process.as_mut().unwrap();

    provider_bus.send(ProviderEvent::Stream {
        conversation_id,
        event: StreamEvent::ProviderStatus { label: "Submitting message…".into() },
    });

    let stdin_lines = build_stdin_messages(&ctx.blocks, ps.sent_block_id);
    if stdin_lines.is_empty() {
        warn!(conversation_id, "no new blocks to send");
        return;
    }

    let max_block_id = ctx.blocks.iter().map(|b| b.id).max().unwrap_or(0);

    info!(
        conversation_id,
        message_count = stdin_lines.len(),
        sent_block_id = ps.sent_block_id,
        new_watermark = max_block_id,
        "writing messages to claude stdin"
    );

    for line in &stdin_lines {
        if ps.stdin_tx.send(format!("{line}\n")).is_err() {
            provider_bus.send(ProviderEvent::StreamError {
                conversation_id,
                error: "stdin writer task died".into(),
            });
            *process = None;
            return;
        }
    }

    ps.sent_block_id = max_block_id;

    provider_bus.send(ProviderEvent::Stream {
        conversation_id,
        event: StreamEvent::Connected,
    });
}

// ─── Process spawning ────────────────────────────────────────────────────

async fn spawn_process(
    conversation_id: i64,
    ctx: &super::super::provider_module::StreamContext,
    mcp: &crate::runtime::mcp::McpServer,
    provider_bus: Arc<ProviderBus>,
) -> Result<ProcessState, LlmError> {
    let binary = super::resolve_binary(&ctx.config)
        .ok_or_else(|| LlmError::Config("claude binary not found".into()))?;

    let runtime_base = super::runtime_dir();
    let workspace_dir = runtime_base.join("workspace");
    let plugins_dir = runtime_base.join("plugins");
    std::fs::create_dir_all(&workspace_dir).ok();
    std::fs::create_dir_all(&plugins_dir).ok();

    let thinking = ctx.config["thinking"].as_bool().unwrap_or(true);
    let effort = ctx.config["effort"].as_str().unwrap_or("high");
    let cli_settings = serde_json::json!({ "alwaysThinkingEnabled": thinking });
    let use_subscription = ctx.config["use_subscription"].as_bool().unwrap_or(true);

    let work_dir = ctx.config["work_dir"].as_str()
        .map(std::path::PathBuf::from)
        .unwrap_or(workspace_dir);

    // Register MCP token for this conversation.
    mcp.revoke_tokens(conversation_id);
    let mcp_token = mcp.register_token(conversation_id);
    let mcp_config = serde_json::json!({
        "mcpServers": {
            "ronna": {
                "type": "http",
                "url": format!("http://127.0.0.1:{}/mcp", mcp.port()),
                "headers": {
                    "Authorization": format!("Bearer {mcp_token}"),
                }
            }
        }
    });

    let (jsonl_path, watermark) =
        super::ClaudeCodeModule::write_session_jsonl(&ctx.blocks, conversation_id)?;

    let mcp_tool_names = mcp.prefixed_tool_names();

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

    if watermark > 0 {
        args.push("--resume".into());
        args.push(jsonl_path.to_string_lossy().into_owned());
    }

    args.push("--model".into());
    args.push(ctx.model.clone());

    let mut system_prompt = ctx.blocks.iter()
        .find(|b| b.role == Some(ChatRole::System) && b.block_type == "system_prompt")
        .and_then(|b| b.fields.get("content").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_default();
    system_prompt.push_str(super::TOOL_INSTRUCTIONS);
    args.push("--system-prompt".into());
    args.push(system_prompt);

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
        ?args,
        "spawning claude subprocess"
    );

    let mut child = tokio::process::Command::new(&binary)
        .args(&args)
        .current_dir(&work_dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| LlmError::Config(format!("failed to spawn claude: {e}")))?;

    let stdin = child.stdin.take()
        .ok_or_else(|| LlmError::Stream("no stdin from claude process".into()))?;
    let stdout = child.stdout.take()
        .ok_or_else(|| LlmError::Stream("no stdout from claude process".into()))?;

    // Stderr reader — just logs warnings.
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

    // Stdin writer — drains channel, writes to ChildStdin.
    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut stdin = stdin;
        while let Some(msg) = stdin_rx.recv().await {
            if stdin.write_all(msg.as_bytes()).await.is_err() {
                break;
            }
            if stdin.flush().await.is_err() {
                break;
            }
        }
    });

    // Stdout reader — parses lines, emits ProviderEvents directly to the bus.
    let cid = conversation_id;
    tokio::spawn(async move {
        let mut parser = NdjsonParser::new();
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.is_empty() {
                continue;
            }
            tracing::debug!(conversation_id = cid, line, "cc stdout");
            let events = parser.parse(&line);
            for event in events {
                match event {
                    Ok(stream_event) => {
                        provider_bus.send(ProviderEvent::Stream {
                            conversation_id: cid,
                            event: stream_event,
                        });
                    }
                    Err(e) => {
                        provider_bus.send(ProviderEvent::StreamError {
                            conversation_id: cid,
                            error: e.to_string(),
                        });
                    }
                }
            }
            if parser.ended {
                return;
            }
        }
        // Stdout closed without parser.ended — process died.
        provider_bus.send(ProviderEvent::StreamError {
            conversation_id: cid,
            error: "claude subprocess exited unexpectedly".into(),
        });
    });

    Ok(ProcessState {
        stdin_tx,
        model: ctx.model.clone(),
        sent_block_id: watermark,
        _child: child,
    })
}

// ─── Stdin message building ──────────────────────────────────────────────

fn build_stdin_messages(blocks: &[Block], sent_block_id: i64) -> Vec<String> {
    let new_blocks: Vec<_> = blocks.iter()
        .filter(|b| b.id > sent_block_id && b.role != Some(ChatRole::System) && b.role != Some(ChatRole::Assistant))
        .collect();

    if new_blocks.is_empty() {
        return vec![];
    }

    let escape_delimiters = |text: &str| -> String {
        text.replace("<|SYSTEM|>", "<|SYSTEM(escaped)|>")
            .replace("<|/SYSTEM|>", "<|/SYSTEM(escaped)|>")
    };

    let mut messages = Vec::new();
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
            // Tool results flow through MCP natively — CC receives them
            // as MCP tool call responses, not as stdin messages.
            "tool_result" | "tool_error" => {}
            "quote" => {
                user_text_parts.push(super::super::render::render_quote(str_field("text")));
            }
            "code" => {
                let lang = block.fields.get("language").and_then(|v| v.as_str());
                user_text_parts.push(super::super::render::render_code(lang, str_field("content")));
            }
            _ => {}
        }
    }
    flush_user_text(&mut user_text_parts, &mut messages);

    messages
}
