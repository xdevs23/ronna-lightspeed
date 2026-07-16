# Project Instructions

## On Start

- When doing frontend work, load the `frontend-design` skill

## Identity

**Ronna Lightspeed** — a multi-agent coding orchestration app, client-server (`docs/client-server.md` governs): a headless `ronna` server (Rust, axum, `crates/ronna-server`) owns all state and behavior; clients attach over HTTP + typed WebSocket (`crates/ronna-contracts` is the wire boundary). Vue 3 + Tailwind 4 frontend. Desktop shells: Tauri (interim, being retired) → Electron (planned; thin shell only — no application logic in shell code, ever). Linux-first, platform-abstracted where it matters.

Key concepts:
- **Actor model**: Every concern is an entity that owns its state and behavior
- **Ronna Lattice**: Dual-layer pipeline — events for intent propagation, data-driven reactivity for scheduling
- **Ronna Context**: Tool-retrieval based project knowledge (agents query, not prompt-stuffed)
- **Ronna Sandbox**: Bubblewrap isolation per session, escalation model
- **Session = Worktree**: Every session is a git worktree, never work on main
- **Roles over individuals**: Users define roles with authority levels, system spawns agents
- **One canonical binary**: the `ronna` server/CLI; desktop apps are packaging around it (supersedes the Tauri-era "one binary" identity)

## Engineering Standards

- Clarity over comments — comments signal unclear code
- Appropriate abstraction to separate concerns
- JSON-based structured communication everywhere — no text parsing hacks
- Every architectural decision should be intentional and documented
- Common code must never be tainted with module-specific logic

## Architecture Rules

### Docs Govern — Read Before Judging

The docs (`DECISIONS.md` first, then the relevant `PHASE*.md`) are the source of truth for what this system is and why. Code here encodes deliberate product, architecture, and design decisions — not accidents to be "improved." **Reading the governing docs is MANDATORY before any of the following. No exceptions, no "it looks like a one-liner."**

1. **Before claiming what a "clean fix" / "the right way" / "the proper approach" is.** The docs *define* what clean means here. "Clean" is conformance to the documented invariants (e.g. blocks are immutable and append-only once promoted; detached blocks are intentional; GC collects only unjunctioned *and* unreferenced rows). A fix that violates a documented invariant is not clean — it is a regression, however tidy it looks. Ground every such claim in a cited doc passage.

2. **Before making an architectural decision in any way, shape, or form.** New abstraction, changed data flow, altered storage/lifecycle/ownership, a different boundary — read the docs that govern that area first, then decide *in line with* them (or surface the conflict to the user). Never invent architecture that the docs already settle.

3. **Before acting on agent/workflow findings.** Spawned agents and workflow stages often DO NOT carry the project's documented knowledge — they read code, not intent. When one flags something as a bug, leak, or smell, treat it as a prompt to **re-read the governing doc and verify against intent**, not as ground truth. If the finding misreads a deliberate design, the correct response is to (a) reject it and (b) make the doc/code clearer so the same misread can't recur — NOT to "fix" the design. A flag is a signal to enforce the docs, not to override them.

If the docs are silent, ambiguous, or appear wrong, STOP and ask the user — do not fill the gap with an assumption.

### Provider Module Isolation

Common code (crate roots, `store/mod.rs`, `llm/mod.rs`) **MUST NOT** contain any provider-specific logic, imports, or types. The ProviderModule trait is the boundary — all provider-specific behavior lives inside the provider module files (under `crates/ronna-server/src/`):

- `llm/anthropic.rs` — Anthropic-specific
- `llm/openai.rs` — OpenAI/OpenRouter-specific
- `llm/claude_code/` — Claude Code CLI-specific
- `llm/kimi.rs` — Kimi for Coding-specific
- `llm/provider_module.rs` — the shared trait definition
- `llm/registry.rs` — generic type-keyed lookup

If an RPC method or Tauri command adapter needs provider-specific behavior, it **MUST** route through the `ProviderModule` trait. Never import a concrete provider module from shared/orchestration code or reference provider-specific types there (and never in `ronna-contracts` outside the documented seams). The registry dispatches — orchestration stays generic.

### Harness Manual

`harness/runtime/manual/*.md` is the agent-facing manual for `execute_code` (the `Ronna.*` API), served by the `read_manual` tool. It is colocated with the SDK it documents (`harness/runtime/sdk/`) so drift is visible in the same diff. **When you change the `Ronna` SDK surface — `ronna.d.ts` or `sdk/{ronna,web,lsp,store}.ts` (signatures, return shapes, the output contract, the fresh-scope/async-iterable conventions) — update the matching manual page in the same change.** Every manual example must be copy-pasteable and return via `export default` (module-level only) or `Ronna.submit` (anywhere).

## Documentation

- **`DECISIONS.md`** — All product and architecture decisions
- **`docs/client-server.md`** — The client-server architecture: server, wire protocol, auth, shells, migration stages (stage status inside)
- **`docs/block-agency.md`** — Block agency: BlockKind, Agency/Projection traits, ratchet, latch, cursor invariants
- **`PHASE2.md`** — Agent runtime, Lattice, action schema (incomplete)
- **`PHASE4.md`** — Worktree manager, bubblewrap sandbox (incomplete)
- **`PHASE5.md`** — Project context, roles, skills system (incomplete)
