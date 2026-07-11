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
    // v7: drop dead state/inactive_reason columns (state is derived from block data)
    "DROP INDEX IF EXISTS idx_conversations_state;
     ALTER TABLE conversations DROP COLUMN state;
     ALTER TABLE conversations DROP COLUMN inactive_reason;",
    // v8: metadata table for derived conversation properties (titles, summaries, tags);
    //     drop title/title_volatile from conversations (titles live in metadata now)
    "ALTER TABLE conversations DROP COLUMN title;
     ALTER TABLE conversations DROP COLUMN title_volatile;

     CREATE TABLE IF NOT EXISTS metadata (
        id                INTEGER PRIMARY KEY,
        conversation_id   INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        meta_type         TEXT NOT NULL,
        source_block_id   INTEGER REFERENCES blocks(id),
        content           TEXT,
        created_at        TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE INDEX IF NOT EXISTS idx_metadata_conversation_type
        ON metadata(conversation_id, meta_type);",
    // v9: recover missing v6 tables (schema drift fix)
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
    // v10: per-conversation reasoning effort. NULL = defer to the provider's
    //      own default; otherwise a canonical level key (e.g. "low", "xhigh").
    "ALTER TABLE conversations ADD COLUMN reasoning TEXT;",
    // v11: opaque reasoning continuity payloads (docs/reasoning-subsystem.md §8.4).
    //      SQLite allows one ADD COLUMN per ALTER TABLE — separate statements,
    //      the v5 precedent. All nullable: NULL opaque_kind = a reasoning block
    //      with no continuity payload (the common case). The sidecar table holds
    //      OpenRouter's reasoning_details entries relationally, one row each,
    //      order-preserving for verbatim rebuild and format-gated replay.
    "ALTER TABLE block_thinking ADD COLUMN opaque_kind TEXT;      -- variant tag: openai_responses|anthropic|openrouter|mistral
     ALTER TABLE block_thinking ADD COLUMN opaque_data TEXT;      -- scalar payload (encrypted_content / signature); NULL for openrouter|mistral
     ALTER TABLE block_thinking ADD COLUMN opaque_item_id TEXT;   -- OpenAI reasoning-item id (rs_…); NULL otherwise

     CREATE TABLE IF NOT EXISTS block_reasoning_detail (
         block_id        INTEGER NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
         position        INTEGER NOT NULL,
         entry_type      TEXT NOT NULL,
         entry_id        TEXT,
         upstream_format TEXT NOT NULL,
         idx             INTEGER,
         content         TEXT NOT NULL,
         signature       TEXT,
         PRIMARY KEY (block_id, position)
     );",
    // v12: block-agency orchestration schema (docs/block-agency.md §3.1, §7).
    //      last_processed_block_id is the processed cursor — the ONE mutable
    //      single-field write on a conversation's orchestration state; blocks
    //      stay append-only. 0 = nothing confirmed: old conversations re-derive
    //      from the start (every run() is idempotent). block_tool_call.interactive
    //      is stamped at insert so the block answers from its own data on replay.
    //      The approval content tables land now, wired in stage 3: for_block_id
    //      points at the covered block; who denied is structural — system_reason
    //      vs user_reason, two fields, not a string + flag.
    "ALTER TABLE conversations ADD COLUMN last_processed_block_id INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE block_tool_call ADD COLUMN interactive INTEGER NOT NULL DEFAULT 0;

     CREATE TABLE IF NOT EXISTS block_approval_request (
         block_id     INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
         for_block_id INTEGER NOT NULL REFERENCES blocks(id)
     );

     CREATE TABLE IF NOT EXISTS block_approval_decision (
         block_id      INTEGER PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
         for_block_id  INTEGER NOT NULL REFERENCES blocks(id),
         decision      TEXT NOT NULL,
         system_reason TEXT,
         user_reason   TEXT
     );",
    // v13: the metadata ledger's own processed cursor (docs/block-agency.md
    //      §8: one machinery, two ledgers — each ledger carries its own
    //      cursor and the two never interact). Same contract as v12's
    //      last_processed_block_id: 0 = nothing confirmed, the first drive
    //      re-derives the metadata ledger from the start.
    "ALTER TABLE conversations ADD COLUMN last_processed_metadata_id INTEGER NOT NULL DEFAULT 0;",
];

pub fn run(conn: &Connection) -> rusqlite::Result<()> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    tracing::info!(current, migrations_count = MIGRATIONS.len(), "migrations: checking");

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

    fn table_columns(conn: &Connection, table: &str) -> Vec<String> {
        conn.prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// v11 (§8.4 item 1): a fresh database carries the three nullable opaque
    /// columns on block_thinking and the block_reasoning_detail sidecar with
    /// its (block_id, position) primary key.
    #[test]
    fn v11_adds_opaque_columns_and_reasoning_detail_sidecar() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        run(&conn).unwrap();

        let thinking = table_columns(&conn, "block_thinking");
        for col in ["opaque_kind", "opaque_data", "opaque_item_id"] {
            assert!(thinking.contains(&col.to_string()), "block_thinking has {col}");
        }

        let sidecar = table_columns(&conn, "block_reasoning_detail");
        assert_eq!(
            sidecar,
            vec![
                "block_id", "position", "entry_type", "entry_id",
                "upstream_format", "idx", "content", "signature",
            ]
        );

        // (block_id, position) is the primary key — a duplicate position for
        // the same block must be rejected.
        conn.execute_batch(
            "INSERT INTO blocks (block_type) VALUES ('thinking');
             INSERT INTO block_reasoning_detail (block_id, position, entry_type, upstream_format, content)
                 VALUES (1, 0, 'reasoning.text', 'anthropic-claude-v1', 'x');",
        )
        .unwrap();
        let dup = conn.execute(
            "INSERT INTO block_reasoning_detail (block_id, position, entry_type, upstream_format, content)
                 VALUES (1, 0, 'reasoning.text', 'anthropic-claude-v1', 'y')",
            [],
        );
        assert!(dup.is_err(), "duplicate (block_id, position) violates the PK");
    }

    /// A v10-shaped database (pre-Stage-4) upgrades in place: existing
    /// thinking rows survive with NULL opaque columns.
    #[test]
    fn v10_database_upgrades_to_v11() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();

        // Replay only the first 10 migrations — the on-disk shape before v11.
        for (i, sql) in MIGRATIONS[..10].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (i + 1) as u32).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO blocks (block_type) VALUES ('thinking');
             INSERT INTO block_thinking (block_id, role, content) VALUES (1, 'assistant', 'old row');",
        )
        .unwrap();

        run(&conn).unwrap();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);

        let (content, kind): (String, Option<String>) = conn
            .query_row(
                "SELECT content, opaque_kind FROM block_thinking WHERE block_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(content, "old row");
        assert_eq!(kind, None, "pre-v11 rows read back with no payload");
    }

    /// v12 (block-agency §3.1, §7): the processed cursor on conversations,
    /// the interactive stamp on tool calls, and the approval content tables.
    #[test]
    fn v12_adds_cursor_interactive_and_approval_tables() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        run(&conn).unwrap();

        assert!(table_columns(&conn, "conversations").contains(&"last_processed_block_id".to_string()));
        assert!(table_columns(&conn, "block_tool_call").contains(&"interactive".to_string()));
        assert_eq!(
            table_columns(&conn, "block_approval_request"),
            vec!["block_id", "for_block_id"]
        );
        assert_eq!(
            table_columns(&conn, "block_approval_decision"),
            vec!["block_id", "for_block_id", "decision", "system_reason", "user_reason"]
        );
    }

    /// A v11-shaped database upgrades in place: existing conversations read
    /// back with cursor 0 (nothing confirmed — re-derive from the start) and
    /// existing tool calls read back non-interactive.
    #[test]
    fn v11_database_upgrades_to_v12() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();

        for (i, sql) in MIGRATIONS[..11].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (i + 1) as u32).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO models (external_id, display_name, provider_id) VALUES ('m', 'M', 'p');
             INSERT INTO conversations (model_id) VALUES (1);
             INSERT INTO blocks (block_type) VALUES ('tool_call');
             INSERT INTO block_tool_call (block_id, role, tool_call_id, name, input)
                 VALUES (1, 'assistant', 'call_1', 'read_file', '{}');",
        )
        .unwrap();

        run(&conn).unwrap();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);

        let cursor: i64 = conn
            .query_row("SELECT last_processed_block_id FROM conversations WHERE id = 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(cursor, 0, "pre-v12 conversations start with nothing confirmed");

        let interactive: i64 = conn
            .query_row("SELECT interactive FROM block_tool_call WHERE block_id = 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(interactive, 0, "pre-v12 tool calls read back non-interactive");
    }

    /// v13 (block-agency §8): a fresh database carries the metadata ledger's
    /// own cursor column, defaulting to 0 — distinct from the conversation
    /// cursor of v12.
    #[test]
    fn v13_adds_the_metadata_cursor() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        run(&conn).unwrap();

        let columns = table_columns(&conn, "conversations");
        assert!(columns.contains(&"last_processed_metadata_id".to_string()));
        assert!(
            columns.contains(&"last_processed_block_id".to_string()),
            "the two cursors coexist as separate columns"
        );
    }

    /// A v12-shaped database upgrades in place: existing conversations read
    /// back with metadata cursor 0 (nothing confirmed — the first metadata
    /// drive re-derives from the start), and re-running is idempotent.
    #[test]
    fn v12_database_upgrades_to_v13() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();

        for (i, sql) in MIGRATIONS[..12].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", (i + 1) as u32).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO models (external_id, display_name, provider_id) VALUES ('m', 'M', 'p');
             INSERT INTO conversations (model_id) VALUES (1);
             INSERT INTO metadata (conversation_id, meta_type) VALUES (1, 'title_request');",
        )
        .unwrap();

        run(&conn).unwrap();
        run(&conn).unwrap(); // idempotent

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);

        let cursor: i64 = conn
            .query_row("SELECT last_processed_metadata_id FROM conversations WHERE id = 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(cursor, 0, "pre-v13 conversations start with nothing confirmed");

        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM metadata WHERE conversation_id = 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1, "existing metadata rows survive the upgrade");
    }
}
