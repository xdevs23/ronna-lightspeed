use rusqlite::{OptionalExtension, params};
use tracing::warn;

use crate::chat::{BranchPoint, Conversation, ConversationModel};

use super::models::resolve_model;
use super::{Store, StoreError};

impl Store {
    pub async fn create_conversation(
        &self,
        provider_id: String,
        external_id: String,
        display_name: String,
        vendor: String,
    ) -> Result<Conversation, StoreError> {
        self.run(move |conn| {
            let model_id = resolve_model(conn, &provider_id, &external_id, &display_name, &vendor)?;
            conn.execute(
                "INSERT INTO conversations (model_id) VALUES (?1)",
                [model_id],
            )?;
            let id = conn.last_insert_rowid();
            conn.prepare(CONVERSATION_SELECT)?
                .query_row([id], row_to_conversation)
                .map_err(Into::into)
        }).await
    }

    pub async fn find_conversation(&self, id: i64) -> Result<Option<Conversation>, StoreError> {
        self.run(move |conn| {
            conn.prepare(CONVERSATION_SELECT)?
                .query_row([id], row_to_conversation)
                .optional()
                .map_err(Into::into)
        }).await
    }

    pub async fn list_conversations(&self) -> Result<Vec<Conversation>, StoreError> {
        self.run(|conn| {
            let mut stmt = conn.prepare(&format!(
                "{CONVERSATION_SELECT_BASE} ORDER BY c.created_at DESC"
            ))?;
            let rows = stmt
                .query_map([], row_to_conversation)?
                .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted conversation")).ok())
                .collect();
            Ok(rows)
        }).await
    }

    pub async fn list_branches(&self, parent_id: i64) -> Result<Vec<Conversation>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "{CONVERSATION_SELECT_BASE} WHERE c.parent_id = ?1 ORDER BY c.created_at"
            ))?;
            let rows = stmt
                .query_map([parent_id], row_to_conversation)?
                .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted conversation")).ok())
                .collect();
            Ok(rows)
        }).await
    }

    pub async fn set_conversation_search_provider(
        &self,
        id: i64,
        key: Option<String>,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "UPDATE conversations SET search_provider_key = ?1 WHERE id = ?2",
                params![key, id],
            )?;
            Ok(())
        }).await
    }

    pub async fn delete_conversation(&self, id: i64) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
            Ok(())
        }).await
    }

    // ─── Forking ────────────────────────────────────────────────────────

    pub async fn fork_conversation(
        &self,
        source_id: i64,
        up_to_block_id: i64,
        override_provider_id: Option<String>,
        override_external_id: Option<String>,
        override_display_name: Option<String>,
        override_vendor: Option<String>,
        override_search_provider_key: Option<String>,
    ) -> Result<Conversation, StoreError> {
        self.run(move |conn| {
            let fork_model_id = match (&override_provider_id, &override_external_id) {
                (Some(pid), Some(eid)) => {
                    let name = override_display_name.as_deref().unwrap_or(eid);
                    let vendor = override_vendor.as_deref().unwrap_or("");
                    resolve_model(conn, pid, eid, name, vendor)?
                }
                _ => {
                    conn.query_row(
                        "SELECT model_id FROM conversations WHERE id = ?1",
                        [source_id],
                        |row| row.get(0),
                    )?
                }
            };

            let tx = conn.transaction()?;

            // None = inherit from source. Empty string = clear. Non-empty = set.
            let search_key: Option<String> = match &override_search_provider_key {
                Some(k) if k.is_empty() => None,
                Some(k) => Some(k.clone()),
                None => tx.query_row(
                    "SELECT search_provider_key FROM conversations WHERE id = ?1",
                    [source_id],
                    |row| row.get(0),
                )?,
            };

            tx.execute(
                "INSERT INTO conversations (parent_id, model_id, search_provider_key) VALUES (?1, ?2, ?3)",
                rusqlite::params![source_id, fork_model_id, search_key],
            )?;
            let fork_id = tx.last_insert_rowid();

            let cutoff: i64 = tx.query_row(
                "SELECT id FROM conversation_blocks WHERE conversation_id = ?1 AND block_id = ?2",
                (source_id, up_to_block_id),
                |row| row.get(0),
            )?;

            tx.execute(
                "INSERT INTO conversation_blocks (conversation_id, block_id)
                 SELECT ?1, block_id FROM conversation_blocks
                 WHERE conversation_id = ?2 AND id <= ?3
                 ORDER BY id",
                (fork_id, source_id, cutoff),
            )?;

            tx.commit()?;

            conn.prepare(CONVERSATION_SELECT)?
                .query_row([fork_id], row_to_conversation)
                .map_err(Into::into)
        }).await
    }

    pub async fn unlink_conversation(&self, id: i64) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute("UPDATE conversations SET parent_id = NULL WHERE id = ?1", [id])?;
            Ok(())
        }).await
    }

    pub async fn branch_points(&self, conversation_id: i64) -> Result<Vec<BranchPoint>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT fork_cb.block_id, COUNT(*) as branch_count
                 FROM conversations c
                 JOIN (
                     SELECT cb.conversation_id, MAX(cb.id) as max_junction_id
                     FROM conversation_blocks cb
                     WHERE cb.conversation_id IN (SELECT id FROM conversations WHERE parent_id = ?1)
                     AND cb.block_id IN (SELECT block_id FROM conversation_blocks WHERE conversation_id = ?1)
                     GROUP BY cb.conversation_id
                 ) last_shared ON last_shared.conversation_id = c.id
                 JOIN conversation_blocks fork_cb ON fork_cb.id = last_shared.max_junction_id
                 WHERE c.parent_id = ?1
                 GROUP BY fork_cb.block_id",
            )?;
            let rows = stmt
                .query_map([conversation_id], |row| {
                    Ok(BranchPoint {
                        block_id: row.get(0)?,
                        branch_count: row.get(1)?,
                    })
                })?
                .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted branch_point")).ok())
                .collect();
            Ok(rows)
        }).await
    }
}

// ─── Row mapping ─────────────────────────────────────────────────────────

const CONVERSATION_SELECT_BASE: &str =
    "SELECT c.id, c.parent_id, c.created_at,
            m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
            COALESCE(p.name, m.provider_id),
            c.search_provider_key,
            latest_title.content
     FROM conversations c
     JOIN models m ON m.id = c.model_id
     LEFT JOIN provider_instances p ON p.id = m.provider_id
     LEFT JOIN metadata latest_title
       ON latest_title.conversation_id = c.id
      AND latest_title.meta_type = 'title_response'
      AND latest_title.id = (
          SELECT MAX(mt.id) FROM metadata mt
          WHERE mt.conversation_id = c.id AND mt.meta_type = 'title_response'
      )";

const CONVERSATION_SELECT: &str =
    "SELECT c.id, c.parent_id, c.created_at,
            m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
            COALESCE(p.name, m.provider_id),
            c.search_provider_key,
            latest_title.content
     FROM conversations c
     JOIN models m ON m.id = c.model_id
     LEFT JOIN provider_instances p ON p.id = m.provider_id
     LEFT JOIN metadata latest_title
       ON latest_title.conversation_id = c.id
      AND latest_title.meta_type = 'title_response'
      AND latest_title.id = (
          SELECT MAX(mt.id) FROM metadata mt
          WHERE mt.conversation_id = c.id AND mt.meta_type = 'title_response'
      )
     WHERE c.id = ?1";

fn row_to_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        created_at: row.get(2)?,
        title: row.get(10)?,
        model: ConversationModel {
            id: row.get(3)?,
            external_id: row.get(4)?,
            display_name: row.get(5)?,
            vendor: row.get(6)?,
            provider_id: row.get(7)?,
            provider_name: row.get(8)?,
        },
        search_provider_key: row.get(9)?,
    })
}
