//! Default block-to-markdown renderers.
//!
//! Each block type has a default rendering function that produces universally
//! understood markdown. These are the fallbacks used by `ProviderModule::render_message`
//! when a provider doesn't override specific block types.
//!
//! Providers with native structured support (citations, tool use, image attachments)
//! override the trait methods to emit richer representations instead of markdown.

use crate::chat::{Block, BlockContent, Role as ChatRole};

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
        .filter_map(|block| match &block.content {
            BlockContent::Text { content, .. } => Some(render_text(content)),
            BlockContent::Quote { text, .. } => Some(render_quote(text)),
            BlockContent::Code {
                language, content, ..
            } => Some(render_code(language.as_deref(), content)),
            BlockContent::ToolCall {
                name, input, ..
            } => Some(render_tool_call(name, input)),
            BlockContent::ToolResult { content, .. } => Some(render_tool_result(content)),
            BlockContent::Thinking { .. } | BlockContent::Status { .. } => None,
        })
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

    use super::*;

    fn block(id: i64, content: BlockContent) -> Block {
        Block {
            id,
            role: Role::Assistant,
            created_at: String::new(),
            content,
        }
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
            block(1, BlockContent::Text { content: "hello".into() }),
            block(2, BlockContent::Thinking { title: None, content: "internal reasoning".into() }),
            block(3, BlockContent::Text { content: "world".into() }),
        ];
        match render_blocks_to_text(&blocks) {
            MessageContent::Text(t) => assert_eq!(t, "hello\n\nworld"),
            _ => panic!("expected text content"),
        }
    }

    #[test]
    fn blocks_to_text_with_quote() {
        let blocks = vec![
            block(1, BlockContent::Quote {
                start_block_id: 10,
                start_pos: 0,
                end_block_id: 10,
                end_pos: 5,
                text: "hello".into(),
            }),
            block(2, BlockContent::Text { content: "I agree".into() }),
        ];
        match render_blocks_to_text(&blocks) {
            MessageContent::Text(t) => assert_eq!(t, "> hello\n\nI agree"),
            _ => panic!("expected text content"),
        }
    }
}
