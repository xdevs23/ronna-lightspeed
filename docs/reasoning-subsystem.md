# Reasoning Subsystem

> **Status:** design (spec only — implementation staged across sessions, starting with the
> OpenAI Responses migration). Supersedes the "Deferred: reasoning ingest/echo + Responses API"
> block in `TODO.md` (2026-06-19).
>
> **Governing docs:** this design extends — and must not contradict — `DECISIONS.md` →
> "Reasoning Effort", "Provider Bus Architecture", "Provider Module Architecture", and the
> Provider Module Isolation rule in `AGENTS.md`. Where this doc makes an architectural choice,
> the governing passage is cited inline.
>
> **Evidence convention:** external wire claims are tagged `[proven]` (confirmed against official
> vendor docs / SDK source during research) or `[uncertain]` (best-known but not independently
> re-confirmed — implementation must verify against a live response before relying on it). The
> `[uncertain]` tags are not hedging — they mark the exact facts a Stage's implementer must pin
> against a live stream before shipping that Stage.

## 1. Why this exists

The reasoning **picker** shipped (2026-06-18/19): per-conversation, model-scoped effort selection,
levels extracted live from each provider's model definition, translated per-provider by exhaustive
match (`DECISIONS.md` → "Reasoning Effort"). What it does *not* yet do:

1. **Speak the OpenAI Responses API.** The OpenAI provider only builds `chat/completions`
   (`openai.rs:63-65`). Modern OpenAI reasoning models are designed around the Responses API; some
   are Responses-only. Staying on Chat Completions leaves the OpenAI provider on an obsolete surface.
2. **Ingest reasoning from every shipping vendor.** OpenRouter + Kimi ingest landed; Mistral's
   typed/list-shaped reasoning chunks do not parse, and the field-name set is hard-coded rather than
   generalized.
3. **Preserve reasoning across tool-call round-trips.** When a reasoning turn is interrupted by a tool
   call, the model's chain is currently flattened to plain text (`render.rs:170-172`,
   `anthropic.rs:104-106`) and re-sent as text — losing the provider's native, sometimes
   cryptographically-signed, continuity payload.
4. **Keep the core format-blind.** `ContentPart` (`types.rs:54-69`) has no reasoning variant, so
   reasoning is smeared into `Text` at the neutral layer.

This doc specifies all four as one subsystem with a shared spine, then a staged build order.

## 2. Scope

**Shipping vendor targets (built now):** OpenAI (Responses API), OpenRouter, Kimi, Mistral. Anthropic
is an existing provider, not net-new, but the neutral-layer (§7) and echo (§8) work **does** touch it —
its `thinking`+`signature` continuity is a first-class echo case (§8.1), so it is in-scope for those
two parts even though it isn't a "new vendor."

**Extension points (documented, not built):** DeepSeek, Together, vLLM, Gemini — each slots into the
generalized ingest (§6) + neutral layer (§7) by adding a field-name to the probe and a
capability/translation entry, no new architecture. **Fireworks is a partial exception** — it normally
populates `reasoning_content`, but **some Fireworks-hosted think-tag models** (e.g. kimi-k2.6, qwen3)
leak `<think>` tags into `delta.content` instead (§6.4), so a Fireworks extension needs a think-tag
splitter for those, not just a probe entry. The "slot-in without new architecture" claim holds for the
others, not Fireworks.

**Out of scope / explicitly deferred:** non-reasoning multimodal content parts (images); removal of the
legacy `ProviderModule::stream(ctx)` path (tracked separately). The double-insert thinking defect that
was noted here in the draft has since been **fixed** (commit `e2b214b`, §9).

## 3. The four parts and their shared spine

The spine is the **neutral message layer** (§7): a format-blind representation of a turn —
text, tool calls, tool results, and **reasoning** — that the core builds and reads, and that each
provider renderer routes into its own wire shape. Every other part hangs off it:

- **Responses migration (§5)** is a new renderer + parser for the OpenAI provider that reads/writes
  the neutral layer's reasoning part as Responses `reasoning` items.
- **Ingest generalization (§6)** is the inbound half: every vendor's reasoning stream is normalized
  into the neutral reasoning part.
- **Reasoning echo (§8)** is the neutral reasoning part gaining an **opaque payload** field that
  survives a round-trip and is replayed verbatim.

Build order is therefore: neutral layer first (it's the contract), then the OpenAI Responses
renderer against it, then ingest generalization, then echo. See §10.

## 4. Provider topology after this change

`DECISIONS.md` → "Provider Module Architecture": each provider implements `ProviderModule` and owns
its specifics; common code never references provider types. Today `openai.rs` is already
dual-purpose — plain OpenAI and OpenRouter, distinguished by `is_openrouter()` (a `base_url`
substring test, `openai.rs:175-177`).

**Decision (user, 2026-06-25): the OpenAI provider speaks the Responses API only; Chat Completions
is obsolete *for the OpenAI provider*.** Rationale: all modern OpenAI models support Responses, some
support only Responses, and Responses carries reasoning natively (items + encrypted continuity) where
Chat does not. Routing per-model between the two APIs was considered and **rejected** — OpenAI's own
model pages self-contradict on which models are Chat-capable `[uncertain]`, so a per-model router
would encode an unreliable distinction for a surface we're abandoning anyway.

But Chat Completions is **not** deleted — it is the wire format Mistral, OpenRouter, and Kimi speak.
So the split is:

| Module | Wire surface | Serves |
|---|---|---|
| `llm/openai_responses.rs` *(new)* | `/v1/responses` | the OpenAI-branded provider |
| `llm/openai.rs` *(existing, repositioned)* | `/v1/chat/completions` | the generic **OpenAI-compatible chat base** for OpenRouter and the new Mistral module (Kimi stays on its own module + parser, §4.1) |

### 4.1 Registry and `type_id` continuity (persisted-data invariant)
Provider instances are persisted by `type_id`. Existing user configs are bound to `type_id == "openai"`
(`openai.rs:705-707`, registered in `llm/mod.rs` `build_registry()` as `openai::OpenAiModule`). The
migration **must not orphan those configs**, so:

- The **new** Responses module (`openai_responses.rs`) keeps `type_id() == "openai"` — it *is* the
  OpenAI-branded provider; the wire surface changed, the identity did not. `build_registry()` swaps the
  registration from `openai::OpenAiModule` to the new module; no migration of `provider_instances` rows
  is needed.
- The **repositioned** chat base is shared machinery, not a user-facing provider; the modules built on
  it in this work — **OpenRouter and the new Mistral module** — carry their own `type_id`s
  (`"openrouter"`, `"mistral"`). None reuse `"openai"`.
- **Kimi is already independent and stays that way in this work.** `KimiModule` (`type_id
  "kimi-for-coding"`) has its own module *and its own SSE parser* which already ingests
  `reasoning_content` correctly (§6.1); it is neither rebuilt on the chat base nor retrofitted onto the
  probe here. Migrating Kimi onto the shared base is a possible later cleanup, deliberately out of this
  subsystem's scope.

The chat base must stay **provider-agnostic** (Provider Module Isolation): OpenRouter's headers and
Mistral's typed chunks live in their own modules and compose with the base, never the reverse.
`is_openrouter()`-style `base_url` sniffing is a smell to avoid extending — prefer explicit
per-vendor modules that delegate to the shared chat machinery. *(Open question O-1, §11: exact
factoring — trait default methods vs. a shared helper struct the vendor modules wrap.)*

## 5. OpenAI Responses API renderer + parser

### 5.1 Request shape `[proven]`
Responses differs from Chat on the wire:
- Body is `input` (a string or an array of **items**) plus optional **`instructions`** — not a
  `messages` array.
- Reasoning effort is the nested object `reasoning: { effort: "low"|… }` — **not** the top-level
  string `reasoning_effort` Chat uses `[proven]`. The canonical `effort` value set is
  `none, minimal, low, medium, high, xhigh` `[proven]`, with **model-specific subsets** that the picker
  already extracts via the slug map (§5.5) — the exact per-model subset is version-dependent and is the
  slug map's job to track, not a constant to hardcode here `[uncertain at the per-model level]`.
- Reasoning summaries are **opt-in**: `reasoning: { summary: "auto" }` `[proven]`.
- Structured outputs use `text.format` (not Chat's `response_format`) `[proven]`.

**Request policy (this is what makes the feature exist).** Every Responses request the renderer builds
sends:
- `reasoning: { summary: "auto", effort: <translated level if set> }` — **for reasoning-capable models
  only** (the slug map's capability is non-empty, §5.5). Non-reasoning models (gpt-4o, gpt-4.1, …)
  remain listed and selectable through the same provider, and the Responses API rejects an unsupported
  `reasoning` object — so the object is gated on capability, never blanket. For capable models it is
  always sent: without `summary`, no visible reasoning text ever streams and Stage 2 would ship a
  provider whose reasoning is invisible.
- `store: false` — **unconditionally, every request, every model.** OpenAI's default `store` behavior
  retains responses server-side; §8.2's rationale (locally-owned state, ZDR, fork-safety) doesn't
  depend on the model.
- `include: ["reasoning.encrypted_content"]` — for reasoning-capable models, from Stage 2 onward. In
  Stage 2 the arriving `encrypted_content` is ignored by the parser (no storage yet — §10 stage
  boundary); Stage 4 activates capture. Sending it early is harmless and keeps the request shape stable
  across stages.

**Block → input-item mapping** (the renderer's core job; replaces `render.rs::blocks_to_messages`'s
roles+content model for this module). The Responses `input` array is typed items, not role-tagged
messages `[proven]`:

| Neutral block | Responses input item |
|---|---|
| `Role::System` content | the top-level **`instructions`** string — **NOT** an `input` item `[proven: instructions is the field]`. Misplacing system content as an `input` item risks the system prompt being mis-weighted or dropped `[uncertain — failure mode inferred, not vendor-confirmed; verify at implementation]`. |
| user / assistant text | `{ type: "message", role, content }` |
| `quote` | rendered into the message text via the existing quote rendering (`render_quote`), same as every other renderer — quotes have no native Responses item |
| `code` | rendered into the message text as a fenced code block (`render_code`), same as every other renderer |
| `tool_call` | `{ type: "function_call", call_id, name, arguments }` (`call_id`, not Chat's `tool_call_id`) |
| `tool_result` / `tool_error` | `{ type: "function_call_output", call_id, output }` — an error is a result whose output carries the error text, mirroring how every renderer folds `tool_error` into `ToolResult` |
| reasoning (echo) | `{ type: "reasoning", id, summary, encrypted_content }` — see §8 |
| transient / internal blocks | **excluded**, same list every renderer implements (`render.rs:64-65`): `streaming`, `streaming_tool_call`, `streaming_thinking`, `status`, `tool_activity`, `search_result`, `search_complete` |

`ModelSelector::Specific(m)` passes `m` through; `Lightweight` resolves to the OpenAI-branded module's
cheap model (replacing today's hardcoded `gpt-5-nano`, `openai.rs:751-755`). Exact item field names for
`message`/`function_call`/`function_call_output` are standard public Responses docs — implementer
confirms against the API reference while writing the module (O-3).

### 5.2 Streaming event types
Responses streams **named SSE event types** (not Chat's single `chat.completion.chunk`). Event-type
strings below are `[proven]` against the OpenAI Python SDK `types/responses/*` literals unless tagged
otherwise:

- `response.output_item.added` / `.done` — item lifecycle. The `added` event carries the item:
  for a function call `{ type:"function_call", id:"fc_…", call_id:"call_…", name, arguments:"" }` —
  **`call_id` is the canonical id** for the later `function_call_output`; `name` is the function name.
  This is where `ToolUseStart { id, name }` is built (use `call_id` as the id) `[proven]`.
- Reasoning, o-series / gpt-5: `response.reasoning_summary_text.delta` / `.done`
  (+ `response.reasoning_summary_part.added`/`.done`) `[uncertain — verify per model family]`.
- Reasoning, gpt-oss: `response.reasoning_text.delta` / `.done` (+ `response.content_part.*`)
  `[uncertain — verify]`.
- Text: `response.output_text.delta` / `.done`.
- Tool args: `response.function_call_arguments.delta` `{ item_id, output_index, delta }` and
  `.done` `{ item_id, name, arguments, output_index }` (the `.done` event echoes `name` too) `[proven]`.
  `item_id` matches the function_call item's `id` (`fc_…`), not its `call_id` `[uncertain]`.

The parser maps these onto `StreamEvent`s (`ThinkingDelta`, `ThinkingSummaryDelta` — see §5.2.1,
`ThinkingEnd`, `TextDelta`, `ToolUseStart/InputDelta/End`, `MessageEnd`) so ingestion (`ingestion.rs`)
stays single-slot downstream.
One caveat makes that "unchanged" true rather than assumed: ingestion's tool-call tracker is a
**single-slot** machine (`current_streaming_tool_call`, `ingestion.rs:325-370`) — a second
`ToolUseStart` before the first call's `ToolUseEnd` would orphan the first call's streaming block.
Responses supports parallel function calls, and whether their lifecycle events interleave on the wire is
`[uncertain]`. The Responses parser therefore **serializes per-item lifecycles**: buffer argument deltas
keyed by `item_id` and emit each call's `ToolUseStart → InputDelta… → ToolUseEnd` as a contiguous
sequence — the same buffering the chat-base parser already does with `SseState::tool_buffer`
(`openai.rs:467-490`). Ingestion stays single-slot and untouched.

**Terminal triggers per item.** `ToolUseEnd` for a call is emitted on the **function_call item's
`response.output_item.done`** — the item-lifecycle close is authoritative; the earlier
`function_call_arguments.done`'s full `arguments` string serves as an integrity check against the
accumulated deltas (mirroring the ContentFinal pattern). `ThinkingEnd` for a reasoning item is likewise
emitted on the **reasoning item's `response.output_item.done`** — that is the only event carrying the
completed item's `encrypted_content` + `id` (§5.3), while the reasoning text streams earlier via the
`reasoning_summary_text.*` (display-only) / `reasoning_text.*` (verbatim) deltas — two distinct channels,
§5.2.1; the parser correlates them to the item by id.
(**Stage boundary:** Stage 2 emits today's unit `ThinkingEnd` and discards `encrypted_content`; the
`ThinkingEnd { opaque }` payload capture is the Stage-4 extension, §8.4 item 3 — the trigger event is the
same in both stages.) The same **serialization rule as tool calls** applies to reasoning items: if a turn
carries several reasoning items interleaved with function calls, the parser emits each item's
`ThinkingDelta… → ThinkingEnd` as a contiguous run — ingestion's single-slot `current_thinking_block`
then naturally finalizes one block per item (each `ThinkingEnd` takes the slot; the next delta lazily
opens a new block). Relative ordering of the two event families is `[uncertain]` — verify against a live
stream (O-3); if a summary delta ever arrives after its item's `output_item.done`, buffer and re-order.
**`ThinkingStart` is not emitted** — follow the existing chat-base pattern of lazy `streaming_thinking`
block creation on the first `ThinkingDelta` (`ingestion.rs:190-211`, lazy-insert None-arm at `193-205`);
emitting `ThinkingStart` on a reasoning `output_item.added` would be equivalent but is unnecessary, and
mis-emitting it for a `message` item would create a spurious empty thinking block.

### 5.2.1 The two reasoning-delta families are distinct channels (shipped)
§5.2/§5.4 above originally routed **both** delta families to `ThinkingDelta`; that conflated a lossy
display summary with verbatim reasoning and let summary text leak into a block's `content` (and thus into
projection). The two families are DISTINCT channels and are routed as such:

| Wire family | Model class | Neutral event | Semantics |
|---|---|---|---|
| `response.reasoning_summary_text.delta` | o-series / gpt-5 | `StreamEvent::ThinkingSummaryDelta` | **display-only** — a lossy summary, never projected onto any wire |
| `response.reasoning_text.delta` | gpt-oss | `StreamEvent::ThinkingDelta` | **verbatim** reasoning — the projected `content`, as before |

`ThinkingSummaryDelta` carries a doc-comment marking it display-only. The Responses parser prefixes a
blank line at each `summary_index` boundary (`joined_summary_delta`) so concatenated summary parts don't
glue a following bold section header onto the prior line; that per-item join is done pre-deferral so the
buffered-run reordering (§5.2, O-3) preserves channel identity. `reasoning_summary_part.*` stays ignored
bookkeeping.

**Storage — one nullable column, additive (migration v15).** `block_thinking` gains a nullable `summary
TEXT` column (both `thinking` finals and `streaming_thinking` rows live in that table, so one column
serves streaming accumulation and the final). Ingestion lazily creates the single-slot thinking block on
EITHER channel's first delta, appends summary deltas to `summary` (`append_to_thinking_summary`,
COALESCE base — rides the same `block_thinking` update-hook → live frontend refresh as content), and
`ThinkingEnd` finalizes when EITHER channel is non-empty (a summary-only turn no longer discards as
"empty"), persisting content + summary + opaque + the streaming→final tail-replace in one transaction.
Claude Code's `ContentFinal` paths pass `None` for summary (verbatim-only emitter).

**Projection is untouched by construction.** `agency/thinking.rs`'s `Thinking` struct has NO `summary`
field; `parse`/`llm_parts` never read it. For a summary-only provider (OpenAI Responses) the stored
`content` is empty, so `ContentPart::Reasoning.text` is `""` and the OpenAI replay item's
`summary_text.text` is `""` — continuity rides the opaque `encrypted_content`/`id` (§8.3), exactly as
before. No golden moved; the summary exists only in a new nullable column + a new frontend `Block` field
no renderer consumes.

**Frontend treatment (data-discriminated, never provider name).** `ThinkingBlock.vue` picks its
treatment by `content.length > 0`: verbatim content present → the classic compact THINKING header +
chevron (verbatim behind it); content empty (summary-only) → a titled one-line header derived from the
summary (latest whole-line bold section title → last clean sentence → `Thinking…`/`Thought for {N}s`),
shimmering while the block is the live tail, expanding to the full summary. `responseStarted` and
`durationMs` (duration measured only within the block's own turn — a role change is a turn boundary) are
parent-computed in `ChatView.vue`; the component does no store lookups.

### 5.3 Reasoning item shape `[proven]`
```
{ id: "rs_…", type: "reasoning",
  summary: [ { type: "summary_text", text: "…" } ],
  status: null,
  encrypted_content?: "…" }   // present only when requested (§8)
```
The visible reasoning the user sees is the **summary** text; the `encrypted_content` (when requested)
is the opaque continuity payload (§8) and is never rendered. The `id` (`rs_…`) is **server-assigned and
must be stored** for verbatim replay (§8.3); `status` is the constant `null`, hardcoded in the renderer,
not stored.

### 5.4 Terminal events, stop reason, and usage `[proven]`
The Responses stream ends with exactly one terminal event; all three share the envelope
`{ type, sequence_number, response: <Response> }` `[proven]`:

| Terminal event | `response.status` | Maps to |
|---|---|---|
| `response.completed` | `"completed"` | `StopReason::EndTurn` (or `ToolUse` if the output contains a `function_call` item) |
| `response.incomplete` | `"incomplete"` | inspect `response.incomplete_details.reason`: `"max_output_tokens"` → `StopReason::MaxTokens`; `"content_filter"` → `StopReason::ContentFilter` (new variant, see below) |
| `response.failed` | `"failed"` | `response.error.{code,message}` → `LlmError::Api` — **terminal** per `is_recoverable` (`types.rs:397-409` classifies `Api` as non-recoverable: a server verdict, not a transport drop; no reconnect). The §8.5 payload-omitting retry is a deliberate one-shot request-shape fallback, distinct from transport retry. |

`response.status` is a **six-value** enum — `completed, failed, in_progress, cancelled, queued,
incomplete` `[proven]`; an exhaustive match must cover `cancelled`/`queued` (treat as non-terminal /
ignore mid-stream, error if terminal).

**Usage** is carried on the terminal `response.usage` object `[proven]`:
`input_tokens`, `input_tokens_details.cached_tokens`, `output_tokens`,
`output_tokens_details.reasoning_tokens` (int; present only when reasoning occurred), `total_tokens`.
This is where the OpenAI path stops emitting `Usage::default()` (the current chat-path defect,
`openai.rs:505-508`). `usage` is `null` on `response.failed`; on `response.incomplete` it may be
populated `[uncertain]` — read defensively. **`Usage` (`types.rs:86-90`) gains a
`reasoning_tokens: Option<u32>` field** (a neutral-layer shared-type change — every provider deserializes
it, defaulting to `None`); the chat-base usage parse reads
`usage.completion_tokens_details.reasoning_tokens` into the same field (§6.3).
`input_tokens_details.cached_tokens` is **deliberately not tracked** in this subsystem — it is a
cost/caching datum, not a reasoning datum; the parser ignores it. (If a usage/cost feature lands later,
it gets its own field then — per "every datum has its own column," a datum we don't consume gets no
column.)

**`content_filter` → a new `StopReason::ContentFilter` variant.** `StopReason` (`types.rs:78-84`) is the
closed 3-variant enum `EndTurn | ToolUse | MaxTokens`; there is no variant for a content-filter halt, and
`ingestion.rs`'s status-block insert is gated on `MaxTokens` only (`ingestion.rs:301-313`). Extending the
closed enum is exactly how the project's exhaustive-match contract is meant to grow ("a provider that
forgets to handle a new level fails to compile" — `DECISIONS.md`): add `ContentFilter`, let the compiler
surface every provider/ingestion match site, and give it its own status-block insert. The `DECISIONS.md`
"Stop Reason and Turn Continuation" table gains the row in the same change.

### 5.5 Capability extraction after the split
OpenAI's `/v1/models` carries no reasoning capability (`DECISIONS.md` → "Reasoning Effort"); capability
comes from the slug map `openai_reasoning_for_slug` (`openai.rs:629-646`). That map is **OpenAI-branded
knowledge and moves into `openai_responses.rs`** (it does not belong in the generic chat base). The
output translation `openai_reasoning_effort` (`openai.rs:611-622`) is likewise reused by the Responses
module (only the placement changes — nested under `reasoning`, §5.1). The closed-enum exhaustive-match
contract (`DECISIONS.md` → "Reasoning Effort" point 3) is preserved.

## 6. Reasoning ingest generalization

### 6.1 Field-name matrix `[proven unless noted]`
| Field (streaming delta) | Shape | Vendors |
|---|---|---|
| `reasoning_content` | string | DeepSeek, Fireworks, Kimi |
| `reasoning` | string | Together, vLLM (renamed from `reasoning_content`) |
| `reasoning_details` | typed array | OpenRouter |
| `delta.content` as a **list** of typed chunks | `ThinkChunk`/`TextChunk` | Mistral |

`reasoning_details` entry variants `[proven]`: `reasoning.text {text, signature?}`,
`reasoning.summary {summary}`, `reasoning.encrypted {data}`; shared `id`, `format` (discriminator:
`anthropic-claude-v1` / `google-gemini-v1` / `openai-responses-v1` / `xai-responses-v1` /
`azure-openai-responses-v1` / `unknown`), `index?` (optional). The **first** streaming `reasoning_details`
chunk may be metadata-only — content fields are optional and must be treated as such `[proven]`.

The chat-base **probe** `ingest_reasoning` (`openai.rs`) tries `reasoning_details` (array) →
`reasoning_content` (string) → `reasoning` (string), the first present winning outright. It stays inside
the chat base and is inert for vendors that send none (the established quirk-not-worth-forking-the-parser
precedent — `docs/reasoning.md`, "The OpenRouter ingest quirk": *"treated as a quirk, not worth forking
the parser per provider"*).

Within `reasoning_details`, display text is routed by the entry's structural `entry_type`, **not** merged
into one text output (§5.2.1 — the two channels are distinct): a `reasoning.summary` entry's `summary` →
`ThinkingSummaryDelta` (display-only, section-joined on `index` — `joined_summary_delta`, the chat-base
mirror of the Responses parser); a `reasoning.text` entry's `text` (and any other text-bearing type) →
`ThinkingDelta` (verbatim); `reasoning.encrypted` contributes no display text (opaque continuity only,
§8.4 item 3). The two bare-field legs (`reasoning_content`, `reasoning`) are verbatim-CoT vendors and stay
`ThinkingDelta`. Regardless of channel, **every** entry is captured (`capture_reasoning_detail`, from the
raw wire — never the joined display string) into the echo payload, so the closing `ThinkingEnd` carries a
byte-identical `reasoning_details` rebuild.

**Kimi note:** Kimi has its **own** SSE parser (`kimi.rs`), not the chat-base parser, and already ingests
`reasoning_content` there (the streaming_thinking handling shipped). The §6.1 probe applies to the
chat-base parser used by OpenRouter; Kimi's existing parser is left as-is (it already does the right
thing) — it is **not** retrofitted onto the probe in this work.

### 6.2 Mistral typed chunks and capability `[mixed]`
**Ingest `[proven]`** Mistral's `delta.content` is a **list** while thinking: `ThinkChunk`
(`type:"thinking"`, whose `.thinking` is itself a list of `TextChunk`) and `TextChunk` (`type:"text"`).
After thinking, the answer phase makes `delta.content` a **plain string** again. `none` ⇒ plain string,
no chunk. Multi-turn **requires echoing ThinkChunk back** (stripping degrades quality).

`[uncertain]` the docs imply a single **mixed transition chunk** (one delta whose list holds a closing
`ThinkChunk` *and* the first `TextChunk`), but this is inferred from SDK example control flow, not
stated verbatim, and the **raw wire JSON** for the chunks is not officially documented (only the Python
SDK object model). **The Mistral parser must therefore be defensive:** treat `delta.content` as
"string ⇒ text; list ⇒ walk each entry by its `type` field, emitting `ThinkingDelta` for thinking
entries and `TextDelta` for text entries in order" — never depend on exactly one transition chunk, and
emit `ThinkingEnd` at the first text entry (mirroring the existing chat-base reasoning→content boundary,
`openai.rs:453-459`). (O-4.)

**Request-side capability + translation `[proven]`.** Mistral's `reasoning_effort` is a **hard binary**:
the API accepts **only `"none"` and `"high"`** — sending `"medium"` (or any other) returns HTTP 422
`"Input should be 'none' or 'high'"`. The exhaustive `ReasoningLevel → Mistral` match is therefore:
`High | XHigh | Medium | Max → "high"`; `Off | Low | Minimal | Auto → "none"` — `Max` maps to the
highest available effort, matching the established project pattern (`kimi.rs:918`: `High | XHigh | Max
=> "high"`), **not** to none. Because offering a level that silently collapses (e.g. a "Medium" that
becomes "high") is dishonest, the **picker capability for Mistral models is the curated set
`{ Off, High }`** (each maps 1:1) — not the canonical full set.

**Capability source `[proven]`.** Mistral's `/v1/models` has **no** reasoning metadata
(`ModelCapabilities` is all booleans — no reasoning field), so capability cannot be read live like
OpenRouter's `supported_efforts`. The Mistral module **hardcodes a slug→levels map** (same pattern as
`openai_reasoning_for_slug`): `mistral-medium-3-5` and `mistral-small-latest` → `{ Off, High }`; others
→ none. (Magistral native-reasoning models are deprecated and out of scope.) The default when
`reasoning_effort` is omitted is undocumented `[uncertain]` (model template implies `"none"`); send it
explicitly to avoid ambiguity.

### 6.3 Token accounting `[proven]`
`usage.completion_tokens_details.reasoning_tokens` (chat) and `usage.output_tokens_details.reasoning_tokens`
(Responses, §5.4) are optional everywhere (and undocumented for Mistral). Both feed the new
`Usage.reasoning_tokens: Option<u32>` field (§5.4).

**The chat base has no usage parse today — Stage 3 builds one, not extends one.** `openai.rs` never reads
a `usage` JSON field anywhere in its SSE handling and always emits `Usage::default()` at the terminal
event (`openai.rs:505-508`); nor does `WireRequest` send `stream_options: { include_usage: true }` — the
chat-completions opt-in without which the stream carries no usage chunk at all. Stage 3 therefore adds:
(a) `stream_options.include_usage` to the chat-base request (supported by OpenAI-compatible surfaces incl.
OpenRouter; Mistral support `[uncertain]` — send it, tolerate absence), and (b) a terminal-chunk usage
parse feeding `Usage` incl. `reasoning_tokens`. All reads defensive: absent object/field ⇒ `None`, not
zero.

### 6.4 Known vendor hazard (extension-point note)
Fireworks normally populates `reasoning_content` `[proven]`, but for **some think-tag models** hosted on
Fireworks (e.g. kimi-k2.6, qwen3) it leaks `<think>…</think>` tags into `delta.content` and never
populates `reasoning_content` `[proven — liteLLM issue #26326]`. A future Fireworks extension must
strip/route think-tags for those models (see §2); the shipping vendors don't exhibit this, so it's
documented, not built.

## 7. Neutral message layer (the format-blind core)

`DECISIONS.md` → "Provider representation (derived, cached)": *"the provider decides how to represent
the user's intent… A quote block isn't blindly flattened."* Today reasoning **is** blindly flattened:
`ContentPart` has only `Text | ToolUse | ToolResult` (`types.rs:54-69`), and both `render.rs:170-172`
and `anthropic.rs:104-106` cast thinking → `ContentPart::Text`. That is exactly the
"blindly-flattened" anti-pattern the governing doc warns against, applied to reasoning.

**Decision:** add a first-class reasoning arm to the neutral layer, plus the opaque-payload type it
references:
```rust
enum ContentPart {
    Text { text: String },
    Reasoning {                       // NEW — first-class, never stringified
        text: String,                 // human-visible reasoning / summary
        opaque: Option<OpaquePayload>,// provider continuity blob (§8); None for vendors w/o one
    },
    ToolUse { … },
    ToolResult { … },
}

/// The provider-native continuity payload for one reasoning block. Opaque to the
/// core: captured from the stream, replayed faithfully, never interpreted. Shaped
/// per vendor because the vendors' payloads are structurally different — a flat
/// {format, data} scalar cannot hold OpenRouter's multi-entry array verbatim.
enum OpaquePayload {
    /// `encrypted_content` + the server-assigned reasoning-item id (`rs_…`),
    /// both required for verbatim item replay (§8.1).
    OpenAiResponses { item_id: String, encrypted_content: String },
    /// The thinking block's signature, echoed as a native thinking block.
    Anthropic { signature: String },
    /// The full reasoning_details entries, decomposed (order-preserving) so the
    /// array can be rebuilt and format-gated per entry (§8.3). Documented entry
    /// fields only [uncertain: undocumented extra fields would be dropped — O-6].
    OpenRouter { entries: Vec<ReasoningDetailEntry> },
    /// No extra payload: the ThinkChunk is rebuilt from the block's stored
    /// thinking text itself (§8.1) — the tag alone gates replay.
    Mistral,
}

/// One reasoning_details entry, relational (every datum its own field —
/// DECISIONS.md "no JSON blobs"). `entry_type` ∈ {reasoning.text, reasoning.summary,
/// reasoning.encrypted}; `content` holds the variant's text/summary/data;
/// `upstream_format` is the per-entry discriminator (e.g. google-gemini-v1) that
/// drives the replay filter.
struct ReasoningDetailEntry {
    position: u32,                 // array order, preserved for verbatim rebuild
    entry_type: String,
    entry_id: Option<String>,
    upstream_format: String,
    index: Option<u32>,
    content: String,
    signature: Option<String>,     // reasoning.text may carry one
}
```
The replay gate (§8.3) matches on the `OpaquePayload` **variant** — the variant *is* the format
discriminator; no separate `ReasoningFormat` enum, no format-string-in-a-string. In storage the variant
tag is one TEXT column; OpenRouter's per-entry upstream formats live as a column on the sidecar rows
where they belong (§8.4).

Each provider renderer routes `Reasoning` into its API's reasoning channel (Responses → a `reasoning`
input item carrying `encrypted_content`; Anthropic → a `thinking` block with `signature`; OpenRouter →
`reasoning_details` echoed back; Mistral → the ThinkChunk; vendors that don't accept echo → omit, never
downgrade to `Text`). `render_block`/`render_blocks_to_text` (which currently *drop* thinking,
`render.rs:64-65`) and the two `render_group`s converge on this one arm — resolving the asymmetry where
text-only groups silently lose reasoning while tool-bearing groups stringify it (O-2).

**Stage-1 behavior (pure refactor, no wire change).** Adding the `Reasoning` arm forces an
exhaustive-match update in every renderer. In Stage 1, each renderer emits **exactly what it does
today** for the `Reasoning` arm — Anthropic and the chat-base `render_group` render the `text` as the
text they already send; `render_blocks_to_text` continues to drop it. `opaque` is `None` throughout
Stage 1. Native reasoning routing (per-API channels, the `opaque` payload) lands in Stages 2 and 4. So
Stage 1 compiles green with zero behavior change — it only introduces the type.

This is the spine: §5/§6/§8 are all "translate `ContentPart::Reasoning` to/from a specific wire."

## 8. Reasoning echo across tool round-trips

### 8.1 The requirement `[proven]`
A reasoning model interrupted by a tool call must, on the **next** request, receive its prior reasoning
back so it can continue the same chain. The mechanism is vendor-specific:
- **OpenAI Responses:** stateless **encrypted replay**. Request `store: false` +
  `include: ["reasoning.encrypted_content"]`; each `reasoning` output item then carries
  `encrypted_content`. On the next turn, replay **all items since the last user message verbatim** —
  reasoning + `function_call` + `function_call_output` — preserving each item's exact
  `id`/`type`/`summary`/`status`. Dropping one ⇒ *"reasoning item provided without its required
  following item"* error. The blob is opaque: decrypted in-memory server-side, used, then **discarded**
  (a *fresh* blob is returned each turn — it is not the same ciphertext re-sent) `[proven]`.
- **Anthropic:** the `thinking` block's `signature` is the continuity payload (must be echoed as a
  native `{type:"thinking", thinking, signature}` block) `[proven, from internal angle]`.
  **Prerequisite — Anthropic thinking ingest doesn't exist yet:** `anthropic.rs::parse_sse_event`
  handles only `text_delta`/`input_json_delta` (`anthropic.rs:444-460`) and never emits
  `ThinkingStart/Delta/End` at all — today the direct Anthropic API's returned reasoning is silently
  discarded. Like the chat-base usage parse (§6.3), Stage 4's Anthropic echo **builds** the
  `thinking`-block ingest (`content_block_start` type `thinking`, `thinking_delta`, `signature_delta`)
  from scratch, it does not extend an existing one.
- **OpenRouter:** echo the `reasoning_details` array back **verbatim** on the assistant message in the
  request `messages` (the JSON key is `reasoning_details`; a plaintext `message.reasoning` string is the
  simpler alternative for non-encrypted upstreams). OpenRouter documents this as **required** for
  Anthropic/Claude tool-call continuity. **Hazard `[proven]`:** replaying `google-gemini-v1`-format
  `reasoning.encrypted` blobs returns **HTTP 400** — those must be **filtered out** on replay (a known
  OpenRouter bug). So OpenRouter replay is **format-gated**, not blanket. xAI encrypted blobs are
  reportedly ignorable `[uncertain]`. There is no request-side opt-in param (unlike OpenAI's `include`);
  encrypted entries simply appear when the upstream provides them.
- **Mistral:** echo the `ThinkChunk` (no separate encryption; the chunk itself is the payload)
  `[proven]`.
- **Kimi:** **already done** — `kimi.rs::blocks_to_wire_messages` (kimi.rs:233-246) preserves thinking
  blocks as `reasoning_content` on assistant wire messages precisely so tool-call turns keep their
  reasoning (the 2026-06-04 "reasoning_content missing" 400-fix). Text-only echo, no opaque payload;
  like Mistral, the stored thinking content *is* the payload, so `OpaquePayload` is not involved and
  Stage 4 changes nothing for Kimi.
- **Chat Completions (generic, non-OpenRouter):** **no** replay mechanism — reasoning is ephemeral
  there `[proven]`.

> Correction vs. the draft: the draft claimed OpenRouter had "no request-side replay." Research
> overturned this — OpenRouter **does** support verbatim `reasoning_details` replay and *requires* it
> for Claude tool continuity. This is why §8 treats OpenRouter as a first-class echo path.

### 8.2 Decision: stateless encrypted replay (reject `previous_response_id`)
**Decision (user, 2026-06-25):** mandate the **stateless** path everywhere a vendor offers one; we
persist the opaque payload in our own store and replay it verbatim.

**Rejected alternative — `previous_response_id` (server-side state):** OpenAI can retain the reasoning
server-side and we'd send only the prior response id. Rejected because it violates the project's
standing working-style principle of deterministic, reloadable state with no ephemeral state required
for correctness (an operator working rule, not a repo doc — the repo-verifiable grounding is what
follows) and `DECISIONS.md`'s locally-owned-block model: server-retained state
can't be reconstructed from our own DB, breaks **forking** (a forked conversation has no server id),
and conflicts with ZDR. Stateless replay keeps our local store the single source of truth — consistent
with "Turns Don't Exist": the blob is just another block we persist and re-send `[proven, principle]`.

### 8.3 The replay gate (per-variant)
The renderer replays a stored payload only when its `OpaquePayload` **variant** matches the active
provider — a mismatch means *omit*, never replay a foreign blob (blobs are provider/instance-scoped;
cross-provider replay fails, e.g. the Gemini-400 hazard §8.1). Per-vendor capture → replay:

| Active provider | Captured from | `OpaquePayload` variant | Replayed as |
|---|---|---|---|
| OpenAI Responses | reasoning item `encrypted_content` + `id` | `OpenAiResponses { item_id, encrypted_content }` | a `reasoning` input item |
| Anthropic | thinking block `signature` | `Anthropic { signature }` | a native `thinking` block |
| OpenRouter | every `reasoning_details[]` entry (all three entry types, decomposed) | `OpenRouter { entries }` | the rebuilt `reasoning_details` array, **skipping entries where `entry_type == "reasoning.encrypted"` AND `upstream_format == "google-gemini-v1"`** (the exact predicate of the §8.1 400-hazard — other Gemini entry types replay; the reference SDK also drops unsigned Gemini `reasoning.text` `[uncertain]`, revisit at O-6 verification) |
| Mistral | nothing — the stored thinking text *is* the payload | `Mistral` | a `ThinkChunk` rebuilt from the block's thinking content. **Wire-shape note (amended at Stage 4):** chat-completions `content` is legitimately `string \| array` on the OpenAI-compatible surface, so the chat base's `WireMessage.content` is the neutral `Option<WireMessageContent>` (`Text(String) \| Chunks(Vec<Value>)`); the base never constructs `Chunks` — `mistral.rs` is its sole producer, injecting the typed-chunk array through the `AssistantContentEncoder` seam. *Rejected alternative:* a separate Mistral-owned assistant wire type (the original note here) — it would force Mistral to fork the whole `convert_messages`/request path, duplicating shared logic; a neutral content polymorphism the base carries opaquely is better isolation in practice. |

### 8.4 Storage — net-new, immutability-preserving
Nothing exists today to hold an opaque reasoning payload: `block_thinking` is
`(block_id, role, title, content)` only — no payload column — and neither `WireContentBlock` nor
`FinalContentBlock` has a signed-thinking variant. The echo feature adds, end-to-end:

1. **Schema (migration v11 — the schema is currently at v10).** SQLite allows one `ADD COLUMN` per
   `ALTER TABLE` statement, so the migration is separate semicolon-terminated statements in one batch —
   the project's own v5 multi-add precedent (`migrations.rs:251-253`):
   ```sql
   ALTER TABLE block_thinking ADD COLUMN opaque_kind TEXT;      -- variant tag: openai_responses|anthropic|openrouter|mistral
   ALTER TABLE block_thinking ADD COLUMN opaque_data TEXT;      -- scalar payload (encrypted_content / signature); NULL for openrouter|mistral
   ALTER TABLE block_thinking ADD COLUMN opaque_item_id TEXT;   -- OpenAI reasoning-item id (rs_…); NULL otherwise

   CREATE TABLE IF NOT EXISTS block_reasoning_detail (          -- OpenRouter entries, one row each
       block_id        INTEGER NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
       position        INTEGER NOT NULL,                        -- array order, verbatim rebuild
       entry_type      TEXT NOT NULL,                           -- reasoning.text|reasoning.summary|reasoning.encrypted
       entry_id        TEXT,
       upstream_format TEXT NOT NULL,                           -- e.g. anthropic-claude-v1; the replay filter key
       idx             INTEGER,
       content         TEXT NOT NULL,
       signature       TEXT,
       PRIMARY KEY (block_id, position)
   );
   ```
   Every datum its own column (`DECISIONS.md` "no JSON blobs"); all `block_thinking` additions nullable —
   NULL `opaque_kind` = a reasoning block with no continuity payload (the common case).
2. **Immutability (invariant — `DECISIONS.md`: "Block storage is permanent and immutable once promoted
   from draft").** The
   payload is captured *during* streaming and written in the **same finalization transaction** that
   inserts the committed thinking block (extend `insert_thinking_block_with_content` to also write the
   opaque columns + sidecar rows) — **never** an `UPDATE` to an already-committed block. The finalization
   path already copies streamed content into a fresh `thinking` block (`ingestion.rs:212-216`, the
   `ThinkingEnd` arm calling `insert_thinking_block_with_content`); the payload rides along.
3. **`StreamEvent`/parse.** Per-vendor capture: Responses item `encrypted_content` + `id`; Anthropic
   `signature`; OpenRouter — all `reasoning_details` entries; Mistral — nothing (reconstructed, §8.3).
   **Decision:** `StreamEvent::ThinkingEnd` becomes `ThinkingEnd { opaque: Option<OpaquePayload> }` —
   extending the existing variant (not adding a new event) keeps finalize-and-payload atomic in one
   event, and the compiler surfaces every emitter (they pass `None` until their Stage lands), per the
   closed-enum contract.
4. **`FinalContentBlock::Reasoning { text, opaque }`** (today only `Text | Thinking`, `types.rs:117-122`)
   so the integrity-persist path (`ContentFinal`) stores the payload too. In practice `opaque` is always
   `None` on this path: `ContentFinal` is emitted only by Claude Code (`claude_code/parse.rs`), which is
   not an echo vendor — the variant exists for type symmetry with the primary `ThinkingEnd { opaque }`
   capture path (item 3), not because any current emitter populates it.
5. **Continuations need no copy step (verified against the fork model).** Rerun/Edit continuations
   **share** block rows via junction copy (`DECISIONS.md` "Three Continuation Modes") — same rows, so
   the opaque columns and sidecar rows are intact with zero extra work. `NewThread` deep-copies **only
   the anchored user-message group** (`find_group_bounds` walks role-contiguous blocks around the anchor,
   `conversations.rs:316-341`; `BlockContent` models Text/Quote/Code only, no Thinking) and by design
   carries **no** prior assistant history — a thinking block can never be in its copy set, so there is
   nothing to propagate. An earlier draft required extending the fork clone for opaque columns; that
   requirement was **wrong** (it misread the fork model) and is removed.
6. **Read-back (the half without which replay is impossible).** `BLOCKS_QUERY`/`row_to_block`
   (`store/blocks.rs:8-34`, thinking arm at `137-140`) is the sole bridge from SQLite rows to in-memory
   `Block`s, and today its thinking arm selects only `bth.content`. It gains the three `opaque_*`
   columns (joined like every other `block_thinking` column) plus a per-block fetch of
   `block_reasoning_detail` rows for `opaque_kind = 'openrouter'`, reconstructing the
   `OpaquePayload` variant onto the `Block`'s fields — so the renderers (which consume exactly these
   `Block`s via `blocks_to_messages`/`render_group`) can build `ContentPart::Reasoning { opaque }` on
   the next turn. Write path (items 1–4) without this read path stores payloads that can never replay.
7. **Renderer:** `ContentPart::Reasoning.opaque` → the right wire field per §8.1/§8.3, gated on the
   variant matching the active provider.

**Retention `[acceptable, documented]`:** only the most recent turn's payloads are ever replayed, but
earlier blocks keep their payloads indefinitely (blocks are append-only/immutable). This is consistent
with the block model — no special lifecycle; the existing `gc_orphan_blocks` remains the only collector
(its SQL, `messages.rs:528`, deletes blocks `NOT IN (SELECT block_id FROM conversation_blocks)` — i.e.
checks **unjunctioned** membership only; `DECISIONS.md`'s detached-block rule also names *unreferenced*,
but the current SQL does not implement that half). Opaque payloads are not separately pruned.

This is the heaviest slice and ships last (§10).

### 8.5 Replay rejection — degrade, don't die
Payloads live indefinitely (§8.4 retention) but vendors make no freshness promise for encrypted blobs —
a replay after a long gap, a provider-side key rotation, or the O-5 instance question can all surface as
a request-rejecting API error naming the reasoning item. Policy: on a non-recoverable API error from a
request that carried replayed reasoning payloads, **retry the stream open exactly once with all opaque
payloads omitted** (text-only reasoning still renders per §7 — same degradation as a vendor with no echo
support), and emit a `ProviderStatus` noting the degraded continuity. The turn succeeds with weaker
chain-of-thought rather than failing outright; the error path only hard-fails if the payload-free retry
also errors. This slots into the existing `run_stream_cycle` retry machinery (`provider_module.rs`) as a
one-shot request-shape fallback, not a new retry loop.

**Mechanism:** the provider's request builder gains an `include_reasoning_payloads: bool` knob (default
`true`); it reports on each build whether any payloads were actually emitted. `run_stream_cycle`, on a
terminal `LlmError::Api` from an attempt whose build reported payloads, re-opens once with the knob
`false` (and a `ProviderStatus` noting degraded continuity). No payloads emitted ⇒ no fallback attempt —
the error is surfaced directly. The renderer needs no other awareness: the knob simply short-circuits
the §8.3 gate to "omit".

## 9. Adjacent defect — FIXED (commit `e2b214b`)

`ingestion.rs` `ContentFinal::Thinking` inserted a thinking block, and `ThinkingEnd` also inserted one;
`content_final_received` guarded only the `TextFinal` fallback, so a Claude-Code turn emitting both
events wrote the thinking block **twice**. **Fixed** in commit `e2b214b` by adding a `thinking_finalized`
guard (mirroring the text guard), set only when `ThinkingEnd` actually persisted non-empty content, and
checked before `ContentFinal` re-inserts. Providers that emit `ThinkingEnd` without `ContentFinal`
(OpenAI/Anthropic HTTP) are unaffected; three ingestion regression tests pin all paths. Recorded here
because the §7 neutral-layer rewrite touches this same finalization path and must preserve the guard.

## 10. Staged build order

Each stage is a vertical slice that compiles, tests, and ships before the next. The user directed
"build incrementally, starting with the Responses split."

1. **Neutral reasoning part (§7).** Add `ContentPart::Reasoning` + `OpaquePayload`/`ReasoningDetailEntry`
   (text-only, `opaque: None`), converge the two `render_group`s + `render_blocks_to_text` on it, each
   renderer's new arm emitting **current behavior** (§7 Stage-1 note). Pure refactor; no wire change.
   *Tests:* unit-assert each renderer's `Reasoning`-arm output equals its pre-refactor thinking output
   for a fixed block set (golden), so the no-behavior-change claim is enforced.
2. **OpenAI Responses renderer + parser (§5).** New `openai_responses.rs` (keeps `type_id "openai"`,
   §4.1); OpenAI provider switches to `/v1/responses`. Slug map + effort translation move in (§5.5);
   request policy incl. the capability gate (§5.1); terminal/usage/stop_reason per §5.4; SSE event
   strings **verified live** (O-3). *Tests:* parse fixture streams (completed /
   incomplete-max_output_tokens / failed / a function_call turn / **a reasoning-item turn** — summary
   deltas + `output_item.done` correlation, incl. a re-ordered-delta fixture per the §5.2 buffering
   caveat) → assert the right `StreamEvent` sequence + `Usage.reasoning_tokens`; a non-reasoning model's
   request carries no `reasoning` object.
3. **Ingest generalization (§6).** Probe-based field detection in the chat base; Mistral module
   (defensive typed-chunk parser + `{Off,High}` capability + slug map + frontend wiring: `'mistral'` in
   `ProviderType` (`src/lib/types.ts`), `PROVIDER_VENDORS` (`ProvidersConfig.vue`), and
   `HttpProviderForm.vue`'s vendor/`VENDOR_HINTS` — a shipping vendor must be addable in the UI);
   chat-base usage support built from scratch (`stream_options.include_usage` + terminal-chunk parse,
   §6.3) feeding `Usage.reasoning_tokens`.
   *Tests:* probe picks the right field per fixture; Mistral parser tolerates string-only, list, and
   mixed-list deltas; Mistral `reasoning_effort` translation never emits a non-`{none,high}` value.
4. **Reasoning echo (§8).** Migration v11 + payload capture (`ThinkingEnd { opaque }`) +
   `FinalContentBlock::Reasoning` + per-provider replay with the variant gate. Heaviest; depends on 1–3.
   *Tests:* round-trip (capture → store → replay) per provider; a Rerun/Edit continuation (junction-shared
   rows) retains the payload with no copy step; the gate omits a foreign-variant payload; a
   `reasoning.encrypted` + `google-gemini-v1` entry is filtered from the rebuilt OpenRouter
   `reasoning_details` (and only that predicate — a Gemini `reasoning.text` entry survives); the
   OpenRouter rebuild preserves entry order and all documented fields; a replay rejected by the vendor
   degrades per §8.5.

Stage 0 (the §9 double-insert fix) is **done** (commit `e2b214b`).

## 11. Open questions (resolve at implementation)

- **O-1 — chat-base factoring.** How do OpenRouter/Kimi/Mistral share the chat-completions machinery
  without `base_url` sniffing? Trait default methods, or a shared `OpenAiCompatChat` helper the vendor
  modules wrap? (Must satisfy Provider Module Isolation either way.)
- **O-2 — reasoning in text-only groups.** `render_blocks_to_text` currently drops reasoning entirely;
  `render_group` stringified it. After §7 both must emit `ContentPart::Reasoning` — confirm no caller
  relies on the old text-only flattening for prompt assembly.
- **O-3 — Responses SSE reasoning-delta strings `[uncertain]`.** Terminal/usage/tool-call event strings
  are `[proven]` (§5.2/§5.4); the per-family *reasoning* delta strings
  (`reasoning_summary_text.*` for o-series/gpt-5 vs `reasoning_text.*` for gpt-oss) still need live
  confirmation against each model family before Stage 2 ships.
- **O-4 — Mistral wire JSON `[uncertain]`.** Confirm the raw `ThinkChunk`/`TextChunk` JSON and the
  mixed-transition behavior against a live Mistral stream before trusting §6.2.
- **O-5 — payload scope `[uncertain]`.** Confirm whether an OpenAI `encrypted_content` blob is
  replayable across API regions within one org (only cross-Azure-instance failure is reported). Affects
  whether the stored payload needs an instance/region tag alongside the variant.
- **O-6 — OpenRouter rebuild fidelity `[uncertain]`.** Two related verifications before Stage 4 ships:
  (a) `ReasoningDetailEntry` decomposes the documented entry fields (`type`, `id`, `format`, `index`,
  content, `signature`); undocumented extra fields would be silently dropped on rebuild, which is not
  strictly verbatim — diff a captured live entry against its rebuild and extend the sidecar columns if
  needed. (b) The replay filter (§8.3) drops only `reasoning.encrypted` + `google-gemini-v1`; the
  reference SDK reportedly also drops **unsigned Gemini `reasoning.text`** entries — confirm whether
  that second content-rule is required (replay one live) and widen the predicate only on evidence.
