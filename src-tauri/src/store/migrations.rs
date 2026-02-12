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
