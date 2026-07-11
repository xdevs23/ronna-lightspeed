use crate::chat::{Block, Role};

use super::{Agency, Awaiting};

/// A prose block. User-authored text asks for a model turn; an assistant's
/// or system's text is a finished utterance that awaits nothing.
#[derive(Debug, Clone)]
pub struct Text {
    pub id: i64,
    pub role: Option<Role>,
}

impl Text {
    pub(super) fn parse(block: &Block) -> Self {
        Self { id: block.id, role: block.role }
    }
}

impl Agency for Text {
    fn awaiting(&self) -> Option<Awaiting> {
        (self.role == Some(Role::User)).then_some(Awaiting::Model)
    }
}
