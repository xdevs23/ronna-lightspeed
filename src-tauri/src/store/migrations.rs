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
