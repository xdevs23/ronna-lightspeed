# Ronna Lightspeed — Current Work

## Status (2026-05-01)

### Completed
- **Cleanup commit** (`refactor(cleanup): DRY fork_conversation, fire-and-forget remove, fix onSubmit race`)
  - DRY `Store::fork_conversation` against `insert_conversation` + `copy_junction_up_to` helpers
  - Made `chat.remove()` fire-and-forget; added reactive `watch(conversations, ...)` to clean up orphaned caches
  - Fixed `ChatView.vue::onSubmit` race by making `create_conversation` return the new id synchronously (no longer races `ConversationCreated` bus event)

### Fixed: Messages Don't Start Streaming

**Root cause**: Schema drift — the database was missing the `block_tool_activity` table (from migration v6), causing `list_blocks` to fail with a hard SQL error. The old code masked this with `unwrap_or_default()`, making it look like "list_blocks returned empty".

**Fixes applied**:
1. **v9 recovery migration** — `CREATE TABLE IF NOT EXISTS` for `block_tool_activity`, `block_search_result`, and `block_search_complete` repairs databases that have the version marker but are missing the v6 tables.
2. **Stopped masking `list_blocks` errors** — `handle_blocks_ready` now explicitly matches `Ok/Err` instead of `unwrap_or_default()`.
3. **`ConversationActor::run` select! pattern fixed** — `Some(()) = self.blocks_ready.recv()` prevents a busy-loop if the scheduler dies.
4. **`Notify` → `UnboundedChannel<()>` replacement** — Applied to both `ConversationActor` (`turns.rs`) and metadata fulfillment actor (`metadata.rs`).
5. **`conversations` table added to `update_hook`** — `ConversationsChanged` was never emitted because the hook ignored the `conversations` table.
6. **Frontend `onSubmit` gate fixed** — Changed from `!chat.activeConversation` to `!convId` to avoid spurious duplicate conversation creation when the list is transiently stale.

**Verified**: Runtime test shows streaming starts correctly, chat populates, and conversation list updates reactively.

## Status (2026-05-15)

### Completed
- **Kimi for Coding provider** (`feat(kimi):`)
  - Created `src-tauri/src/llm/kimi.rs` — `KimiModule` reusing `AnthropicProvider`
  - Registered in `llm/mod.rs::build_registry()`
  - Frontend: added `'kimi-for-coding'` to `ProviderType`, `PROVIDER_VENDORS`, `HttpProviderForm` vendor hints
  - Fixed `list_models` 404: fetches from `https://models.dev/api.json`, parses `kimi-for-coding.models`, static fallback (kimi-k2-thinking, k2p5, kimi-k2.6)
  - Fixed double `/v1` URL: `DEFAULT_BASE_URL = "https://api.kimi.com/coding"` + `normalize_base_url()` strips trailing `/v1`
- **Fixed empty assistant message 400** in both `anthropic.rs` AND `render.rs`
  - `effective_role` skips `streaming` | `streaming_tool_call` | `streaming_thinking` blocks
  - Kimi uses `render::blocks_to_messages`, not the Anthropic-specific one
- **Thinking blocks rendered as ContentPart::Text** in both `render.rs` implementations (reasoning sent to API)
- **Rate-limit retry** (`feat(retry):`)
  - Added `LlmError::RateLimited { retry_after_secs: Option<u64> }`
  - `anthropic.rs` + `openai.rs` detect 429, parse `Retry-After` header
  - `run_http_bind_loop` retries up to 5x: uses Retry-After as-is when present, else exponential backoff (2s→4s→8s→…, cap 300s)
  - Emits `StreamEvent::ProviderStatus { label: "Rate limited, retrying in Ns…" }`
  - Respects `CancellationToken` for immediate cancel on user interrupt

## Status (2026-06-04)

### Kimi rearchitected: OpenAI-compatible + OAuth

Supersedes the 2026-05-15 Kimi notes above (which described an Anthropic-compatible reuse and `models.dev` discovery — both no longer true).

- **Own `KimiProvider`** speaking OpenAI chat-completions at `https://api.kimi.com/coding/v1`, with kimi-cli emulation headers (`X-Msh-*`, `User-Agent`). `list_models` hits `{base_url}/models`. (`refactor(kimi):`)
- **OAuth device flow** (`kimi_oauth.rs`) against `auth.kimi.com`; tokens in `provider_kimi_oauth` (`kimi_store.rs`, replaces the old `provider_kimi` table via domain migration). Frontend `KimiAuthDialog.vue`.
- **Token refresh persisted** — Kimi rotates refresh tokens, so refreshed access/refresh/expiry are written back in bind/stream paths and in `model_selector_action`; discarding them broke the next refresh (was causing recurring 401s).
- **Sign-in button surfaced correctly** — `model_selector_action` does a real refresh to decide, not a local-timestamp check (401 can happen with a fresh-looking `expires_at`).
- **`reasoning_content` on tool-call turns** — `kimi::blocks_to_wire_messages` keeps `streaming_thinking` in its assistant group and falls back to it for reasoning; grouping steps over skippable blocks so a turn isn't split. `StreamEvent::ThinkingEnd` now finalizes `streaming_thinking` → `thinking` in ingestion. Fixes the 400 "thinking is enabled but reasoning_content is missing." Covered by tests in `kimi.rs`.
- SSE pipeline deduped into `execute_request`; legacy `stream()` routes through `stream_from_blocks`. `bind()` gained `provider_id` so providers can persist credentials.
- Docs corrected: `providers.md`, `pitfalls.md`, `DECISIONS.md`, `store.md`. (`fix:` + `docs:`)

## Status (2026-06-18)

### Completed: Reasoning effort picker (`feat(reasoning):`, `feat(composer):`)

Per-conversation, model-scoped reasoning/effort selection, levels extracted live from each provider's model definition (never hardcoded). Full vertical, compiles, 96/96 lib tests green. **See `DECISIONS.md` → "Reasoning Effort" for the architecture.** Key points:

- `ReasoningLevel` enum (Off/Auto/Minimal/Low/Medium/High/XHigh/Max) is the canonical vocabulary; serializes lowercase for SQLite/IPC/frontend.
- Capability rides on `ModelInfo`/`ModelEntry` (`ReasoningCapability`), populated during `list_models` — one fetch, no command, no cache. **Transport-only** (`skip_serializing_if`): live `list_all_models` carries it; persisted recents/frequents leave it empty; the picker enriches from the catalog by `external_id` (`catalog.reasoningFor`).
- Extraction per provider: Anthropic `capabilities.effort` + `thinking.types.adaptive`; OpenRouter `supported_parameters`; OpenAI normalized base-slug map (`gpt-5.4`/`5.5` get xhigh); Kimi `supports_thinking_type`; Claude Code none.
- Persistence: `conversations.reasoning` TEXT (migration v10, NULL = defer). Set at create; carried through fork via `ModelOverride.reasoning`; changing on a live conversation **forks** (like model/search). Enum↔key conversion only at the DB read (row mapper) and command boundaries.
- Translation (exhaustive match per provider): Anthropic `thinking:{type:adaptive}` + top-level `effort`; OpenAI/OpenRouter `reasoning_effort`; Kimi `thinking` + effort (minimal→low, xhigh/max→high, ported from `pi-provider-kimi-code`).
- Cleanup carried along: provider config reads deduped into `provider_from_config` (anthropic/openai) and reused `build_provider` (kimi).
- Composer layout (earlier commit `dfc75c6`): controls moved into an in-box toolbar; `ReasoningPicker.vue` (capability-driven, hidden when no levels).

**Verified live (2026-06-19)** on OpenRouter + Kimi K2.7 Code: selecting Medium streams a THINKING block before the tool calls. This also closed the OpenRouter reasoning-ingest gap — see the 2026-06-19 entry below. Anthropic/OpenAI/Kimi-native request bodies remain doc-grounded (compile + tests) but were not separately wire-captured.

## Status (2026-06-19)

### Completed: OpenRouter reasoning ingest + capability honesty (`fix(reasoning):`)

The picker sent effort correctly, but the shared OpenAI/OpenRouter SSE parser dropped reasoning — OpenRouter streams it by default in `delta.reasoning` / `delta.reasoning_details`, and we only read `content`/`tool_calls`. So mandatory-reasoning models (e.g. `moonshotai/kimi-k2.7-code`) showed no THINKING block. Fixed entirely in `openai.rs`:

- `parse_sse_chunk` ingests both reasoning forms (`reasoning_text` prefers `reasoning_details[].text`/`summary` over the flattened string, no double-emit) → `ThinkingDelta`. Read **unconditionally**; native OpenAI sends neither field so it's inert there (quirk, not a provider fork — user's explicit call).
- `SseState { tool_buffer, reasoning_open }` emits exactly one `ThinkingEnd` at the reasoning→content/tool/finish boundary, so the streaming thinking block finalizes (`TextDelta` alone never closes it — see `ingestion.rs`).
- `openrouter_reasoning` now reads the model's `reasoning.supported_efforts` (present → those levels via `ReasoningLevel::from_key`; null → Low/Med/High; object omitted → empty, no picker) instead of blanket-offering from `supported_parameters`.
- 8 tests; `cargo test --lib` 104 passed. **Verified live** on OpenRouter + Kimi K2.7: Medium streams a THINKING block before the tool calls.
- New reference doc **`docs/reasoning.md`** (per-provider matrix, the quirk, emission contract, OpenRouter-Responses-API answer). Pitfall + providers cross-links added.

OpenRouter also confirmed to **have a Responses API (beta)** but it's not needed — its chat-completions surface normalizes reasoning across upstreams. The Chat-vs-Responses split below remains a *native-OpenAI* concern only.

### Deferred: reasoning ingest/echo + Responses API (NOT started)

The pasted "how reasoning works across providers" summary describes a full subsystem beyond the picker. Scope decision was **picker now, subsystem later**. Outstanding:

1. **Chat Completions vs Responses API split.** Codebase has ONLY a Chat Completions path (`openai.rs` builds `chat/completions`). No Responses client exists. OpenAI `-pro`/`-codex`/`gpt-oss` models are **Responses-only** → their reasoning effort can't be sent today. Needs: a client factory choosing per model via a base-slug capability map (same normalization as the level slug map), config override, graceful unknown=responses.
2. **Reasoning ingest robustness.** _OpenRouter (`reasoning`/`reasoning_details`) and Kimi-native (`reasoning_content`) now ingest — see 2026-06-19 above._ Still to generalize: probe `thinking`/`thought` field names and other vendors; handle list-shaped content (Mistral-style typed chunks incl. mixed transition chunk); count `usage.completion_tokens_details.reasoning_tokens` defensively.
3. **Echo reasoning back verbatim, symmetrically.** Verbatim CoT on the chat channel only if the model produced it; opaque/encrypted reasoning ITEM replayed verbatim on the Responses API (survives tool round-trips with no server state). Never fold reasoning into visible text; thinking blocks must never be text-rendered (raise, not stringify).
4. **Neutral message layer** formalization so the core is format-blind (core builds/reads neutral types only; each renderer routes reasoning into its API's channel).

Memory: [[reasoning-picker-findings]] has the grounded provider-capability research.

