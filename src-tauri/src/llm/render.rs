//! Default block-to-markdown renderers.
//!
//! Each block type has a default rendering function that produces universally
//! understood markdown. These are the fallbacks used by `ProviderModule::render_message`
//! when a provider doesn't override specific block types.
//!
//! Providers with native structured support (citations, tool use, image attachments)
//! override the trait methods to emit richer representations instead of markdown.

use crate::chat::Block;

use super::types::MessageContent;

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

/// Render a message's blocks into a single text content using the default
/// markdown renderers. Thinking blocks are excluded — they are internal
/// reasoning and should not be sent back to the provider.
pub fn render_blocks_to_text(blocks: &[Block]) -> MessageContent {
    let parts: Vec<String> = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text { content, .. } => Some(render_text(content)),
            Block::Quote { text, .. } => Some(render_quote(text)),
            Block::Code {
                language, content, ..
            } => Some(render_code(language.as_deref(), content)),
            Block::ToolCall {
                name, input, ..
            } => Some(render_tool_call(name, input)),
            Block::ToolResult { content, .. } => Some(render_tool_result(content)),
            Block::Thinking { .. } => None,
        })
        .filter(|s| !s.is_empty())
        .collect();

    MessageContent::Text(parts.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Block::Text { id: 1, content: "hello".into() },
            Block::Thinking { id: 2, title: None, content: "internal reasoning".into() },
            Block::Text { id: 3, content: "world".into() },
        ];
        match render_blocks_to_text(&blocks) {
            MessageContent::Text(t) => assert_eq!(t, "hello\n\nworld"),
            _ => panic!("expected text content"),
        }
    }

    #[test]
    fn blocks_to_text_with_quote() {
        let blocks = vec![
            Block::Quote {
                id: 1,
                quoted_message_id: 10,
                substring_start: 0,
                substring_end: 5,
                text: "hello".into(),
            },
            Block::Text { id: 2, content: "I agree".into() },
        ];
        match render_blocks_to_text(&blocks) {
            MessageContent::Text(t) => assert_eq!(t, "> hello\n\nI agree"),
            _ => panic!("expected text content"),
        }
    }
}
