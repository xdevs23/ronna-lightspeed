//! The push event set — every event the server broadcasts on the single
//! ordered push bus (docs/client-server.md §4). This is the event type the
//! core's `EventBus` carries; the server re-exports it as `chat::BusEvent`.
//! Clients receive it wrapped in [`crate::ServerMessage::Push`] with the
//! bus-assigned `seq`/`ts` (the desktop shell's Tauri channel folds `seq`/`ts`
//! into the event object itself — same data, legacy shape).

use serde::Serialize;
use ts_rs::TS;

use crate::types::{ApprovalChoice, Awaiting, InputBlock, StopReason, StreamUsage};

#[derive(Debug, Clone, Serialize, strum::IntoStaticStr, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BusEvent {
    ConversationCreated {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    TitleUpdated {
        #[ts(type = "number")]
        conversation_id: i64,
        title: String,
    },

    // ─── Streaming plane (ephemeral, not persisted) ───────────────────

    /// Ephemeral status update for the frontend.
    /// An empty label signals "content is flowing" (clear the label).
    StreamStatus {
        #[ts(type = "number")]
        conversation_id: i64,
        label: String,
        subtitle: Option<String>,
    },
    StreamDone {
        #[ts(type = "number")]
        conversation_id: i64,
        usage: Option<StreamUsage>,
        stop_reason: Option<StopReason>,
    },
    StreamError {
        #[ts(type = "number")]
        conversation_id: i64,
        error: String,
    },
    /// The provider stream has fully closed. Distinct from StreamDone
    /// (which fires per-turn) — this fires once when the stream exits.
    StreamClosed {
        #[ts(type = "number")]
        conversation_id: i64,
    },

    // ─── Data plane (DB state → frontend re-fetch) ───────────────────

    /// A block changed in the DB. Frontend re-fetches the block.
    BlocksChanged {
        #[ts(type = "number")]
        conversation_id: i64,
        #[ts(type = "number")]
        block_id: i64,
    },

    // ─── Intent events (client edge → reactor) ───────────────────────

    DraftPromoted {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    BlocksAppended {
        #[ts(type = "number")]
        conversation_id: i64,
        blocks: Vec<InputBlock>,
    },
    ToolCallReceived {
        #[ts(type = "number")]
        conversation_id: i64,
        tool_call_id: String,
        name: String,
        input: String,
    },
    /// The human's verdict on an approval request block. The conversation
    /// actor validates the request and appends the decision block; the
    /// redispatch walk picks up an approved route on the next tick.
    ApprovalSubmitted {
        #[ts(type = "number")]
        conversation_id: i64,
        #[ts(type = "number")]
        request_block_id: i64,
        decision: ApprovalChoice,
        system_reason: Option<String>,
        user_reason: Option<String>,
    },
    /// A tool call awaits execution. Carries IDs, never payloads-as-truth:
    /// the consumer re-reads the ledger and acts iff no result exists yet.
    /// Re-emitted on every re-drive of the unresolved call, so a dropped
    /// event is harmless.
    ToolCallReady {
        #[ts(type = "number")]
        conversation_id: i64,
        tool_call_id: String,
    },
    /// A metadata request awaits fulfillment. Same wakeup contract as
    /// `ToolCallReady`: IDs only, never payloads-as-truth — the fulfillment
    /// subsystem re-reads the metadata ledger and acts iff the request is
    /// still unanswered. Re-emitted on every re-drive of the unsettled
    /// request, so a dropped event is harmless.
    MetadataRequestReady {
        #[ts(type = "number")]
        conversation_id: i64,
        #[ts(type = "number")]
        request_id: i64,
    },
    InterruptRequested {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    UnlatchRequested {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    UnlatchAll {},

    // ─── State plane (backend state → frontend) ─────────────────────

    /// Conversation state changed. Frontend derives stop-button visibility
    /// and other UI state from these flags. `awaiting` is the frontier
    /// block's own ask (docs/block-agency.md §2) — `out_of_band` is the
    /// signal to disable the chat box, distinct from `user`.
    ConversationState {
        #[ts(type = "number")]
        conversation_id: i64,
        latched: bool,
        work_due: bool,
        awaiting: Option<Awaiting>,
    },

    // ─── Settings plane (global notifications) ───────────────────

    /// Model provider instances changed (saved/deleted).
    /// Frontend reloads provider list. Backend reactors rebuild
    /// virtual search providers.
    /// The `conversations` table changed (insert/update/delete).
    /// Frontend re-fetches the conversation list.
    ConversationsChanged {},

    ProvidersChanged {},

    /// Search provider list changed (dedicated saved/deleted, or
    /// virtual providers rebuilt after ProvidersChanged).
    /// Frontend reloads search provider list.
    SearchProvidersChanged {},

    /// Provider requested a dialog to be shown.
    /// Frontend looks up the registered dialog for this provider_type and dialog name.
    ShowProviderDialog {
        provider_id: String,
        provider_type: String,
        dialog: String,
    },
}

impl BusEvent {
    /// Extract the conversation_id for routing. Returns `None` for global events.
    pub fn conversation_id(&self) -> Option<i64> {
        match self {
            Self::ConversationCreated { conversation_id, .. }
            | Self::TitleUpdated { conversation_id, .. }
            | Self::StreamStatus { conversation_id, .. }
            | Self::StreamDone { conversation_id, .. }
            | Self::StreamError { conversation_id, .. }
            | Self::StreamClosed { conversation_id, .. }
            | Self::BlocksChanged { conversation_id, .. }
            | Self::DraftPromoted { conversation_id, .. }
            | Self::BlocksAppended { conversation_id, .. }
            | Self::ToolCallReceived { conversation_id, .. }
            | Self::ApprovalSubmitted { conversation_id, .. }
            | Self::ToolCallReady { conversation_id, .. }
            | Self::MetadataRequestReady { conversation_id, .. }
            | Self::InterruptRequested { conversation_id, .. }
            | Self::UnlatchRequested { conversation_id, .. }
            | Self::ConversationState { conversation_id, .. } => Some(*conversation_id),

            Self::UnlatchAll { .. }
            | Self::ConversationsChanged { .. }
            | Self::ProvidersChanged { .. }
            | Self::SearchProvidersChanged { .. }
            | Self::ShowProviderDialog { .. } => None,
        }
    }
}
