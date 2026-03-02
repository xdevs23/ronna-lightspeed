use rusqlite::OptionalExtension;
use tracing::warn;

use super::{ProviderInstance, Store, StoreError};

impl Store {
    // ─── Provider instances ─────────────────────────────────────────────

    pub fn list_provider_instances(&self) -> Result<Vec<ProviderInstance>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, type, name FROM provider_instances ORDER BY name",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ProviderInstance {
                    id: row.get(0)?,
                    provider_type: row.get(1)?,
                    name: row.get(2)?,
                })
            })?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted provider row")).ok())
            .collect();
        Ok(rows)
    }

    pub fn find_provider_instance(&self, id: &str) -> Result<Option<ProviderInstance>, StoreError> {
        let conn = self.conn()?;
        conn.prepare("SELECT id, type, name FROM provider_instances WHERE id = ?1")?
            .query_row([id], |row| {
                Ok(ProviderInstance {
                    id: row.get(0)?,
                    provider_type: row.get(1)?,
                    name: row.get(2)?,
                })
            })
            .optional()
            .map_err(Into::into)
    }

    pub fn save_provider_instance(&self, instance: &ProviderInstance) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO provider_instances (id, type, name)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET type = excluded.type, name = excluded.name",
            (&instance.id, &instance.provider_type, &instance.name),
        )?;
        Ok(())
    }

    pub fn delete_provider_instance(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM provider_instances WHERE id = ?1", [id])?;
        Ok(())
    }

    // ─── Claude Code sessions ───────────────────────────────────────────

    pub fn get_claude_code_session(&self, conversation_id: i64) -> Result<Option<String>, StoreError> {
        let conn = self.conn()?;
        conn.prepare(
            "SELECT session_id FROM provider_claude_code_sessions WHERE conversation_id = ?1",
        )?
        .query_row([conversation_id], |row| row.get(0))
        .optional()
        .map_err(Into::into)
    }

    pub fn save_claude_code_session(
        &self,
        conversation_id: i64,
        provider_id: &str,
        session_id: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO provider_claude_code_sessions (conversation_id, provider_id, session_id)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(conversation_id) DO UPDATE SET session_id = excluded.session_id",
            (conversation_id, provider_id, session_id),
        )?;
        Ok(())
    }

}
