# Provider Module System

## Isolation Boundary

The `ProviderModule` trait is the **only** interface between generic code and provider-specific logic. This is enforced architecturally:

- `lib.rs` never imports a concrete provider module (except to register in `build_registry()`)
- `store/mod.rs` has zero provider-specific knowledge
- `llm/mod.rs` re-exports the trait and registry, nothing else
- Each provider owns its own SQLite tables, config schema, and streaming implementation

Breaking this boundary means every Tauri command would need provider-specific branches, turning shared code into a provider-aware mess.

## Module Lifecycle

### Startup

1. `build_registry()` in `lib.rs` constructs all provider modules and inserts them into a `ProviderRegistry`
2. `registry.initialize_all(conn)` calls each module's `initialize_storage()` — providers create their own config tables here
3. Registry is managed as Tauri state, accessible in any command

### Instance CRUD

Provider **instances** are user-created registrations (e.g., "My Anthropic Key", "Work OpenRouter"). The shared `provider_instances` table stores identity only (`id`, `type`, `name`). Per-provider config (API key, base URL, binary path, etc.) lives in provider-specific tables (`provider_anthropic`, `provider_openai`, `provider_claude_code`, etc.).

### Config Access Pattern

Sync methods (`get_config`, `save_config`, `delete_config`, `summary`) receive a `&Connection` — the caller holds the mutex briefly. Async methods (`stream`, `list_models`, `preflight`, `probe`) receive owned data extracted from the DB *before* the async boundary. This prevents holding the DB mutex across await points.

## Adding a New Provider

1. Create `src-tauri/src/llm/your_provider.rs`
2. Implement `ProviderModule` for your struct
3. Add `registry.register(Box::new(YourModule))` in `build_registry()`
4. Create a Vue config form at `src/components/providers/YourProviderForm.vue`
5. Wire the form into `ProvidersConfig.vue`'s provider type picker

No changes to `lib.rs` commands, store, or registry needed.

## Provider-Specific Details

### Anthropic / OpenAI / OpenRouter / Kimi for Coding

HTTP SSE streaming via `reqwest` + `eventsource_stream`. Config tables store `api_key` and optional `base_url`. OpenRouter adds `HTTP-Referer` and `X-Title` headers. All three share the same wire format differences handled internally.

**Kimi for Coding** reuses the `AnthropicProvider` — it is wire-compatible with the Anthropic Messages API. Differences:
- Base URL is `https://api.kimi.com/coding` (not `https://api.anthropic.com`); trailing `/v1` is normalized away since the endpoint already contains it
- `list_models` fetches from `https://models.dev/api.json` (Kimi's `/v1/models` returns 404) with a static fallback
- Supports the same SSE streaming, thinking blocks, and tool use as Anthropic

### Rate-Limit Retry

HTTP providers detect HTTP 429 (Rate Limited) responses. When a rate limit is hit:
- The provider parses the `Retry-After` header (seconds) if present
- The `run_http_bind_loop` retries up to 5 times with exponential backoff
- Uses `Retry-After` as-is when provided, otherwise backs off 2s → 4s → 8s → ... capped at 300s
- Emits `StreamEvent::ProviderStatus { label: "Rate limited, retrying in Ns..." }` so the UI shows progress
- Respects `CancellationToken` — a user interrupt cancels retries immediately

### Claude Code

CLI subprocess via `tokio::process::Command`. Significantly different from HTTP providers:

- **Binary resolution**: Three modes — `auto_detect` (PATH lookup), `absolute_path`, `nix_flake` (built via `nix build` during preflight)
- **Session management**: Each conversation maps to a CLI session ID, stored in `provider_claude_code_sessions`. Sessions resume across messages (`--resume <sid>`)
- **NDJSON streaming**: `--print --verbose --output-format=stream-json` produces newline-delimited JSON, not SSE. Event types differ from the Anthropic API — `assistant` events contain the full response in `message.content[].text`
- **Working directory**: Each provider instance gets a temp dir at `<TEMP>/ronna-lightspeed/providers/<name>/<id>/workspace` to avoid running in the project directory
- **Process lifecycle**: `kill_on_drop(true)` is set, but the `Child` handle is moved into a separate `tokio::spawn` that awaits exit — dropping the handle early would SIGKILL the process before it produces output
- **stderr capture**: Background task logs stderr lines so CLI errors aren't silently swallowed

### Claude Code System Prompt Handling

The `--append-system-prompt` flag accepts only a single invocation. When multiple system messages exist:

1. **First system message** goes to `--append-system-prompt`
2. **Additional system messages** are inlined into the user prompt as `<|SYSTEM|>...<|/SYSTEM|>` delimited blocks
3. The system prompt extension tells the model to treat `<|SYSTEM|>` blocks with system-level authority

User messages are escaped — any literal `<|SYSTEM|>` becomes `<|SYSTEM(escaped)|>` to prevent injection. The model is instructed to treat escaped delimiters as the user's verbatim text and reproduce them unescaped in output.

## Preflight

Optional async initialization with progress reporting. Currently used by Claude Code for:

- Auto-detecting the CLI binary path
- Building from a Nix flake (`nix build --impure --no-link --print-out-paths`)
- Verifying absolute path existence

Progress messages are streamed to the frontend via a separate IPC Channel. The preflight returns updated config which is persisted — subsequent operations use the cached binary path.
