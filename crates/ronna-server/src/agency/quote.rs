use crate::chat::{Block, Role};
use crate::llm::render::render_quote;
use crate::llm::types::ContentPart;

use super::{Agency, Awaiting, Projection};

/// A quoted range of earlier blocks. User-authored quotes are part of the
/// user's ask and warrant a model turn, like text. Projects as `> `-prefixed
/// markdown in both modes — the shared formatting fn, not a ladder; a
/// provider with native citation support gets a structured part here one
/// day, as a block-local change (docs/block-agency.md §9).
#[derive(Debug, Clone)]
pub struct Quote {
    pub role: Option<Role>,
    pub text: String,
}

impl Quote {
    pub(super) fn parse(block: &Block) -> Self {
        Self {
            role: block.role,
            text: super::string_field(block, "text"),
        }
    }
}

impl Agency for Quote {
    fn awaiting(&self) -> Option<Awaiting> {
        (self.role == Some(Role::User)).then_some(Awaiting::Model)
    }
}

impl Projection for Quote {
    fn group_role(&self) -> Option<Role> {
        self.role
    }

    fn llm_parts(&self) -> Option<Vec<ContentPart>> {
        Some(vec![ContentPart::Text { text: render_quote(&self.text) }])
    }

    fn llm_text(&self) -> Option<String> {
        Some(render_quote(&self.text))
    }
}
