# Data Store

## Concurrency Model

The store wraps a `Mutex<Connection>`. SQLite in WAL mode supports concurrent reads, but rusqlite's `Connection` is `!Send` — the mutex serializes access.

### `with_conn` Pattern

Public API: `store.with_conn(|conn| { ... })`. The mutex is acquired once, the closure runs, the lock is released. Callers never see the `MutexGuard`.

This exists to prevent deadlocks. The earlier pattern exposed `MutexGuard` via `store.connection()`, which allowed callers to hold the lock while calling other store methods that also tried to lock — instant deadlock with `std::sync::Mutex` (non-reentrant). The closure pattern makes this impossible: the lock scope is exactly the closure body.

Most store methods still use the internal `self.conn()` directly (they're leaf operations that don't call other store methods). `with_conn` is for **callers outside the store** (mainly `lib.rs` Tauri commands) that need to do multiple store operations under a single lock.

## Migration System

Sequential migrations tracked via SQLite's `user_version` pragma. Each migration is a raw SQL string in the `MIGRATIONS` array. On startup, any unapplied migrations run in order.

### Migration History

| Version | What changed |
|---------|-------------|
| v1 | Initial: `projects`, `providers`, `sessions` |
| v2 | Chat mode: `conversations` (text PKs), `messages` with FK to conversation |
| v3 | Branching: junction table model. Messages become standalone, shared via `chat_messages`. Integer PKs. **Destructive** — drops and recreates conversation/message tables |
| v4 | Models table: normalizes model metadata out of conversations. Enables recents/frequency queries. Preserves display names for models that no longer exist in provider listings |
| v5 | Provider module architecture: `provider_instances` registry + per-provider config tables (`provider_anthropic`, `provider_openai`, `provider_openrouter`, `provider_claude_code`). Migrates data from old `providers` table. `provider_claude_code_sessions` for CLI session tracking |

### JSON Migration

One-time migration from the pre-SQLite era. On first open with a `config_dir`, the store checks for `projects.json`, imports entries, and renames the file to `projects.json.migrated`.

## Message Storage Model

Messages and conversations have a many-to-many relationship via the `chat_messages` junction table. This enables conversation forking without duplicating message content:

```
conversations ──< chat_messages >── messages
      │                                │
      │  (junction: chat_id,           │  (standalone: id, role,
      │   message_id, ordering)        │   content, created_at)
      │                                │
      └── parent_id (self-ref) ────────┘
```

When forking, only junction rows are copied — the actual message rows are shared. Deleting a conversation cascades to its junction rows but not to the messages themselves (other conversations may reference them). Orphaned messages are cleaned up by `gc_orphan_messages()`.

### Branch Points

`branch_points(conversation_id)` computes where child conversations diverge. For each child, it finds the last shared message (the message where the junction tables overlap), then groups by that message ID with a count. This tells the UI which messages have forks and how many.

## Model Resolution

Models are normalized into their own table with a `(external_id, provider_id)` unique constraint. `resolve_model()` is an upsert — it creates the model row if it doesn't exist and returns the ID. This means model metadata (display name, vendor) survives even if the provider stops listing that model.

The `recent_models` and `frequent_models` queries join through conversations and messages respectively, giving the model picker its ranked suggestions without storing separate usage counters.
