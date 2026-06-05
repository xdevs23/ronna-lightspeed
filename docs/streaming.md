# Streaming Architecture

## Provider Bus: turns don't exist

There is no "send message, await response" turn function. Conversation progress is **data-driven**: the frontend mutates blocks, a scheduler observes that some blocks are unanswered, and a provider is engaged to produce the next blocks. The cycle is **blocks → provider → events → blocks**, and it closes on itself — a tool call the model emits becomes a block, whose result becomes another block, which the scheduler again sees as unanswered.

**Why:** procedural turn-taking couples the UI to request lifecycle and breaks the moment work outlives the request (interrupts, background completion, tool loops, multi-step agents). Modelling everything as reactions to block state means the same machinery handles a one-shot reply, a tool loop, and a reload mid-stream with no special cases.

## bind(), not stream()

A provider is engaged via `bind()`, which returns a **channel pair** (`ProviderTx` / `ProviderRx`) the conversation actor owns for the life of the exchange. The actor pushes requests in and reads `ProviderResponse`s out; an ingestion reader persists those responses as blocks.

**Why a channel pair, not a function returning a stream:** the relationship is bidirectional and long-lived. The actor must be able to interrupt, and stateful providers (Claude Code CLI) keep a session alive across many request/response rounds. A channel pair models that; a `stream(request) -> events` call does not. The legacy `stream()` method survives only for callers that haven't migrated and should not be extended.

**Why per-conversation:** each conversation actor binds independently, so streams are naturally isolated — no shared multiplexing layer, no cross-conversation routing logic.

## Provider responses are a universal currency

Every provider — HTTP SSE (Anthropic, OpenAI, Kimi) or NDJSON-over-stdout (Claude Code CLI) — funnels into the same `StreamEvent` vocabulary wrapped in `ProviderResponse`. The ingestion reader is provider-agnostic.

**Why:** the cost of normalizing at the provider boundary is paid once, inside each module; everything downstream (persistence, UI, tool dispatch) stays generic. This is the same isolation principle as the `ProviderModule` trait — provider-specific knowledge never leaks past the module.

## Backend owns the lifecycle

Once engaged, the stream runs to completion in the backend regardless of the frontend. If the UI navigates away or reloads, blocks are still written; reopening the conversation shows them.

**Why:** correctness must not depend on a client staying connected. State lives in the store, not in an in-flight request — the same property that makes conversations reloadable and forkable.

## Frontend learns via the event bus, not the response

The frontend does not consume provider deltas directly. It subscribes **once** to a typed `EventBus` (a single IPC channel) and reacts to coarse `BusEvent`s — "blocks changed," "stream status," "stream done." On a change event it refetches the affected blocks from the store.

**Why refetch instead of streaming deltas to the client:** the store is the single source of truth. Pushing deltas to the UI would create a second, parallel copy of conversation state that can drift. Coarse invalidation + refetch keeps the UI a pure projection of persisted state — deterministic and reloadable — at the cost of slightly more reads, which SQLite serves trivially.

> webkit2gtk note: the bus uses an IPC `Channel`, never `app.emit()`, which silently drops events on Linux. See [pitfalls.md](./pitfalls.md).

## Rate-limit resilience

HTTP providers absorb 429s internally (retry with `Retry-After` or capped exponential backoff) and surface progress as status events. The conversation actor sees an uninterrupted exchange.

**Why inside the provider:** retry is a wire-protocol concern. Lifting it into shared code would make every caller aware of a detail only HTTP providers have.
