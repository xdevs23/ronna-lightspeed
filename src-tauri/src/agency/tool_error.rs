use crate::chat::Block;

use super::{Agency, Awaiting};

/// A tool's failure — the model reads why and re-plans, so it asks for a
/// model turn exactly like a result.
#[derive(Debug, Clone)]
pub struct ToolError {
    pub id: i64,
    pub tool_call_id: String,
}

impl ToolError {
    pub(super) fn parse(block: &Block) -> Self {
        Self { id: block.id, tool_call_id: super::string_field(block, "tool_call_id") }
    }
}

impl Agency for ToolError {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(Awaiting::Model)
    }
}
