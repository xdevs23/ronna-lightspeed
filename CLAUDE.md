# Project Instructions

## On Start

- Always read `SOUL.md` before doing any work
- When doing frontend work, load the `frontend-design` skill

## Architecture Rules

### Provider Module Isolation

Common code (lib.rs, store/mod.rs, llm/mod.rs) **MUST NOT** contain any provider-specific logic, imports, or types. The ProviderModule trait is the boundary — all provider-specific behavior lives inside the provider module files:

- `llm/anthropic.rs` — Anthropic-specific
- `llm/openai.rs` — OpenAI/OpenRouter-specific
- `llm/claude_code.rs` — Claude Code CLI-specific
- `llm/provider_module.rs` — the shared trait definition
- `llm/registry.rs` — generic type-keyed lookup

If a Tauri command needs provider-specific behavior, it **MUST** route through the `ProviderModule` trait. Never import a concrete provider module from lib.rs or reference provider-specific types in shared code. The registry dispatches — lib.rs orchestrates generically.
