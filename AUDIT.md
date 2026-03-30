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

---

## Remaining

### 4. `ProviderModule::stream()` exists, `bind()` was never implemented

**Decision (DECISIONS.md — Provider Bus Architecture, line 637):**

> Each provider module exposes a `bind()` method that returns a channel pair:
> ```rust
> fn bind(&self, conv_id: i64, config: Value)
>     -> (mpsc::UnboundedSender<ProviderRequest>, mpsc::UnboundedReceiver<ProviderEvent>);
> ```

**Decision (DECISIONS.md — What This Eliminates, line 658):**

> - `ProviderModule::stream()` returning `StreamOutput` — replaced by `bind()` channel pair
> - `ProviderModule::interrupt()` method — replaced by `ProviderRequest::Interrupt` through the channel

**Code:** The `ProviderModule` trait (`llm/provider_module.rs:73`) has:

```rust
fn stream(&self, ctx: StreamContext) -> BoxFuture<'_, Result<StreamOutput, LlmError>>;
```

There is no `bind()` method anywhere. All four providers (Anthropic, OpenAI, OpenRouter, Claude Code) implement `stream()`. The provider actor (`provider_actor.rs:122`) calls `module.stream()` imperatively in `build_and_stream()`, then manually forwards events onto the `ProviderBus` — hand-rolling what `bind()` was supposed to provide.

### 5. TitleActor bypasses provider bus

**Decision (DECISIONS.md — Metadata Architecture):** Title derivation is handled by the metadata actor — same blocks → provider → events → blocks cycle as conversation content, running in parallel with its own `bind()` to a provider. The `TitleActor` as a separate concern dissolves entirely.

**Code:** `TitleActor::derive_title()` (`turns.rs:533`) calls `module.stream()` directly with a fabricated block set, manually consumes the `EventStream`, and collects text. It bypasses the provider bus, the provider actor, the ingestion pipeline, and the conversation actor model.

```rust
let stream_output = match module
    .stream(llm::StreamContext {
        config,
        conversation_id: 0,
        blocks: title_blocks,
        model: title_model,
        tools: vec![],
    })
    .await
```

**Resolution:** When `bind()` (item 4) and the metadata actor are implemented, the `TitleActor` is replaced by the metadata actor's watcher pair. Title derivation becomes a `title_request` / `title_response` metadata block flow.

### 6. `create_conversation` and `fork_conversation` return data from mutations

**Decision (DECISIONS.md — IPC Command Pattern, line 679):**

> **Commands never return data from mutations.** The caller gets Ok/Err. Data is fetched separately via query commands, triggered by the bus notification.

**Decision (DECISIONS.md — IPC Command Pattern, line 687):**

> Side effects are reactive. [...] Notifications chain.

**Code:** `create_conversation` (`lib.rs:526`) writes to DB then returns the full `Conversation` object. `fork_conversation` (`lib.rs:598`) does the same. Neither emits a bus event.

```rust
async fn create_conversation(...) -> Result<Conversation, String> {
    let id = store.create_conversation(...).await.map_err(|e| e.to_string())?;
    store.insert_system_prompt(id, SYSTEM_PROMPT.into()).await.map_err(|e| e.to_string())?;
    store.find_conversation(id).await.map_err(|e| e.to_string())?
        .ok_or_else(|| "conversation not found after creation".into())
}
```

### 7. `retry_tool_call` does DB work in IPC layer

**Decision (DECISIONS.md — IPC = Pure Intent, line 462):**

> Tauri IPC commands are **dumb pipes**. They translate frontend actions into bus events and return. No business logic, no store calls, no guards, no spawning.

**Code:** `retry_tool_call` (`turns.rs:833`) calls `store.insert_tool_call_block()` directly — a DB write in the IPC command layer — then sends a bus event.

```rust
pub(crate) async fn retry_tool_call(
    conversation_id: i64,
    _old_tool_call_id: String,
    name: String,
    input: String,
    store: tauri::State<'_, Store>,
    bus: tauri::State<'_, std::sync::Arc<EventBus>>,
) -> Result<(), String> {
    let tool_call_id = uuid::Uuid::new_v4().to_string();
    store
        .insert_tool_call_block(conversation_id, Role::Assistant, tool_call_id, name, input)
        .await
        .map_err(|e| e.to_string())?;
    bus.send(BusEvent::UnlatchRequested { conversation_id });
    Ok(())
}
```

### 8. Dead `state` / `inactive_reason` columns in conversations table

**Decision:** State is derived from block data (see item 2 above). These columns serve no purpose.

**Code:** Migration v1 (`store/migrations.rs:59-60`) creates:

```sql
state           TEXT NOT NULL DEFAULT 'inactive',
inactive_reason TEXT DEFAULT 'stop',
```

Plus an index:

```sql
CREATE INDEX IF NOT EXISTS idx_conversations_state ON conversations(state);
```

No Rust code reads or writes these columns. They are dead schema. A v7 migration is needed to drop them (cannot retroactively edit migration v1).
