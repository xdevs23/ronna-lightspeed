use crate::chat::{Block, Role};

use super::{Agency, Awaiting};

/// A quoted range of earlier blocks. User-authored quotes are part of the
/// user's ask and warrant a model turn, like text.
#[derive(Debug, Clone)]
pub struct Quote {
    pub id: i64,
    pub role: Option<Role>,
}

impl Quote {
    pub(super) fn parse(block: &Block) -> Self {
        Self { id: block.id, role: block.role }
    }
}

impl Agency for Quote {
    fn awaiting(&self) -> Option<Awaiting> {
        (self.role == Some(Role::User)).then_some(Awaiting::Model)
    }
}
