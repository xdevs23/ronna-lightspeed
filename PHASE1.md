# Ronna Lightspeed - Implementation Plan

## Context

We're building Ronna Lightspeed, a multi-agent coding orchestration desktop app. All product decisions are documented in `DECISIONS.md`. The engineering personality and project context live in `SOUL.md`. This plan covers the full implementation from empty directory to working MVP.

The goal is a desktop app where users can start a session on a branch, define agent roles (team lead, developer, reviewer, etc.), and watch them collaborate via full-mesh structured JSON communication to build software - all sandboxed and isolated via git worktrees and bubblewrap.

## Technology Confirmed by Research

| Component | Choice | Key Detail |
|-----------|--------|------------|
| Desktop framework | Tauri v2 | Commands, events, channels for Rust↔JS communication |
| Frontend | Vue 3 + Tailwind 4 + Pinia | `<script setup>`, CSS-first `@import "tailwindcss"`, `@tailwindcss/vite` plugin |
| Components | shadcn-vue or Radix Vue | Unstyled primitives with Tailwind styling |
| Rust async | Tokio | Actor model per agent, mpsc channels, TaskTracker + CancellationToken |
| HTTP | reqwest | Connection pooling, reqwest-eventsource for SSE streaming |
| Git | git2-rs | Worktree operations via libgit2 bindings |
| Sandbox | bubblewrap (bwrap) | Invoked via tokio::process::Command |
| JSON validation | jsonschema crate | Compiled validators for structured agent communication |
| Observability | tracing crate | Structured logging with JSON output |
| Build | Nix flake | Reproducible devShell from day one |

---

## Phase 1: Foundation

Scaffold the project, establish the build system, and get a window on screen.

### 1.1 Nix Flake

Create `flake.nix` with a devShell providing:
- Rust toolchain (stable, with `cargo`, `rustc`, `rustfmt`, `clippy`)
- Node.js (LTS) + pnpm
- Tauri v2 system dependencies (webkit2gtk, libappindicator, etc.)
- Bubblewrap (`bwrap`)
- Git
- A `.envrc` for direnv integration

### 1.2 Tauri v2 + Vue 3 + Tailwind 4 Scaffold

- Initialize Tauri v2 project with Vue 3 frontend
- Set up Tailwind 4 with `@tailwindcss/vite` plugin (not PostCSS - Vite plugin is the v4 way)
- CSS entry: `@import "tailwindcss"` with `@theme` block for Ronna's design tokens
- Set up Pinia store skeleton
- Set up TypeScript strict mode
- Configure single-instance plugin (`tauri-plugin-single-instance`)
- Configure `tauri.conf.json` with app identifier `com.ronna.lightspeed`

### 1.3 Platform Trait

Create the `Platform` trait in Rust with 5 directory methods:

```
src-tauri/src/platform/
├── mod.rs          # Platform trait definition
└── linux.rs        # XDG implementation
```

- `config_dir()` → `$XDG_CONFIG_HOME/ronna/`
- `data_dir()` → `$XDG_DATA_HOME/ronna/`
- `state_dir()` → `$XDG_STATE_HOME/ronna/`
- `cache_dir()` → `$XDG_CACHE_HOME/ronna/`
- `runtime_dir()` → `$XDG_RUNTIME_DIR/ronna/`

Ensure all directories are created on first launch.

### 1.4 Verify

- `nix develop` drops into shell with all deps
- `pnpm tauri dev` opens a window with Vue + Tailwind rendering
- Platform directories are created on launch

---

## Phase 2: Core Engine - Ronna Lattice

Build the agent runtime and message bus. This is the heart of the system.

### 2.1 Action Schema

Define the JSON action schema that all agents use for tool calls and communication:

```
src-tauri/src/actions/
├── mod.rs          # Action enum, serialization
├── schema.rs       # JSON schema definitions + compiled validators
├── file.rs         # read_file, write_file, list_files, search_files
├── shell.rs        # execute_command
├── message.rs      # send_message, broadcast
└── context.rs      # query_context, update_context, search_context
```

Each action is a Rust enum variant with serde Serialize/Deserialize. Validated against JSON schema before execution.

### 2.2 Agent Runtime (Actor Model)

Each agent is a Tokio task running an actor loop:

```
src-tauri/src/agent/
├── mod.rs          # Agent struct, spawn logic
├── runtime.rs      # Agent actor loop (recv message → process → respond)
├── role.rs         # Role definition parsing (TOML)
└── types.rs        # AgentId, AgentMessage, AgentState enums
```

- Agent has: id, role, model config, mpsc receiver, handle to the Lattice
- Agent loop: receive message → call LLM → parse structured JSON response → execute actions → loop
- Graceful shutdown via `CancellationToken`
- Agent state tracked via `TaskTracker`

### 2.3 Ronna Lattice (Message Bus)

The full-mesh communication layer:

```
src-tauri/src/lattice/
├── mod.rs          # Lattice struct (owns all agent senders)
├── router.rs       # Message routing (direct, broadcast)
└── types.rs        # LatticeMessage, Envelope (from, to, payload, timestamp)
```

- Lattice holds a `HashMap<AgentId, mpsc::Sender<Envelope>>`
- `send(to, message)` → route to specific agent's channel
- `broadcast(message)` → send to all agents
- Messages are delivered immediately to the recipient's queue
- Lattice is managed state in Tauri (`app.manage()`)

### 2.4 Session Manager

Ties agents and worktrees together:

```
src-tauri/src/session/
├── mod.rs          # Session struct, lifecycle
├── manager.rs      # SessionManager (create, list, destroy sessions)
└── types.rs        # SessionId, SessionState, SessionConfig
```

- Session = a set of agents + a worktree + a Lattice instance
- SessionManager holds all active sessions
- Exposed as Tauri managed state

### 2.5 Verify

- Can create a session programmatically from Rust tests
- Agents can send messages to each other via the Lattice
- Messages arrive on the next recv() call (reactive)
- Graceful shutdown terminates all agents in a session

---

## Phase 3: LLM Integration

Connect agents to actual language models.

### 3.1 Provider Abstraction

```
src-tauri/src/llm/
├── mod.rs          # LlmProvider trait
├── openai.rs       # OpenAI-compatible implementation
├── anthropic.rs    # Anthropic-compatible implementation
├── types.rs        # Message, Role, ToolDefinition, ToolCall, StreamChunk
└── config.rs       # API key management, model config
```

`LlmProvider` trait:
- `async fn complete(&self, messages, tools, config) -> Result<Response>`
- `async fn complete_stream(&self, messages, tools, config) -> Result<impl Stream<Item=StreamChunk>>`

Both OpenAI and Anthropic implementations use reqwest with connection pooling. Streaming via reqwest-eventsource for SSE.

### 3.2 Tool Definitions

Convert the action schema into LLM tool definitions (function calling format). Each action becomes a tool the LLM can invoke. The JSON schema we defined in Phase 2 doubles as the tool parameter schema.

### 3.3 Agent ↔ LLM Loop

The core agent loop:
1. Receive task or message from Lattice
2. Build message history (system prompt + context + conversation)
3. Call LLM with tools
4. Parse structured JSON response (tool calls)
5. Validate against schema
6. Execute actions (file ops, shell, messages)
7. Feed results back to LLM
8. Repeat until LLM signals completion

### 3.4 API Key Management

Read from `$XDG_CONFIG_HOME/ronna/keys.toml`:

```toml
[openai]
api_key = "sk-..."
base_url = "https://api.openai.com/v1"  # optional, for proxies/local

[anthropic]
api_key = "sk-ant-..."
```

### 3.5 Verify

- Agent can call Claude/GPT and receive a response
- Streaming tokens arrive and can be forwarded to frontend via Tauri events
- Tool calls are parsed and validated against schema
- Agent can execute a simple task (e.g., "read a file and summarize it")

---

## Phase 4: Execution Environment

Git worktrees and sandboxing.

### 4.1 Worktree Manager

```
src-tauri/src/worktree/
├── mod.rs          # WorktreeManager
└── types.rs        # WorktreeInfo, WorktreePath
```

- Uses git2-rs for worktree operations
- `create(repo_path, branch, session_id)` → creates worktree in `$XDG_DATA_HOME/ronna/worktrees/<project-hash>/<session>/`
- `remove(session_id)` → prunes worktree
- `list(repo_path)` → lists active worktrees
- Project hash derived from canonical repo path

### 4.2 Bubblewrap Sandbox

```
src-tauri/src/sandbox/
├── mod.rs          # Sandbox struct, execute()
├── config.rs       # SandboxConfig (allowed paths, network, etc.)
└── escalation.rs   # EscalationRequest, approval flow
```

Default sandbox profile:
- `--ro-bind / /` (read-only root)
- `--dev /dev`, `--proc /proc`
- `--bind <worktree> <worktree>` (read-write worktree only)
- `--tmpfs /tmp`
- `--unshare-net` (no network by default)
- `--die-with-parent`
- `--new-session`

Escalation: agent requests additional access → Tauri event to frontend → user approves/denies → sandbox config updated for session.

### 4.3 Tool Execution

Wire up the action handlers from Phase 2 to actually execute inside the sandbox:
- `read_file` → read from worktree (direct, no sandbox needed)
- `write_file` → write to worktree (direct)
- `execute_command` → run via bwrap with sandbox config
- `send_message` → route through Lattice (no sandbox)

### 4.4 Verify

- Starting a session creates a worktree at the correct XDG path
- Commands run inside bwrap with only worktree writable
- Network is blocked by default
- Escalation flow works (request → event → approval → re-execution)
- Closing a session prunes the worktree

---

## Phase 5: Project Context - Ronna Context

### 5.1 Context Store

```
src-tauri/src/context/
├── mod.rs          # ContextStore
├── reader.rs       # Read/query context files
├── writer.rs       # Update/append context files
└── search.rs       # Full-text search across context
```

- Reads/writes `.ronna/context/*.md` files
- `query_context(topic)` → returns the relevant context file content
- `update_context(topic, content)` → appends or replaces content
- `search_context(query)` → simple substring/regex search across all context files

### 5.2 Role Definitions

Parse `.ronna/roles/*.toml` files into role configs:
- Name, count, model, authority level, system instructions, linked skills
- Validate on session start
- Roles determine how many agents to spawn and with what config

### 5.3 Skills Loader

```
src-tauri/src/skills/
├── mod.rs          # SkillsManager
├── loader.rs       # Load from .ronna/skills/
└── types.rs        # Skill definition
```

- Skills are TOML + optional script files in `.ronna/skills/`
- Linked to roles in role config
- Agents can `list_skills` and `load_skill` as tools
- Skill content injected into agent's system prompt when loaded

### 5.4 Project Init

`ronna init` command (CLI subcommand):
- Creates `.ronna/` directory structure
- Generates default `project.toml`
- Creates starter roles (team-lead, developer)
- Creates empty context files

### 5.5 Verify

- `ronna init` creates proper `.ronna/` structure
- Agents can query and update context during a session
- Role definitions are parsed and spawn correct number of agents
- Skills are loaded and injected into agent prompts

---

## Phase 6: Frontend

**Important**: Load the `frontend-design` skill before implementing any UI components. This skill provides design guidance for creating distinctive, production-grade interfaces. All UI work must go through the skill to ensure high design quality and avoid generic AI aesthetics.

Build the UI that ties everything together.

### 6.1 Layout & Navigation

```
src/
├── App.vue                 # Root layout
├── main.ts                 # Vue + Pinia + Tailwind entry
├── style.css               # @import "tailwindcss" + @theme
├── stores/
│   ├── sessions.ts         # Session state (Pinia)
│   ├── agents.ts           # Agent state per session
│   └── settings.ts         # User preferences, keys
├── components/
│   ├── layout/
│   │   ├── Sidebar.vue     # Project/session navigation
│   │   ├── TopBar.vue      # Session controls, branch picker
│   │   └── StatusBar.vue   # Connection status, active agents
│   ├── session/
│   │   ├── SessionView.vue     # Main session view
│   │   ├── AgentPanel.vue      # Agent activity feed
│   │   ├── MessageThread.vue   # Agent-to-agent conversation
│   │   ├── DiffView.vue        # Code diff review
│   │   └── EscalationModal.vue # Sandbox escalation prompts
│   ├── settings/
│   │   ├── KeysConfig.vue      # API key management
│   │   ├── RolesEditor.vue     # Role definition editor
│   │   └── SkillsManager.vue   # Skills configuration
│   └── shared/
│       ├── BranchPicker.vue    # Git branch selector
│       └── ModelSelector.vue   # Model picker per role
└── lib/
    ├── tauri.ts            # Typed invoke/listen wrappers
    └── types.ts            # Shared TypeScript types
```

### 6.2 Core Views

**Sidebar**: List of projects (detected from recent directories). Under each project, list of active sessions with branch name and agent count.

**Session View**: The main workspace. Shows:
- Agent activity feed (real-time, streaming via Tauri events)
- Agent mesh visualization (who's talking to whom)
- File changes (diff view)
- User input area (send instructions to team lead)

**Settings**: API keys, global preferences. Accessible from sidebar.

### 6.3 Tauri Bridge

Typed TypeScript wrappers around `invoke()` and `listen()`:

```typescript
// lib/tauri.ts
export const createSession = (config: SessionConfig) =>
  invoke<SessionId>('create_session', { config })

export const onAgentMessage = (cb: (msg: AgentMessage) => void) =>
  listen<AgentMessage>('agent-message', (e) => cb(e.payload))

export const onStreamChunk = (cb: (chunk: StreamChunk) => void) =>
  listen<StreamChunk>('stream-chunk', (e) => cb(e.payload))
```

### 6.4 Real-Time Updates

Use Tauri events (emitted from Rust) to push to frontend:
- `agent-message` → agent sent/received a message
- `agent-action` → agent executed a tool call
- `stream-chunk` → LLM streaming token
- `escalation-request` → sandbox escalation prompt
- `session-state` → session lifecycle changes

Frontend listens via Pinia stores that subscribe to Tauri events on mount.

### 6.5 Multi-Window

Support multiple windows via Tauri's `WebviewWindow`:
- Each window can show a different project/session
- All windows share the same Tauri backend state
- Single-instance ensures only one app process

### 6.6 Verify

- Can create a session from the UI (pick branch, select roles)
- Agent activity streams in real-time
- Can send a task to the team lead and watch agents collaborate
- Escalation prompts appear and approval/denial works
- Multiple windows show different sessions

---

## Implementation Order

Start with Phase 1 (foundation), then Phase 2 (core engine), as everything else depends on these. Phases 3-5 can be partially parallelized. Phase 6 (frontend) builds incrementally alongside backend work - start with a basic shell in Phase 1 and flesh it out as backend capabilities land.

**Milestone 1** (Phases 1-2): App launches, agents can message each other in-memory.
**Milestone 2** (Phase 3): Agents can call LLMs and execute structured tool calls.
**Milestone 3** (Phase 4): Sessions create worktrees, commands run sandboxed.
**Milestone 4** (Phase 5): Project context and roles are loaded from `.ronna/` config.
**Milestone 5** (Phase 6): Full UI with real-time agent activity, diff review, session management.

## Verification Strategy

Each phase has a "Verify" section. We test incrementally:
- **Rust unit tests**: Core logic (Lattice routing, schema validation, role parsing)
- **Rust integration tests**: Session lifecycle, agent communication, LLM calls (with mock server)
- **Manual testing**: `pnpm tauri dev` for frontend integration
- **End-to-end**: Create a session, assign a task, watch agents collaborate, review the diff
