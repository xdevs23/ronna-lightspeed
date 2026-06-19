# Reasoning Across Providers

How reasoning / thinking effort is selected, sent, and ingested for each provider. This is the durable record behind the "Reasoning Effort" decision in [DECISIONS.md](../DECISIONS.md); read this when touching any reasoning path.

## Model — one canonical vocabulary

`ReasoningLevel` (`llm/types.rs`) is the closed vocabulary: `Off / Auto / Minimal / Low / Medium / High / XHigh / Max`. It serializes lowercase for SQLite/IPC/frontend; `as_key()`/`from_key()` are the only enum↔string boundary. Each provider advertises which levels its model accepts (`ReasoningCapability`, extracted live during `list_models`, transport-only — never persisted), and translates a selected level into its own wire shape. Levels are **never hardcoded per model** — they come from the provider's model definition.

## Per-provider matrix

| Provider | Capability source | Request shape | Reasoning in stream |
| --- | --- | --- | --- |
| Anthropic | `/v1/models` → `capabilities.effort.*` + `thinking.types.adaptive` (→ Auto) | `thinking:{type:"adaptive"}` + top-level `effort`. Opus 4.7+ **reject** manual `budget_tokens` (400). No `reasoning_effort`. | native thinking blocks |
| OpenAI (Chat) | `/v1/models` carries **no** capability data → base-slug map. `gpt-5.4`/`5.5` get `xhigh`; o-series low/med/high. | top-level `reasoning_effort` | **not** on chat/completions deltas (summarized via Responses API only) |
| OpenRouter | `/api/v1/models` → each model's `reasoning` object incl. `supported_efforts` | `reasoning_effort` (OpenAI-style alias; OpenRouter also accepts `reasoning:{effort,exclude}`) and nearest-matches downstream | **streamed by default** in `delta.reasoning` (string) and `delta.reasoning_details` (typed array) |
| Kimi (native) | `/models` → `supports_thinking_type` (`only`/`both`/`no`) + `supports_reasoning` | `thinking:{type}` + effort (minimal→low, xhigh/max→high; ported from `pi-provider-kimi-code`) | `delta.reasoning_content` |
| Claude Code | — (CLI) | n/a | n/a |

## The OpenRouter ingest quirk (why a model can "not think")

`openai.rs` is **shared** by native OpenAI and OpenRouter — same `OpenAiProvider`, differing only by base URL and the reasoning-capability mapper. OpenRouter streams reasoning **by default** (no flag) in `choices[].delta.reasoning` (flattened string) and `choices[].delta.reasoning_details` (array of typed `{type,text|summary}` chunks). Native OpenAI's chat/completions stream never carries those fields.

Because the fields are inert for native OpenAI, the shared SSE parser reads them **unconditionally** — treated as a quirk, not worth forking the parser per provider. This is the deliberate scope choice: one parser, OpenRouter-only effect by virtue of absence elsewhere.

### The emission contract (the subtle part)

The ingestion layer (`ingestion.rs`) finalizes a streaming thinking block **only on `ThinkingEnd`** — `TextDelta` does *not* close it. So the parser must emit exactly one `ThinkingEnd` at the reasoning→content boundary (first chunk carrying content / tool_calls / finish after reasoning streamed), or the streaming-thinking block dangles and is never persisted. `ThinkingDelta` lazily opens the block, so no explicit `ThinkingStart` is required.

`parse_sse_chunk` threads an `SseState { tool_buffer, reasoning_open }` (where the bare `tool_buffer` used to live). `reasoning_open` is set when a `ThinkingDelta` is emitted, then checked-and-cleared — emitting the single `ThinkingEnd` — in each of the three exit paths (content, tool_calls, finish). The `reasoning_text` helper extracts text from a delta, preferring `reasoning_details[].text` (falling back to `summary`) over the flattened `reasoning` string so the two forms never double-emit.

### Capability honesty

`openrouter_reasoning()` derives the picker's levels from the model's `reasoning` object:

- `supported_efforts` present → offer exactly those (mapped via `ReasoningLevel::from_key`).
- `reasoning` object present but `supported_efforts` null → all gateway efforts accepted (keep the Low/Med/High default set).
- `reasoning` object **omitted** → model exposes no effort selection → empty capability, **no picker**. (e.g. `moonshotai/kimi-k2.7-code`: reasoning is `mandatory:true` with no effort levels — it reasons, but you can't dial it.)

## Does OpenRouter have a Responses API?

Yes (beta), but you don't need it. The chat-completions surface already normalizes reasoning across upstreams (accepts `reasoning_effort` and the richer `reasoning` object). The Chat-vs-Responses split that matters for *native* OpenAI (`-pro`/`-codex`/`gpt-oss` are Responses-only) does **not** apply to OpenRouter.

## Deferred (not yet built)

- Native-OpenAI Responses API client (so `-pro`/`-codex`/`gpt-oss` reasoning effort is sendable).
- Verbatim/symmetric reasoning echo (opaque encrypted ITEM replay on the Responses API).
- A neutral message layer so the core is format-blind.

See [pitfalls.md](./pitfalls.md) and the TODO log for status.
