# Ronna Lightspeed — Current Work

## Status (2026-05-01)

### Completed
- **Cleanup commit** (`refactor(cleanup): DRY fork_conversation, fire-and-forget remove, fix onSubmit race`)
  - DRY `Store::fork_conversation` against `insert_conversation` + `copy_junction_up_to` helpers
  - Made `chat.remove()` fire-and-forget; added reactive `watch(conversations, ...)` to clean up orphaned caches
  - Fixed `ChatView.vue::onSubmit` race by making `create_conversation` return the new id synchronously (no longer races `ConversationCreated` bus event)

### Fixed: Messages Don't Start Streaming

**Root cause**: Schema drift — the database was missing the `block_tool_activity` table (from migration v6), causing `list_blocks` to fail with a hard SQL error. The old code masked this with `unwrap_or_default()`, making it look like "list_blocks returned empty".

**Fixes applied**:
1. **v9 recovery migration** — `CREATE TABLE IF NOT EXISTS` for `block_tool_activity`, `block_search_result`, and `block_search_complete` repairs databases that have the version marker but are missing the v6 tables.
2. **Stopped masking `list_blocks` errors** — `handle_blocks_ready` now explicitly matches `Ok/Err` instead of `unwrap_or_default()`.
3. **`ConversationActor::run` select! pattern fixed** — `Some(()) = self.blocks_ready.recv()` prevents a busy-loop if the scheduler dies.
4. **`Notify` → `UnboundedChannel<()>` replacement** — Applied to both `ConversationActor` (`turns.rs`) and metadata fulfillment actor (`metadata.rs`).
5. **`conversations` table added to `update_hook`** — `ConversationsChanged` was never emitted because the hook ignored the `conversations` table.
6. **Frontend `onSubmit` gate fixed** — Changed from `!chat.activeConversation` to `!convId` to avoid spurious duplicate conversation creation when the list is transiently stale.

**Verified**: Runtime test shows streaming starts correctly, chat populates, and conversation list updates reactively.
