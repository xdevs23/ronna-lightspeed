# Project Instructions

## On Start

- When doing frontend work, load the `frontend-design` skill

## Identity

**Ronna Lightspeed** — a multi-agent coding orchestration desktop app. Tauri + Rust backend, Vue 3 + Tailwind 4 frontend. Linux-first, platform-abstracted where it matters.

Key concepts:
- **Actor model**: Every concern is an entity that owns its state and behavior
- **Ronna Lattice**: Dual-layer pipeline — events for intent propagation, data-driven reactivity for scheduling
- **Ronna Context**: Tool-retrieval based project knowledge (agents query, not prompt-stuffed)
- **Ronna Sandbox**: Bubblewrap isolation per session, escalation model
- **Session = Worktree**: Every session is a git worktree, never work on main
- **Roles over individuals**: Users define roles with authority levels, system spawns agents
- **One binary**: Desktop app + CLI subcommands, single instance, multi-window

## Engineering Standards

- Clarity over comments — comments signal unclear code
- Appropriate abstraction to separate concerns
- JSON-based structured communication everywhere — no text parsing hacks
- Every architectural decision should be intentional and documented
- Common code must never be tainted with module-specific logic

## Architecture Rules

### Provider Module Isolation

Common code (lib.rs, store/mod.rs, llm/mod.rs) **MUST NOT** contain any provider-specific logic, imports, or types. The ProviderModule trait is the boundary — all provider-specific behavior lives inside the provider module files:

- `llm/anthropic.rs` — Anthropic-specific
- `llm/openai.rs` — OpenAI/OpenRouter-specific
- `llm/claude_code/` — Claude Code CLI-specific
- `llm/kimi.rs` — Kimi for Coding-specific
- `llm/provider_module.rs` — the shared trait definition
- `llm/registry.rs` — generic type-keyed lookup

If a Tauri command needs provider-specific behavior, it **MUST** route through the `ProviderModule` trait. Never import a concrete provider module from lib.rs or reference provider-specific types in shared code. The registry dispatches — lib.rs orchestrates generically.

### Harness Manual

`harness/runtime/manual/*.md` is the agent-facing manual for `execute_code` (the `Ronna.*` API), served by the `read_manual` tool. It is colocated with the SDK it documents (`harness/runtime/sdk/`) so drift is visible in the same diff. **When you change the `Ronna` SDK surface — `ronna.d.ts` or `sdk/{ronna,web,lsp,store}.ts` (signatures, return shapes, the output contract, the fresh-scope/async-iterable conventions) — update the matching manual page in the same change.** Every manual example must be copy-pasteable and return via `export default` (module-level only) or `Ronna.submit` (anywhere).

## Documentation

- **`DECISIONS.md`** — All product and architecture decisions
- **`PHASE2.md`** — Agent runtime, Lattice, action schema (incomplete)
- **`PHASE4.md`** — Worktree manager, bubblewrap sandbox (incomplete)
- **`PHASE5.md`** — Project context, roles, skills system (incomplete)
