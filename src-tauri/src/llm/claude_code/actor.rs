//! Per-conversation CC actor bound to a channel pair.
//!
//! Reads `ProviderRequest`s and sends `ProviderResponse`s through a direct
//! channel pair. Three spawned tasks per subprocess handle I/O:
//!
//! - **Stdout reader**: parses NDJSON, sends `ProviderResponse::Event` to the
//!   response channel.
//! - **Stdin writer**: drains a channel and writes to ChildStdin.
//! - **Stderr reader**: logs warnings.
//!
//! The actor loop dispatches — it never does I/O inline.

use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::agency::{BlockKind, Projection};
use crate::chat::{Block, Role as ChatRole};
use crate::llm::types::*;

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

// ─── Process state ───────────────────────────────────────────────────────

struct ProcessState {
    /// Channel to the stdin writer task.
    stdin_tx: mpsc::UnboundedSender<String>,
    model: String,
    sent_block_id: i64,
    _child: Child,
}

// ─── Bind loop ──────────────────────────────────────────────────────────

/// Run the bind loop for a Claude Code provider.
///
/// Reads `ProviderRequest`s from the channel, manages subprocess lifecycle,
/// and sends `ProviderResponse`s back. Exits when the request channel is
/// dropped (conversation closed).
pub(super) async fn run_bind_loop(
    conversation_id: i64,
    config: Value,
    mut req_rx: mpsc::UnboundedReceiver<ProviderRequest>,
    resp_tx: mpsc::UnboundedSender<ProviderResponse>,
    mcp: Arc<crate::runtime::mcp::McpServer>,
) {
    info!(conversation_id, "cc bind loop started");
    let mut process: Option<ProcessState> = None;

    while let Some(req) = req_rx.recv().await {
        match req {
            // Claude Code CLI manages reasoning itself — no picker control.
            ProviderRequest::Stream { blocks, model: selector, tools, reasoning: _ } => {
                let model = match selector {
                    crate::llm::types::ModelSelector::Specific(m) => m,
                    // TODO: get the correct model dynamically
                    crate::llm::types::ModelSelector::Lightweight => "claude-haiku-4-5-20251001".into(),
                };
                handle_stream(
                    conversation_id,
                    &config,
                    &mut process,
                    &blocks,
                    &model,
                    &tools,
                    &mcp,
                    &resp_tx,
                )
                .await;
            }
            ProviderRequest::Interrupt => {
                if process.take().is_some() {
                    info!(conversation_id, "killed claude subprocess (interrupt)");
                }
            }
        }
    }

    info!(conversation_id, "cc bind loop stopped");
}

/// Handle a Stream request: ensure process exists, format and send stdin messages.
async fn handle_stream(
    conversation_id: i64,
    config: &Value,
    process: &mut Option<ProcessState>,
    blocks: &[Block],
    model: &str,
    _tools: &[ToolDefinition],
    mcp: &crate::runtime::mcp::McpServer,
    resp_tx: &mpsc::UnboundedSender<ProviderResponse>,
) {
    let needs_spawn = match process {
        Some(ps) => ps.model != model,
        None => true,
    };

    if needs_spawn {
        let _ = resp_tx.send(ProviderResponse::Event(StreamEvent::ProviderStatus {
            label: "Starting Claude Code…".into(),
        }));
        match spawn_process(conversation_id, config, blocks, model, mcp, resp_tx.clone()).await {
            Ok(ps) => *process = Some(ps),
            Err(e) => {
                let _ = resp_tx.send(ProviderResponse::Error(e.to_string()));
                let _ = resp_tx.send(ProviderResponse::Done);
                return;
            }
        }
    }

    let ps = process.as_mut().unwrap();

    let stdin_lines = build_stdin_messages(blocks, ps.sent_block_id);
    if stdin_lines.is_empty() {
        warn!(conversation_id, "no new blocks to send");
        return;
    }

    let _ = resp_tx.send(ProviderResponse::Event(StreamEvent::ProviderStatus {
        label: "Submitting message…".into(),
    }));

    let max_block_id = blocks.iter().map(|b| b.id).max().unwrap_or(0);

    info!(
        conversation_id,
        message_count = stdin_lines.len(),
        sent_block_id = ps.sent_block_id,
        new_watermark = max_block_id,
        "writing messages to claude stdin"
    );

    for line in &stdin_lines {
        if ps.stdin_tx.send(format!("{line}\n")).is_err() {
            let _ = resp_tx.send(ProviderResponse::Error("stdin writer task died".into()));
            let _ = resp_tx.send(ProviderResponse::Done);
            *process = None;
            return;
        }
    }

    ps.sent_block_id = max_block_id;

    let _ = resp_tx.send(ProviderResponse::Event(StreamEvent::Connected));
}

// ─── Process spawning ────────────────────────────────────────────────────

async fn spawn_process(
    conversation_id: i64,
    config: &Value,
    blocks: &[Block],
    model: &str,
    mcp: &crate::runtime::mcp::McpServer,
    resp_tx: mpsc::UnboundedSender<ProviderResponse>,
) -> Result<ProcessState, LlmError> {
    let binary = super::resolve_binary(config)
        .ok_or_else(|| LlmError::Config("claude binary not found".into()))?;

    let runtime_base = super::runtime_dir();
    let workspace_dir = runtime_base.join("workspace");
    let plugins_dir = runtime_base.join("plugins");
    std::fs::create_dir_all(&workspace_dir).ok();
    std::fs::create_dir_all(&plugins_dir).ok();

    let thinking = config["thinking"].as_bool().unwrap_or(true);
    let effort = config["effort"].as_str().unwrap_or("high");
    let cli_settings = serde_json::json!({ "alwaysThinkingEnabled": thinking });
    let use_subscription = config["use_subscription"].as_bool().unwrap_or(true);

    let work_dir = config["work_dir"]
        .as_str()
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
        super::ClaudeCodeModule::write_session_jsonl(blocks, conversation_id)?;

    let mcp_tool_names = mcp.prefixed_tool_names();

    let mut args: Vec<String> = vec![
        "--print".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--tools".into(),
        mcp_tool_names.clone(),
        "--allowedTools".into(),
        mcp_tool_names,
        "--strict-mcp-config".into(),
        "--no-chrome".into(),
        "--include-partial-messages".into(),
        "--disable-slash-commands".into(),
        "--setting-sources".into(),
        String::new(),
        "--plugin-dir".into(),
        plugins_dir.to_string_lossy().into_owned(),
        "--effort".into(),
        effort.into(),
        "--settings".into(),
        cli_settings.to_string(),
        "--mcp-config".into(),
        mcp_config.to_string(),
    ];

    if watermark > 0 {
        args.push("--resume".into());
        args.push(jsonl_path.to_string_lossy().into_owned());
    }

    args.push("--model".into());
    args.push(model.to_string());

    args.push("--system-prompt".into());
    args.push(build_system_prompt(blocks));

    if !use_subscription {
        if let Some(key) = config["api_key"].as_str() {
            args.push("--api-key".into());
            args.push(key.to_string());
        }
    }

    info!(
        binary = %binary.display(),
        model,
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

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| LlmError::Stream("no stdin from claude process".into()))?;
    let stdout = child
        .stdout
        .take()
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

    // Stdout reader — parses lines, sends ProviderResponses to the channel.
    // Stays alive across turns: on parser.ended (turn complete), sends Done
    // and resets the parser for the next turn. Only exits when stdout closes
    // (subprocess died) or the receiver is dropped.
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
                        if resp_tx.send(ProviderResponse::Event(stream_event)).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = resp_tx.send(ProviderResponse::Error(e.to_string()));
                    }
                }
            }
            if parser.ended {
                let _ = resp_tx.send(ProviderResponse::Done);
                parser = NdjsonParser::new();
            }
        }
        // Stdout closed — process died.
        let _ = resp_tx.send(ProviderResponse::Error(
            "claude subprocess exited unexpectedly".into(),
        ));
        let _ = resp_tx.send(ProviderResponse::Done);
    });

    Ok(ProcessState {
        stdin_tx,
        model: model.to_string(),
        sent_block_id: watermark,
        _child: child,
    })
}

// ─── System-prompt assembly ──────────────────────────────────────────────

/// The `--system-prompt` value: the conversation's system_prompt block, the
/// tool instructions, and — folded in like Anthropic folds its System group
/// into the `system` param — the ledger's current date (its latest
/// date_marker, projected through the block's own `llm_text`). CC has no
/// in-history system messages, so this is where the model learns the date
/// (DECISIONS.md "The Date Marker").
fn build_system_prompt(blocks: &[Block]) -> String {
    let mut system_prompt = blocks
        .iter()
        .find(|b| b.role == Some(ChatRole::System) && b.block_type == "system_prompt")
        .and_then(|b| b.fields.get("content").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_default();
    system_prompt.push_str(super::TOOL_INSTRUCTIONS);
    if let Some(date_line) = blocks
        .iter()
        .rev()
        .find(|b| b.block_type == "date_marker")
        .and_then(|b| BlockKind::from_block(b).llm_text())
    {
        system_prompt.push_str("\n\n");
        system_prompt.push_str(&date_line);
    }
    system_prompt
}

// ─── Stdin message building ──────────────────────────────────────────────

fn build_stdin_messages(blocks: &[Block], sent_block_id: i64) -> Vec<String> {
    let new_blocks: Vec<_> = blocks
        .iter()
        .filter(|b| {
            b.id > sent_block_id
                && b.role != Some(ChatRole::System)
                && b.role != Some(ChatRole::Assistant)
        })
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
        if parts.is_empty() {
            return;
        }
        let content = parts.join("\n\n");
        let msg = StdinMessage::User {
            message: StdinUserContent {
                role: "user",
                content,
            },
        };
        out.push(serde_json::to_string(&msg).unwrap());
        parts.clear();
    };

    for block in &new_blocks {
        let str_field = |key: &str| -> &str {
            block
                .fields
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
        };
        match block.block_type.as_str() {
            "text" => {
                user_text_parts.push(escape_delimiters(str_field("content")));
            }
            // Tool results flow through MCP natively — CC receives them
            // as MCP tool call responses, not as stdin messages.
            "tool_result" | "tool_error" => {}
            "quote" => {
                user_text_parts
                    .push(super::super::render::render_quote(str_field("text")));
            }
            "code" => {
                let lang = block.fields.get("language").and_then(|v| v.as_str());
                user_text_parts.push(super::super::render::render_code(
                    lang,
                    str_field("content"),
                ));
            }
            _ => {}
        }
    }
    flush_user_text(&mut user_text_parts, &mut messages);

    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(id: i64, role: Option<ChatRole>, block_type: &str, fields: &[(&str, &str)]) -> Block {
        let mut map = serde_json::Map::new();
        for (k, v) in fields {
            map.insert((*k).into(), Value::String((*v).into()));
        }
        Block { id, role, block_type: block_type.into(), created_at: String::new(), fields: map }
    }

    /// The date_marker (role None on the raw block, so the bespoke role-keyed
    /// serializers never grouped it) folds into --system-prompt via its own
    /// projection — this is how the CC model learns the current date.
    #[test]
    fn system_prompt_folds_in_the_current_date() {
        let blocks = vec![
            block(1, Some(ChatRole::System), "system_prompt", &[("content", "be terse")]),
            block(2, None, "date_marker", &[("date", "2026-07-12")]),
            block(3, Some(ChatRole::User), "text", &[("content", "hi")]),
        ];
        let prompt = build_system_prompt(&blocks);
        assert!(prompt.starts_with("be terse"), "the system_prompt content leads");
        assert!(
            prompt.ends_with("Current date: 2026-07-12 (Sunday)"),
            "the projected date line is folded in last: {prompt:?}"
        );
    }

    /// The LATEST date_marker wins when a conversation spans days.
    #[test]
    fn system_prompt_uses_the_latest_date_marker() {
        let blocks = vec![
            block(1, None, "date_marker", &[("date", "2026-07-11")]),
            block(2, Some(ChatRole::User), "text", &[("content", "yesterday")]),
            block(3, None, "date_marker", &[("date", "2026-07-12")]),
            block(4, Some(ChatRole::User), "text", &[("content", "today")]),
        ];
        let prompt = build_system_prompt(&blocks);
        assert!(prompt.ends_with("Current date: 2026-07-12 (Sunday)"), "{prompt:?}");
    }

    /// No date_marker (e.g. a pre-existing conversation before the feature):
    /// the prompt is the system content plus tool instructions, unchanged.
    #[test]
    fn system_prompt_without_a_marker_is_unchanged() {
        let blocks = vec![block(1, Some(ChatRole::User), "text", &[("content", "hi")])];
        let prompt = build_system_prompt(&blocks);
        assert!(!prompt.contains("Current date:"));
    }
}
