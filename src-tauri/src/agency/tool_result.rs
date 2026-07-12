use crate::chat::{Block, Role};
use crate::llm::render::render_tool_result;
use crate::llm::types::ContentPart;

use super::{Agency, Awaiting, Projection};

/// A tool's answer — information the model has not seen yet, so it asks for
/// a model turn. Its own work happened elsewhere; running it is trivial.
/// Call↔result matching lives on
/// [`ToolCall::resolved_in`](super::ToolCall::resolved_in), which reads the
/// raw ledger. Stored roleless; groups as Tool (rendered under a user
/// message per API contract).
#[derive(Debug, Clone)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub content: String,
}

impl ToolResult {
    pub(super) fn parse(block: &Block) -> Self {
        Self {
            tool_call_id: super::string_field(block, "tool_call_id"),
            content: super::string_field(block, "content"),
        }
    }
}

impl Agency for ToolResult {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(Awaiting::Model)
    }
}

impl Projection for ToolResult {
    fn group_role(&self) -> Option<Role> {
        Some(Role::Tool)
    }

    fn llm_parts(&self) -> Option<Vec<ContentPart>> {
        Some(vec![ContentPart::ToolResult {
            tool_use_id: self.tool_call_id.clone(),
            content: self.content.clone(),
        }])
    }

    fn llm_text(&self) -> Option<String> {
        Some(render_tool_result(&self.content))
    }

    fn forces_parts(&self) -> bool {
        true
    }
}
