use rusqlite::Connection;

use crate::chat::ModelEntry;

use super::{Store, StoreError};

/// Resolve (upsert) a model row and return its DB id.
/// Free function so it can be called from within other store closures.
pub(super) fn resolve_model(
    conn: &Connection,
    provider_id: &str,
    external_id: &str,
    display_name: &str,
    vendor: &str,
) -> Result<i64, StoreError> {
    conn.execute(
        "INSERT OR IGNORE INTO models (external_id, display_name, vendor, provider_id)
         VALUES (?1, ?2, ?3, ?4)",
        (external_id, display_name, vendor, provider_id),
    )?;
    let id: i64 = conn.query_row(
        "SELECT id FROM models WHERE external_id = ?1 AND provider_id = ?2",
        (external_id, provider_id),
        |row| row.get(0),
    )?;
    Ok(id)
}

impl Store {
    pub async fn resolve_model(
        &self,
        provider_id: String,
        external_id: String,
        display_name: String,
        vendor: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            resolve_model(conn, &provider_id, &external_id, &display_name, &vendor)
        }).await
    }

    pub async fn recent_models(&self, limit: usize) -> Result<Vec<ModelEntry>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
                        COALESCE(p.name, m.provider_id)
                 FROM models m
                 JOIN conversations c ON c.model_id = m.id
                 LEFT JOIN provider_instances p ON p.id = m.provider_id
                 GROUP BY m.id
                 ORDER BY MAX(c.created_at) DESC
                 LIMIT ?1",
            )?;
            let rows = stmt
                .query_map([limit as i64], row_to_model_entry)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        }).await
    }

    pub async fn frequent_models(
        &self,
        limit: usize,
        exclude_ids: Vec<i64>,
    ) -> Result<Vec<ModelEntry>, StoreError> {
        self.run(move |conn| {
            let placeholders = if exclude_ids.is_empty() {
                "SELECT NULL WHERE 0".to_string()
            } else {
                exclude_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(",")
            };
            let sql = format!(
                "SELECT m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
                        COALESCE(p.name, m.provider_id)
                 FROM models m
                 JOIN conversations c ON c.model_id = m.id
                 JOIN chat_messages cm ON cm.chat_id = c.id
                 LEFT JOIN provider_instances p ON p.id = m.provider_id
                 WHERE m.id NOT IN ({placeholders})
                 GROUP BY m.id
                 ORDER BY COUNT(cm.id) DESC
                 LIMIT ?1"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt
                .query_map([limit as i64], row_to_model_entry)?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        }).await
    }
}

fn row_to_model_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<ModelEntry> {
    Ok(ModelEntry {
        id: Some(row.get(0)?),
        external_id: row.get(1)?,
        display_name: row.get(2)?,
        vendor: row.get(3)?,
        provider_id: row.get(4)?,
        provider_name: row.get(5)?,
        // Persisted entries (recents/frequents) carry no capability — it's
        // live data; the picker enriches from the catalog by external_id.
        reasoning: Default::default(),
    })
}
