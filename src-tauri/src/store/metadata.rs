use rusqlite::params;

use crate::chat::Block;
use crate::store::{Store, StoreError};

impl Store {
    /// A conversation's metadata rows in insertion order, surfaced as the
    /// generic `Block` shape the agency layer drives (docs/block-agency.md
    /// §8): `id` = the metadata row id, `block_type` = `meta_type`, fields
    /// carry content/source_block_id. The type-string namespace question is
    /// settled HERE, at the read: meta_type values (`title_request`,
    /// `title_response`) are their own closed set that never collides with
    /// conversation block_type strings, so no discriminator is needed and
    /// the agency machinery stays a plain type-string → variant map.
    pub async fn list_metadata_blocks(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<Block>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, meta_type, source_block_id, content, created_at
                 FROM metadata WHERE conversation_id = ?1 ORDER BY id",
            )?;
            let rows = stmt.query_map([conversation_id], |row| {
                let mut fields = serde_json::Map::new();
                if let Some(source) = row.get::<_, Option<i64>>(2)? {
                    fields.insert("source_block_id".into(), source.into());
                }
                if let Some(content) = row.get::<_, Option<String>>(3)? {
                    fields.insert("content".into(), content.into());
                }
                Ok(Block {
                    id: row.get(0)?,
                    role: None,
                    block_type: row.get(1)?,
                    created_at: row.get(4)?,
                    fields,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
        .await
    }

    /// How far the ratchet has CONFIRMED driving this conversation's
    /// METADATA ledger — the metadata side's own cursor (docs/block-agency.md
    /// §8: one machinery, two ledgers, two cursors that never interact).
    /// 0 = nothing confirmed — the drive re-derives from the start.
    pub async fn metadata_cursor(&self, conversation_id: i64) -> Result<i64, StoreError> {
        self.run(move |conn| {
            conn.query_row(
                "SELECT last_processed_metadata_id FROM conversations WHERE id = ?1",
                [conversation_id],
                |row| row.get(0),
            )
            .map_err(Into::into)
        })
        .await
    }

    /// Advance the metadata cursor. Same single-field-write contract as the
    /// conversation cursor (§3.1); metadata rows stay append-only.
    pub async fn update_metadata_cursor(
        &self,
        conversation_id: i64,
        metadata_id: i64,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "UPDATE conversations SET last_processed_metadata_id = ?1 WHERE id = ?2",
                params![metadata_id, conversation_id],
            )?;
            Ok(())
        })
        .await
    }

    /// Insert a metadata row for a conversation.
    pub async fn insert_metadata(
        &self,
        conversation_id: i64,
        meta_type: &str,
        source_block_id: Option<i64>,
        content: Option<&str>,
    ) -> Result<i64, StoreError> {
        let meta_type = meta_type.to_owned();
        let content = content.map(|s| s.to_owned());
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO metadata (conversation_id, meta_type, source_block_id, content)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![conversation_id, meta_type, source_block_id, content],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    /// Check whether a metadata row of the given type exists for a conversation.
    pub async fn has_metadata(
        &self,
        conversation_id: i64,
        meta_type: &str,
    ) -> Result<bool, StoreError> {
        let meta_type = meta_type.to_owned();
        self.run(move |conn| {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM metadata WHERE conversation_id = ?1 AND meta_type = ?2)",
                rusqlite::params![conversation_id, meta_type],
                |row| row.get(0),
            )?;
            Ok(exists)
        })
        .await
    }

    /// Check whether a conversation has any assistant-role blocks (at least one
    /// complete turn has occurred). Role lives on the per-type content tables,
    /// not on `blocks` — probed across every role-carrying table.
    pub async fn has_assistant_blocks(&self, conversation_id: i64) -> Result<bool, StoreError> {
        self.run(move |conn| {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM conversation_blocks cb
                    JOIN (
                        SELECT block_id, role FROM block_text
                        UNION ALL SELECT block_id, role FROM block_quote
                        UNION ALL SELECT block_id, role FROM block_code
                        UNION ALL SELECT block_id, role FROM block_thinking
                        UNION ALL SELECT block_id, role FROM block_tool_call
                    ) r ON r.block_id = cb.block_id
                    WHERE cb.conversation_id = ?1 AND r.role = 'assistant'
                )",
                [conversation_id],
                |row| row.get(0),
            )?;
            Ok(exists)
        })
        .await
    }
}
