# Ronna Lightspeed - Implementation Plan

## Context

We're building Ronna Lightspeed, a multi-agent coding orchestration desktop app. All product decisions are documented in `DECISIONS.md`. The engineering personality and project context live in `SOUL.md`. This plan covers the full implementation from empty directory to working MVP.

The goal is a desktop app where users can start a session on a branch, define agent roles (team lead, developer, reviewer, etc.), and watch them collaborate via full-mesh structured JSON communication to build software - all sandboxed and isolated via git worktrees and bubblewrap.

## Technology Confirmed by Research

| Component | Choice | Key Detail |
|-----------|--------|------------|
| Desktop framework | Tauri v2 | Commands, events, channels for Rust↔JS communication |
| Frontend | Vue 3 + Tailwind 4 + Pinia | `<script setup>`, CSS-first `@import "tailwindcss"`, `@tailwindcss/vite` plugin |
| Components | Custom (no library) | Hand-built components with Tailwind styling |
| Rust async | Tokio | Actor model per agent, mpsc channels, TaskTracker + CancellationToken |
| HTTP | reqwest | Connection pooling, reqwest-eventsource for SSE streaming |
| Git | git2-rs | Worktree operations via libgit2 bindings |
| Sandbox | bubblewrap (bwrap) | Invoked via tokio::process::Command |
| JSON validation | jsonschema crate | Compiled validators for structured agent communication |
| Observability | tracing crate | Structured logging with JSON output |
| Build | Nix flake | Reproducible devShell from day one |

---

## Phase 1: Foundation ✓ COMPLETE

Scaffold the project, establish the build system, and get a window on screen.

### 1.1 Nix Flake

Create `flake.nix` with a devShell providing:
- Rust toolchain (stable, with `cargo`, `rustc`, `rustfmt`, `clippy`)
- Node.js (LTS) + Bun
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
- `bun tauri dev` opens a window with Vue + Tailwind rendering
- Platform directories are created on launch

---

## Frontend: Chat Interface ✓ COMPLETE (built ahead of Phase 6)

The chat UI was built early to validate the interaction model before building the backend engine.

### Current Architecture

```
src/
├── App.vue                         # Root layout with sidebar + main area
├── main.ts                         # Vue + Pinia + Tailwind entry
├── style.css                       # @import "tailwindcss" + @theme with semantic tokens
├── router.ts                       # Vue Router (chat, settings)
├── stores/
│   ├── chat.ts                     # Chat state (messages, streaming, conversations)
│   ├── settings.ts                 # Provider config, model preferences
│   ├── sessions.ts                 # Session state
│   ├── projects.ts                 # Project state
│   └── agents.ts                   # Agent state
├── components/
│   ├── chat/
│   │   ├── ChatView.vue            # Main chat view with messages + selection popover
│   │   ├── ChatComposer.vue        # Block-based rich composer (text + quote blocks)
│   │   ├── ComposerTextBlock.vue   # Auto-resizing textarea (CSS hidden div trick)
│   │   ├── ComposerQuoteBlock.vue  # Quote card with ronna-500 stripe
│   │   ├── SelectionPopover.vue    # Floating "Quote" button on text selection
│   │   ├── ModelPicker.vue         # Model selector dropdown
│   │   ├── ModelRow.vue            # Individual model row in picker
│   │   ├── MessageActions.vue      # Edit/fork/copy actions on messages
│   │   ├── InlineEdit.vue          # Inline message editing
│   │   └── ForkMenu.vue            # Conversation fork menu
│   ├── settings/
│   │   ├── SettingsView.vue        # Settings layout
│   │   ├── ProvidersConfig.vue     # API provider/key management
│   │   ├── RolesEditor.vue         # Role definition editor
│   │   └── SkillsManager.vue       # Skills configuration
│   ├── layout/
│   │   ├── Sidebar.vue             # Main sidebar
│   │   ├── TopBar.vue              # Window title bar
│   │   ├── ChatNav.vue             # Conversation list
│   │   ├── CodeNav.vue             # Code navigation
│   │   ├── ConversationMenu.vue    # Conversation context menu
│   │   ├── WindowControls.vue      # Window min/max/close
│   │   └── StatusBar.vue           # Bottom status bar
│   └── shared/
│       ├── ActionButton.vue        # Reusable button primitive
│       ├── ModalTransition.vue     # Modal enter/leave animation
│       ├── PopoverTransition.vue   # Popover animation
│       ├── ContextMenu.vue         # Right-click context menu
│       ├── ConfirmDialog.vue       # Confirmation modal
│       ├── BranchPicker.vue        # Git branch selector
│       └── VirtualList.vue         # Virtualized scroll list
├── composables/
│   ├── useFollowScroll.ts          # Auto-scroll with resume button
│   ├── useTextSelection.ts         # Track text selection in assistant messages
│   ├── useBlockDrag.ts             # Pointer-event drag reordering for blocks
│   ├── useAutoResize.ts            # JS textarea auto-resize (used by InlineEdit)
│   ├── useDismiss.ts               # Click-outside + Escape dismissal
│   ├── useShiftKey.ts              # Track shift key state
│   └── useLazyLoad.ts             # Lazy loading utility
└── lib/
    ├── composerBlocks.ts           # Block types, factories, serialization
    ├── markdown.ts                 # Markdown rendering
    ├── agentState.ts               # Agent state types
    ├── tauri.ts                    # Typed Tauri invoke/listen wrappers
    └── types.ts                    # Shared TypeScript types
```

### Key Features Built

- **Block-based rich composer**: Notion/Gutenberg-style editor with text blocks, quote blocks, drag reordering, keyboard navigation
- **Quote-reply flow**: Select assistant text → floating "Quote" popover → quote card inserted at cursor → serialized as `> quoted text` on send
- **Follow mode**: Auto-scroll with floating resume button and toggle
- **Inline editing**: Edit sent messages in-place
- **Conversation forking**: Fork conversations from any message
- **Model picker**: Multi-provider model selection with OpenRouter support
- **Provider management**: Add/configure API providers with modal editor
- **Markdown rendering**: Assistant messages rendered as markdown
- **Semantic color system**: Design tokens in `@theme` block with light/dark support

### Design Tokens

Defined in `src/style.css` `@theme` block:
- Background: `--color-bg`, `--color-surface-*`
- Text: `--color-text-primary`, `--color-text-secondary`, `--color-text-muted`
- Border: `--color-border`, `--color-border-subtle`
- Brand: `--color-ronna-*` palette
- Light/dark mode via `.dark` class overrides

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

## Phase 6: Frontend ✓ LARGELY COMPLETE (built ahead of schedule)

See "Frontend: Chat Interface" section above for the full current architecture. The frontend was built early to validate the interaction model. Remaining frontend work will happen alongside backend phases as new capabilities land (agent mesh panel, diff view, escalation prompts).

**Important**: Load the `frontend-design` skill before implementing any new UI components.

### Remaining Frontend Work (to be built alongside backend phases)

- **Agent mesh panel**: Visualize agent communication (Phase 2 dependency)
- **Diff view**: Review agent code changes inline (Phase 4 dependency)
- **Escalation modal**: Sandbox escalation prompts (Phase 4 dependency)
- **Session management**: Create sessions from UI with branch/role selection (Phase 2+4 dependency)
- **Real-time agent activity feed**: Stream agent actions via Tauri events (Phase 2+3 dependency)
- **Multi-window support**: Different sessions in different windows

### Tauri Bridge

Typed TypeScript wrappers in `src/lib/tauri.ts`. Will expand as backend commands are added.

### Real-Time Updates

Planned Tauri events (to be emitted from Rust):
- `agent-message` → agent sent/received a message
- `agent-action` → agent executed a tool call
- `stream-chunk` → LLM streaming token
- `escalation-request` → sandbox escalation prompt
- `session-state` → session lifecycle changes

Frontend will listen via Pinia stores that subscribe to Tauri events on mount.

---

## Implementation Order

Phase 1 and the frontend chat interface are complete. Next: Phase 2 (core engine), then Phases 3-5 can be partially parallelized. Remaining frontend work builds incrementally as backend capabilities land.

**Milestone 1** (Phase 1 + Frontend): ✓ App launches, chat interface works with streaming LLM responses.
**Milestone 2** (Phase 2): Agents can message each other in-memory via Ronna Lattice.
**Milestone 3** (Phase 3): Agents can call LLMs and execute structured tool calls.
**Milestone 4** (Phase 4): Sessions create worktrees, commands run sandboxed.
**Milestone 5** (Phase 5): Project context and roles are loaded from `.ronna/` config.

## Verification Strategy

Each phase has a "Verify" section. We test incrementally:
- **Rust unit tests**: Core logic (Lattice routing, schema validation, role parsing)
- **Rust integration tests**: Session lifecycle, agent communication, LLM calls (with mock server)
- **Manual testing**: `bun tauri dev` for frontend integration
- **End-to-end**: Create a session, assign a task, watch agents collaborate, review the diff
