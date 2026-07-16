//! The generic block→neutral pass: grouping and message boundaries only.
//!
//! WHAT a block contributes to the model is the block kind's own knowledge
//! ([`Projection`], docs/block-agency.md §9) — this module never branches
//! on a block type. It owns exactly the structure that is not per-kind:
//! contiguous grouping by the kind-stated role fact, the Parts-vs-Text
//! group policy, the `"\n\n"` text join, and the shared markdown formatting
//! vocabulary (`render_quote`, `render_code`, …) the kinds speak.

use crate::agency::{BlockKind, Projection};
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

/// Group contiguous blocks by their kind-stated role into LLM messages.
/// This is the default conversion used by API-based providers (Anthropic,
/// OpenAI). Persistent-subprocess providers (CC) implement their own
/// block-to-message logic. Each block is parsed to its typed kind ONCE;
/// everything after that is blind hook consultation.
pub fn blocks_to_messages(blocks: &[Block]) -> Vec<Message> {
    let kinds: Vec<BlockKind> = blocks.iter().map(BlockKind::from_block).collect();
    let mut messages = Vec::new();
    let mut i = 0;
    while i < kinds.len() {
        let role = match kinds[i].group_role() {
            Some(r) => r,
            None => { i += 1; continue; }
        };
        let start = i;
        while i < kinds.len() && kinds[i].group_role() == Some(role) {
            i += 1;
        }
        let llm_role = match role {
            ChatRole::System => super::types::Role::System,
            ChatRole::Assistant => super::types::Role::Assistant,
            ChatRole::User | ChatRole::Tool => super::types::Role::User,
        };
        messages.push(Message {
            role: llm_role,
            content: group_content(&kinds[start..i]),
        });
    }
    messages
}

/// One same-role group's content — the central Parts-vs-Text policy: a
/// block whose parts have no text form switches the whole group to native
/// parts; otherwise the text contributions join as markdown. The policy is
/// structure; what each block contributes is the kind's own answer.
fn group_content(group: &[BlockKind]) -> MessageContent {
    if group.iter().any(Projection::forces_parts) {
        MessageContent::Parts(group.iter().filter_map(Projection::llm_parts).flatten().collect())
    } else {
        text_content(group)
    }
}

/// The text-mode join: empty contributions are dropped, the rest join with
/// a blank line. Kinds with no text form (thinking, the records) simply
/// answer None — the pinned text-only-drops-reasoning asymmetry lives on
/// the kinds, not here.
fn text_content(group: &[BlockKind]) -> MessageContent {
    let parts: Vec<String> = group
        .iter()
        .filter_map(Projection::llm_text)
        .filter(|s| !s.is_empty())
        .collect();

    MessageContent::Text(parts.join("\n\n"))
}

/// Render a message's blocks into a single text content via each kind's
/// text-mode contribution.
pub fn render_blocks_to_text(blocks: &[Block]) -> MessageContent {
    text_content(&blocks.iter().map(BlockKind::from_block).collect::<Vec<_>>())
}

/// The pre-stage-5 `render_group` call shape, kept as a test seam so the
/// stage-1 reasoning pins compile unchanged — it routes through the SAME
/// `group_content` the production pass uses.
#[cfg(test)]
fn render_group(blocks: &[Block]) -> MessageContent {
    group_content(&blocks.iter().map(BlockKind::from_block).collect::<Vec<_>>())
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

    // ─── Stage-5 group J: projection goldens (docs/block-agency.md §12) ──
    //
    // Each pins the EXACT neutral output of the block-owned projection for
    // a shape the pre-stage-5 type-ladders produced. Byte-identity is the
    // acceptance gate (§9): any drift here is a regression, not a cleanup.

    use serde_json::json;

    fn role_block(id: i64, role: Option<Role>, block_type: &str, pairs: &[(&str, Value)]) -> Block {
        let mut m = serde_json::Map::new();
        for (key, value) in pairs {
            m.insert((*key).to_string(), value.clone());
        }
        Block { id, role, block_type: block_type.into(), created_at: String::new(), fields: m }
    }

    fn neutral(blocks: &[Block]) -> Value {
        serde_json::to_value(blocks_to_messages(blocks)).unwrap()
    }

    #[test]
    fn golden_plain_text_group() {
        let blocks = vec![
            role_block(1, Some(Role::User), "text", &[("content", json!("first"))]),
            role_block(2, Some(Role::User), "text", &[("content", json!("second"))]),
        ];
        assert_eq!(neutral(&blocks), json!([{ "role": "user", "content": "first\n\nsecond" }]));
    }

    #[test]
    fn golden_quote_and_text_group() {
        let blocks = vec![
            role_block(1, Some(Role::User), "quote", &[("text", json!("two\nlines"))]),
            role_block(2, Some(Role::User), "text", &[("content", json!("I agree"))]),
        ];
        assert_eq!(
            neutral(&blocks),
            json!([{ "role": "user", "content": "> two\n> lines\n\nI agree" }])
        );
    }

    #[test]
    fn golden_code_with_and_without_language() {
        let blocks = vec![
            role_block(1, Some(Role::User), "code", &[
                ("language", json!("rust")),
                ("content", json!("fn main() {}")),
            ]),
            role_block(2, Some(Role::User), "code", &[("content", json!("plain"))]),
        ];
        assert_eq!(
            neutral(&blocks),
            json!([{ "role": "user", "content": "```rust\nfn main() {}\n```\n\n```\nplain\n```" }])
        );
    }

    #[test]
    fn golden_system_prompt_message() {
        let blocks = vec![role_block(1, Some(Role::System), "system_prompt", &[
            ("content", json!("be terse")),
        ])];
        assert_eq!(neutral(&blocks), json!([{ "role": "system", "content": "be terse" }]));
    }

    /// The flagship parts-mode shape: interleaved reasoning (with its stored
    /// continuity payload riding through untouched), multiple calls, and the
    /// result/error pair grouping as one Tool→user message.
    #[test]
    fn golden_tool_group_with_interleaved_thinking() {
        let opaque = serde_json::to_value(crate::llm::types::OpaquePayload::Anthropic {
            signature: "sig-1".into(),
        })
        .unwrap();
        let blocks = vec![
            role_block(1, Some(Role::User), "text", &[("content", json!("do it"))]),
            role_block(2, Some(Role::Assistant), "thinking", &[
                ("content", json!("plan")),
                ("opaque", opaque),
            ]),
            role_block(3, Some(Role::Assistant), "text", &[("content", json!("on it"))]),
            role_block(4, Some(Role::Assistant), "tool_call", &[
                ("tool_call_id", json!("c1")),
                ("name", json!("search")),
                ("input", json!("{\"q\":\"x\"}")),
            ]),
            role_block(5, Some(Role::Assistant), "tool_call", &[
                ("tool_call_id", json!("c2")),
                ("name", json!("fetch")),
                ("input", json!("{\"u\":\"y\"}")),
            ]),
            role_block(6, None, "tool_result", &[
                ("tool_call_id", json!("c1")),
                ("content", json!("found")),
            ]),
            role_block(7, None, "tool_error", &[
                ("tool_call_id", json!("c2")),
                ("error", json!("boom")),
            ]),
            role_block(8, Some(Role::Assistant), "text", &[("content", json!("done"))]),
        ];
        assert_eq!(
            neutral(&blocks),
            json!([
                { "role": "user", "content": "do it" },
                { "role": "assistant", "content": [
                    { "type": "reasoning", "text": "plan",
                      "opaque": { "anthropic": { "signature": "sig-1" } } },
                    { "type": "text", "text": "on it" },
                    { "type": "tool_use", "id": "c1", "name": "search", "input": { "q": "x" } },
                    { "type": "tool_use", "id": "c2", "name": "fetch", "input": { "u": "y" } },
                ] },
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "c1", "content": "found" },
                    { "type": "tool_result", "tool_use_id": "c2", "content": "boom" },
                ] },
                { "role": "assistant", "content": "done" },
            ])
        );
    }

    #[test]
    fn golden_text_only_group_drops_thinking() {
        let blocks = vec![
            role_block(1, Some(Role::Assistant), "thinking", &[("content", json!("hidden"))]),
            role_block(2, Some(Role::Assistant), "text", &[("content", json!("shown"))]),
        ];
        assert_eq!(neutral(&blocks), json!([{ "role": "assistant", "content": "shown" }]));
    }

    /// The empty-assistant-message hazard the old `effective_role` comment
    /// names: a `streaming_tool_call` whose `tool_call` counterpart has not
    /// landed yet must not leak a message boundary.
    #[test]
    fn golden_streaming_excluded_without_boundary_leak() {
        let blocks = vec![
            role_block(1, Some(Role::User), "text", &[("content", json!("hi"))]),
            role_block(2, Some(Role::Assistant), "streaming_tool_call", &[]),
        ];
        assert_eq!(neutral(&blocks), json!([{ "role": "user", "content": "hi" }]));

        let blocks = vec![
            role_block(1, Some(Role::Assistant), "streaming_thinking", &[
                ("content", json!("partial")),
            ]),
            role_block(2, Some(Role::Assistant), "text", &[("content", json!("final"))]),
        ];
        assert_eq!(neutral(&blocks), json!([{ "role": "assistant", "content": "final" }]));
    }

    /// The approval blocks are invisible in BOTH modes and contribute no
    /// boundary: the neutral output is identical with and without them, in
    /// the realistic call→request→decision→result shape (parts mode) and
    /// as a group tail (text mode — no trailing empty user message).
    #[test]
    fn golden_approval_blocks_invisible_in_both_modes() {
        let ledger = vec![
            role_block(1, Some(Role::User), "text", &[("content", json!("run it"))]),
            role_block(2, Some(Role::Assistant), "tool_call", &[
                ("tool_call_id", json!("c9")),
                ("name", json!("deploy")),
                ("input", json!("{}")),
            ]),
            role_block(3, Some(Role::User), "approval_request", &[
                ("for_block_id", json!(2)),
            ]),
            role_block(4, Some(Role::User), "approval_decision", &[
                ("for_block_id", json!(3)),
                ("decision", json!("approved")),
            ]),
            role_block(5, None, "tool_result", &[
                ("tool_call_id", json!("c9")),
                ("content", json!("deployed")),
            ]),
        ];
        let stripped: Vec<Block> = ledger
            .iter()
            .filter(|b| !b.block_type.starts_with("approval_"))
            .cloned()
            .collect();
        let expected = json!([
            { "role": "user", "content": "run it" },
            { "role": "assistant", "content": [
                { "type": "tool_use", "id": "c9", "name": "deploy", "input": {} },
            ] },
            { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "c9", "content": "deployed" },
            ] },
        ]);
        assert_eq!(neutral(&ledger), expected);
        assert_eq!(neutral(&stripped), expected);

        let text_mode = vec![
            role_block(1, Some(Role::User), "text", &[("content", json!("a"))]),
            role_block(2, Some(Role::User), "approval_request", &[("for_block_id", json!(1))]),
            role_block(3, Some(Role::User), "approval_decision", &[
                ("for_block_id", json!(2)),
                ("decision", json!("denied")),
            ]),
        ];
        assert_eq!(neutral(&text_mode), json!([{ "role": "user", "content": "a" }]));
    }

    /// An unknown type contributes no content in either mode but still
    /// groups under its stored role, exactly as the old ladder's role
    /// fallback did — including the lone-unknown empty message, pinned
    /// as-is because byte-identity is the gate.
    #[test]
    fn golden_unknown_type_skipped_but_groups_under_role() {
        let blocks = vec![
            role_block(1, Some(Role::Assistant), "text", &[("content", json!("known"))]),
            role_block(2, Some(Role::Assistant), "holographic_block", &[]),
        ];
        assert_eq!(neutral(&blocks), json!([{ "role": "assistant", "content": "known" }]));

        let lone = vec![role_block(1, Some(Role::User), "holographic_block", &[])];
        assert_eq!(neutral(&lone), json!([{ "role": "user", "content": "" }]));
    }

    /// Missing or malformed fields degrade to empty/verbatim values — never
    /// a panic: an absent tool_call field projects as "", non-JSON input
    /// rides as a JSON string, a corrupt opaque payload drops to null, an
    /// absent quote text projects as an empty text part.
    #[test]
    fn golden_malformed_fields_degrade() {
        let bare_call = vec![role_block(1, Some(Role::Assistant), "tool_call", &[])];
        assert_eq!(
            neutral(&bare_call),
            json!([{ "role": "assistant", "content": [
                { "type": "tool_use", "id": "", "name": "", "input": "" },
            ] }])
        );

        let blocks = vec![
            role_block(1, Some(Role::Assistant), "thinking", &[
                ("content", json!("t")),
                ("opaque", json!(42)),
            ]),
            role_block(2, Some(Role::Assistant), "quote", &[]),
            role_block(3, Some(Role::Assistant), "tool_call", &[
                ("tool_call_id", json!("c1")),
                ("name", json!("n")),
                ("input", json!("not json{")),
            ]),
        ];
        assert_eq!(
            neutral(&blocks),
            json!([{ "role": "assistant", "content": [
                { "type": "reasoning", "text": "t", "opaque": null },
                { "type": "text", "text": "" },
                { "type": "tool_use", "id": "c1", "name": "n", "input": "not json{" },
            ] }])
        );
    }

    /// The date_marker's projection golden (docs/block-agency.md §2.2): the
    /// EXACT dated System line, grouped as system — and adjacent to a
    /// system prompt it joins that message instead of opening a second one.
    #[test]
    fn golden_date_marker_renders_the_dated_system_line() {
        let blocks = vec![
            role_block(1, None, "date_marker", &[("date", json!("2026-07-12"))]),
            role_block(2, Some(Role::User), "text", &[("content", json!("hi"))]),
        ];
        assert_eq!(
            neutral(&blocks),
            json!([
                { "role": "system", "content": "Current date: 2026-07-12 (Sunday)" },
                { "role": "user", "content": "hi" },
            ])
        );

        let with_prompt = vec![
            role_block(1, Some(Role::System), "system_prompt", &[("content", json!("be terse"))]),
            role_block(2, None, "date_marker", &[("date", json!("2026-07-12"))]),
            role_block(3, Some(Role::User), "text", &[("content", json!("hi"))]),
        ];
        assert_eq!(
            neutral(&with_prompt),
            json!([
                { "role": "system", "content": "be terse\n\nCurrent date: 2026-07-12 (Sunday)" },
                { "role": "user", "content": "hi" },
            ])
        );

        // An unparseable stored date degrades to the bare line — never a panic.
        let malformed = vec![role_block(1, None, "date_marker", &[("date", json!("not-a-date"))])];
        assert_eq!(
            neutral(&malformed),
            json!([{ "role": "system", "content": "Current date: not-a-date" }])
        );
    }

    /// Role-carrying records (status, tool_activity, …) sit inside a
    /// same-role run without splitting it and without contributing content.
    #[test]
    fn golden_records_do_not_split_a_same_role_run() {
        let blocks = vec![
            role_block(1, Some(Role::Assistant), "text", &[("content", json!("a"))]),
            role_block(2, Some(Role::Assistant), "status", &[("status", json!("interrupted"))]),
            role_block(3, Some(Role::Assistant), "tool_activity", &[]),
            role_block(4, Some(Role::Assistant), "text", &[("content", json!("b"))]),
        ];
        assert_eq!(neutral(&blocks), json!([{ "role": "assistant", "content": "a\n\nb" }]));
    }

    /// The transcript export rides the same per-kind text contributions:
    /// system prompt skipped, thinking dropped, labeled sections joined
    /// with a rule.
    #[test]
    fn golden_transcript_of_a_mixed_conversation() {
        let blocks = vec![
            role_block(1, Some(Role::System), "system_prompt", &[("content", json!("sys"))]),
            role_block(2, Some(Role::User), "text", &[("content", json!("hello"))]),
            role_block(3, Some(Role::User), "quote", &[("text", json!("q1\nq2"))]),
            role_block(4, Some(Role::Assistant), "thinking", &[("content", json!("think"))]),
            role_block(5, Some(Role::Assistant), "text", &[("content", json!("answer"))]),
            role_block(6, Some(Role::Assistant), "code", &[
                ("language", json!("rust")),
                ("content", json!("x()")),
            ]),
            role_block(7, Some(Role::Tool), "tool_result", &[
                ("tool_call_id", json!("c1")),
                ("content", json!("out")),
            ]),
        ];
        assert_eq!(
            render_conversation(&blocks),
            "**You:**\nhello\n\n> q1\n> q2\n\n---\n\n**Assistant:**\nanswer\n\n```rust\nx()\n```\n\n---\n\n**Tool:**\nout"
        );
    }
}
