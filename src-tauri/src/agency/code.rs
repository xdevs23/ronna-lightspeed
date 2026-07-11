use crate::chat::{Block, Role};

use super::{Agency, Awaiting};

/// A code snippet. User-authored code is part of the user's ask and warrants
/// a model turn, like text; assistant code is a finished utterance.
#[derive(Debug, Clone)]
pub struct Code {
    pub id: i64,
    pub role: Option<Role>,
}

impl Code {
    pub(super) fn parse(block: &Block) -> Self {
        Self { id: block.id, role: block.role }
    }
}

impl Agency for Code {
    fn awaiting(&self) -> Option<Awaiting> {
        (self.role == Some(Role::User)).then_some(Awaiting::Model)
    }
}
