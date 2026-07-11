//! Default block-to-markdown renderers.
//!
//! Each block type has a default rendering function that produces universally
//! understood markdown. These are the fallbacks used by `ProviderModule::render_message`
//! when a provider doesn't override specific block types.
//!
//! Providers with native structured support (citations, tool use, image attachments)
//! override the trait methods to emit richer representations instead of markdown.

use crate::chat::{Block, Role as ChatRole};

use super::types::{Message, MessageContent};

pub fn render_text(content: &str) -> String {
    content.to_string()
}

pub fn render_quote(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    text.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn render_code(language: Option<&str>, content: &str) -> String {
    let lang = language.unwrap_or("");
    format!("```{lang}\n{content}\n```")
}

pub fn render_tool_result(content: &str) -> String {
    content.to_string()
}

pub fn render_tool_error(error: &str) -> String {
    error.to_string()
}

fn str_field<'a>(block: &'a Block, key: &str) -> &'a str {
    block.fields.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

/// Deserialize a thinking block's stored opaque continuity payload — the
/// read-back (§8.4 item 6) places it on the block's `opaque` field. Shared by
/// every `render_group` so each renderer can build
/// `ContentPart::Reasoning { opaque }` generically.
pub(super) fn block_opaque_payload(block: &Block) -> Option<super::types::OpaquePayload> {
    block
        .fields
        .get("opaque")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

fn opt_str_field<'a>(block: &'a Block, key: &str) -> Option<&'a str> {
    block.fields.get(key).and_then(|v| v.as_str())
}

/// Render a single block to markdown, returning None for blocks that
/// should be excluded (thinking, status, streaming).
fn render_block(block: &Block) -> Option<String> {
    match block.block_type.as_str() {
        "text" | "system_prompt" => Some(render_text(str_field(block, "content"))),
        "quote" => Some(render_quote(str_field(block, "text"))),
        "code" => Some(render_code(
            opt_str_field(block, "language"),
            str_field(block, "content"),
        )),
        "tool_result" => Some(render_tool_result(str_field(block, "content"))),
        "tool_error" => Some(render_tool_error(str_field(block, "error"))),
        // LLM's own request - don't send back
        "tool_call" => None,
        // Transient UI blocks - not sent to LLM
        "streaming" | "streaming_tool_call" | "streaming_thinking" | "thinking"
            | "status" | "tool_activity" | "search_result" | "search_complete" => None,
        // System-only permission blocks — the model must never learn
        // permission was asked or decided.
        "approval_request" | "approval_decision" => None,
        // Unknown block type - log warning and exclude
        unknown => {
            tracing::warn!(
                block_type = unknown,
                block_id = block.id,
                "unknown block type in render"
            );
            None
        }
    }
}

/// Derive the effective role for message grouping. Roleless tool_result/tool_error
/// blocks map to Tool (rendered as user messages per API contract).
/// Streaming blocks are ephemeral — they are replaced by final blocks and must
/// never be sent to the LLM API. Skipping them here prevents empty assistant
/// messages when a streaming_tool_call exists but its tool_call counterpart
/// has not yet been inserted.
fn effective_role(block: &Block) -> Option<ChatRole> {
    match block.block_type.as_str() {
        "streaming" | "streaming_tool_call" | "streaming_thinking" => None,
        // The approval blocks carry role user but are system-only: they must
        // not even contribute a message boundary, or an empty user message
        // would leak that permission was asked.
        "approval_request" | "approval_decision" => None,
        "tool_result" | "tool_error" => Some(ChatRole::Tool),
        _ => block.role,
    }
}

/// Group contiguous blocks by role into LLM messages, rendering each group
/// to markdown text. This is the default conversion used by API-based
/// providers (Anthropic, OpenAI). Persistent-subprocess providers (CC)
/// implement their own block-to-message logic.
pub fn blocks_to_messages(blocks: &[Block]) -> Vec<Message> {
    let mut messages = Vec::new();
    let mut i = 0;
    while i < blocks.len() {
        let role = match effective_role(&blocks[i]) {
            Some(r) => r,
            None => { i += 1; continue; }
        };
        let start = i;
        while i < blocks.len() && effective_role(&blocks[i]) == Some(role) {
            i += 1;
        }
        let group = &blocks[start..i];
        let llm_role = match role {
            ChatRole::System => super::types::Role::System,
            ChatRole::Assistant => super::types::Role::Assistant,
            ChatRole::User | ChatRole::Tool => super::types::Role::User,
        };
        messages.push(Message {
            role: llm_role,
            content: render_group(group),
        });
    }
    messages
}

/// Render a group of same-role blocks. Uses native ContentParts when tool
/// blocks are present, falls back to plain text otherwise.
fn render_group(blocks: &[Block]) -> MessageContent {
    let has_tool_blocks = blocks.iter().any(|b| {
        matches!(
            b.block_type.as_str(),
            "tool_call" | "tool_result" | "tool_error"
        )
    });

    if !has_tool_blocks {
        return render_blocks_to_text(blocks);
    }

    let parts: Vec<super::types::ContentPart> = blocks
        .iter()
        .filter_map(|block| match block.block_type.as_str() {
            "text" => Some(super::types::ContentPart::Text {
                text: str_field(block, "content").to_string(),
            }),
            "tool_call" => {
                let input = str_field(block, "input");
                let input_value = serde_json::from_str(input)
                    .unwrap_or(serde_json::Value::String(input.to_string()));
                Some(super::types::ContentPart::ToolUse {
                    id: str_field(block, "tool_call_id").to_string(),
                    name: str_field(block, "name").to_string(),
                    input: input_value,
                })
            }
            "tool_result" => Some(super::types::ContentPart::ToolResult {
                tool_use_id: str_field(block, "tool_call_id").to_string(),
                content: str_field(block, "content").to_string(),
            }),
            "tool_error" => Some(super::types::ContentPart::ToolResult {
                tool_use_id: str_field(block, "tool_call_id").to_string(),
                content: str_field(block, "error").to_string(),
            }),
            "quote" => Some(super::types::ContentPart::Text {
                text: render_quote(str_field(block, "text")),
            }),
            "code" => Some(super::types::ContentPart::Text {
                text: render_code(
                    block.fields.get("language").and_then(|v| v.as_str()),
                    str_field(block, "content"),
                ),
            }),
            // Reasoning is a first-class neutral part (§7), never stringified.
            // The stored continuity payload (§8.4 read-back) rides along.
            "thinking" | "streaming_thinking" => Some(super::types::ContentPart::Reasoning {
                text: str_field(block, "content").to_string(),
                opaque: block_opaque_payload(block),
            }),
            // Skip streaming and internal blocks; the approval blocks are
            // system-only — invisible to the model.
            "streaming" | "streaming_tool_call" | "status" | "tool_activity"
                | "search_result" | "search_complete"
                | "approval_request" | "approval_decision" => {
                None
            }
            unknown => {
                tracing::warn!(
                    block_type = unknown,
                    block_id = block.id,
                    "unknown block type in render_group"
                );
                None
            }
        })
        .collect();

    super::types::MessageContent::Parts(parts)
}

/// Render a message's blocks into a single text content using the default
/// markdown renderers. Thinking and status blocks are excluded.
pub fn render_blocks_to_text(blocks: &[Block]) -> MessageContent {
    let parts: Vec<String> = blocks
        .iter()
        .filter_map(render_block)
        .filter(|s| !s.is_empty())
        .collect();

    MessageContent::Text(parts.join("\n\n"))
}

/// Render an entire conversation's blocks into a single copyable markdown
/// transcript. Groups blocks by role with labeled sections.
pub fn render_conversation(blocks: &[Block]) -> String {
    let mut sections = Vec::new();
    let mut i = 0;
    while i < blocks.len() {
        let role = match blocks[i].role {
            Some(r) => r,
            None => { i += 1; continue; }
        };
        let start = i;
        while i < blocks.len() && blocks[i].role == Some(role) {
            i += 1;
        }
        if role == ChatRole::System {
            continue;
        }
        let label = match role {
            ChatRole::User => "You",
            ChatRole::Assistant => "Assistant",
            ChatRole::Tool => "Tool",
            ChatRole::System => unreachable!(),
        };
        let MessageContent::Text(body) = render_blocks_to_text(&blocks[start..i]) else {
            continue;
        };
        if !body.is_empty() {
            sections.push(format!("**{label}:**\n{body}"));
        }
    }
    sections.join("\n\n---\n\n")
}

#[cfg(test)]
mod tests {
    use crate::chat::Role;
    use serde_json::Value;

    use super::*;

    fn block(id: i64, block_type: &str, fields: serde_json::Map<String, Value>) -> Block {
        Block {
            id,
            role: Some(Role::Assistant),
            block_type: block_type.into(),
            created_at: String::new(),
            fields,
        }
    }

    fn text_block(id: i64, content: &str) -> Block {
        let mut m = serde_json::Map::new();
        m.insert("content".into(), Value::String(content.into()));
        block(id, "text", m)
    }

    fn thinking_block(id: i64, content: &str) -> Block {
        let mut m = serde_json::Map::new();
        m.insert("content".into(), Value::String(content.into()));
        block(id, "thinking", m)
    }

    fn quote_block(id: i64, text: &str) -> Block {
        let mut m = serde_json::Map::new();
        m.insert("start_block_id".into(), Value::Number(10.into()));
        m.insert("start_pos".into(), Value::Number(0.into()));
        m.insert("end_block_id".into(), Value::Number(10.into()));
        m.insert("end_pos".into(), Value::Number(5.into()));
        m.insert("text".into(), Value::String(text.into()));
        block(id, "quote", m)
    }

    fn tool_call_block(id: i64, call_id: &str, name: &str, input: &str) -> Block {
        let mut m = serde_json::Map::new();
        m.insert("tool_call_id".into(), Value::String(call_id.into()));
        m.insert("name".into(), Value::String(name.into()));
        m.insert("input".into(), Value::String(input.into()));
        block(id, "tool_call", m)
    }

    #[test]
    fn text_passthrough() {
        assert_eq!(render_text("hello world"), "hello world");
    }

    #[test]
    fn quote_wraps_lines() {
        assert_eq!(render_quote("line 1\nline 2"), "> line 1\n> line 2");
    }

    #[test]
    fn quote_empty() {
        assert_eq!(render_quote(""), "");
    }

    #[test]
    fn code_fenced() {
        assert_eq!(
            render_code(Some("rust"), "fn main() {}"),
            "```rust\nfn main() {}\n```"
        );
    }

    #[test]
    fn code_no_language() {
        assert_eq!(render_code(None, "some code"), "```\nsome code\n```");
    }

    #[test]
    fn blocks_to_text_excludes_thinking() {
        let blocks = vec![
            text_block(1, "hello"),
            thinking_block(2, "internal reasoning"),
            text_block(3, "world"),
        ];
        match render_blocks_to_text(&blocks) {
            MessageContent::Text(t) => assert_eq!(t, "hello\n\nworld"),
            _ => panic!("expected text content"),
        }
    }

    #[test]
    fn blocks_to_text_with_quote() {
        let blocks = vec![quote_block(1, "hello"), text_block(2, "I agree")];
        match render_blocks_to_text(&blocks) {
            MessageContent::Text(t) => assert_eq!(t, "> hello\n\nI agree"),
            _ => panic!("expected text content"),
        }
    }

    /// Stage-1 producer contract (§7 / G2): inside a tool-bearing group,
    /// `render_group` emits a first-class `ContentPart::Reasoning { opaque: None }`
    /// for a thinking block — never a stringified `Text` — while text and tool
    /// blocks keep their existing parts.
    #[test]
    fn render_group_emits_reasoning_for_thinking() {
        use super::super::types::ContentPart;
        let blocks = vec![
            thinking_block(1, "let me think"),
            text_block(2, "the answer"),
            tool_call_block(3, "call_1", "search", "{\"q\":\"x\"}"),
        ];
        let MessageContent::Parts(parts) = render_group(&blocks) else {
            panic!("expected Parts (group has tool blocks)");
        };
        assert_eq!(parts.len(), 3);
        match &parts[0] {
            ContentPart::Reasoning { text, opaque } => {
                assert_eq!(text, "let me think");
                assert!(opaque.is_none(), "Stage 1 carries no opaque payload");
            }
            other => panic!("expected Reasoning, got {other:?}"),
        }
        assert!(matches!(&parts[1], ContentPart::Text { text } if text == "the answer"));
        assert!(matches!(&parts[2], ContentPart::ToolUse { name, .. } if name == "search"));
    }

    /// The reasoning part must carry the same text `Text` would have carried,
    /// so downstream wire converters emit identical bytes (Stage-1 invariant).
    #[test]
    fn text_only_group_still_drops_thinking() {
        // O-2 is deferred: text-only groups keep dropping reasoning in Stage 1.
        let blocks = vec![thinking_block(1, "hidden"), text_block(2, "shown")];
        match render_group(&blocks) {
            MessageContent::Text(t) => assert_eq!(t, "shown"),
            _ => panic!("expected text content for a tool-less group"),
        }
    }
}
