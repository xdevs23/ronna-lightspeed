# Streaming Architecture

## IPC Channel Pipeline

Chat streaming uses Tauri IPC Channels, not `app.emit()`. This is a hard requirement — `app.emit()` silently drops events on webkit2gtk (the WebView engine on Linux). The channel is created on the frontend, passed to the Tauri command, and the backend pushes all deltas through it.

```
Frontend                          Backend
────────                          ───────
Channel<ChatDelta> created
       │
       ├──invoke("send_chat_message", { channel })──►
       │                               │
       │                     persist user message
       │                     ◄── channel.send(message delta)
       │                     ◄── channel.send(title delta)
       │                               │
       │                     tokio::spawn(stream task)
       │                               │
       │                     ◄── channel.send(status: "waiting")
       │                     resolve provider, build context
       │                     open provider stream
       │                               │
       │                     ◄── channel.send(text deltas...)
       │                               │
       │                     persist assistant message
       │                     ◄── channel.send(message delta)
       │                     ◄── channel.send(done: true)
       │
  handleDelta() processes each event
```

## Decoupled Lifecycle

The `send_chat_message` command returns **immediately** after persisting the user message. The entire stream lifecycle — provider resolution, connection, event consumption, response persistence — runs in a detached `tokio::spawn` task. The frontend is never blocked waiting for provider response.

If the frontend disconnects (navigation, reload), the backend still completes the stream and persists the response. The next time the conversation is loaded, the message is there.

## Delta Protocol

Every delta carries `conversation_id` to multiplex streams across conversations. The frontend's `handleDelta` dispatches by conversation ID. Fields are optional — each delta carries exactly one concern:

| Field     | When sent                    | Purpose                           |
|-----------|------------------------------|-----------------------------------|
| `message` | After user/assistant persist | Full ChatMessage object from DB   |
| `title`   | After auto-title from first msg | Updated conversation title      |
| `status`  | Phase transitions            | `sending` / `waiting` / `responding` |
| `text`    | During generation            | Incremental text chunk            |
| `error`   | On failure                   | Error message string              |
| `done`    | Stream complete              | Signals cleanup, may include usage |

## Frontend Buffering

Raw text deltas arrive faster than Vue can re-render. The chat store uses a double-buffer strategy:

- **`pending`** (non-reactive `Map`) — accumulates raw text at wire speed
- **`streamBuffer`** (reactive `Map`) — flushed from pending on a 60ms timer

This decouples the delta ingestion rate from the render rate. The timer coalesces multiple deltas into a single reactive update, preventing render thrashing.

## Provider Stream Contract

Every provider module's `stream()` method receives a `StreamContext` (config, messages, model, session ID) and returns a `StreamOutput` containing:

- An async `EventStream` that yields `Result<StreamEvent, LlmError>`
- An optional `session_id` for stateful providers (Claude Code CLI)

The caller in `lib.rs` consumes the stream generically — it doesn't know or care whether events came from HTTP SSE (Anthropic/OpenAI) or NDJSON over stdout (Claude Code CLI). The `StreamEvent` enum is the universal currency.

### Rate-Limit Resilience

HTTP providers (`run_http_bind_loop`) transparently handle 429 Rate Limited responses. The retry loop (up to 5 attempts) uses the provider's `Retry-After` header when available, falling back to exponential backoff (2s → 4s → 8s … capped at 300s). Status events inform the UI of retry progress. The caller sees the stream as if the first request succeeded — no special handling needed.
