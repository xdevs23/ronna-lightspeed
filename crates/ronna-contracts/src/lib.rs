//! Ronna wire contracts — the single serde boundary between the server and its
//! clients (browser SPA, desktop shell, future TUI). TypeScript types are
//! generated from this crate (the `export_bindings` test writes to
//! `src/lib/contracts/`) so client and server cannot drift.
//!
//! This is the "no inline JSON on the bus" rule promoted to a crate boundary
//! (CLAUDE.md, DECISIONS.md "Client-Server Architecture"). Types only — the
//! server core re-exports the shared primitives from their original module
//! paths (`chat::BusEvent`, `agency::Awaiting`, …), so there is exactly one
//! definition of every wire shape.

pub mod discovery;
pub mod envelope;
pub mod methods;
pub mod push;
pub mod types;

pub use discovery::{EnvironmentProbe, Lockfile};
pub use envelope::{RpcError, RpcErrorCode, RpcRequest, ServerMessage};
pub use methods::RpcMethod;
pub use push::BusEvent;
pub use types::{ApprovalChoice, Awaiting, InputBlock, StopReason, StreamUsage, TrackedProject};
