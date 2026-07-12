//! Block-owned projection into the neutral layer (docs/block-agency.md §9).
//!
//! WHAT a block says to the model is the block kind's own knowledge; the
//! central pass in `llm::render` owns only structure — contiguous-role
//! grouping, message boundaries, and the Parts-vs-Text group policy. This
//! trait is the projection's whole surface: four facts a kind states about
//! itself, consulted blindly by the grouping pass.
//!
//! Shape choice — a SIBLING of [`Agency`](super::Agency), not more hooks on
//! it: Agency answers the orchestration axis (*who owes my next move?*),
//! projection answers the representation axis (*what do I say to the
//! model?*), and the two evolve independently — the approval blocks are
//! orchestration-loud but model-invisible. The doc lists the projection
//! hook (§9) apart from the Agency trait (§2) for the same reason. Every
//! hook defaults to invisible, so a pure-record kind states nothing.
//!
//! The neutral `ContentPart`/`Message` layer stays the boundary language,
//! and neutral→wire stays the `ProviderModule`'s (DECISIONS.md "Two
//! Representation Layers Per Block" is not disturbed by this trait).

use crate::chat::Role;
use crate::llm::types::ContentPart;

pub trait Projection {
    /// The role under which this block groups into a message, or None —
    /// boundary-invisible: the grouping pass steps over it without opening
    /// a message (an unfinalized or system-only block must never leak an
    /// empty message). Invisible is not transparent: a boundary-invisible
    /// block still ends the contiguous run before it — that consequence is
    /// the grouping pass's, not this hook's.
    fn group_role(&self) -> Option<Role> {
        None
    }

    /// The neutral parts this block contributes when its group renders as
    /// native parts. None = invisible in parts mode.
    fn llm_parts(&self) -> Option<Vec<ContentPart>> {
        None
    }

    /// The markdown this block contributes when its group renders as joined
    /// text — also the transcript export's vocabulary. None = invisible in
    /// text mode. A kind may speak in one mode only: thinking contributes a
    /// `Reasoning` part but no text, so text-only groups drop reasoning —
    /// the pinned pre-stage-5 asymmetry (O-2 is deferred by design).
    fn llm_text(&self) -> Option<String> {
        None
    }

    /// Whether this block's presence switches its whole group to native
    /// parts — true for the tool blocks, whose parts have no text form.
    fn forces_parts(&self) -> bool {
        false
    }
}
