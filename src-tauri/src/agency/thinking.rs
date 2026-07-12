use crate::chat::{Block, Role};
use crate::llm::types::{ContentPart, OpaquePayload};

use super::{Agency, Projection};

/// A finished turn's reasoning. Inert agency — it awaits nothing. Its
/// projection is a first-class `Reasoning` part, never stringified: the
/// stored provider continuity payload rides along (the §8.4 read-back
/// places it on the block's `opaque` field; a payload that fails to
/// deserialize degrades to None, never panics). It contributes NO
/// text-mode string: text-only groups drop reasoning — the pinned
/// pre-stage-5 asymmetry (O-2 is deferred by design).
///
/// The block's display-only `summary` field (the lossy reasoning-summary
/// channel) is deliberately NOT parsed here: summaries never enter
/// projection. Consequence for summary-only providers (OpenAI Responses):
/// the Reasoning part's `text` is empty and replay rides the opaque
/// payload — which it already did for OpenAI (docs/reasoning-subsystem.md
/// §8.3: the encrypted item is the continuity carrier, never summary text).
#[derive(Debug, Clone)]
pub struct Thinking {
    pub role: Option<Role>,
    pub content: String,
    pub opaque: Option<OpaquePayload>,
}

impl Thinking {
    pub(super) fn parse(block: &Block) -> Self {
        Self {
            role: block.role,
            content: super::string_field(block, "content"),
            opaque: block
                .fields
                .get("opaque")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
        }
    }
}

impl Agency for Thinking {}

impl Projection for Thinking {
    fn group_role(&self) -> Option<Role> {
        self.role
    }

    fn llm_parts(&self) -> Option<Vec<ContentPart>> {
        Some(vec![ContentPart::Reasoning {
            text: self.content.clone(),
            opaque: self.opaque.clone(),
        }])
    }
}
