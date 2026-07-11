//! The fully-inert block kinds: no ask, trivially-done `run()`. Each is a
//! unit record so the closed enum still names every stored type and the
//! compiler forces a decision when one gains behavior.

use super::Agency;

/// A finished turn's reasoning awaits nothing.
#[derive(Debug, Clone, Copy)]
pub struct Thinking;
impl Agency for Thinking {}

#[derive(Debug, Clone, Copy)]
pub struct SystemPrompt;
impl Agency for SystemPrompt {}

/// Caps the frontier by HAVING no ask — no turn fires past an interrupt.
#[derive(Debug, Clone, Copy)]
pub struct Status;
impl Agency for Status {}

/// Ephemeral UI tail while text streams in.
#[derive(Debug, Clone, Copy)]
pub struct Streaming;
impl Agency for Streaming {}

/// Ephemeral UI tail while reasoning streams in.
#[derive(Debug, Clone, Copy)]
pub struct StreamingThinking;
impl Agency for StreamingThinking {}

/// Ephemeral UI tail while a call's input streams in.
#[derive(Debug, Clone, Copy)]
pub struct StreamingToolCall;
impl Agency for StreamingToolCall {}

#[derive(Debug, Clone, Copy)]
pub struct ToolActivity;
impl Agency for ToolActivity {}

#[derive(Debug, Clone, Copy)]
pub struct SearchResult;
impl Agency for SearchResult {}

#[derive(Debug, Clone, Copy)]
pub struct SearchComplete;
impl Agency for SearchComplete {}

/// A block type this build does not know. Fully inert on purpose: it never
/// asks, never parks, never emits — fail-safe forward compatibility.
#[derive(Debug, Clone, Copy)]
pub struct Unknown;
impl Agency for Unknown {}
