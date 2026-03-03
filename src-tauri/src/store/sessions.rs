use crate::session::types::{SessionConfig, SessionId, SessionRow};

use super::{Store, StoreError, path_to_str};

impl Store {
    pub async fn list_sessions(&self) -> Result<Vec<SessionRow>, StoreError> {
        self.run(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, project_path, branch, created_at FROM sessions ORDER BY created_at",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(SessionRow {
                        id: row.get(0)?,
                        project_path: row.get(1)?,
                        branch: row.get(2)?,
                        created_at: row.get(3)?,
                    })
                })?
                .filter_map(|r| r.map_err(|e| tracing::warn!(error = %e, "skipping corrupted session row")).ok())
                .collect();
            Ok(rows)
        }).await
    }

    pub async fn insert_session(&self, id: SessionId, config: SessionConfig) -> Result<(), StoreError> {
        self.run(move |conn| {
            let path_str = path_to_str(&config.project_path)?;
            conn.execute(
                "INSERT INTO sessions (id, project_path) VALUES (?1, ?2)",
                (id.to_string(), path_str),
            )?;
            Ok(())
        }).await
    }

    pub async fn update_session_branch(&self, id: SessionId, branch: Option<String>) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "UPDATE sessions SET branch = ?1 WHERE id = ?2",
                (branch.as_deref(), id.to_string()),
            )?;
            Ok(())
        }).await
    }

    pub async fn delete_session(&self, id: SessionId) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute("DELETE FROM sessions WHERE id = ?1", [id.to_string()])?;
            Ok(())
        }).await
    }
}
