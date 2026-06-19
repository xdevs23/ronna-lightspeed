# Known Pitfalls

## webkit2gtk

### Events Don't Work

`app.emit("event-name", payload)` silently drops events on webkit2gtk. The `listen("event-name", handler)` callback never fires. This is not a bug in your code — it's a webkit2gtk limitation with Tauri's event system.

**Fix**: Use Tauri IPC Channels instead. Create a `Channel<T>` on the frontend, pass it to the backend command, backend calls `channel.send(value)`. This works reliably.

### CSS Feature Gaps

webkit2gtk lags behind Safari and Chrome on modern CSS. Notable missing features:

- `field-sizing: content` — not supported. Use the hidden div overlay technique for textarea auto-resize.
- Always verify CSS feature support before assuming it works.

### Viewport Scaling on Wayland (NixOS)

webkit2gtk needs specific GIO modules and GTK schema paths to determine correct display scaling. Without them, the viewport renders at an astronomical size (~1.27 billion pixels), making everything microscopic. See [nix.md](./nix.md) for the fix.

## Rust / Tauri

### Mutex Deadlocks

`std::sync::Mutex` is non-reentrant. Holding a `MutexGuard` from one store method while calling another store method that also locks = instant deadlock. The `with_conn()` closure pattern prevents this for external callers. Internal store methods that call each other must be careful not to double-lock.

### `kill_on_drop(true)`

`tokio::process::Command::kill_on_drop(true)` kills the child process when the `Child` handle is dropped. If the handle lives in an async block, it's dropped when the block returns — which may be before the process has produced any output.

**Fix**: Move the `Child` handle into a separate `tokio::spawn` that awaits process exit. The handle stays alive as long as the spawned task runs.

### Claude Code CLI Flags

`--output-format=stream-json` with `--print` requires `--verbose`. Without `--verbose`, the CLI errors: "When using --print, --output-format=stream-json requires --verbose."

The verbose stream-json output produces NDJSON with event types `system`, `rate_limit_event`, `assistant` — these are **not** the same as Anthropic API SSE events (`content_block_delta`, `message_delta`, etc.). The `assistant` event carries the complete response in `message.content[].text`, not incremental token deltas.

### Async + Mutex Boundaries

Never hold a `MutexGuard` across an `.await` point. `std::sync::MutexGuard` is `!Send` — even if the compiler allowed it (it won't), you'd deadlock the tokio runtime. Extract all data from the store **before** the async boundary (the provider engagement), then pass owned data forward.

## Frontend

### Empty Assistant Message 400

An assistant message with no `content` and no `tool_calls` is rejected: "the message at position N with role 'assistant' must not be empty." The trap is unfinalized `streaming`/`streaming_tool_call` blocks — their content is carried by their finalized `text`/`tool_call` siblings, so if they're treated as standalone assistant blocks the resulting message is empty.

The rule is **not** "exclude every streaming block." `reasoning_content` (see below) is a *rider* on a message, never a payload that justifies emitting one — guard emission on `content || tool_calls`, and let reasoning attach only when the message is already valid. A lone thinking/`streaming_thinking` block must produce no message at all.

### `reasoning_content` Missing on Tool-Call Turns (Kimi 400)

Kimi rejects a request when thinking is enabled but an assistant tool-call message lacks `reasoning_content`: "thinking is enabled but reasoning_content is missing in assistant tool call message at index N."

Two interacting causes, both in `kimi::blocks_to_wire_messages`:

1. **Dropped reasoning.** If `streaming_thinking` is excluded from `effective_role`, an interrupted/un-finalized turn loses its only reasoning record. Keep `streaming_thinking` in the assistant group and use it as a fallback when no finalized `thinking` sibling exists. Priority: finalized `thinking` → `streaming_thinking` → empty string (thinking on) → omit (thinking off).
2. **Split turn.** The grouping loop must step *over* skippable (`None`-role) blocks within a same-role run, not terminate on them. A `streaming_tool_call` sitting between a `streaming_thinking` and its `tool_call` would otherwise split one assistant turn into two messages, stranding the reasoning on the wrong one.

Finalization belongs in ingestion: `StreamEvent::ThinkingEnd` converts the `streaming_thinking` block into a real `thinking` block (mirroring what Claude Code does via `ContentFinal { FinalContentBlock::Thinking }`). New conversations get a finalized block; the wire-renderer fallback covers pre-finalization data.

### OpenRouter Reasoning Dropped (Model "Doesn't Think")

OpenRouter streams reasoning **by default** in `choices[].delta.reasoning` (flattened string) and `choices[].delta.reasoning_details` (typed array). The shared OpenAI/OpenRouter SSE parser originally read only `delta.content`/`delta.tool_calls`, so a model with mandatory reasoning (e.g. `moonshotai/kimi-k2.7-code`) produced *no* thinking blocks — the reasoning was silently dropped, even though the effort was sent.

Two interacting details:

1. **Ingest the fields.** `parse_sse_chunk` reads both reasoning forms (`reasoning_details[].text`/`summary` preferred over the flattened `reasoning`, no double-emit) and emits `ThinkingDelta`. This is read **unconditionally** — native OpenAI's chat/completions never sends those fields, so it's inert there (a quirk, not worth forking the parser per provider).
2. **Close the block.** Ingestion finalizes a streaming thinking block only on `ThinkingEnd`; `TextDelta` does not. The parser threads `SseState.reasoning_open` and emits exactly one `ThinkingEnd` at the reasoning→content/tool/finish boundary, or the streaming-thinking block dangles unpersisted.

Capability honesty: `openrouter_reasoning` reads the model's `reasoning.supported_efforts` (present → those levels; null → Low/Med/High; object omitted → no picker) instead of blanket-offering from `supported_parameters`. Full matrix in [reasoning.md](./reasoning.md).

### Thinking Blocks in Render Pipeline

`thinking` blocks must be rendered as text content in the message pipeline (`ContentPart::Text` in the generic render path, `reasoning_content` for Kimi). If they are silently dropped, the provider receives an empty assistant message and rejects the request.

### Provider-Specific Render Paths

Not all providers use the same block-to-message conversion. Anthropic uses `anthropic::blocks_to_messages`. Kimi has its **own** `kimi::blocks_to_wire_messages` (it must preserve thinking as `reasoning_content`, which the generic path merges into text). Other OpenAI-compatible providers go through `render::blocks_to_messages`. A fix in one path does not automatically fix the others. When adding a new provider, verify which render path it uses.

### Reactive Map Updates

Vue's reactivity system doesn't track mutations inside `Map` or `Set` by default. The model catalog store uses `shallowRef(new Map())` and replaces the entire map on updates (`new Map(old)` + set + assign). This triggers reactivity correctly. Direct `.set()` on a reactive map does work with `shallowReactive`, but `shallowRef` requires full replacement.
