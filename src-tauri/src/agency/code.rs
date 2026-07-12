use serde_json::Value;

use crate::chat::{Block, Role};
use crate::llm::render::render_code;
use crate::llm::types::ContentPart;

use super::{Agency, Awaiting, Projection};

/// A code snippet. User-authored code is part of the user's ask and warrants
/// a model turn, like text; assistant code is a finished utterance. Projects
/// as fenced markdown in both modes.
#[derive(Debug, Clone)]
pub struct Code {
    pub role: Option<Role>,
    pub language: Option<String>,
    pub content: String,
}

impl Code {
    pub(super) fn parse(block: &Block) -> Self {
        Self {
            role: block.role,
            language: block
                .fields
                .get("language")
                .and_then(Value::as_str)
                .map(str::to_string),
            content: super::string_field(block, "content"),
        }
    }

    fn fenced(&self) -> String {
        render_code(self.language.as_deref(), &self.content)
    }
}

impl Agency for Code {
    fn awaiting(&self) -> Option<Awaiting> {
        (self.role == Some(Role::User)).then_some(Awaiting::Model)
    }
}

impl Projection for Code {
    fn group_role(&self) -> Option<Role> {
        self.role
    }

    fn llm_parts(&self) -> Option<Vec<ContentPart>> {
        Some(vec![ContentPart::Text { text: self.fenced() }])
    }

    fn llm_text(&self) -> Option<String> {
        Some(self.fenced())
    }
}
