# Ronna Lightspeed - Design Decisions

## 1. Identity

- **Official name**: Ronna Lightspeed
- **Short name / CLI command**: `ronna`
- **Etymology**: Ronna is the SI prefix for 10^27 (one octillion), the largest named metric prefix after yotta.
- **Internal subsystem naming**: Ronna [Subsystem] (e.g., Ronna Lattice, Ronna Sandbox, Ronna Context)
- **Project directory**: `.ronna/`
- **Directories**: Abstracted behind a `Platform` trait with 5 directory types:
  - `config_dir` - keys, preferences, global role templates
  - `data_dir` - worktrees, session history
  - `state_dir` - logs, runtime state
  - `cache_dir` - model response cache
  - `runtime_dir` - single-instance socket, locks
  - **Linux implementation** (v1): XDG Base Directory Specification (`$XDG_CONFIG_HOME/ronna/`, `$XDG_DATA_HOME/ronna/`, etc.)
  - **Windows/macOS**: not implemented yet, but the trait exists so adding them is a drop-in

## 2. Platform & Stack

| Layer | Technology | Rationale |
|-------|-----------|-----------|
| Desktop framework | **Tauri** (Rust) | Lightweight (~5-10 MB), low memory (~30 MB), native security model, excellent process management |
| Frontend | **Vue 3 + Tailwind 4** | Modern reactive framework with utility-first CSS |
| Backend / core | **Rust** (via Tauri) | Concurrency model ideal for agent orchestration, process spawning, sandboxing |
| Target OS | **Linux first** | macOS/Windows not a concern for v1 |
| Architecture | **Client-only** | No hosted backend. Users provide their own API keys. All orchestration happens locally |
| Package manager | **Nix** | Reproducible builds, development environments, and agent toolchains |

## 3. Multi-Model Support

- Ronna does **not run models** - it **calls them** via APIs
- Implement two API interfaces: **OpenAI-compatible** and **Anthropic-compatible** (covers virtually all providers)
- Users can assign different models to different agent roles (e.g., Opus for architecture, Sonnet for implementation)
- API keys stored locally in user config (`$XDG_CONFIG_HOME/ronna/keys.toml`)
- Model selection is per-role, not per-session
- **Future**: integrate with external agent runtimes (e.g., Claude Code teammates) where Ronna orchestrates but the agent runs inside another tool

## 4. Agent System

### Roles Over Individuals

Users define **roles**, not individual agents. A role specifies:

- Name (e.g., "Developer", "Code Reviewer", "Security Officer")
- Count (how many agents of this role to spawn)
- Model preference
- System instructions / behavioral properties
- Authority level (determines hierarchy)

The system spawns agents automatically based on the role template:

```toml
# .ronna/roles/developer.toml
name = "Developer"
count = 2
model = "claude-sonnet-4-5-20250929"
authority = 2

[instructions]
system = "You are a senior developer. Write clean, tested code following the project's conventions."
```

### Hierarchy

- Roles define who has authority over whom (via `authority` level)
- A session typically starts with a **Team Lead** (project manager) who orchestrates
- Users can fully customize the role hierarchy
- Example: Team Lead (authority=1) > Developer (authority=2), Team Lead > Reviewer (authority=2), Reviewer can reject Developer's code

### Custom Roles

Users can create, modify, and share custom roles. Roles are stored in `.ronna/roles/` and can be committed to git for team sharing.

## 5. Communication - Ronna Lattice

### Full Mesh Topology

- Any agent can communicate with any other agent at any time
- No hub-and-spoke bottleneck
- Role hierarchy determines authority (who must listen to whom), not communication access

### JSON-Based Structured Communication

All agent-to-tool and agent-to-agent communication uses structured JSON, validated against schemas. No text-based command parsing. Eliminates parsing bugs entirely. Compatible with LLM structured output features.

```json
{"action": "read_file", "params": {"path": "src/main.rs", "offset": 100, "limit": 10}}
{"action": "send_message", "params": {"to": "code-reviewer-1", "content": "Please review the auth module changes"}}
{"action": "query_context", "params": {"topic": "code-style"}}
```

### Reactive Message Delivery

- Messages are delivered to the recipient's queue immediately
- Processed on the agent's next turn (not waiting for idle state)
- Everything must be snappy and reactive
- Backed by an async message bus in the Rust core

## 6. Execution & Isolation

### Session = Worktree

- Every session creates a git worktree (working directly on main is **never** allowed)
- User selects or creates a branch in the UI to start a session
- Multiple sessions = multiple worktrees = parallel feature development
- All agents within a session share the same worktree
- Worktree location: `$XDG_DATA_HOME/ronna/worktrees/<project-hash>/<session-name>/`

### Bubblewrap Sandboxing

- Each agent session is sandboxed using **bubblewrap** (`bwrap`)
- By default, only the session's worktree is exposed inside the sandbox
- Agents can **request escalation** for additional access (network, other paths, etc.)
- User grants/denies escalation requests per-session
- Sandbox config is declarative and auditable

### Nix Integration

- Leverage Nix for reproducible development environments
- Projects can define their Nix environment, and agents use it automatically
- Ensures agents have the right toolchain without system-wide installs

## 7. Project Context - Ronna Context

### Tool-Retrieval Based Approach

Agents do **not** receive a massive context dump in their system prompt. Instead, they query project knowledge on-demand via structured JSON tools:

```json
{"action": "query_context", "params": {"topic": "code-style"}}
{"action": "update_context", "params": {"topic": "lessons", "append": "Redis caching caused race conditions..."}}
{"action": "search_context", "params": {"query": "authentication pattern"}}
```

### Project Directory Structure

Each directory is a project. Project-local config lives in `.ronna/` and can be committed to git:

```
.ronna/
├── project.toml                # project metadata, default model preferences
├── roles/                      # role definitions
│   ├── team-lead.toml
│   ├── developer.toml
│   ├── reviewer.toml
│   └── security.toml
├── context/                    # retrievable project knowledge
│   ├── architecture.md         # design decisions, system overview
│   ├── code-style.md           # conventions, patterns, anti-patterns
│   ├── lessons.md              # what worked, what didn't
│   ├── features.md             # feature set, roadmap
│   └── stack.md                # tech stack, dependencies, tooling
└── workflows/                  # predefined workflows/skills
    └── feature-development.toml
```

### What Agents Maintain

Agents are responsible for maintaining project documentation as they work:

- Code style and best practices
- Architecture and design decisions
- Lessons learned
- Feature set and roadmap
- Agent behavioral properties

This means **new sessions require minimal exploration** - the knowledge is already there.

### Session History (Outside Project)

Chat/session history is **not** stored in the project directory. It lives in the user's config:

```
~/.config/ronna/
├── sessions/                   # session history (temporary, not committed)
│   └── <session-id>/
├── keys.toml                   # API keys (encrypted)
└── preferences.toml            # global user preferences
```

Sessions are temporary by design. The valuable knowledge gets distilled into project context.

## 8. UI/UX Concepts

### Implemented

- **Chat-first interface**: Primary interaction is a chat view with streaming markdown responses
- **Block-based rich composer**: Notion/Gutenberg-style text input with pluggable block types (text, quote, future: images, speech)
- **Quote-reply**: Select assistant text → floating popover → quote card inserted in composer → serialized as `> quoted text`
- **Drag reordering**: Blocks reorderable via grip handles (outside the composer box, hover-only)
- **Follow mode**: Auto-scroll with floating resume button and header toggle
- **Model picker**: Dropdown with multi-provider model selection
- **Provider management**: Modal editor for API providers (OpenAI-compatible, Anthropic-compatible, OpenRouter)
- **Inline message editing**: Edit sent messages in-place
- **Conversation forking**: Fork conversations from any message point
- **Semantic color system**: Design tokens in `@theme` block with light/dark mode
- **Tailwind exclusively**: No CSS anywhere except the theme config block
- **Custom components only**: No component library — hand-built with Tailwind

### Planned

- **Session-based layout**: Sessions organized by project, each representing a branch/feature
- **Multi-session view**: See and switch between parallel sessions without losing context
- **Real-time agent activity**: See what each agent is doing, their messages, their tool calls
- **Diff review**: Review agent changes inline, comment on diffs, open in editor
- **Agent mesh panel**: Visualize the mesh of agents, their roles, communication flow, and hierarchy
- **Escalation prompts**: Clean UI for granting/denying sandbox escalation requests
- **Context editor**: Manage and edit project context files directly in the app
- **Branch picker**: Select or create branches to start new sessions

## 9. Provider Module Architecture

Each LLM provider (Anthropic, OpenAI, OpenRouter, Claude Code, etc.) implements the `ProviderModule` trait and registers into a shared `ProviderRegistry`. This enforces strict isolation: common code (lib.rs, store, registry) never imports or references provider-specific types or logic. The registry dispatches generically — providers own their specifics.

- The `ProviderModule` trait is the boundary between generic and specific code
- All Tauri commands in lib.rs are generic — they take a type/instance ID and dispatch through the registry
- Provider-specific logic (config schema, streaming, probing, preflight) lives exclusively in provider module files
- lib.rs registers modules on startup via `build_registry()` — no provider-specific imports beyond the module path
- Adding a new provider means: implement `ProviderModule` in a new file, register in `build_registry()`

**Considered and rejected**: Tauri v2 inline plugins would give each provider its own command namespace, but inline plugins require painful permission/ACL manifest boilerplate (`build.rs` modifications, capabilities allowlisting per command) for no real gain — since every command already dispatches generically through the trait.

## 10. Skills System

- **v1 - lightweight**: Skills are TOML files with instructions and optional shell scripts
- Roles are **linked to skills** in config - a frontend developer automatically gets the frontend design skill
- Agents can **list and load** additional skills on-demand via a `list_skills` / `load_skill` tool
- UI provides configuration for skill-role mapping, stored as TOML
- No marketplace, no skill registry - local and git-shared only

```toml
# .ronna/roles/frontend-dev.toml
name = "Frontend Developer"
count = 1
model = "claude-sonnet-4-5-20250929"
skills = ["frontend-design", "accessibility-audit"]
```

---

## Chat Streaming Architecture

The following sections define the streaming architecture for the chat subsystem.

### Frontend as Dumb Terminal

The frontend renders what the backend tells it. It does not infer, fabricate, or preempt state. If the backend hasn't said "you're in phase X," the frontend doesn't show phase X.

No optimistic state. The backend is the single source of truth for every phase transition.

### Structured Blocks End-to-End

Chats are append-only. There is nothing to "send." The frontend tells the backend: "the user composed these blocks, append them to this conversation." The backend owns everything after that.

The command takes **structured blocks**, not a flat string. The composer's block model is preserved end-to-end.

```yaml
blocks:
  - type: quote
    start_block_id: 48
    start_pos: 12
    end_pos: 88

  - type: text
    content: "I think you're right about this."
```

The backend receives the semantic structure. It decides how to flatten, rewrite, or reformat blocks for each provider. A quote block carries a block ID and a substring range — the backend resolves the actual quoted text. The frontend never converts blocks to markdown.

### Global Event Bus — One Channel, All Events

There is no per-chat channel. There is no per-command callback. There is one global event bus that carries events for all conversations, all projects, all agents. The frontend subscribes once at startup. Events are multiplexed by conversation ID (and later session ID, agent ID, etc.).

This enables:
- Multi-chat: streaming responses arrive for conversations the user isn't looking at
- Multi-project: agent events flow regardless of which project is focused
- Multi-agent: all agent activity is observable from anywhere in the UI

The bus is a single `tauri::ipc::Channel` created at startup and held in backend state. Any backend component (stream task, agent runtime, session manager) can push events through it.

### Events Carry IDs and Flags, Not Content

The event bus is a signaling layer, not a content delivery pipe.

- `{ type: "stream_status", conversation_id, label, subtitle }` — a flag
- `{ type: "blocks_changed", conversation_id, block_id }` — the frontend fetches blocks by ID
- `{ type: "stream_done", conversation_id, usage }` — completion signal
- `{ type: "stream_error", conversation_id, error }` — failure signal

Never: full block objects, base64 images, or serialized histories through the bus. If the frontend needs content, it fetches by ID.

**Why `text_delta` is allowed:** Incremental streaming tokens are small (a few bytes each). They are neither blobs nor large text content. The rule targets full objects, serialized histories, base64 images — things that should never travel through a signaling bus.

### Composer Auto-Save

The composer draft is persisted to the backend periodically:

- After **10 seconds** of typing/editing inactivity, OR
- Every **30 seconds** unconditionally during active editing

Auto-save is async — never blocks the UI. Subtle UX feedback confirms the save happened (a brief "Saved" indicator that fades).

The draft is stored as structured blocks in relational tables (`drafts`, `draft_blocks`, `draft_block_text`, `draft_block_quote`). The backend always has a recent copy of what the user is composing. No work is ever lost.

### Submit is a State Transition, Not a Data Transfer

When the user clicks submit, the frontend:

1. **Disables the chatbox** to prevent further edits
2. **Persists the final state** — asks the backend to save the current chatbox content (covers any edits since the last auto-save)
3. **Promotes the draft to user blocks** — asks the backend to transition the staged blocks into real blocks in the conversation history

The content already exists in the backend from auto-save. Submit is a promotion — the draft becomes real blocks. This means submit can never lose content.

### Conversation State — Derived, Not Stored

Conversation state is **derived from block data**, not persisted as a column. There is no `state` or `inactive_reason` in the schema. The rules:

- A `tool_call` block without a matching `tool_result` block → active (work pending)
- An `interrupted` status block → interrupted (the interrupt handler inserts this block to counteract the implicit "active" from orphaned tool calls)
- No unanswered blocks → idle

The frontend receives `ConversationState { latched, work_due, awaiting }` events from the state broadcaster and derives UI state from those flags — `awaiting` is the frontier block's own ask (`docs/block-agency.md` §2), so an `out_of_band` ask (an approval) is distinguishable from a `user` ask (an interactive call): the former additionally disables the chat box.

#### Latching Is Session-Scoped

Latching is an **in-memory, session-only** construct — a `Signal<bool>` owned by the `ConversationActor`. It is not persisted to DB. When the app restarts, all conversations start latched (the signal's initial value is `true`). The user releases the latch via `UnlatchRequested` or `UnlatchAll`.

This is intentional: **the latch is a full short-circuit into nothingness** (`docs/block-agency.md` §5). While latched, the orchestrator does nothing at all — no cursor advance, no block `run()`, no redispatch walk, no tool execution, no turn; the tool-call insert paths still RECORD a streamed block (recording data is not orchestration) but drive nothing, and the runner drops wakeups delivered while latched. The point is boot-burst prevention: on a fresh app start every conversation is boot-latched precisely so that nothing — including stale committed work such as an unresolved tool call from the previous session — can execute side-effectful bodies without explicit user intent. Completion-of-committed-work is not exempt; a dangling call stays dangling while latched and heals on the next unlatch (the ratchet parks on it, re-emits, the runner executes). Since latching is per-process, a restart naturally resets all conversations to the latched state without needing a DB write on shutdown or a startup scan.

The latch movers are enumerated and exclusive (see `docs/block-agency.md` §5 — latch ⊥ ledger). **Latch**: boot (the signal's initial value), the user's interrupt, and an unrecoverable provider client error (a request we built wrong fails identically on every retry — latch and surface it, never auto-retry). **Unlatch**: explicit user intent only (promote, append, fork, unlatch command). **A normal stream end never re-latches** — the resting state of a finished conversation is unlatched + ledger owes nothing; whether more work is due is the ledger's question, never the latch's.

The frontend has **no write operations** on active conversations. The backend handles everything. Once work is in progress, the frontend has absolutely no business in write operations.

### Two Representation Layers Per Block

Every block — user and assistant — has two representations:

#### Blocks (source of truth)

The native structured form. What the composer produces, what the UI renders directly.

Stored **relationally** — tables, rows, cells. Zero JSON blobs anywhere. A user block might be `text`, `quote`. An assistant block might be `text`, `code`, `tool_call`, `tool_result`, `thinking`.

Block storage is permanent and immutable once promoted from draft.

#### Provider representation (derived, cached)

What gets sent to the LLM API. Each provider converts blocks to its own wire format. This conversion is the provider's responsibility — the `ProviderModule` trait is where it happens.

The backend provides a harness: block-to-markdown conversion as a utility, block traversal, quote resolution. But the provider decides how to represent the user's intent. A quote block isn't blindly flattened to `> text` — a provider with native citation support emits a citation structure.

Provider representations are cached by the backend to avoid recomputation on every turn. The cache is keyed per block per provider — it can be invalidated and rebuilt from blocks at any time. It is a performance optimization, not a data store.

### Metadata Architecture

Conversation metadata (titles, summaries, tags, etc.) lives in a dedicated `metadata` table, separate from conversation blocks. Metadata blocks follow the same block mechanics — same structure, same reactive flow, same provider pipeline — but are a distinct concern that never pollutes the conversation block stream.

#### Schema

Each metadata block has a foreign key back to the conversation block that triggered it. This provides full provenance: which message the metadata was derived from, when, and whether it's stale (e.g., the title references block 3 but the conversation is on block 47).

#### Metadata Actor

Each conversation spawns a **metadata actor** alongside its conversation actor. The metadata actor has two internal watchers with distinct concerns:

**Watcher 1 — Conversation block watcher (policy)**

Watches the conversation blocks table. Cross-references the metadata table to determine what metadata is needed. When a conversation has blocks but no title metadata, it inserts a `title_request` block into the metadata table (linked to the triggering conversation block). This watcher only expresses intent — it never talks to a provider.

**Fulfillment — the generic ratchet over the metadata ledger**

There is no bespoke unanswered-request poll. The metadata ledger rides the SAME ratchet
as conversation blocks (docs/block-agency.md §8) with its own cursor
(`last_processed_metadata_id`): a `title_request` block awaits the system, its `run()`
emits a `MetadataRequestReady` wakeup and parks the metadata cursor until its
`title_response` lands later in the ledger. The fulfillment actor is wakeup-driven —
latch-checked and ledger-checked at delivery (a duplicate or stale wakeup is a no-op) —
binds a provider via `bind()`, streams `Lightweight`, and ingests the response as a
`title_response` metadata block. It stays generic: it doesn't know why the request
exists, only that the block asked. One machinery, two ledgers; the cursors never
interact, and a latched conversation drives neither.

**Reactive chain:**

```
1. Conversation block written to DB
2. Policy watcher reacts → checks metadata table → no title exists
3. Policy watcher inserts `title_request` metadata block (linked to conversation block)
4. Metadata ratchet (unlatched) parks on the request → emits MetadataRequestReady
5. Fulfillment actor (unlatched, unsettled) binds provider, streams, ingests `title_response`
6. `title_response` written to metadata table → next tick settles the request, cursor advances
7. Bus notification → frontend picks it up
```

**Properties:**

- **Same architecture everywhere.** The cycle is blocks → provider → events → blocks, whether it's conversation content or metadata. No special-casing, no side-channel hacks.
- **Fully parallel.** The metadata actor has its own `bind()` to a provider — a separate connection (or separate subprocess for Claude Code). It never interferes with the conversation stream.
- **Decoupled through the table.** Watcher 1 (policy) and watcher 2 (fulfillment) communicate exclusively through metadata blocks. Watcher 2 doesn't know where the request came from. A `title_request` could be inserted by watcher 1, a user action ("regenerate title"), or a future reactor — watcher 2 fulfills it regardless.
- **Provenance and staleness.** Each metadata block references the conversation block it was derived from. The system can reason about staleness and optionally regenerate metadata when the anchor is too old.
- **Extensible.** New metadata types (summaries, tags, sentiment) are just new request/response block types. The watcher infrastructure already handles them.
- **Frontend treats metadata like blocks.** The frontend queries metadata separately and renders it however it wants — sidebar titles, inline timeline markers ("title changed here"), etc.

#### Title Display

Titles are populated from the metadata table via a LEFT JOIN in the conversation SELECT queries. New conversations have `title: null` until the metadata actor derives a title — the frontend displays "New conversation" as a fallback. Live title updates arrive via the `TitleUpdated` bus event.

### Stop Reason and Turn Continuation

When the provider finishes a response, it reports a `StopReason` (`end_turn`, `tool_use`, `max_tokens`, `content_filter`). The provider normalizes its wire format into this enum — nothing downstream inspects provider-specific wire data.

Stop reason is **recorded and surfaced data only** — it drives no continuation. Continuation derives from blocks via the frontier gate (`docs/block-agency.md` §4): a model turn is owed iff the processed cursor drained to the ledger's last block and that block awaits the model. This resolves the earlier tension with "Turns Don't Exist" in that section's favor — a stop-reason action table was a turn lifecycle in disguise. Dangling tool calls park the cursor (no `tool_use` special case), and a finished turn simply leaves a ledger that owes nothing (no `end_turn` re-latch).

### Streaming Persistence

Assistant content is written to DB as it arrives, batched for performance. The DB always has a recent copy of the partial response. If the app crashes, the partial assistant block is preserved — the user sees what was received up to the crash point.

Streaming blocks (`streaming`, `streaming_thinking`, `streaming_tool_call`) are **ephemeral — they are replaced by final blocks**: every finalization insert deletes its streaming counterpart in the same transaction (one atomic replace, no window where both or neither exist). This is the ONE exception to append-only block storage, and the store's delete seam is type-guarded so committed blocks are unreachable through it. The restart-clean and error sweeps remain the recovery path for crashes and pre-existing orphans.

#### Streaming Events as Optimization

`stream_status` events on the bus allow the frontend to update UI without re-fetching from DB on every chunk. This is a **performance optimization** — the bus carries small status updates, the frontend reflects them.

When the stream completes (`stream_done`), the frontend does a final DB fetch of the blocks. This guarantees correctness.

#### Buffering Strategy

The frontend uses a double-buffer: a non-reactive accumulator ingests tokens at wire speed, a reactive buffer is flushed on a timer (~60ms) to coalesce updates and prevent render thrashing.

### The Date Marker

The model needs to know the current date, and the ledger must be able to replay everything the wire carried. A dedicated `date_marker` block records the machine's local date (`block_date_marker.date`, `YYYY-MM-DD`) and projects exactly `Current date: YYYY-MM-DD (Weekday)` as a System-grouped line (docs/block-agency.md §2.2 — agency-inert, the ratchet sails past it).

Insertion is **change-detection, not a creation special-case**: every transaction that introduces fresh user content — the append and draft-promote paths, plus the fork continuations that author new user content (`Edit`, `NewThread`) — compares today's local date against the latest `date_marker` in the ledger and, when it differs — or none exists, which the first message trips for free — inserts a fresh marker BEFORE the new blocks, atomically with them. A conversation nobody writes to never gets one; a conversation spanning midnight gets a fresh marker on the next user message; an edit resubmitted a day after its source was last written corrects the inherited date rather than carrying it stale. The store owns the compare+insert; the actor calls the insert paths blind.

Projection reaches every provider: the neutral render (`llm/render.rs`, used by Anthropic/OpenAI/OpenRouter/Mistral) groups the marker as a System line, and the two providers with bespoke pre-projection serializers fold it into their system message the same way Anthropic folds every System group into its `system` param — Kimi inline in its system group, Claude Code appended to `--system-prompt` (it has no in-history system messages). All route through the block's own `llm_text`, never a duplicated format string.

Accepted nuance: Claude Code carries only the LATEST marker (the current date in its system prompt) — its bespoke session-history writer does not replay historical markers at their ledger positions the way the neutral-render providers and Kimi do. Acceptable because the current date is what the model acts on; positional history replay for the bespoke providers unifies if/when they move onto the block-owned projection (docs/block-agency.md §9), not before.

**Rejected alternatives:**

- *A request-time system line* (inject "today is …" while building the provider request): the wire would carry content the ledger cannot replay — a violation of ledger-faithful projection. A replayed conversation would render different bytes than the turn actually saw.
- *A static line in the system prompt block*: stale the moment a conversation spans a day; making it dynamic busts the provider's cached prefix on every turn. The marker is ledger-true, replay-faithful, and changes at most daily.

### UX During Active Turns

As long as the turn loop is running, there must be visible activity indicators. Silence is never acceptable — something must always be moving.

| State | Visual |
|---|---|
| User block `sending` | Diffuse light beam traveling along the block border |
| Assistant `waiting_for_response` | Pulsing dots + status text |
| Assistant `waiting_for_response` + progress | Pulsing dots + status text + provider subtitle |
| Assistant `receiving_response` | Streaming text rendering, indicator gone |
| Assistant `complete` | Static rendered block |

### Database Architecture

The schema is fully relational: no JSON blobs anywhere. Every piece of data has its own column in its own table.

#### Pragmas

```sql
journal_mode  = WAL        -- write-ahead logging: readers never block writers
synchronous   = NORMAL     -- fsync only on checkpoint, not per-commit
foreign_keys  = ON         -- referential integrity
busy_timeout  = 5000       -- wait up to 5s on lock contention instead of failing
cache_size    = -8000      -- 8 MB page cache
```

#### Write Cost Model

With WAL + `synchronous = NORMAL`, transaction commits append to the WAL file and return immediately — no fsync, microsecond-level. The expensive disk I/O only happens during periodic checkpoints.

This means:
- **Status changes are free.** Single UPDATEs that just append to WAL. Write every state transition immediately.
- **Streaming text is batched.** Token-level writes would create hundreds of transactions per second. Instead: accumulate in memory, flush to DB every ~500ms.

#### Crash Safety

The DB is always consistent. WAL is append-only, so partial writes cannot corrupt it. The only risk with `synchronous = NORMAL` is that on a **power failure** (not an app crash — actual power loss), the last few transactions since the most recent checkpoint may be lost. For a desktop app, losing the last ~1 second of streaming text during a power outage is acceptable.

#### Core Tables

- `blocks` — primary conversational unit (id, role, block_type, created_at). Rows may or may not have junction entries; see "detached blocks" below.
- `conversation_blocks` — junction table enabling forking (block can belong to multiple conversations via multiple junction rows). `ON DELETE CASCADE` on conversation_id — removing a conversation sweeps its junction rows but not the underlying blocks.
- `block_text`, `block_quote`, `block_code`, `block_tool_call`, `block_tool_result`, `block_thinking` — type-specific content tables
- `conversations` — with parent_id for forking, model_id, search_provider_key
- `code_executions` — status derived from exit_code: IS NULL = pending, = 0 = success, > 0 = failed

**Detached blocks.** A block row with no `conversation_blocks` entry. Reachable only through another block's id reference (e.g. a quote's `start_block_id` / `end_block_id`). Conversation-level cascade cannot touch it; GC collects blocks that are unreferenced *and* unjunctioned. Used by `NewThread` forks to preserve quote targets independent of the source conversation's lifetime.

---

## Runtime Architecture

### Actor Model

Every runtime concern is an **entity** (actor) that owns its own state and behavior. No bags of free functions that pass IDs around — entities have methods and manage their lifecycle internally.

- **ConversationActor** — a thin event handler. Receives mailbox events (DraftPromoted, BlocksAppended, InterruptRequested, Unlatch) and mutates data (DB writes, signal updates). Does NOT drive turns — that's the scheduler's job. Processes events sequentially from its mailbox, so no mutexes needed for internal state.
- **Reactive scheduler** — a per-conversation `reactive!` loop spawned alongside the actor. Watches data (latch signal, turn-active signal, SQLite changes) and drives turns + code execution automatically. Owns the Deno runtime and abort handle.
- **No global conversation registry.** No `HashMap<i64, Conversation>` behind a `Mutex`. The reactor maintains a lightweight routing table (`HashMap<i64, Sender>`) to dispatch events to the right mailbox. This is internal to the reactor, not a shared global.

### IPC = Pure Intent

Tauri IPC commands are **dumb pipes**. They translate frontend actions into bus events and return. No business logic, no store calls, no guards, no spawning.

- `promote_draft` → `bus.send(DraftPromoted { conversation_id })`
- `append_user_message` → `bus.send(BlocksAppended { conversation_id, blocks })`
- `interrupt_conversation` → `bus.send(InterruptRequested { conversation_id })`
- `unlatch_conversation` → `bus.send(UnlatchRequested { conversation_id })`

The frontend sends **intent**, not **actions**. The conversation actor handles the DB mutations. The scheduler reacts to the data change and drives the turn. The IPC layer never touches actors or schedulers directly.

### Reactive Event Pipeline (Lattice)

The event pipeline has two layers: events for intent propagation, and data-driven reactivity for scheduling.

- **EventBus** — dual fan-out to frontend (IPC) and backend (broadcast). Events are typed variants on `BusEvent`. Used for intent (DraftPromoted, InterruptRequested) and notifications (TurnFinished, StreamDone).
- **Reactor** — subscribes to the bus, routes events to conversation mailboxes by `conversation_id`. Spawns conversation actors on first event. Does not contain business logic — it dispatches.
- **ConversationActor event loop** — processes mailbox events sequentially. Handlers mutate data: promote draft in DB, insert user blocks, set latch signal, abort turn via shared handle. Handlers **never** start turns, spawn tasks, or call scheduling logic.
- **Reactive scheduler** — watches data changes, not events. When the DB changes (via SQLite `update_hook`), the scheduler wakes, checks for work (undelivered blocks, pending code executions), and acts.
- **Data flow**: `DraftPromoted → actor promotes draft in DB → SQLite hook fires → scheduler wakes → sees undelivered blocks → starts turn`. The actor and scheduler are decoupled — the actor writes data, the scheduler reads it.
- **MCP** — pure stateless transport. Translates HTTP JSON-RPC into a DB row + bus event. Does not know what happens after.

### Reactive Scheduler — Data-Driven Turn Lifecycle

The turn system is **always running**. There is no imperative `start_turn()` — the scheduler watches data and acts when conditions align.

#### The reactive approach

Inspired by Solid.js fine-grained reactivity. The scheduler is a `reactive!` loop that tracks dependencies and re-runs when any dependency changes. Each unlatched tick drives the block-agency ratchet (`docs/block-agency.md` §3–§4): the processed cursor walks the ledger forward calling every block's `run()`, and the frontier gate fires iff the cursor drains to a model-owed tail:

```rust
reactive! {
    let latched = read_latched.get();       // Signal<bool> — auto-tracked
    db_changes.react();                     // DeferSignal — explicit dependency

    if !latched {
        let outcome = ratchet::drive(&ctx).await?;   // cursor drive, §3
        if outcome.owes_turn {                       // frontier gate, §4
            blocks_ready.send(());
        }
    }
}
```

Two data sources, unconditionally tracked every iteration:
1. **`latched: Signal<bool>`** — when true, the scheduler short-circuits (yields). Set to false by the unlatch handler.
2. **`db_changes: DeferSignal`** — fires when SQLite's `update_hook` detects writes to `blocks`, `conversation_blocks`, or `code_executions` tables.

The scheduler doesn't care WHO wrote the data or WHY. It drives the ratchet and signals the actor when the frontier owes a turn. The provider actor is idempotent — it ignores `BlocksReady` if already streaming. Adding a new trigger is free — any code path that writes to the blocks table automatically wakes the scheduler. The scheduler is the **single ratchet driver** per conversation; the state broadcaster consumes its published `Outcome` (`work_due = owes_turn || parked`) instead of deriving state itself.

#### Reactivity primitives

- **`Signal<T>`** via `create_signal(initial)` — returns `(ReadSignal<T>, WriteSignal<T>)`. The read side auto-tracks when called inside a `reactive!` body. The write side wakes all subscribers.
- **`DeferSignal`** — for external change sources (SQLite hooks, timers, OS signals). Created with a setup closure that receives a trigger function. Call `.react()` inside `reactive!` to declare a dependency.
- **`ChangeLog`** — combines DeferSignal with payload buffer. Buffers `ChangeEvent { action, table, rowid }` from SQLite's update_hook. `drain()` returns accumulated changes + subscribes.
- **`reactive!` macro** — infinite loop: run body with scope tracking → await any tracked dependency to fire → re-run.

#### SQLite `update_hook` bridge

The `Store` has a `changes: ChangeLog` field wired to rusqlite's `update_hook`. The hook fires synchronously inside each SQL write operation. It buffers the change event and wakes subscribers via `Notify::notify_one()`.

The hook filters by table name — only `blocks`, `conversation_blocks`, and `code_executions` trigger the signal. Title updates, config changes, etc. do not cause unnecessary scheduler wakeups.

#### Architecture invariants

- **Event handlers NEVER start turns.** They mutate data. The scheduler reacts.
- **The scheduler NEVER processes events.** It reads data. The actor processes events.
- **No imperative `start_turn()`.** If you find yourself writing one, the data model is wrong.
- **Both deps are tracked unconditionally** — even when short-circuiting on latched. This ensures the scheduler wakes on ANY relevant change.
- **The provider actor is idempotent.** `BlocksReady` while already streaming is silently ignored — no duplicate turns.
- **The model-turn decision is a forward frontier read.** A backward latest-ask scan (any "latest unanswered block" heuristic) is a known bug class: with parallel tool calls resolving staggered, it green-lights a turn off a later sibling's result while an earlier call still dangles (`docs/block-agency.md` §4).

### Block Agency

`docs/block-agency.md` is the governing document for the block-agency layer: the `Agency` trait (every block kind answers *who owes my next move? do my own work; am I done?* from its own module — the machinery never branches on a block type), the processed cursor and frontier gate (§3–§4), the redispatch walk (§7 step 3, riding each unlatched tick ungated by the model-turn axis), permission gating (§7: approval request/decision blocks, the runner chokepoint, denial resolving the call with a tool error), and the block-owned projection into the neutral layer (§9: the sibling `Projection` trait — the block owns WHAT it says to the model; `llm/render.rs` owns only grouping, message boundaries, and the Parts-vs-Text policy; neutral→wire stays the `ProviderModule`'s per "Two Representation Layers Per Block"). Read it before touching orchestration, tool driving, or block→neutral rendering.

### Code Execution Runtime

Deno-based code execution is **pure compute** — the Deno process has no direct filesystem access. All host interaction (fs, shell, store, http) goes through the SDK proxy, which routes back to Rust. Ronna mediates all access.

- Code must use `return` to output a value. The harness wraps code in an `AsyncFunction` and returns the result.
- Results are stored in `code_executions` table. Status is derived from data: `exit_code IS NULL` = pending, `= 0` = success, `> 0` = failed. No status column.
- The Deno runtime is owned by the **tool execution pipeline** (spawned alongside the ConversationActor via `tools::spawn_pipeline`). It is lazily spawned on first code execution and killed when the pipeline tasks are aborted (actor shutdown).

#### Tool Call Lifecycle

Tool calls are tracked entirely via blocks:
- `tool_call` block exists → pending
- `tool_result` block exists (same tool_call_id) → success
- `tool_error` block exists (same tool_call_id) → failure

The pickup decision lives ON the block (`docs/block-agency.md` §6.1): an unresolved call's `run()` emits a `ToolCallReady` wakeup — once at insert (the live-tail drive at EVERY insert site — the ingestion path for HTTP providers, the actor's ToolCallReceived handling for subprocess providers — which is what keeps parallel sibling calls parallel; the drive honors the latch: latched, the block is recorded and nothing acts) and again on every cursor re-drive (the recovery/retry path). The **tool runner** subscribes and re-derives from the ledger: events carry IDs, never payloads-as-truth, and a call whose result/error already follows it is a no-op (**ledger-keyed idempotency** — the property that collapses live-tail, cursor re-drives, and walk unwinds into exactly one execution). The runner is the single place a tool body executes, and therefore the single §7 enforcement chokepoint: a gated tool's body runs only when an approval request exists for the call AND an approved decision covers it, so no emitter path — stale wakeup, re-drive, redispatch — can route around the permission check.

#### In-Flight Tracking

A global `IN_FLIGHT` static tracks tool calls being executed per conversation (`HashMap<i64, HashSet<String>>`) — the runner's **in-process concurrency guard**: a wakeup can re-arrive before the result row commits (async handlers stay marked until their backing system writes the result). It is an optimization guard; the ledger check above is the correctness guard.

- `try_mark_in_flight(conv_id, tool_call_id)` — atomically check-and-mark, returns false if already in-flight
- `clear_in_flight(conv_id, tool_call_id)` — clear status after completion

---

## Resolved Design Questions

### Personality/Tone System

**Skipped for v1.** Agents are tools, not characters. May revisit later.

### Model Execution

Ronna does **not run models** - it **calls them** via APIs. Two interfaces: OpenAI-compatible and Anthropic-compatible. This covers virtually all providers since most have adopted one of these two formats.

**Kimi for Coding** is an **OpenAI-compatible** provider with its own `KimiProvider` (it emulates the kimi-cli client: `X-Msh-*` headers, OpenAI chat-completions wire format at `https://api.kimi.com/coding/v1`). It authenticates via **OAuth device flow** against `auth.kimi.com` rather than a static API key, with rotating refresh tokens that must be persisted on every refresh. Thinking is preserved as `reasoning_content` via a Kimi-specific wire renderer. See `docs/providers.md` for the full provider and OAuth behavior.

### External Agent Runtime Integration (Future)

Ronna should be **extensible** to integrate with external agent runtimes like Claude Code's teammate functionality. In this model, Ronna handles orchestration and inter-agent communication, while the agent itself runs inside another tool. Not v1, but the architecture should not preclude it.

### Plugin/Extension API

**No.** No plugins, no hooks, no extension API. Ronna is opinionated and ships batteries-included. Users spend time shipping, not ricing their setup.

### Multi-User Collaboration

**v2.** Single human user for v1. Collaboration happens through git (shared `.ronna/` config). The architecture should not preclude multi-user sessions later.

### Merge Conflict Resolution

The **team lead or a dedicated merger agent** is responsible for merging worktrees back into main. Agents are well-suited for analyzing and resolving merge conflicts. The user approves the final merge.

### Application Mode

**One binary.** Primarily a desktop app (Tauri), but exposes CLI subcommands for automation and scripting (`ronna start`, `ronna status`, `ronna sessions`). Single instance only - cannot run multiple instances. The same instance supports **multiple windows** sharing state, allowing different workspaces/projects side by side.

### Worktree Storage

`$XDG_DATA_HOME/ronna/worktrees/<project-hash>/<session-name>/` (via the `Platform` trait, Linux-only for now).

## Provider Bus Architecture

### Turns Don't Exist

Turns are not a first-class concept in Ronna. There is no "start turn", no "end turn", no turn ID, no turn lifecycle. Turns are just a symptom of the request-response pattern. The reality is simpler:

- Blocks appear in the DB (user blocks, tool result blocks)
- The provider needs to know about new blocks
- The provider emits events that become blocks
- That's it

### The Provider Channel

Each provider conversation gets a **bidirectional channel** — no procedural calling, no imperative waiting. Just events, asynchronous, possibly out of order, handled by IDs.

**Outbound (to provider):** "here are new blocks for conversation X"

```rust
enum ProviderRequest {
    BlocksAvailable { ctx: StreamContext },
    Interrupt,
}
```

**Inbound (from provider):** stream events that become blocks. No wrapper needed. The provider emits `StreamEvent`s. The ingestion side persists them as blocks.

### The Cycle

**blocks → provider → events → blocks → provider → ...**

The scheduler detects unanswered blocks. It doesn't "start a turn." It tells the provider "there are blocks you haven't seen yet." The provider decides what to do — maybe it streams a response, maybe it doesn't.

`MessageEnd` from the provider isn't "turn complete" — it's just "I'm done emitting blocks for now." Which creates blocks in the DB. Which might trigger more work (tool calls → tool results → more unanswered blocks → provider gets notified again).

### Provider Binding

Each provider module exposes a `bind()` method that returns a channel pair:

```rust
fn bind(&self, conversation_id: i64, config: Value)
    -> (ProviderTx, ProviderRx);
```

The ConversationActor holds the sender + receiver (lazy bind on first blocks-ready signal). The provider spawns whatever it needs internally — for HTTP providers, a `run_http_bind_loop`; for Claude Code, a flat `run_bind_loop` managing the subprocess.

### Model Selection

`ProviderRequest::Stream` carries a `ModelSelector`:

```rust
pub enum ModelSelector {
    Specific(String),  // use this exact model
    Lightweight,       // provider picks its cheapest model internally
}
```

The conversation actor sends `Specific(conv.model.external_id)`. The metadata actor sends `Lightweight`. Each provider resolves `Lightweight` to its own cheap model (Haiku for Anthropic, GPT-5 Nano for OpenAI, etc.) — the caller never knows or cares which model that maps to.

### Reasoning Effort

Reasoning/thinking effort is **per-conversation, model-scoped, and provider-translated**. Three layers:

**1. Capability — extracted from the model definition, never hardcoded.** A closed enum `ReasoningLevel { Off, Auto, Minimal, Low, Medium, High, XHigh, Max }` is the canonical vocabulary. Each provider reports the subset a model supports via its `list_models()` pass — riding on `ModelInfo`/`ModelEntry` (`ReasoningCapability`), so no second fetch and no separate command:

- **Anthropic** — live from `/v1/models` `capabilities.effort.*` + `thinking.types.adaptive` (→ `Auto`). Fully self-describing.
- **OpenRouter** — from each model's `supported_parameters` (has `reasoning`/`reasoning_effort` → offers `Low/Medium/High`; OpenRouter nearest-matches server-side).
- **OpenAI** — a normalized base-slug map (the models endpoint carries no capability data): `gpt-5.4`/`gpt-5.5` add `XHigh`; other `gpt-5` standard tiers; o-series `Low/Medium/High`.
- **Kimi** — from `supports_thinking_type` (`only` → tiers, `both` → tiers+`Off`, `no` → none).
- **Claude Code** — none (the CLI manages its own reasoning).

The capability is **transport-only**: carried by the live `list_all_models` path, never persisted (it's live, version-dependent). Persisted recents/frequents leave it empty; the picker enriches from the live catalog by `external_id`.

**2. Persistence — a `reasoning` column on `conversations`** (nullable; NULL = defer to the provider's own default). Set at create and carried through fork exactly like `model_id`/`search_provider_key`. Changing reasoning on an existing conversation **forks** it — consistent with model/search switches.

**3. Translation — each provider maps the enum to its own API param via exhaustive match.** `ProviderRequest::Stream` and `CompletionRequest` carry `Option<ReasoningLevel>`; the provider request builder translates:

- **Anthropic** → `thinking: { type: "adaptive" }` + top-level `effort` (Opus 4.7+ reject manual `budget_tokens`). `Auto` = adaptive, no effort.
- **OpenAI** (Responses API) → nested `reasoning: { effort }` object (`minimal`…`xhigh`) — see `docs/reasoning-subsystem.md` §5.1.
- **OpenRouter** (chat base) → top-level `reasoning_effort` string (`minimal`…`xhigh`).
- **Kimi** → `thinking: { type: enabled/disabled }` + `reasoning_effort` (`minimal`→`low`, `xhigh`/`max`→`high`).

The enum makes the canonical set a closed contract: a provider that forgets to handle a new level fails to compile, never silently drops it.

### Event Ingestion

A per-conversation ingestion reader spawns alongside the bind. It reads `ProviderResponse`s from the channel, persists streaming blocks to DB, and bridges status/completion signals to the `EventBus`.

### What Was Eliminated

- `ProviderModule::stream()` — replaced by `bind()` channel pair (legacy kept for reference)
- `ProviderBus` broadcast — replaced by direct channels
- `provider_actor.rs` — dissolved into the ConversationActor's lazy bind
- `ProviderEvent` enum — replaced by `ProviderResponse`
- `cheapest_model()` on the trait — replaced by `ModelSelector::Lightweight`
- `TitleActor` — replaced by metadata architecture

## IPC Command Pattern

### Principle

Tauri commands are **thin IPC boundaries**. They perform the critical write (DB save), return success/failure to the caller, then emit a bus event. All side effects are reactive — driven by listeners, never inline in the command.

### Command Categories

1. **Mutations** — write to DB, return `Result<(), String>`, emit notification
2. **Queries** — read from DB/registry, return data. Triggered by bus events or on mount.
3. **Intents** — emit a bus event, return immediately (e.g. `interrupt_conversation`)

### Rules

- **Commands never return data from mutations.** The caller gets Ok/Err. Data is fetched separately via query commands, triggered by the bus notification.
- **Side effects are reactive.** If saving a provider should rebuild virtual search providers, the rebuild is a reactor that listens for `ProvidersChanged` — not code inline in the save command.
- **Notifications chain.** `ProvidersChanged` → virtual search rebuild reactor → `SearchProvidersChanged` → frontend reloads search list. Each concern reacts to what it cares about.

### Flow

```
Frontend                    Backend                     Bus
   │                           │                          │
   ├─ save_provider(data) ────►│                          │
   │                           ├─ save to DB              │
   │                           ├─ save config             │
   │◄─ Ok(()) ─────────────────┤                          │
   │                           ├─ emit ProvidersChanged ─►│
   │                           │                          │
   │  (reactor)                │  rebuild virtual search  │
   │                           ├─ emit SearchChanged ────►│
   │                           │                          │
   │◄─ ProvidersChanged ───────────────────────────────────┤
   ├─ reload provider list     │                          │
   │◄─ SearchChanged ─────────────────────────────────────┤
   ├─ reload search list       │                          │
```

### Why

- No stale data — the bus is the single notification path
- No manual refresh — components react to events, not lifecycle hooks
- No coupling between concerns — the provider command doesn't know search exists
- Consistent with the chat architecture (blocks → events → UI updates)

## Content Pipeline Architecture

### Problem

Web content (HTML, PDF, plain text) needs to be fetched, identified by MIME type, converted to text, and processed (searched, streamed). Previously this was procedural: HEAD for metadata → eager download → sync handler selection → batch processing. This caused:

- **Wrong MIME**: HEAD responses can lie about Content-Type (e.g. `text/html` for a PDF). The real type only comes from the GET response.
- **Eager download**: `web.fetch` downloaded the entire file (even 6 GB ISOs) before returning.
- **Sync bottleneck**: `spawn_blocking` + `SyncFileReader` forced everything into a rigid sync pipeline. MIME resolution required hacky "probe reads."
- **Batch results**: `findSnippets` collected all results before returning, no streaming.

### Design: Pull-Based Content Pipeline

The pipeline is **demand-driven with backpressure**. Nothing downloads until the consumer asks. Data flows forward only as much as requested.

**Flow (backpressure, outside-in):**

```
Deno asks for next snippet
  → content pipeline needs text to search
    → needs MIME handler (completable slot, unfulfilled)
      → MIME resolver asks FileHandle to stream
        → FileHandle sends GET, awaits headers ONLY
        → returns (headers, open body stream)
      → resolver picks handler from Content-Type, fills the slot
    → pipeline has handler + open stream
    → asks handler for text chunk
      → handler reads bytes from the open stream (pulls from HTTP body)
      → bytes tee'd to disk as they pass through (write-through cache)
      → handler produces text
    → pipeline searches text for snippet match
  → snippet returned to Deno
  → Deno asks for next → cycle repeats
  → Deno drops iterator → handler closes → stream closes → connection closes
```

**Key properties:**

- **`web.fetch`** does HEAD only — returns metadata (provisional MIME, Content-Length) without downloading. This is for the SDK to inspect page properties.
- **Content access** (`findSnippets`, `page.text()`) triggers the actual GET. Headers resolve the real MIME. The body stream stays open.
- **MIME handler selected after GET headers arrive**, not from HEAD. The GET response is the single source of truth for Content-Type.
- **Backpressure end-to-end**: Deno → snippet search → MIME handler → HTTP body stream. Only requested bytes are transferred and cached to disk.
- **Async iterators**: `findSnippets` and `page.text()` return async iterators (Subscriptions), same pattern as `web.search`. Results stream to Deno as they're found.
- **Drop = cleanup**: when the Deno async iterator is dropped, the MIME handler closes, the body stream closes, the HTTP connection closes. No leaked resources.
- **Disk cache is write-through**: bytes pass through to the handler AND are written to disk. Subsequent reads of the same content hit disk. The FileStore is a cache, not a staging area.

### Layers

| Layer | Responsibility | Knows about |
|-------|---------------|-------------|
| **FileStore** | HTTP requests, disk I/O, sparse files, chunk tracking | Bytes, ranges, headers |
| **MIME Handler** | Content conversion (HTML→markdown, PDF→text, plain passthrough) | A `Read` stream + its MIME type |
| **Content Pipeline** | Connects FileStore to MIME handlers, resolves handler from GET headers | Both layers, but as a thin coordinator |
| **Proxy** | Exposes SDK methods, creates Subscriptions | Content pipeline output only |
| **Deno SDK** | Async iteration, user-facing API | Snippets, text chunks |

### Rules

- **No eager downloads.** `web.fetch` never downloads the body. Content access methods trigger the GET.
- **No sync bottlenecks.** Content processing is async. Sync libraries (unpdf, html_to_markdown) run in their own threads/tasks and produce through async channels.
- **HEAD is metadata, GET is content.** HEAD gives Content-Length for UI display (file size). GET gives Content-Type for handler selection + the body stream.
- **The stream owns the connection.** The HTTP response body stream stays open as long as the handler is reading. Backpressure propagates to the TCP connection.
- **MIME handlers are stateless.** Given a MIME type and a reader, they produce text. They don't know about downloads, caching, or the SDK.

## Fork Architecture

Conversations branch by creating a new conversation row with an optional `parent_id` and selectively copying junction rows from the source. The challenge is preserving semantic correctness across three structurally different fork shapes without leaking into imperative orchestration across multiple store calls.

### Role-Contiguous User Message Groups

A "user message" is not one block — it's every block a user submitted in a single turn. The composer can emit multiple `InputBlock`s (text + quote + text) that land as sibling rows in `blocks`, all with `role = user`, all created in sequence. The visual message bubble spans the whole group.

Fork operations target the group, not a single block. The frontend passes any `block_id` inside the group; the store walks blocks in conversation order and finds the role-contiguous window containing the anchor. That window is the unit of work.

### Three Continuation Modes

Forks come in three shapes, expressed as a typed `Continuation` enum in `store/conversations.rs`:

```rust
pub enum Continuation {
    Rerun,                    // share the group as-is, regenerate assistant response
    Edit(Vec<InputBlock>),    // replace the group with edited content
    NewThread,                // detach from parent; deep-copy the group
}
```

Each case has distinct copy semantics:

| Mode | Parent | Group | Prefix |
|------|--------|-------|--------|
| Rerun | source | junction copy (shared rows) | junction copy up to and including group end |
| Edit | source | newly-inserted `InputBlock`s | junction copy strictly before group start |
| NewThread | none | deep-copied rows + system prompt | — |

Rerun and Edit share the underlying block rows with the source by adding junction rows — the blocks themselves are unmodified. NewThread produces a parentless conversation with fully independent rows; deleting the source cannot disturb it.

### Single-Transaction Atomicity

The entire fork runs in one SQL transaction inside `Store::fork_continuation`. The scheduler's `update_hook` observer sees one batched change and wakes exactly once on the final shape — no half-created conversations, no interleaved actors, no orchestration spanning multiple store calls.

The IPC command (`fork_and_send`) is a thin adapter that maps frontend arguments onto `Continuation` + `ModelOverride` and invokes the single store method. Frontend callers are fire-and-forget; `ConversationCreated` and `ConversationsChanged` bus events drive the UI forward.

### Detached Blocks

Quote blocks reference other blocks by id (`start_block_id`, `end_block_id`) and are resolved at render time — the quoted text is never inlined at insert. A `NewThread` fork can inherit a quote whose target block lives in the source conversation. If the source is later deleted, the target's junction cascade removes the underlying row, leaving the fork's quote pointing at nothing.

**Detached blocks** solve this: a row in `blocks` with no entry in `conversation_blocks`. Reachable only through another block's id reference, immune to conversation-level cascade. `NewThread` deep-copies every block the group's quotes touch as detached rows; the fork's quotes survive regardless of what happens to the source. GC reclaims them only when both junction and reference counts reach zero.

### Abstraction Layer

Cloning blocks requires type-aware traversal — each content table has different columns. Two abstractions keep cloning legible:

- **`BlockContent`** (`store/block_content.rs`) — a typed enum (`Text`, `Quote`, `Code`, …) capturing the content row of a single block. Methods: `read(conn, block_id, block_type)`, `write(conn, new_block_id)`, `remap(&HashMap<i64, i64>)`. The remap rewrites internal block-id references; only `Quote` carries any today.

- **`BlockCloner`** (`store/block_cloner.rs`) — deep-copies blocks while accumulating a source→destination id remap. `clone_linked(src, dst_conv)` clones and links via junction; `clone_detached(src)` clones with no junction entry. Quote targets are cloned first so the remap is populated before the group's quote blocks are cloned with rewritten references.

The orchestrator (`deep_copy_group_into`) reads like an outline — a handful of lines rather than hundreds of per-type SQL. New block types are modelled by extending one enum.

### ConversationsChanged Watcher

Any insert/update/delete on the `conversations` table triggers a `ConversationsChanged` bus event via `spawn_conversations_watcher`. The frontend refetches its list reactively — no imperative list mutations, no race between mutation and bus delivery. Combined with `watch(activeConversationId)` that lazy-loads blocks and branch points on switch, the frontend holds no orchestration state for conversation selection.
## Client-Server Architecture

**Accepted 2026-07-12 — governed in full by `docs/client-server.md`.**

Ronna moves from a Tauri monolith to client-server: a headless `ronna` server
(axum) owns everything — block ledger, agency ratchet, providers, worktrees,
sandbox, SQLite — serving the Vue SPA over HTTP and a typed WebSocket (RPC +
one ordered push bus) to N attached clients. Clients attach by snapshot +
subscribe-from-cursor, the same replay model the ledger already guarantees.
The desktop app becomes a thin Electron shell (tray, global summon shortcut,
auto-update, sidecar lifecycle via stdin bootstrap) with zero application
logic; the browser is a first-class client from the transport swap onward.
Localhost lockfile+token auth first; LAN/bearer rides a per-connection auth
policy seam later. Remoteness is a client-side connection concern — the
server is never split. Tauri is retired after the shell lands; cef-rs/Servo
are the watch-list for an eventual all-Rust shell swap, made cheap by the
no-logic-in-shell rule.

This supersedes the Tauri-era "one binary" identity: the `ronna` server/CLI
binary is the one canonical binary; the Electron app is packaging around it.
