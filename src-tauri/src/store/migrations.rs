use rusqlite::Connection;

/// Clean-slate schema. Block-first architecture — blocks are the primary
/// conversational unit, no message abstraction. The user_version mechanism
/// stays for future incremental migrations.
const MIGRATIONS: &[&str] = &[
    // v1: complete block-first relational schema
    //
    // Design principles:
    //   - No JSON blobs. Every datum has its own column.
    //   - Blocks are the primary conversational unit, each carrying its own role.
    //   - Content lives in typed block content tables (one per block type).
    //   - Junction table (conversation_blocks) enables forking at block granularity.
    //   - Conversation state machine: active / inactive(reason).
    //   - Drafts are separate from blocks (mutable vs immutable).
    //   - Range-based quoting: start/end block + character positions.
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

    -- Blocks: the primary conversational unit
    CREATE TABLE IF NOT EXISTS blocks (
        id         INTEGER PRIMARY KEY,
        role       TEXT NOT NULL,
        block_type TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT
    );

    -- Junction: conversation ↔ block (enables forking without duplication)
    CREATE TABLE IF NOT EXISTS conversation_blocks (
        id              INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        block_id        INTEGER NOT NULL REFERENCES blocks(id) ON DELETE CASCADE
    );

    CREATE INDEX IF NOT EXISTS idx_conversation_blocks_conv  ON conversation_blocks(conversation_id);
    CREATE INDEX IF NOT EXISTS idx_conversation_blocks_block ON conversation_blocks(block_id);

    -- Block content tables (one per block type, FK → blocks)
    CREATE TABLE IF NOT EXISTS block_text (
        block_id INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        content  TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_quote (
        block_id       INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        start_block_id INTEGER NOT NULL REFERENCES blocks(id),
        start_pos      INTEGER NOT NULL,
        end_block_id   INTEGER NOT NULL REFERENCES blocks(id),
        end_pos        INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_code (
        block_id INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        language TEXT,
        content  TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_tool_call (
        block_id     INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        tool_call_id TEXT NOT NULL,
        name         TEXT NOT NULL,
        input        TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_tool_result (
        block_id     INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        tool_call_id TEXT NOT NULL,
        content      TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_thinking (
        block_id INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        title    TEXT,
        content  TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_status (
        block_id INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        status   TEXT NOT NULL,
        subtitle TEXT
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
        block_id       INTEGER PRIMARY KEY REFERENCES draft_blocks(id) ON DELETE CASCADE,
        start_block_id INTEGER NOT NULL,
        start_pos      INTEGER NOT NULL,
        end_block_id   INTEGER NOT NULL,
        end_pos        INTEGER NOT NULL
    );

    -- Persistent key-value store for agent code execution runtime
    CREATE TABLE IF NOT EXISTS agent_kv (
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        key             TEXT NOT NULL,
        value           TEXT NOT NULL,
        updated_at      INTEGER NOT NULL,
        PRIMARY KEY (conversation_id, key)
    );

    -- Code execution tracking
    --
    -- Status derived from data — no status column:
    --   exit_code IS NULL  → pending
    --   exit_code = 0      → completed
    --   exit_code > 0      → failed
    CREATE TABLE IF NOT EXISTS code_executions (
        id                   INTEGER PRIMARY KEY,
        conversation_id      INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        code                 TEXT NOT NULL,
        exit_code            INTEGER,
        result_json          TEXT,
        stderr               TEXT,
        pending_tool_call_id INTEGER REFERENCES pending_tool_calls(id) ON DELETE SET NULL,
        created_at           TEXT NOT NULL DEFAULT (datetime('now')),
        completed_at         TEXT
    );

    CREATE INDEX IF NOT EXISTS idx_code_executions_conversation
        ON code_executions(conversation_id);

    -- Generic tool call queue
    --
    -- Decoupled from the chat: handlers write results here, the framework
    -- atomically moves them into tool_result blocks and deletes the row.
    --
    -- Lifecycle:
    --   started_at IS NULL                                    → new
    --   started_at IS NOT NULL AND result IS NULL AND error IS NULL → in progress
    --   result IS NOT NULL                                    → succeeded
    --   error IS NOT NULL                                     → failed
    CREATE TABLE IF NOT EXISTS pending_tool_calls (
        id              INTEGER PRIMARY KEY,
        conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        tool_call_id    TEXT NOT NULL,
        name            TEXT NOT NULL,
        input           TEXT NOT NULL,
        result          TEXT,
        started_at      TEXT,
        error           TEXT,
        completed_at    TEXT,
        created_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE INDEX IF NOT EXISTS idx_pending_tool_calls_conversation
        ON pending_tool_calls(conversation_id);

    -- Claude Code session tracking (conversation ↔ CLI session)
    CREATE TABLE IF NOT EXISTS provider_claude_code_sessions (
        conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
        provider_id     TEXT NOT NULL REFERENCES provider_instances(id) ON DELETE CASCADE,
        session_id      TEXT NOT NULL,
        created_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );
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
