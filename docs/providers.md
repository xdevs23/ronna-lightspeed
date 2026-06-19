# Provider Module System

## Isolation Boundary

The `ProviderModule` trait is the **only** interface between generic code and provider-specific logic. This is enforced architecturally:

- `lib.rs` never imports a concrete provider module (except to register in `build_registry()`)
- `store/mod.rs` has zero provider-specific knowledge
- `llm/mod.rs` re-exports the trait and registry, nothing else
- Each provider owns its own SQLite tables, config schema, and streaming implementation

Breaking this boundary means every Tauri command would need provider-specific branches, turning shared code into a provider-aware mess.

A provider **instance** is a user registration ("My Anthropic Key"); the shared `provider_instances` table holds identity only, and each module owns its own config table (see [store.md](./store.md)). Config is read synchronously under the store lock and handed to async work as owned data, so the lock is never held across the network — same rule as everywhere (see [pitfalls.md](./pitfalls.md)).

## Adding a new provider

Implement `ProviderModule`, register it in `build_registry()`, and add a Vue config form wired into `ProvidersConfig.vue`. No changes to `lib.rs` commands, the store, or the registry — that is the whole point of the boundary. If you find yourself needing to touch shared code to add a provider, the boundary has been broken.

## Provider-Specific Details

### Anthropic / OpenAI / OpenRouter / Kimi for Coding

HTTP SSE streaming via `reqwest` + `eventsource_stream`. Config tables store `api_key` and optional `base_url` (Kimi instead stores OAuth tokens — see below). OpenRouter adds `HTTP-Referer` and `X-Title` headers. Wire-format differences are handled internally per provider.

Reasoning/thinking effort — how each provider advertises levels, sends effort, and streams reasoning back — has its own reference: [reasoning.md](./reasoning.md). Note in particular the OpenRouter ingest quirk (reasoning streamed in `delta.reasoning(_details)` on the shared OpenAI parser).

**Kimi for Coding** has its own `KimiProvider` (not a reuse of Anthropic) speaking the **OpenAI-compatible** chat-completions wire format with kimi-cli emulation headers. Details:
- Base URL defaults to `https://api.kimi.com/coding/v1`; `normalize_base_url` ensures a single trailing `/v1`. Chat hits `{base_url}/chat/completions`, models hit `{base_url}/models`
- Sends `X-Msh-*` headers (`X-Msh-Platform: kimi_cli`, version, device name/model/id) plus a kimi-cli `User-Agent` to match the official client
- Has its own `blocks_to_wire_messages` — thinking must be preserved as `reasoning_content`, which the generic render path would otherwise merge into text (see pitfalls.md)
- Thinking is controlled per-request (`thinking` + `reasoning_effort`); when enabled, every assistant message must carry `reasoning_content` or the API 400s

#### OAuth (device flow)

Kimi authenticates via OAuth device flow against `auth.kimi.com`, not a static API key. `kimi_oauth.rs` owns the flow; `kimi_store.rs` persists `access_token` / `refresh_token` / `expires_at`.

- **Sign in**: `start_device_auth` → user visits the verification URI → `poll_device_token` exchanges the device code for tokens. Driven from the frontend via `KimiAuthDialog.vue`.
- **Refresh**: `ensure_fresh_token` refreshes when the stored `expires_at` is near; `do_refresh_token` exchanges the refresh token. **Refreshed tokens (access + rotated refresh + new expiry) must be persisted** — Kimi rotates refresh tokens, so discarding the new one breaks the *next* refresh. This persistence happens in the bind/stream paths and in `model_selector_action`.
- **Expiry vs. invalidity**: a token can be rejected (401) even when `expires_at` looks fresh (server revocation, clock skew). `model_selector_action` therefore does a *real* refresh to decide whether to surface the "Sign in" button — it does not trust the local timestamp alone. On `invalid_grant` the refresh returns `SessionExpired` and the button is shown.

HTTP providers absorb 429s internally rather than surfacing them — see [streaming.md](./streaming.md) → Rate-limit resilience for the reasoning.

### Claude Code is a CLI subprocess, not an HTTP client

The Claude Code provider drives the `claude` CLI as a child process. This forces several decisions that the HTTP providers don't face:

- **Sessions are stateful.** Each conversation maps to a persistent CLI session that resumes across rounds — the reason `bind()` returns a long-lived channel pair rather than a per-request stream (see [streaming.md](./streaming.md)).
- **Each instance runs in its own temp workspace,** never the user's project directory — a CLI that can touch the filesystem must not do so where it isn't expected.
- **The child handle is kept alive in its own task.** `kill_on_drop(true)` means dropping the handle SIGKILLs the process; moving it into a dedicated task prevents killing the CLI before it has produced output. (See [pitfalls.md](./pitfalls.md).)

#### System-prompt injection defense

The CLI accepts only one system-prompt argument, so additional system messages are inlined into the user prompt inside `<|SYSTEM|>…<|/SYSTEM|>` delimiters, and the model is told to treat them as system-authoritative. **User text is escaped** so a user cannot forge those delimiters and smuggle in system instructions.

**Why this matters:** without escaping, "inline extra system messages as delimited text" is a prompt-injection hole — a user could type the delimiter and gain system authority. The escaping + reproduce-verbatim instruction closes it.

## Preflight

Some providers need async setup before first use (Claude Code resolves/builds its binary), reported to the UI via a progress channel and persisted so later runs skip it.

**Why a distinct phase:** binary resolution can be slow and can fail for reasons unrelated to a chat request (missing binary, broken flake). Separating it gives the user a clear setup step and error surface instead of a cryptic failure on first message.
