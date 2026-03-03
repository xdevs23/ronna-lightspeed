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

pub fn render_tool_call(name: &str, input: &str) -> String {
    format!("[Tool call: {name}]\n{input}")
}

pub fn render_tool_result(content: &str) -> String {
    format!("[Tool result]\n{content}")
}

fn str_field<'a>(block: &'a Block, key: &str) -> &'a str {
    block.fields.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn opt_str_field<'a>(block: &'a Block, key: &str) -> Option<&'a str> {
    block.fields.get(key).and_then(|v| v.as_str())
}

/// Render a single block to markdown, returning None for blocks that
/// should be excluded (thinking, status, streaming).
fn render_block(block: &Block) -> Option<String> {
    match block.block_type.as_str() {
        "text" => Some(render_text(str_field(block, "content"))),
        "quote" => Some(render_quote(str_field(block, "text"))),
        "code" => Some(render_code(opt_str_field(block, "language"), str_field(block, "content"))),
        "tool_call" => Some(render_tool_call(str_field(block, "name"), str_field(block, "input"))),
        "tool_result" => Some(render_tool_result(str_field(block, "content"))),
        "thinking" | "status" | "streaming" => None,
        _ => None,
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
        let role = blocks[i].role;
        let start = i;
        while i < blocks.len() && blocks[i].role == role {
            i += 1;
        }
        let llm_role = match role {
            ChatRole::System => super::types::Role::System,
            ChatRole::Assistant => super::types::Role::Assistant,
            ChatRole::User | ChatRole::Tool => super::types::Role::User,
        };
        messages.push(Message {
            role: llm_role,
            content: render_blocks_to_text(&blocks[start..i]),
        });
    }
    messages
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
        let role = blocks[i].role;
        let start = i;
        while i < blocks.len() && blocks[i].role == role {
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
            role: Role::Assistant,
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
        assert_eq!(
            render_code(None, "some code"),
            "```\nsome code\n```"
        );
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
        let blocks = vec![
            quote_block(1, "hello"),
            text_block(2, "I agree"),
        ];
        match render_blocks_to_text(&blocks) {
            MessageContent::Text(t) => assert_eq!(t, "> hello\n\nI agree"),
            _ => panic!("expected text content"),
        }
    }
}
