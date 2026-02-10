# Phase 3: LLM Integration

Connect agents to language models via a provider abstraction that supports both OpenAI-compatible and Anthropic-compatible APIs.

## Architecture

```
src-tauri/src/llm/
├── mod.rs          # LlmProvider trait + AnyProvider enum dispatch
├── types.rs        # CompletionRequest, Message, ToolDefinition, StreamEvent, etc.
├── openai.rs       # OpenAI-compatible provider (POST /v1/chat/completions)
├── anthropic.rs    # Anthropic-compatible provider (POST /v1/messages)
└── config.rs       # API key + model config loaded from keys.toml
```

## Design Decisions

### Provider Trait (not dyn dispatch)

The `LlmProvider` trait uses async fn in traits (AFIT, stable since Rust 1.75). Since we only have two providers, runtime dispatch goes through an `AnyProvider` enum rather than `dyn LlmProvider` — avoids boxing overhead and keeps the code simple.

### Unified Internal Types

Both providers map to a single set of internal types:
- `CompletionRequest` / `CompletionResponse` for non-streaming
- `StreamEvent` for streaming (text deltas, tool use start/delta/end, message end)
- `Message` / `ContentPart` / `Role` for conversation history
- `ToolDefinition` for function calling

Each provider handles serialization to/from its wire format internally.

### Streaming via SSE

Both APIs use Server-Sent Events (SSE) for streaming. We parse SSE with `eventsource-stream` (thin wrapper over byte streams) and convert provider-specific events into our `StreamEvent` type.

### API Key Management

Keys read from `$XDG_CONFIG_HOME/ronna/keys.toml`:

```toml
[openai]
api_key = "sk-..."
base_url = "https://api.openai.com/v1"  # optional override for proxies

[anthropic]
api_key = "sk-ant-..."
base_url = "https://api.anthropic.com"  # optional override
```

No encryption in v1 — file permissions are the security boundary (same as SSH keys).

## Tool Definitions

Each Phase 2 action becomes an LLM tool. The `ToolDefinition` struct holds the name, description, and JSON schema for parameters. A `tool_definitions()` function generates the full set from the action schema.

## Agent ↔ LLM Loop

The Phase 2 agent runtime gets extended:

1. Receive task/message from Lattice
2. Append to conversation history
3. Build `CompletionRequest` (system prompt + history + tools)
4. Call provider (streaming)
5. Accumulate response — if tool calls present:
   a. Validate against action schema
   b. Execute actions
   c. Append tool results to history
   d. Go to step 3 (agentic loop)
6. If no tool calls (end_turn) — signal completion via Lattice

This loop lives in the agent runtime and replaces the current stub `handle_envelope` method.

## New Dependencies

```toml
reqwest = { version = "0.12", features = ["json", "stream"] }
futures = "0.3"
eventsource-stream = "0.2"
thiserror = "2"
```

## Verification

- Provider can call OpenAI/Anthropic and receive a response
- Streaming events parse correctly from SSE
- Tool calls are parsed and validated against the action schema
- Agent can run an agentic loop (call LLM → tool use → feed result → call LLM)
- API key config loads from keys.toml
- Missing/invalid keys produce clear errors
