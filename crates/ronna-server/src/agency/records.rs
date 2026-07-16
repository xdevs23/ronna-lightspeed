//! The pure-record block kinds: no ask, trivially-done `run()`, and at most
//! a grouping-role fact on the projection side. Each remains its own type
//! with its own impls, so the compiler forces a decision the moment one
//! gains real behavior — at which point it graduates to its own module.
//!
//! The role-carrying records group under their stored role while
//! contributing no content in either mode: a record sitting between two
//! same-role blocks must not split their message (byte-identity with the
//! pre-stage-5 ladder, whose role fallback was the raw `block.role`).

use crate::chat::{Block, Role};

use super::{Agency, Projection};

/// Caps the frontier by HAVING no ask — no turn fires past an interrupt.
#[derive(Debug, Clone)]
pub struct Status {
    pub role: Option<Role>,
}
impl Status {
    pub(super) fn parse(block: &Block) -> Self {
        Self { role: block.role }
    }
}
impl Agency for Status {}
impl Projection for Status {
    fn group_role(&self) -> Option<Role> {
        self.role
    }
}

/// Ephemeral UI tail while text streams in. Boundary-invisible on the wire:
/// a boundary from an unfinalized tail is the empty-message hazard.
#[derive(Debug, Clone, Copy)]
pub struct Streaming;
impl Agency for Streaming {}
impl Projection for Streaming {}

/// Ephemeral UI tail while reasoning streams in.
#[derive(Debug, Clone, Copy)]
pub struct StreamingThinking;
impl Agency for StreamingThinking {}
impl Projection for StreamingThinking {}

/// Ephemeral UI tail while a call's input streams in. Boundary-invisible:
/// one of these exists BEFORE its `tool_call` counterpart lands, and a
/// boundary here would leak an empty assistant message mid-stream.
#[derive(Debug, Clone, Copy)]
pub struct StreamingToolCall;
impl Agency for StreamingToolCall {}
impl Projection for StreamingToolCall {}

#[derive(Debug, Clone)]
pub struct ToolActivity {
    pub role: Option<Role>,
}
impl ToolActivity {
    pub(super) fn parse(block: &Block) -> Self {
        Self { role: block.role }
    }
}
impl Agency for ToolActivity {}
impl Projection for ToolActivity {
    fn group_role(&self) -> Option<Role> {
        self.role
    }
}

#[derive(Debug, Clone)]
pub struct SearchResult {
    pub role: Option<Role>,
}
impl SearchResult {
    pub(super) fn parse(block: &Block) -> Self {
        Self { role: block.role }
    }
}
impl Agency for SearchResult {}
impl Projection for SearchResult {
    fn group_role(&self) -> Option<Role> {
        self.role
    }
}

#[derive(Debug, Clone)]
pub struct SearchComplete {
    pub role: Option<Role>,
}
impl SearchComplete {
    pub(super) fn parse(block: &Block) -> Self {
        Self { role: block.role }
    }
}
impl Agency for SearchComplete {}
impl Projection for SearchComplete {
    fn group_role(&self) -> Option<Role> {
        self.role
    }
}

/// A block type this build does not know. Fully inert agency (never asks,
/// never parks, never emits — fail-safe forward compatibility) and a
/// content-invisible projection; the parse site already warned. It still
/// groups under its stored role, exactly as the pre-stage-5 ladder did.
#[derive(Debug, Clone)]
pub struct Unknown {
    pub role: Option<Role>,
}
impl Unknown {
    pub(super) fn parse(block: &Block) -> Self {
        Self { role: block.role }
    }
}
impl Agency for Unknown {}
impl Projection for Unknown {
    fn group_role(&self) -> Option<Role> {
        self.role
    }
}
