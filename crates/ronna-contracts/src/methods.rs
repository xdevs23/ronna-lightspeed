//! The RPC method set — one variant per method, mirroring today's
//! `#[tauri::command]` surface name-for-name (docs/client-server.md §4:
//! "these are today's Tauri commands, renamed nothing"). Adjacently tagged as
//! `{ "method": ..., "params": {...} }`, so a request is JSON-RPC-shaped once
//! the envelope's `id` is flattened in.
//!
//! Two deliberate deviations from the command list:
//! - `show_window_controls` is absent — it is a desktop-shell rendering hint
//!   (Wayland SSD detection), shell glue rather than application behavior, so
//!   it stays a Tauri command only (docs/client-server.md §3: shell code never
//!   carries application behavior, and the converse — the server never carries
//!   shell affordances).
//! - `subscribe_event_bus` gains an `after` cursor: the WS transport replaces
//!   the implicit Tauri channel argument with subscribe-from-seq attach
//!   semantics (§4, snapshot + subscribe-from-cursor).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::types::{ApprovalChoice, InputBlock, TrackedProject};

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum RpcMethod {
    // ─── Push bus ─────────────────────────────────────────────────────
    /// Attach this connection to the ordered push bus. `after: Some(seq)`
    /// replays every buffered event past that seq before going live —
    /// gap-free attach; `after: None` attaches live-only.
    SubscribeEventBus {
        #[ts(type = "number | null")]
        after: Option<u64>,
    },

    // ─── Client logging ───────────────────────────────────────────────
    LogFrontend {
        tag: String,
        msg: String,
    },

    // ─── Providers ────────────────────────────────────────────────────
    ProbeProvider {
        type_id: String,
    },
    ListProviderInstances {},
    GetProviderConfig {
        provider_id: String,
    },
    SaveProviderConfig {
        provider_id: String,
        #[ts(type = "unknown")]
        config: serde_json::Value,
    },
    SaveProviderInstance {
        id: String,
        type_id: String,
        name: String,
        #[ts(type = "unknown")]
        config: serde_json::Value,
    },
    DeleteProviderInstance {
        provider_id: String,
    },
    ListModels {
        provider_id: String,
    },
    ListAllModels {},
    /// Long-running; emits `ServerMessage::Progress` frames correlated by the
    /// request id while it works.
    ProviderPreflight {
        provider_id: String,
    },
    StartProviderAuth {
        provider_type: String,
        #[ts(type = "unknown")]
        config: serde_json::Value,
    },
    PollProviderAuth {
        provider_type: String,
        #[ts(type = "unknown")]
        config: serde_json::Value,
        #[ts(type = "unknown")]
        poll_data: serde_json::Value,
    },
    GetModelSelectorAction {
        provider_id: String,
    },
    OnModelSelectorActionClicked {
        provider_id: String,
    },
    RecentModels {
        #[ts(type = "number")]
        limit: usize,
    },
    FrequentModels {
        #[ts(type = "number")]
        limit: usize,
        #[ts(type = "Array<number>")]
        exclude_ids: Vec<i64>,
    },

    // ─── Search providers ─────────────────────────────────────────────
    ListSearchProviders {},
    ListSearchProviderConfigs {},
    SaveSearchProvider {
        id: String,
        provider_type: String,
        name: String,
        api_key: Option<String>,
    },
    DeleteSearchProvider {
        id: String,
    },
    SearchWeb {
        provider_key: String,
        query: String,
        #[ts(type = "number | null")]
        max_results: Option<usize>,
    },

    // ─── Projects ─────────────────────────────────────────────────────
    ListProjects {},
    AddProject {
        project: TrackedProject,
    },
    UntrackProject {
        project_id: String,
    },

    // ─── Sessions ─────────────────────────────────────────────────────
    CreateSession {
        project_path: String,
    },
    StartSession {
        session_id: String,
        profile_id: String,
        branch: Option<String>,
    },
    ListSessions {},
    DestroySession {
        session_id: String,
    },
    ListProfiles {
        project_path: String,
    },

    // ─── Git ──────────────────────────────────────────────────────────
    ListBranches {
        project_path: String,
    },

    // ─── Conversations ────────────────────────────────────────────────
    CreateConversation {
        provider_id: String,
        external_id: String,
        display_name: String,
        vendor: String,
    },
    ListConversations {},
    DeleteConversation {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    SetConversationSearchProvider {
        #[ts(type = "number")]
        conversation_id: i64,
        key: Option<String>,
    },
    SetConversationReasoning {
        #[ts(type = "number")]
        conversation_id: i64,
        reasoning: Option<String>,
    },
    ListBlocks {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    RenderConversation {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    FindBlock {
        #[ts(type = "number")]
        block_id: i64,
    },
    ForkConversation {
        #[ts(type = "number")]
        conversation_id: i64,
        #[ts(type = "number")]
        block_id: i64,
        provider_id: Option<String>,
        external_id: Option<String>,
        display_name: Option<String>,
        vendor: Option<String>,
        search_provider_key: Option<String>,
        reasoning: Option<String>,
    },
    UnlinkConversation {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    ListBranchPoints {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    SaveDraft {
        #[ts(type = "number")]
        conversation_id: i64,
        blocks: Vec<InputBlock>,
    },
    LoadDraft {
        #[ts(type = "number")]
        conversation_id: i64,
    },

    // ─── Turn/agency intents ──────────────────────────────────────────
    PromoteDraft {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    AppendUserMessage {
        #[ts(type = "number")]
        conversation_id: i64,
        blocks: Vec<InputBlock>,
    },
    ForkAndSend {
        #[ts(type = "number")]
        conversation_id: i64,
        #[ts(type = "number")]
        block_id: i64,
        edit: Option<Vec<InputBlock>>,
        new_thread: Option<bool>,
        provider_id: Option<String>,
        external_id: Option<String>,
        display_name: Option<String>,
        vendor: Option<String>,
        reasoning: Option<String>,
    },
    InterruptConversation {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    SubmitApprovalDecision {
        #[ts(type = "number")]
        conversation_id: i64,
        #[ts(type = "number")]
        request_block_id: i64,
        decision: ApprovalChoice,
        system_reason: Option<String>,
        user_reason: Option<String>,
    },
    UnlatchConversation {
        #[ts(type = "number")]
        conversation_id: i64,
    },
    UnlatchAll {},
}
