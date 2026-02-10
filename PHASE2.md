# Phase 2: Core Engine - Ronna Lattice

The agent runtime and message bus. This is the heart of Ronna Lightspeed.

## Architecture Overview

```
Session
├── Lattice (message bus)
│   ├── Agent "team-lead-1"  ←→  mpsc channel
│   ├── Agent "developer-1"  ←→  mpsc channel
│   └── Agent "developer-2"  ←→  mpsc channel
└── Worktree (git, Phase 4)
```

Every agent is a Tokio task running an actor loop. The Lattice routes messages between them. A Session owns a Lattice and its agents.

## 2.1 Action Schema

All agent-to-tool and agent-to-agent communication uses structured JSON validated against schemas.

### Module: `src-tauri/src/actions/`

| File | Purpose |
|------|---------|
| `mod.rs` | `Action` enum, serialization, dispatch |
| `schema.rs` | JSON schema definitions, compiled validators |
| `file.rs` | `ReadFile`, `WriteFile`, `ListFiles`, `SearchFiles` |
| `shell.rs` | `ExecuteCommand` |
| `message.rs` | `SendMessage`, `Broadcast` |
| `context.rs` | `QueryContext`, `UpdateContext`, `SearchContext` |

### Action Format

```json
{"action": "read_file", "params": {"path": "src/main.rs", "offset": 0, "limit": 100}}
{"action": "send_message", "params": {"to": "developer-1", "content": "Review auth module"}}
{"action": "execute_command", "params": {"command": "cargo test", "workdir": "."}}
```

Each action variant maps to a Rust struct with `serde::Serialize` + `serde::Deserialize`. The `jsonschema` crate provides compiled validators — schema is validated once at startup, then each action is validated before execution.

### Action Result

Every action returns an `ActionResult`:

```rust
enum ActionResult {
    Success { data: serde_json::Value },
    Error { code: String, message: String },
}
```

## 2.2 Agent Runtime

### Module: `src-tauri/src/agent/`

| File | Purpose |
|------|---------|
| `mod.rs` | `Agent` struct, `spawn()` |
| `runtime.rs` | Actor loop (recv → process → respond) |
| `role.rs` | `RoleDefinition` parsing from TOML |
| `types.rs` | `AgentId`, `AgentMessage`, `AgentState` |

### Agent Lifecycle

1. **Spawn**: `Agent::spawn(id, role, lattice_handle)` → returns `AgentHandle`
2. **Run**: Actor loop receives `Envelope` from Lattice, processes it
3. **Shutdown**: `CancellationToken` triggers graceful exit
4. **Track**: `TaskTracker` monitors all agent tasks for clean session teardown

### Agent State Machine

```
Idle → Processing → WaitingForLlm → ExecutingAction → Idle
                                                     ↓
                                                  SendingMessage → Idle
```

For Phase 2, agents don't call LLMs yet — they just receive and process messages. LLM integration comes in Phase 3.

## 2.3 Ronna Lattice

### Module: `src-tauri/src/lattice/`

| File | Purpose |
|------|---------|
| `mod.rs` | `Lattice` struct, agent registration |
| `router.rs` | `send()`, `broadcast()`, routing logic |
| `types.rs` | `Envelope`, `LatticeMessage` |

### Envelope

```rust
struct Envelope {
    id: Uuid,
    from: AgentId,
    to: AgentId,        // or AgentId::Broadcast
    payload: LatticeMessage,
    timestamp: DateTime<Utc>,
}
```

### Routing

- `send(to, message)` → look up agent's mpsc sender, deliver
- `broadcast(from, message)` → send to all registered agents except sender
- Messages are delivered immediately — no polling, no batching
- If recipient's channel is full, log warning and drop (bounded channels)

### Integration

Lattice is registered as Tauri managed state via `app.manage()`. Frontend can send messages to agents through Tauri commands that go through the Lattice.

## 2.4 Session Manager

### Module: `src-tauri/src/session/`

| File | Purpose |
|------|---------|
| `mod.rs` | `Session` struct, lifecycle |
| `manager.rs` | `SessionManager` (create, list, destroy) |
| `types.rs` | `SessionId`, `SessionState`, `SessionConfig` |

### Session Lifecycle

1. **Create**: Parse roles → spawn agents → create Lattice → wire channels
2. **Running**: Agents communicate via Lattice, user sends tasks via team lead
3. **Shutdown**: Cancel all agents → wait for TaskTracker → cleanup

### Session Config

```rust
struct SessionConfig {
    project_path: PathBuf,
    branch: String,
    roles: Vec<RoleDefinition>,
}
```

## 2.5 Verification

- [ ] `cargo test` — create session, agents exchange messages via Lattice
- [ ] Messages arrive on next `recv()` (reactive, not polled)
- [ ] `broadcast()` reaches all agents except sender
- [ ] Graceful shutdown terminates all agents, TaskTracker goes empty
- [ ] Action schema validation rejects malformed JSON

## Dependencies to Add

```toml
# src-tauri/Cargo.toml
uuid = { version = "1", features = ["v4", "serde"] }
chrono = { version = "0.4", features = ["serde"] }
jsonschema = "0.28"
tokio-util = { version = "0.7", features = ["rt"] }  # TaskTracker, CancellationToken
toml = "0.8"
```
