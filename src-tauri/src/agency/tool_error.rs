use super::{Agency, Awaiting};

/// A tool's failure — the model reads why and re-plans, so it asks for a
/// model turn exactly like a result. Carries no data: call↔error matching
/// lives on [`ToolCall::resolved_in`](super::ToolCall::resolved_in).
#[derive(Debug, Clone, Copy)]
pub struct ToolError;

impl Agency for ToolError {
    fn awaiting(&self) -> Option<Awaiting> {
        Some(Awaiting::Model)
    }
}
