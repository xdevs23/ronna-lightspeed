# Data Store

## Concurrency Model

The store wraps a `Mutex<Connection>`. SQLite in WAL mode supports concurrent reads, but rusqlite's `Connection` is `!Send` — the mutex serializes access.

### `with_conn` Pattern

Public API: `store.with_conn(|conn| { ... })`. The mutex is acquired once, the closure runs, the lock is released. Callers never see the `MutexGuard`.

This exists to prevent deadlocks. The earlier pattern exposed `MutexGuard` via `store.connection()`, which allowed callers to hold the lock while calling other store methods that also tried to lock — instant deadlock with `std::sync::Mutex` (non-reentrant). The closure pattern makes this impossible: the lock scope is exactly the closure body.

Most store methods still use the internal `self.conn()` directly (they're leaf operations that don't call other store methods). `with_conn` is for **callers outside the store** (mainly `lib.rs` Tauri commands) that need to do multiple store operations under a single lock.

## SQLite Pragmas

Applied on every connection open (see THE_RIGHT_WAY.md §15):

| Pragma | Value | Why |
|--------|-------|-----|
| `journal_mode` | `WAL` | Readers never block writers |
| `synchronous` | `NORMAL` | Fsync only on checkpoint, not per-commit |
| `foreign_keys` | `ON` | Referential integrity enforced |
| `busy_timeout` | `5000` | Wait up to 5s on lock contention |
| `cache_size` | `-8000` | 8 MB page cache |

Status changes are microsecond WAL appends (free). Streaming text is batched ~500ms. Only power failure (not app crash) can lose the last ~1s.

## Schema

Clean-slate design (THE_RIGHT_WAY.md §14). No migration history from the old database.

### Core Tables

| Table | Purpose |
|-------|---------|
| `conversations` | State machine: `active` / `inactive(reason)`. Title with volatile flag. FK to models. |
| `messages` | Role + status lifecycle. No content column — content lives in blocks. |
| `chat_messages` | Junction table: many-to-many conversations ↔ messages (enables forking). |
| `message_blocks` | Ordered typed blocks within a message (position + block_type). |

### Block Content Tables

Each block type has its own content table, keyed by `block_id` FK to `message_blocks`:

| Table | Block type | Columns |
|-------|-----------|---------|
| `block_text` | `text` | content |
| `block_quote` | `quote` | quoted_message_id, substring_start, substring_end |
| `block_code` | `code` | language, content |
| `block_tool_call` | `tool_call` | tool_call_id, name, input |
| `block_tool_result` | `tool_result` | tool_call_id, content |
| `block_thinking` | `thinking`, `streaming_thinking` | content |

### Draft Tables

Drafts are mutable composer state, separate from immutable messages:

| Table | Purpose |
|-------|---------|
| `drafts` | One per conversation, tracks updated_at |
| `draft_blocks` | Ordered blocks within a draft |
| `draft_block_text` | Text content for draft blocks |
| `draft_block_quote` | Quote references for draft blocks |

### Provider Tables

| Table | Purpose |
|-------|---------|
| `provider_instances` | Shared registry: id, type, name |
| `provider_anthropic` | Anthropic-specific config (api_key, base_url) |
| `provider_openai` | OpenAI-specific config |
| `provider_openrouter` | OpenRouter-specific config |
| `provider_claude_code` | Claude Code CLI config (source, flake_url, binary_path, etc.) |
| `provider_claude_code_sessions` | Conversation ↔ CLI session mapping |
| `provider_kimi_oauth` | Kimi OAuth tokens (access_token, refresh_token, expires_at, base_url) |
| `provider_cache` | Per-message per-provider wire representation cache |

### Other Tables

| Table | Purpose |
|-------|---------|
| `projects` | Tracked project directories |
| `sessions` | Agent orchestration session metadata |
| `models` | Normalized model metadata, survives provider delisting |

## Conversation State Machine

Conversations have a `state` column (`active` / `inactive`) and an `inactive_reason` column (`stop`, `interrupted`, `error`, `latch`).

On app startup, `latch_active_conversations()` sets all active conversations to `inactive(latch)` to prevent unwanted agent resumption.

## Message Status Lifecycle

Messages have a `status` column that drives the turn loop:

**User messages:** `staged` → `sending` → `sent`

**Assistant messages:** `created` → `waiting_for_response` → `receiving_response` → `complete`

Additional columns: `progress_status` (string enum for i18n), `progress_subtitle` (provider context), `stop_reason` (end_turn / tool_use / max_tokens).

## Block Loading

Messages are loaded as headers first, then blocks are batch-loaded via a single LEFT JOIN query across all block content tables. The block type determines which content columns are populated — only one content table contributes per row.

## Message Storage Model

Messages and conversations have a many-to-many relationship via `chat_messages`. When forking, only junction rows are copied — message rows and their blocks are shared. Orphaned messages are cleaned up by `gc_orphan_messages()`.

## Model Resolution

`resolve_model()` is an upsert into the `models` table with `(external_id, provider_id)` uniqueness. Model metadata survives provider delisting. `recent_models` and `frequent_models` join through conversations and messages for ranked picker suggestions.
