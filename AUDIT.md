# Decision Audit

Cross-reference of DECISIONS.md against the actual codebase. Each entry states the decision, what the code does, and resolution status.

---

## Completed

### 1. `app.emit()` + inline JSON in `start_session`

**Decision (MEMORY — Tauri v2 IPC):** Never use `app.emit()` for frontend communication on webkit2gtk. Always use IPC Channels.

**Decision (CLAUDE.md — Project Conventions):** No inline JSON on the event bus — never use `serde_json::json!({...})` for bus events. Define real typed structs.

**Code:** `lib.rs:473` used `app.emit(EVENT_AGENT_STATUS, serde_json::json!({...}))` inside `start_session`. The entire session event listener system (6 `listen()` calls in `App.vue`) had no working backend emitters — only `agent-status` had a backend emit, and it used the broken `app.emit()` path.

**Resolution:** Removed `app.emit()` call, `EVENT_AGENT_STATUS` constant, `use tauri::Emitter` import, all 6 dead `listen()` event listeners from `App.vue`, dead types (`SessionStateEvent`, `AgentStatusEvent`, `EscalationRequest`, `EscalationResponse`, `EscalationKind`), dead `handleStateChange` in sessions store, orphaned `EscalationModal.vue` (never mounted, no backend command). Commit `0ae8f0f`.

### 2. Conversation state machine columns

**Decision (DECISIONS.md — Conversation State Machine):** Every conversation is in `active` or `inactive(reason)` with DB columns `state` and `inactive_reason`. On startup, active conversations become `inactive(latch)`.

**Code:** The `conversations` table has `state TEXT NOT NULL DEFAULT 'inactive'` and `inactive_reason TEXT DEFAULT 'stop'` columns plus an index `idx_conversations_state`. No Rust code reads or writes these columns. State is derived from block data (orphaned tool_call blocks imply active). Latching is an in-memory `Signal<bool>` per conversation actor.

**User clarification:** The active state can be derived from block data (e.g. a tool_call block without a tool_result implies active). The interrupt status block exists to counteract this. Latching is session-scoped and in-memory only — it should not be a DB thing.

**Resolution:** Updated DECISIONS.md to document derived state and session-scoped latching. Commit `1aa7f5c`. The dead DB columns remain (see item 8 below).

### 3. Deno runtime ownership

**Decision (DECISIONS.md — Reactive Scheduler):** The Deno runtime is owned by the reactive scheduler. Code execution is inline in the scheduler body.

**Code:** The scheduler (`turns.rs:281`) only detects unanswered blocks and sends `BlocksReady`. Code execution is handled by `tools::spawn_pipeline`, a separate set of tasks spawned alongside the conversation actor.

**User clarification:** Deno should not be in the scheduler. The spec was wrong.

**Resolution:** Updated DECISIONS.md to reflect that the Deno runtime is owned by the tool execution pipeline (`tools::spawn_pipeline`). Commit `1aa7f5c`.

### 4. `ProviderModule::stream()` exists, `bind()` was never implemented

**Decision (DECISIONS.md — Provider Bus Architecture):** Each provider module exposes `bind()` returning a channel pair. `stream()` and `ProviderBus` are eliminated.

**Code:** All four providers implemented only `stream()`. The provider actor hand-rolled stream forwarding onto the `ProviderBus`.

**Resolution:** Implemented `bind(conversation_id, config) -> (ProviderTx, ProviderRx)` on all four providers. HTTP providers use shared `run_http_bind_loop` helper. Claude Code actor rewritten as flat `run_bind_loop` — no `ActorRegistry`, no `DashMap`. ConversationActor owns the channel pair (lazy bind). Scheduler signals via `tokio::Notify`. Ingestion reads from `ProviderRx`. Removed `provider_actor.rs`, `provider_bus.rs`, `ProviderEvent` enum. Legacy `stream()` kept temporarily for `TitleActor`. Commit `7012447`.

### 7. `retry_tool_call` removed

**Resolution:** Deleted entirely — command, frontend binding, ChatView handler, retry button in ToolResultBlock. It was a bandaid that only worked on the last tool call. Commit `e49af03`.

### 8. Dead `state` / `inactive_reason` columns dropped

**Resolution:** v7 migration drops the index first, then both columns. Tests pass. Commit `e49af03`.

### 5. TitleActor replaced by metadata actor

**Resolution:** TitleActor removed entirely. Replaced by metadata architecture: policy watcher (inserts `title_request`) + fulfillment actor (scheduler → Notify → lazy bind → ingestion reader → writes `title_response`). Same blocks → provider → events → blocks cycle as conversations. `ModelSelector::Lightweight` replaces `cheapest_model()` — providers resolve internally. Title/title_volatile columns dropped from conversations; titles live in metadata table. Commit `018d597`.

### 6. `create_conversation` and `fork_conversation` return data from mutations

**Resolution:** Both commands now return `Result<(), String>` and emit `ConversationCreated { conversation_id }` on the bus. Frontend orchestration (parent block resolution, text extraction, search key copying, conversation list mutation) moved to a new `fork_and_send` backend command. Frontend fork operations are single fire-and-forget calls. The `conversation_created` bus event handler refetches the conversation list and activates the new conversation. `ForkOpts` / background fork feature removed (frontend concern that leaked into the mutation path). Commit `98f3093`.

### 9. Fork orchestration collapsed into single-transaction Continuation

**Decision (spirit of DECISIONS.md — IPC Command Pattern, Reactive Scheduler):** mutations should be atomic writes the scheduler observes as one change; frontend should not stitch multiple store calls together.

**Code (prior state):** Fork went through `resolve_source_text` + `resolve_fork_point` helpers in `turns.rs` that re-queried the DB, then called `fork_with_continuation` which did multiple sequential operations with its own ad-hoc text-reconstruction logic. The "user message" was modelled as a single block and quote targets for new-thread forks shared rows with the source — deleting the source broke the fork's quotes.

**Resolution:** `Store::fork_continuation(source_id, block_id, Continuation, ModelOverride)` runs the entire fork in one transaction. A typed `Continuation` enum (`Rerun` | `Edit(Vec<InputBlock>)` | `NewThread`) dispatches three cleanly-separated cases. User messages are modelled as role-contiguous block groups (the composer's natural shape). `NewThread` deep-copies quote targets as *detached blocks* — rows with no junction entry, reachable only by id — so source deletion cannot orphan the fork's quotes. `BlockContent` + `BlockCloner` abstractions eliminate per-block-type SQL scatter. `ConversationsChanged` bus event + `spawn_conversations_watcher` + `watch(activeConversationId)` replace imperative conversation list mutations. See DECISIONS.md → "Fork Architecture". Commit `eeaa7be`.

---

## Remaining

(none)
