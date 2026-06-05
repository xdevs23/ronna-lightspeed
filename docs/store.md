# Data Store

## Blocks are the only content unit

There is no message abstraction. A conversation is an ordered list of **blocks** (`text`, `thinking`, `tool_call`, `tool_result`, `code`, status, search results, …); a block belongs to one or more conversations through the `conversation_blocks` junction.

**Why no message rows:** a "message" is just a contiguous run of blocks of one role — a presentation grouping, not a storage unit. Modelling it as a row forced every feature (forking, tool loops, partial edits, thinking finalization) to reconcile two granularities. Blocks-only means one granularity everywhere, and the wire-message grouping happens at render time in each provider.

**Why a junction (not `conversation_id` on the block):** forking. Two conversations can reference the exact same block row. A fork copies junction rows, never block content — so it is cheap and content is never duplicated. Deleting a conversation drops its junction rows; blocks still referenced elsewhere survive (`ON DELETE CASCADE` on the junction, with orphan GC for blocks nothing points to).

## State is derived, not stored

A conversation's "active vs. idle" status is **inferred from block data** — e.g. a `tool_call` with no matching `tool_result` means work is pending. There is no `state`/`inactive_reason` column (they existed once and were dropped). "Latching" — suppressing auto-resumption of an interrupted conversation on restart — is **in-memory, session-scoped** signal per conversation actor, never persisted.

**Why:** the blocks already encode whether a conversation is mid-turn; a separate status column is a second source of truth that can disagree with them. Latching is a property of *this* app run, not of the data, so persisting it would be wrong on the next launch. See DECISIONS.md → "Conversation State — Derived, Not Stored".

## Titles and other derived facts live in `metadata`

Conversation titles are not a column on `conversations`. They are produced by the same blocks → provider → events → blocks cycle as chat (a policy watcher requests a title, a fulfillment actor generates one) and stored in a generic `metadata` table.

**Why:** a title is generated content with its own lifecycle (volatile until confirmed, regenerated on edit). Treating it as just another reactive output — rather than a special column with bespoke update paths — means it reuses the whole streaming/actor machinery instead of duplicating it. See DECISIONS.md → "Metadata Architecture".

## Schema evolution

Two mechanisms, by scope:

- **`user_version`** — the core schema's linear migration counter (PRAGMA-backed). Forward-only steps.
- **`domain_migrations`** — per-domain versioning for things a provider module owns (e.g. Kimi swapping its config table when it moved from API-key to OAuth). Lets a module evolve its own tables without touching the core counter, preserving provider isolation.

**Why two:** core and provider schemas change for unrelated reasons. A single global counter would force a core migration bump every time one provider rev'd its storage, coupling modules that should be independent.

## Provider config storage

`provider_instances` holds identity only (id, type, name). Each provider type keeps its own config table so secrets and shape stay provider-specific: `provider_anthropic`, `provider_openai`, `provider_openrouter`, `provider_claude_code` (+ a sessions table for CLI session reuse), and `provider_kimi_oauth` (OAuth tokens, not an API key).

**Why per-provider tables:** config shape differs fundamentally (API key vs. binary path vs. rotating OAuth tokens). One wide nullable table would be a provider-aware schema in shared code — the exact coupling the `ProviderModule` boundary exists to prevent.

## Concurrency

The connection is behind a mutex (rusqlite `Connection` is `!Send`); WAL mode keeps reads from blocking writes. The one rule worth stating: **never hold the lock across calls that re-enter the store** — that deadlocks a non-reentrant mutex. The `with_conn(closure)` API exists so multi-step callers scope the lock to one closure instead of juggling a guard. See [pitfalls.md](./pitfalls.md).

## Models survive delisting

`models` is an upsert keyed by `(external_id, provider_id)`, kept even after a provider stops listing a model, so historical conversations still resolve their model and the picker can rank by recency/frequency.

**Why:** a conversation pinned to a model must remain meaningful even if the provider drops it from `list_models`.
