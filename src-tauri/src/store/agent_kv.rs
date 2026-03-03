use rusqlite::{OptionalExtension, params};

use super::{Store, StoreError};

impl Store {
    pub async fn agent_store_get(
        &self,
        conversation_id: i64,
        key: String,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        self.run(move |conn| {
            let json: Option<String> = conn
                .prepare(
                    "SELECT value FROM agent_kv WHERE conversation_id = ?1 AND key = ?2",
                )?
                .query_row(params![conversation_id, key], |row| row.get(0))
                .optional()?;

            match json {
                Some(s) => Ok(serde_json::from_str(&s).ok()),
                None => Ok(None),
            }
        }).await
    }

    pub async fn agent_store_set(
        &self,
        conversation_id: i64,
        key: String,
        value: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            let json = serde_json::to_string(&value)
                .map_err(|e| StoreError::Other(e.to_string()))?;
            conn.execute(
                "INSERT INTO agent_kv (conversation_id, key, value, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(conversation_id, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                params![conversation_id, key, json, now],
            )?;
            Ok(())
        }).await
    }

    pub async fn agent_store_delete(
        &self,
        conversation_id: i64,
        key: String,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "DELETE FROM agent_kv WHERE conversation_id = ?1 AND key = ?2",
                params![conversation_id, key],
            )?;
            Ok(())
        }).await
    }

    pub async fn agent_store_list(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<(String, serde_json::Value)>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT key, value FROM agent_kv WHERE conversation_id = ?1 ORDER BY key",
            )?;
            let rows = stmt.query_map(params![conversation_id], |row| {
                let key: String = row.get(0)?;
                let json: String = row.get(1)?;
                Ok((key, json))
            })?;

            let mut entries = Vec::new();
            for row in rows {
                let (key, json) = row?;
                if let Ok(value) = serde_json::from_str(&json) {
                    entries.push((key, value));
                }
            }
            Ok(entries)
        }).await
    }
}
