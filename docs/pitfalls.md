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

Never hold a `MutexGuard` across an `.await` point. `std::sync::MutexGuard` is `!Send` — even if the compiler allowed it (it won't), you'd deadlock the tokio runtime. Extract all data from the store **before** the async boundary (provider `stream()` call), then pass owned data forward.

## Frontend

### Empty Assistant Message 400

When rendering blocks to provider messages, `streaming`, `streaming_tool_call`, and `streaming_thinking` blocks must be excluded from `effective_role` grouping. If they are treated as assistant blocks, the resulting message has no content parts, causing a 400 error: "the message at position N with role 'assistant' must not be empty."

This affects both `anthropic::blocks_to_messages` and `render::blocks_to_messages`. Kimi uses the render module, not the Anthropic-specific one.

### Thinking Blocks in Render Pipeline

`thinking` blocks must be rendered as `ContentPart::Text` in the message pipeline. If they are silently dropped or rendered as a non-text type, the provider receives an empty assistant message and rejects the request.

### Provider-Specific Render Paths

Not all providers use the same block-to-message conversion. Anthropic uses `anthropic::blocks_to_messages` directly; Kimi and other Anthropic-compatible providers go through `render::blocks_to_messages`. A fix in one path does not automatically fix the other. When adding a new provider, verify which render path it uses.

### Reactive Map Updates

Vue's reactivity system doesn't track mutations inside `Map` or `Set` by default. The model catalog store uses `shallowRef(new Map())` and replaces the entire map on updates (`new Map(old)` + set + assign). This triggers reactivity correctly. Direct `.set()` on a reactive map does work with `shallowReactive`, but `shallowRef` requires full replacement.
