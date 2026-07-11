use super::{Agency, Awaiting};

/// A tool's answer — information the model has not seen yet, so it asks for
/// a model turn. Its own work happened elsewhere; running it is trivial.
/// Carries no data: the resolution predicate that matches results to calls
/// lives on [`ToolCall::resolved_in`](super::ToolCall::resolved_in), which
/// reads the raw ledger.
#[derive(Debug, Clone, Copy)]
pub struct ToolResult;

impl Agency for ToolResult {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(Awaiting::Model)
    }
}
