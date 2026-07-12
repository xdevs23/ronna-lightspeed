use crate::chat::{Block, Role};
use crate::llm::render::render_text;

use super::{Agency, Projection};

/// The conversation's system prompt. Inert agency; projects its content in
/// text mode only. In a parts-mode group it contributes nothing — the
/// pre-stage-5 ladder had no parts arm for it, and byte-identity pins that
/// (in practice a system prompt is always its own tool-less System group).
#[derive(Debug, Clone)]
pub struct SystemPrompt {
    pub role: Option<Role>,
    pub content: String,
}

impl SystemPrompt {
    pub(super) fn parse(block: &Block) -> Self {
        Self {
            role: block.role,
            content: super::string_field(block, "content"),
        }
    }
}

impl Agency for SystemPrompt {}

impl Projection for SystemPrompt {
    fn group_role(&self) -> Option<Role> {
        self.role
    }

    fn llm_text(&self) -> Option<String> {
        Some(render_text(&self.content))
    }
}
