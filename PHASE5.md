# Phase 5: Project Context — Ronna Context

On-demand project knowledge retrieval, role loading from `.ronna/`, skills system, and project initialization.

## Architecture

```
src-tauri/src/context/
├── mod.rs          # ContextStore — query, update, search
├── reader.rs       # Read .ronna/context/*.md files
├── writer.rs       # Write/append to context files
└── search.rs       # Substring/regex search across all context

src-tauri/src/skills/
├── mod.rs          # SkillsManager — list, load, resolve for roles
└── types.rs        # SkillDefinition (TOML-parsed)

src-tauri/src/project/
└── mod.rs          # Project init — scaffold .ronna/ directory
```

## Design Decisions

### Context Store

Agents query project knowledge on-demand via `query_context`, `update_context`, and `search_context` actions (already defined in Phase 2). The store reads/writes `.ronna/context/*.md` files where the topic maps to the filename:

- `query_context("architecture")` → reads `.ronna/context/architecture.md`
- `update_context("lessons", content, append=true)` → appends to `.ronna/context/lessons.md`
- `search_context("auth")` → searches all `.ronna/context/*.md` for matches

### Role Loader

Roles live in `.ronna/roles/*.toml`. The Phase 2 `RoleDefinition` type already handles TOML parsing — this phase adds loading from a project directory and validation.

### Skills System

Skills are TOML files in `.ronna/skills/` with:
- `name` — skill identifier
- `description` — what the skill does
- `instructions` — content injected into the agent's system prompt
- `script` — optional path to a shell script

Roles reference skills by name. When an agent loads a skill, its instructions get appended to the system prompt.

### Project Init

`project::init(path)` scaffolds:
```
.ronna/
├── project.toml
├── roles/
│   ├── team-lead.toml
│   └── developer.toml
├── context/
│   ├── architecture.md
│   ├── code-style.md
│   └── lessons.md
└── skills/
```

## Verification

- `project::init` creates the correct directory structure
- `query_context` returns file content for existing topics
- `update_context` with append mode adds to existing content
- `search_context` finds matches across multiple context files
- Roles load from `.ronna/roles/` directory
- Skills resolve for roles and produce system prompt additions
