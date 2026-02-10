# Phase 4: Execution Environment

Git worktrees for session isolation and bubblewrap sandboxing for secure command execution.

## Architecture

```
src-tauri/src/worktree/
├── mod.rs          # WorktreeManager — create, remove, list worktrees
└── types.rs        # WorktreeInfo, project hash derivation

src-tauri/src/sandbox/
├── mod.rs          # Sandbox — build bwrap command and execute
├── profile.rs      # SandboxProfile — declarative allowed paths, network, env
└── escalation.rs   # EscalationRequest/Response for user-approval flow
```

## Design Decisions

### Worktrees via git2-rs

Using `git2` crate (libgit2 bindings) for worktree operations. Every session gets its own worktree — agents never touch the main working tree.

Storage: `$XDG_DATA_HOME/ronna/worktrees/<project-hash>/<session-name>/`

Project hash is a stable SHA-256 of the canonical repo path, so multiple sessions for the same repo share a parent directory.

### Bubblewrap Sandbox

Every `execute_command` action runs inside `bwrap` with a restrictive default profile:

- Read-only bind of `/` (system access for tools like `cargo`, `node`, etc.)
- Read-write bind of the session worktree only
- `/dev`, `/proc` mounted
- `/tmp` as tmpfs
- Network blocked by default (`--unshare-net`)
- Process dies with parent (`--die-with-parent`)
- New session (`--new-session`)

### Escalation Flow

When an agent needs access beyond the default profile (network, additional paths, etc.):

1. Agent requests escalation via a special action
2. Rust emits a Tauri event to the frontend
3. User sees a modal and approves/denies
4. If approved, the session's sandbox profile is updated
5. Agent retries the command

### Tool Execution Wiring

File operations (read_file, write_file, list_files, search_files) run directly in Rust — no sandbox needed since they're scoped to the worktree by path validation.

Shell commands (execute_command) go through bwrap.

Message actions route through the Lattice (already implemented in Phase 2).

## New Dependencies

```toml
git2 = "0.20"
sha2 = "0.10"
```

## Verification

- Creating a session creates a worktree at the correct XDG path
- Worktree is on the correct branch
- Commands run inside bwrap with only the worktree writable
- Network is blocked by default
- Removing a session prunes the worktree
- File operations are scoped to the worktree (no path traversal)
