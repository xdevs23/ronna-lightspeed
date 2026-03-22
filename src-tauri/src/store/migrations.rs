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
        role     TEXT NOT NULL,
        content  TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_quote (
        block_id       INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        role           TEXT NOT NULL,
        start_block_id INTEGER NOT NULL REFERENCES blocks(id),
        start_pos      INTEGER NOT NULL,
        end_block_id   INTEGER NOT NULL REFERENCES blocks(id),
        end_pos        INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_code (
        block_id INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        role     TEXT NOT NULL,
        language TEXT,
        content  TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_tool_call (
        block_id     INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        role         TEXT NOT NULL,
        tool_call_id TEXT NOT NULL,
        name         TEXT NOT NULL,
        input        TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_streaming_tool_call (
        block_id     INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        role         TEXT NOT NULL,
        tool_call_id TEXT NOT NULL,
        name         TEXT NOT NULL,
        input        TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_tool_result (
        block_id     INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        tool_call_id TEXT NOT NULL,
        content      TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_tool_error (
        block_id     INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        tool_call_id TEXT NOT NULL,
        error        TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS block_thinking (
        block_id INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        role     TEXT NOT NULL,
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
        tool_call_id         TEXT,
        created_at           TEXT NOT NULL DEFAULT (datetime('now')),
        completed_at         TEXT
    );

    CREATE INDEX IF NOT EXISTS idx_code_executions_conversation
        ON code_executions(conversation_id);
    ",
    // v2: search provider selection per conversation
    "ALTER TABLE conversations ADD COLUMN search_provider_key TEXT;",
    // v3: at most one system_prompt block per conversation
    "CREATE TRIGGER IF NOT EXISTS trg_unique_system_prompt
         BEFORE INSERT ON conversation_blocks
         WHEN (SELECT block_type FROM blocks WHERE id = NEW.block_id) = 'system_prompt'
     BEGIN
         SELECT RAISE(ABORT, 'conversation already has a system prompt')
         WHERE EXISTS (
             SELECT 1 FROM conversation_blocks cb
             JOIN blocks b ON b.id = cb.block_id
             WHERE cb.conversation_id = NEW.conversation_id
               AND b.block_type = 'system_prompt'
         );
     END;",
    // v4: persistent file attachments with sparse download tracking
    "CREATE TABLE IF NOT EXISTS attachments (
        id         TEXT PRIMARY KEY,
        url        TEXT,
        filename   TEXT NOT NULL,
        mime       TEXT NOT NULL,
        total_size INTEGER NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE TABLE IF NOT EXISTS attachment_headers (
        attachment_id TEXT NOT NULL REFERENCES attachments(id) ON DELETE CASCADE,
        name          TEXT NOT NULL,
        value         TEXT NOT NULL,
        PRIMARY KEY (attachment_id, name)
    );

    CREATE TABLE IF NOT EXISTS attachment_ranges (
        attachment_id TEXT NOT NULL REFERENCES attachments(id) ON DELETE CASCADE,
        start         INTEGER NOT NULL,
        end           INTEGER NOT NULL,
        PRIMARY KEY (attachment_id, start)
    );

    CREATE INDEX IF NOT EXISTS idx_attachment_ranges_id
        ON attachment_ranges(attachment_id);",
    // v5: tool result/error blocks reference the tool_call block_id for
    // unambiguous matching (model tool_call_ids can be duplicated)
    "ALTER TABLE block_tool_result ADD COLUMN source_block_id INTEGER REFERENCES blocks(id);
     ALTER TABLE block_tool_error ADD COLUMN source_block_id INTEGER REFERENCES blocks(id);
     ALTER TABLE code_executions ADD COLUMN source_block_id INTEGER REFERENCES blocks(id);",
    // v6: tool activity blocks
    "CREATE TABLE IF NOT EXISTS block_tool_activity (
        block_id            INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        tool_call_block_id  INTEGER NOT NULL REFERENCES blocks(id),
        activity_type       TEXT NOT NULL,
        query               TEXT
    );

    CREATE INDEX IF NOT EXISTS idx_block_tool_activity_tool_call
        ON block_tool_activity(tool_call_block_id);

    CREATE TABLE IF NOT EXISTS block_search_result (
        block_id            INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        activity_block_id   INTEGER NOT NULL REFERENCES block_tool_activity(block_id),
        title               TEXT NOT NULL,
        url                 TEXT NOT NULL,
        snippet             TEXT
    );

    CREATE INDEX IF NOT EXISTS idx_block_search_result_activity
        ON block_search_result(activity_block_id);

    CREATE TABLE IF NOT EXISTS block_search_complete (
        block_id            INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        activity_block_id   INTEGER NOT NULL REFERENCES block_tool_activity(block_id)
    );",
    // v7: split generic tool_activity into per-activity-type tables
    //
    // block_tool_activity → block_search_activity (search owns its schema)
    // Recreate child tables with corrected FKs.
    // New: block_fetch_activity, block_fetch_complete
    "
    -- 1. New search activity table
    CREATE TABLE IF NOT EXISTS block_search_activity (
        block_id            INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        tool_call_block_id  INTEGER NOT NULL REFERENCES blocks(id),
        query               TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_block_search_activity_tool_call
        ON block_search_activity(tool_call_block_id);

    -- Migrate data
    INSERT INTO block_search_activity (block_id, tool_call_block_id, query)
        SELECT block_id, tool_call_block_id, COALESCE(query, '')
        FROM block_tool_activity
        WHERE activity_type = 'search';

    UPDATE blocks SET block_type = 'search_activity'
        WHERE id IN (SELECT block_id FROM block_search_activity);

    -- 2. Recreate child tables with FK → block_search_activity
    CREATE TABLE block_search_result_v7 (
        block_id            INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        activity_block_id   INTEGER NOT NULL REFERENCES block_search_activity(block_id),
        title               TEXT NOT NULL,
        url                 TEXT NOT NULL,
        snippet             TEXT
    );
    INSERT INTO block_search_result_v7 SELECT * FROM block_search_result;
    DROP TABLE block_search_result;
    ALTER TABLE block_search_result_v7 RENAME TO block_search_result;
    CREATE INDEX IF NOT EXISTS idx_block_search_result_activity
        ON block_search_result(activity_block_id);

    CREATE TABLE block_search_complete_v7 (
        block_id            INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        activity_block_id   INTEGER NOT NULL REFERENCES block_search_activity(block_id)
    );
    INSERT INTO block_search_complete_v7 SELECT * FROM block_search_complete;
    DROP TABLE block_search_complete;
    ALTER TABLE block_search_complete_v7 RENAME TO block_search_complete;

    -- 3. Drop the generic table
    DROP TABLE IF EXISTS block_tool_activity;

    -- 4. Fetch activity
    CREATE TABLE IF NOT EXISTS block_fetch_activity (
        block_id            INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        tool_call_block_id  INTEGER NOT NULL REFERENCES blocks(id),
        url                 TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_block_fetch_activity_tool_call
        ON block_fetch_activity(tool_call_block_id);

    CREATE TABLE IF NOT EXISTS block_fetch_complete (
        block_id            INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
        activity_block_id   INTEGER NOT NULL REFERENCES block_fetch_activity(block_id),
        mime                TEXT NOT NULL,
        filename            TEXT NOT NULL,
        total_bytes         INTEGER NOT NULL
    );
    ",
];

pub fn run(conn: &Connection) -> rusqlite::Result<()> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

    for (i, sql) in MIGRATIONS.iter().enumerate() {
        let version = (i + 1) as u32;
        if version > current {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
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
