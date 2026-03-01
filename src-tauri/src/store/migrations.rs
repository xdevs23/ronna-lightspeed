use rusqlite::Connection;

/// Clean-slate schema. No migration history from the old database — hard
/// reset per THE_RIGHT_WAY.md §14. The user_version mechanism stays for
/// future incremental migrations.
const MIGRATIONS: &[&str] = &[
    // v1: complete relational schema
    //
    // Design principles:
    //   - No JSON blobs. Every datum has its own column.
    //   - Messages are block-based. Content lives in typed block tables.
    //   - Junction table (chat_messages) enables forking without duplication.
    //   - Conversation state machine: active / inactive(reason).
    //   - Message status lifecycle: staged → sending → sent (user),
    //     created → waiting_for_response → receiving_response → complete (assistant).
    //   - Drafts are separate from messages (mutable vs immutable).
    //   - Provider cache stores per-message per-provider wire representations.
    "
    -- Projects
    CREATE TABLE IF NOT EXISTS projects (
        id   TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        path TEXT NOT NULL UNIQUE
    );

    -- Sessions (agent orchestration — ephemeral runtime, DB stores metadata)
    CREATE TABLE IF NOT EXISTS sessions (
        id           TEXT PRIMARY KEY,
        project_path TEXT NOT NULL,
        branch       TEXT,
        created_at   TEXT NOT NULL DEFAULT (datetime('now'))
    );

    -- Provider registry: identity only, no config
    CREATE TABLE IF NOT EXISTS provider_instances (
        id         TEXT PRIMARY KEY,
        type       TEXT NOT NULL,
        name       TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );

    -- Per-provider config tables
    CREATE TABLE IF NOT EXISTS provider_anthropic (
        provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        api_key     TEXT NOT NULL,
        base_url    TEXT
    );

    CREATE TABLE IF NOT EXISTS provider_openai (
        provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        api_key     TEXT NOT NULL,
        base_url    TEXT
    );

    CREATE TABLE IF NOT EXISTS provider_openrouter (
        provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        api_key     TEXT NOT NULL,
        base_url    TEXT
    );

    CREATE TABLE IF NOT EXISTS provider_claude_code (
        provider_id      TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        source           TEXT NOT NULL DEFAULT 'auto_detect',
        flake_url        TEXT,
        binary_path      TEXT,
        use_subscription INTEGER NOT NULL DEFAULT 1,
        api_key          TEXT
    );

    -- Models: normalized metadata, survives provider delisting
    CREATE TABLE IF NOT EXISTS models (
        id           INTEGER PRIMARY KEY,
        external_id  TEXT NOT NULL,
        display_name TEXT NOT NULL,
        vendor       TEXT NOT NULL DEFAULT '',
        provider_id  TEXT NOT NULL,
        created_at   TEXT NOT NULL DEFAULT (datetime('now')),
        UNIQUE(external_id, provider_id)
    );

    -- Conversations: state machine with active/inactive(reason)
    CREATE TABLE IF NOT EXISTS conversations (
        id              INTEGER PRIMARY KEY,
        parent_id       INTEGER REFERENCES conversations(id) ON DELETE SET NULL,
        title           TEXT,
        title_volatile  INTEGER NOT NULL DEFAULT 1,
        model_id        INTEGER NOT NULL REFERENCES models(id),
        state           TEXT NOT NULL DEFAULT 'inactive',
        inactive_reason TEXT DEFAULT 'stop',
        created_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE INDEX IF NOT EXISTS idx_conversations_parent ON conversations(parent_id);
    CREATE INDEX IF NOT EXISTS idx_conversations_state ON conversations(state);

    -- Messages: block-based, status-driven lifecycle
    CREATE TABLE IF NOT EXISTS messages (
        id                INTEGER PRIMARY KEY,
        role              TEXT NOT NULL,
        status            TEXT NOT NULL DEFAULT 'staged',
        progress_status   TEXT,
        progress_subtitle TEXT,
        stop_reason       TEXT,
        created_at        TEXT NOT NULL DEFAULT (datetime('now'))
    );

    -- Junction table: many-to-many conversations ↔ messages (enables forking)
    CREATE TABLE IF NOT EXISTS chat_messages (
        id         INTEGER PRIMARY KEY,
        chat_id    INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE
    );

    CREATE INDEX IF NOT EXISTS idx_chat_messages_chat ON chat_messages(chat_id);

    -- Message blocks: ordered typed content within a message
    CREATE TABLE IF NOT EXISTS message_blocks (
        id         INTEGER PRIMARY KEY,
        message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        position   INTEGER NOT NULL,
        block_type TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_message_blocks_message ON message_blocks(message_id, position);

    -- Block content tables (one per block type, keyed by block_id)
    CREATE TABLE IF NOT EXISTS block_text (
        block_id INTEGER PRIMARY KEY REFERENCES message_blocks(id) ON DELETE CASCADE,
        content  TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_quote (
        block_id           INTEGER PRIMARY KEY REFERENCES message_blocks(id) ON DELETE CASCADE,
        quoted_message_id  INTEGER NOT NULL REFERENCES messages(id),
        substring_start    INTEGER NOT NULL,
        substring_end      INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_code (
        block_id INTEGER PRIMARY KEY REFERENCES message_blocks(id) ON DELETE CASCADE,
        language TEXT,
        content  TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_tool_call (
        block_id     INTEGER PRIMARY KEY REFERENCES message_blocks(id) ON DELETE CASCADE,
        tool_call_id TEXT NOT NULL,
        name         TEXT NOT NULL,
        input        TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_tool_result (
        block_id     INTEGER PRIMARY KEY REFERENCES message_blocks(id) ON DELETE CASCADE,
        tool_call_id TEXT NOT NULL,
        content      TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_thinking (
        block_id INTEGER PRIMARY KEY REFERENCES message_blocks(id) ON DELETE CASCADE,
        content  TEXT NOT NULL
    );

    -- Drafts: mutable composer state, one per conversation
    CREATE TABLE IF NOT EXISTS drafts (
        id              INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL UNIQUE REFERENCES conversations(id) ON DELETE CASCADE,
        updated_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE TABLE IF NOT EXISTS draft_blocks (
        id         INTEGER PRIMARY KEY,
        draft_id   INTEGER NOT NULL REFERENCES drafts(id) ON DELETE CASCADE,
        position   INTEGER NOT NULL,
        block_type TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_draft_blocks_draft ON draft_blocks(draft_id, position);

    CREATE TABLE IF NOT EXISTS draft_block_text (
        block_id INTEGER PRIMARY KEY REFERENCES draft_blocks(id) ON DELETE CASCADE,
        content  TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS draft_block_quote (
        block_id          INTEGER PRIMARY KEY REFERENCES draft_blocks(id) ON DELETE CASCADE,
        quoted_message_id INTEGER NOT NULL REFERENCES messages(id),
        substring_start   INTEGER NOT NULL,
        substring_end     INTEGER NOT NULL
    );

    -- Provider representation cache (per message, per provider type)
    CREATE TABLE IF NOT EXISTS provider_cache (
        id            INTEGER PRIMARY KEY,
        message_id    INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        provider_type TEXT NOT NULL,
        representation TEXT NOT NULL,
        cached_at     TEXT NOT NULL DEFAULT (datetime('now')),
        UNIQUE(message_id, provider_type)
    );

    -- Claude Code session tracking (conversation ↔ CLI session)
    CREATE TABLE IF NOT EXISTS provider_claude_code_sessions (
        conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
        provider_id     TEXT NOT NULL REFERENCES provider_instances(id) ON DELETE CASCADE,
        session_id      TEXT NOT NULL,
        created_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );
    ",
    // v2: monotonic event ordering on messages
    //
    // Every mutation stamps seq + ts. Guards use OR so either
    // field alone is sufficient to prevent stale overwrites.
    "
    ALTER TABLE messages ADD COLUMN seq INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE messages ADD COLUMN ts  INTEGER NOT NULL DEFAULT 0;
    ",
    // v3: thinking blocks get an optional title (OpenAI models provide per-block titles)
    "
    ALTER TABLE block_thinking ADD COLUMN title TEXT;
    ",
    // v4: persistent key-value store for agent code execution runtime
    "
    CREATE TABLE IF NOT EXISTS agent_kv (
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        key             TEXT NOT NULL,
        value           TEXT NOT NULL,
        updated_at      INTEGER NOT NULL,
        PRIMARY KEY (conversation_id, key)
    );
    ",
    // v5: code execution tracking
    //
    // Status derived from data — no status column:
    //   exit_code IS NULL  → pending
    //   exit_code = 0      → completed
    //   exit_code > 0      → failed
    "
    CREATE TABLE IF NOT EXISTS code_executions (
        id              INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        code            TEXT NOT NULL,
        exit_code       INTEGER,
        result_json     TEXT,
        stderr          TEXT,
        created_at      TEXT NOT NULL DEFAULT (datetime('now')),
        completed_at    TEXT
    );

    CREATE INDEX IF NOT EXISTS idx_code_executions_conversation
        ON code_executions(conversation_id);
    ",
    // v6: delivery tracking — NULL means not yet delivered to the provider
    "
    ALTER TABLE messages ADD COLUMN delivered_at TEXT;
    ",
    // v7: generic tool call queue
    //
    // Decoupled from the chat: handlers write results here, the framework
    // atomically moves them into tool_result blocks and deletes the row.
    //   result IS NULL → pending (handler hasn't finished)
    //   result IS NOT NULL → completed (framework should drain)
    "
    CREATE TABLE IF NOT EXISTS pending_tool_calls (
        id              INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        tool_call_id    TEXT NOT NULL,
        name            TEXT NOT NULL,
        input           TEXT NOT NULL,
        result          TEXT,
        created_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE INDEX IF NOT EXISTS idx_pending_tool_calls_conversation
        ON pending_tool_calls(conversation_id);
    ",
    // v8: link code_executions back to pending_tool_calls
    //
    // When the tool framework dispatches execute_code, the handler writes a
    // code_executions row tagged with its pending_tool_call_id. After CER
    // completes the execution, it bridges the result back using this FK.
    "
    ALTER TABLE code_executions ADD COLUMN pending_tool_call_id INTEGER
        REFERENCES pending_tool_calls(id) ON DELETE SET NULL;
    ",
    // v9: tool call lifecycle timestamps
    //
    //   started_at IS NULL → new (not yet picked up)
    //   started_at IS NOT NULL AND result IS NULL AND error IS NULL → in progress
    //   result IS NOT NULL → succeeded
    //   error IS NOT NULL → failed
    //   completed_at records when result/error was written
    "
    ALTER TABLE pending_tool_calls ADD COLUMN started_at TEXT;
    ALTER TABLE pending_tool_calls ADD COLUMN error TEXT;
    ALTER TABLE pending_tool_calls ADD COLUMN completed_at TEXT;
    ",
    // v10: temporal block ordering
    //
    // message_blocks gains a created_at timestamp for render-time ordering.
    // This replaces the position column — position stays in the schema
    // (NOT NULL, can't drop in SQLite) but is always set to 0 going forward.
    "
    ALTER TABLE message_blocks ADD COLUMN created_at TEXT NOT NULL DEFAULT '';
    DROP INDEX IF EXISTS idx_message_blocks_message;
    CREATE INDEX idx_message_blocks_message ON message_blocks(message_id, created_at);
    ",
];

pub fn run(conn: &Connection) -> rusqlite::Result<()> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

    for (i, sql) in MIGRATIONS.iter().enumerate() {
        let version = (i + 1) as u32;
        if version > current {
            conn.execute_batch(sql)?;
            conn.pragma_update(None, "user_version", version)?;
            tracing::info!(version, "applied migration");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_all_migrations() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        run(&conn).unwrap();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);
    }

    #[test]
    fn idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        run(&conn).unwrap();
        run(&conn).unwrap();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);
    }
}
