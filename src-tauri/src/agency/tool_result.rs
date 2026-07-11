use crate::chat::Block;

use super::{Agency, Awaiting};

/// A tool's answer — information the model has not seen yet, so it asks for
/// a model turn. Its own work happened elsewhere; running it is trivial.
#[derive(Debug, Clone)]
pub struct ToolResult {
    pub id: i64,
    pub tool_call_id: String,
}

impl ToolResult {
    pub(super) fn parse(block: &Block) -> Self {
        Self { id: block.id, tool_call_id: super::string_field(block, "tool_call_id") }
    }
}

impl Agency for ToolResult {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(Awaiting::Model)
    }
}
