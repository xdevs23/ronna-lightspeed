# Ronna Lightspeed - Design Decisions

## 1. Identity

- **Official name**: Ronna Lightspeed
- **Short name / CLI command**: `ronna`
- **Etymology**: Ronna is the SI prefix for 10^27 (one octillion), the largest named metric prefix after yotta. "We ship at a scale beyond what anyone else has named."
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

## 11. Resolved Design Questions

### Personality/Tone System

**Skipped for v1.** Agents are tools, not characters. May revisit later.

### Model Execution

Ronna does **not run models** - it **calls them** via APIs. Two interfaces: OpenAI-compatible and Anthropic-compatible. This covers virtually all providers since most have adopted one of these two formats.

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

### Actor Model

Every runtime concern is an **entity** (actor) that owns its own state and behavior. No bags of free functions that pass IDs around — entities have methods and manage their lifecycle internally.

- **ConversationActor** — a thin event handler. Receives mailbox events (DraftPromoted, MessageAppended, InterruptRequested, Unlatch) and mutates data (DB writes, signal updates). Does NOT drive turns — that's the scheduler's job. Processes events sequentially from its mailbox, so no mutexes needed for internal state.
- **Reactive scheduler** — a per-conversation `reactive!` loop spawned alongside the actor. Watches data (latch signal, turn-active signal, SQLite changes) and drives turns + code execution automatically. Owns the Deno runtime and abort handle. See "Reactive Scheduler" below.
- **No global conversation registry.** No `HashMap<i64, Conversation>` behind a `Mutex`. No `with()` accessor. The reactor maintains a lightweight routing table (`HashMap<i64, Sender>`) to dispatch events to the right mailbox. This is internal to the reactor, not a shared global.

### IPC = Pure Intent

Tauri IPC commands are **dumb pipes**. They translate frontend actions into bus events and return. No business logic, no store calls, no guards, no spawning.

- `promote_draft` → `bus.send(DraftPromoted { conversation_id })`
- `append_user_message` → `bus.send(MessageAppended { conversation_id, blocks })`
- `interrupt_conversation` → `bus.send(InterruptRequested { conversation_id })`
- `unlatch_conversation` → `bus.send(UnlatchRequested { conversation_id })`

The frontend sends **intent**, not **actions**. The conversation actor handles the DB mutations. The scheduler reacts to the data change and drives the turn. The IPC layer never touches actors or schedulers directly.

### Reactive Event Pipeline (Lattice)

The event pipeline has two layers: events for intent propagation, and data-driven reactivity for scheduling.

- **EventBus** — dual fan-out to frontend (IPC) and backend (broadcast). Events are typed variants on `BusEvent`. Used for intent (DraftPromoted, InterruptRequested) and notifications (TurnFinished, StreamDone).
- **Reactor** — subscribes to the bus, routes events to conversation mailboxes by `conversation_id`. Spawns conversation actors on first event. Does not contain business logic — it dispatches.
- **ConversationActor event loop** — processes mailbox events sequentially. Handlers mutate data: promote draft in DB, insert user message, set latch signal, abort turn via shared handle. Handlers **never** start turns, spawn tasks, or call scheduling logic.
- **Reactive scheduler** — watches data changes, not events. When the DB changes (via SQLite `update_hook`), the scheduler wakes, checks for work (undelivered messages, pending code executions), and acts. See "Reactive Scheduler" below.
- **Data flow**: `DraftPromoted → actor promotes draft in DB → SQLite hook fires → scheduler wakes → sees undelivered messages → starts turn`. The actor and scheduler are decoupled — the actor writes data, the scheduler reads it.
- **MCP** — pure stateless transport. Translates HTTP JSON-RPC into a DB row + bus event. Does not know what happens after.

### Reactive Scheduler — Data-Driven Turn Lifecycle

The turn system is **always running**. There is no imperative `start_turn()` — the scheduler watches data and acts when conditions align.

#### The problem with imperative turn kickoff

The old design had `start_turn()` called from event handlers: `handle_draft_promoted`, `handle_message_appended`, `handle_unlatch`, `execute_pending_code`. Each call site was a potential bug — miss one and turns silently stop. Adding new triggers required finding every call site. The unlatch handler had to check for crash-recovery messages and call `start_turn()` itself, mixing concerns.

#### The reactive approach

Inspired by Solid.js fine-grained reactivity. The scheduler is a `reactive!` loop that tracks dependencies and re-runs when any dependency changes:

```rust
reactive! {
    let latched = read_latched.get();       // Signal<bool> — auto-tracked
    let active = read_turn_active.get();    // Signal<bool> — auto-tracked
    db_changes.react();                     // DeferSignal — explicit dependency

    if !latched && !active {
        run_pending_code(conv_id, &app, &mut deno).await;
        schedule_turn(conv_id, &app, &abort_handle, &write_active);
    }
}
```

Three data sources, unconditionally tracked every iteration:
1. **`latched: Signal<bool>`** — when true, the scheduler short-circuits (yields). Set to false by the unlatch handler.
2. **`turn_active: Signal<bool>`** — when true, a turn is already running. Set to true when a turn spawns, set to false by the completion watcher.
3. **`db_changes: DeferSignal`** — fires when SQLite's `update_hook` detects writes to `messages`, `chat_messages`, or `code_executions` tables.

The scheduler doesn't care WHO wrote the data or WHY. It just sees the current state and decides what to do. Adding a new trigger is free — any code path that writes to the messages table automatically wakes the scheduler.

#### Reactivity primitives (`src/reactivity.rs`)

- **`Signal<T>`** via `create_signal(initial)` — returns `(ReadSignal<T>, WriteSignal<T>)`. The read side auto-tracks when called inside a `reactive!` body. The write side wakes all subscribers.
- **`DeferSignal`** — for external change sources (SQLite hooks, timers, OS signals). Created with a setup closure that receives a trigger function. Call `.react()` inside `reactive!` to declare a dependency.
- **`reactive!` macro** — infinite loop: run body with scope tracking → await any tracked dependency to fire → re-run. Uses `tokio::task_local` for scope propagation and `Weak<Notify>` subscriber lists for automatic cleanup.
- **Module naming**: the module is `reactivity` (not `reactive`) because `reactive!` is a `#[macro_export]` macro at the crate root. Same-name module and macro cause resolution conflicts in Rust.

#### SQLite `update_hook` bridge

The `Store` has a `changes: DeferSignal` field wired to rusqlite's `update_hook`. The hook fires synchronously inside each SQL write operation. It calls the DeferSignal trigger, which wakes subscribers via `Notify::notify_one()` (stores a permit, so signals between the reactive body finishing and the await are not lost).

The hook filters by table name — only `messages`, `chat_messages`, and `code_executions` trigger the signal. Title updates, config changes, etc. do not cause unnecessary scheduler wakeups.

rusqlite requires the `hooks` feature for `update_hook`.

#### Completion watcher

When the scheduler starts a turn, it spawns a completion watcher task that:
1. Awaits the turn's `JoinHandle`
2. Maps the result to `TurnOutcome` (Complete, ToolUse, MaxTokens, Interrupted, Error)
3. If interrupted: finalizes the partial assistant message (marks complete, emits StreamDone)
4. Emits `TurnFinished` on the bus (for TitleActor and frontend)
5. Clears the shared `AbortHandle`
6. Sets `turn_active = false` — wakes the scheduler for the next iteration

#### Architecture invariants

- **Event handlers NEVER start turns.** They mutate data. The scheduler reacts.
- **The scheduler NEVER processes events.** It reads data. The actor processes events.
- **No imperative `start_turn()`.** If you find yourself writing one, the data model is wrong.
- **All three deps are tracked unconditionally** — even when short-circuiting on latched or active. This ensures the scheduler wakes on ANY relevant change.
- **Code execution is inline in the scheduler body** — it runs before checking for undelivered messages. The DB write from inserting the result message triggers the scheduler's next iteration, which sees the undelivered message and starts a turn.

### Code Execution Runtime

Deno-based code execution is **pure compute** — the Deno process has no direct filesystem access. All host interaction (fs, shell, store, http) goes through the SDK proxy, which routes back to Rust. Ronna mediates all access.

- Code must return a JSON-serializable value. The harness wraps returns through `JSON.stringify()`.
- Results are stored in `code_executions` table. Status is derived from data: `exit_code IS NULL` = pending, `= 0` = success, `> 0` = failed. No status column.
- A message is created pointing to the CE row. The message carries `delivered_at` for crash-recovery redelivery tracking.
- The Deno runtime is owned by the **reactive scheduler** (not the ConversationActor). It is lazily spawned on first code execution and killed when the scheduler task is aborted (actor shutdown).
