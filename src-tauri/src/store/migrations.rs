use rusqlite::Connection;

const MIGRATIONS: &[&str] = &[
    // v1: initial schema
    // Sessions intentionally have no state column — agents and lattice are
    // ephemeral runtime state. All sessions rehydrate as Draft on restart.
    "CREATE TABLE projects (
        id   TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        path TEXT NOT NULL UNIQUE
    );

    CREATE TABLE providers (
        id            TEXT PRIMARY KEY,
        name          TEXT NOT NULL,
        provider_type TEXT NOT NULL,
        api_key       TEXT NOT NULL,
        base_url      TEXT
    );

    CREATE TABLE sessions (
        id           TEXT PRIMARY KEY,
        project_path TEXT NOT NULL,
        branch       TEXT,
        created_at   TEXT NOT NULL DEFAULT (datetime('now'))
    );",
    // v2: chat mode — standalone conversations independent of sessions/agents
    "CREATE TABLE conversations (
        id          TEXT PRIMARY KEY,
        title       TEXT,
        provider_id TEXT NOT NULL,
        model       TEXT NOT NULL,
        created_at  TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE TABLE messages (
        id              TEXT PRIMARY KEY,
        conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        role            TEXT NOT NULL,
        content         TEXT NOT NULL,
        created_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE INDEX idx_messages_conversation ON messages(conversation_id, created_at);",
    // v3: conversation branching — junction table model with integer IDs
    // Messages become standalone entities shared across conversations via chat_messages.
    // DB wipe required for this migration (drop + recreate).
    "DROP TABLE IF EXISTS messages;
    DROP TABLE IF EXISTS conversations;

    CREATE TABLE conversations (
        id          INTEGER PRIMARY KEY,
        parent_id   INTEGER REFERENCES conversations(id) ON DELETE SET NULL,
        title       TEXT,
        provider_id TEXT NOT NULL,
        model       TEXT NOT NULL,
        created_at  TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE INDEX idx_conversations_parent ON conversations(parent_id);

    CREATE TABLE messages (
        id         INTEGER PRIMARY KEY,
        role       TEXT NOT NULL,
        content    TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE TABLE chat_messages (
        id         INTEGER PRIMARY KEY,
        chat_id    INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE
    );

    CREATE INDEX idx_chat_messages_chat ON chat_messages(chat_id);",
    // v4: models table — normalizes model metadata out of conversations.
    // Enables recents/frequency queries and preserves display names for vanished models.
    "PRAGMA foreign_keys = OFF;

    CREATE TABLE models (
        id           INTEGER PRIMARY KEY,
        external_id  TEXT NOT NULL,
        display_name TEXT NOT NULL,
        vendor       TEXT NOT NULL DEFAULT '',
        provider_id  TEXT NOT NULL,
        created_at   TEXT NOT NULL DEFAULT (datetime('now')),
        UNIQUE(external_id, provider_id)
    );

    INSERT OR IGNORE INTO models (external_id, display_name, vendor, provider_id)
    SELECT DISTINCT model, model, '', provider_id FROM conversations;

    CREATE TABLE conversations_v4 (
        id        INTEGER PRIMARY KEY,
        parent_id INTEGER REFERENCES conversations_v4(id) ON DELETE SET NULL,
        title     TEXT,
        model_id  INTEGER NOT NULL REFERENCES models(id),
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE INDEX idx_conv_v4_parent ON conversations_v4(parent_id);

    INSERT INTO conversations_v4 (id, parent_id, title, model_id, created_at)
    SELECT c.id, c.parent_id, c.title, m.id, c.created_at
    FROM conversations c
    JOIN models m ON m.external_id = c.model AND m.provider_id = c.provider_id;

    DROP TABLE conversations;
    ALTER TABLE conversations_v4 RENAME TO conversations;

    PRAGMA foreign_keys = ON;",
    // v5: provider module architecture — isolated per-provider config tables,
    // shared registry, and Claude Code session management.
    "PRAGMA foreign_keys = OFF;

    -- Shared registry: identity only, no config
    CREATE TABLE provider_instances (
        id         TEXT PRIMARY KEY,
        type       TEXT NOT NULL,
        name       TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );

    -- Per-provider config tables
    CREATE TABLE provider_anthropic (
        provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        api_key     TEXT NOT NULL,
        base_url    TEXT
    );

    CREATE TABLE provider_openai (
        provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        api_key     TEXT NOT NULL,
        base_url    TEXT
    );

    CREATE TABLE provider_openrouter (
        provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        api_key     TEXT NOT NULL,
        base_url    TEXT
    );

    CREATE TABLE provider_claude_code (
        provider_id      TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        source           TEXT NOT NULL DEFAULT 'auto_detect',
        flake_url        TEXT,
        binary_path      TEXT,
        use_subscription INTEGER NOT NULL DEFAULT 1,
        api_key          TEXT
    );

    CREATE TABLE provider_claude_code_sessions (
        conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
        provider_id     TEXT NOT NULL REFERENCES provider_instances(id) ON DELETE CASCADE,
        session_id      TEXT NOT NULL,
        created_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );

    -- Migrate existing providers → registry + per-type config tables
    INSERT INTO provider_instances (id, type, name)
    SELECT id, provider_type, name FROM providers;

    INSERT INTO provider_anthropic (provider_id, api_key, base_url)
    SELECT id, api_key, base_url FROM providers WHERE provider_type = 'anthropic';

    INSERT INTO provider_openai (provider_id, api_key, base_url)
    SELECT id, api_key, base_url FROM providers WHERE provider_type = 'openai';

    INSERT INTO provider_openrouter (provider_id, api_key, base_url)
    SELECT id, api_key, base_url FROM providers WHERE provider_type = 'openrouter';

    DROP TABLE providers;

    PRAGMA foreign_keys = ON;",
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
        run(&conn).unwrap();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);
    }

    #[test]
    fn idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        run(&conn).unwrap();
        run(&conn).unwrap();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as u32);
    }
}
