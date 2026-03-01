use rusqlite::{OptionalExtension, params};

use crate::chat::{DraftBlock, InputBlock};

use super::blocks::resolve_quote_text;
use super::{Store, StoreError, now_iso8601};

impl Store {
    /// Replace the draft for a conversation with the given blocks.
    /// Creates the draft row if it doesn't exist, or clears and rewrites
    /// the blocks if it does. Runs in a single transaction.
    pub fn save_draft(
        &self,
        conversation_id: i64,
        blocks: &[InputBlock],
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let now = now_iso8601();
        tx.execute(
            "INSERT INTO drafts (conversation_id, updated_at)
             VALUES (?1, ?2)
             ON CONFLICT(conversation_id) DO UPDATE SET updated_at = excluded.updated_at",
            params![conversation_id, now],
        )?;
        let draft_id: i64 = tx.query_row(
            "SELECT id FROM drafts WHERE conversation_id = ?1",
            [conversation_id],
            |row| row.get(0),
        )?;

        tx.execute("DELETE FROM draft_blocks WHERE draft_id = ?1", [draft_id])?;

        for (pos, block) in blocks.iter().enumerate() {
            match block {
                InputBlock::Text { content } => {
                    tx.execute(
                        "INSERT INTO draft_blocks (draft_id, position, block_type)
                         VALUES (?1, ?2, 'text')",
                        params![draft_id, pos as i64],
                    )?;
                    let block_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO draft_block_text (block_id, content) VALUES (?1, ?2)",
                        params![block_id, content],
                    )?;
                }
                InputBlock::Quote {
                    quoted_message_id,
                    substring_start,
                    substring_end,
                } => {
                    tx.execute(
                        "INSERT INTO draft_blocks (draft_id, position, block_type)
                         VALUES (?1, ?2, 'quote')",
                        params![draft_id, pos as i64],
                    )?;
                    let block_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO draft_block_quote (block_id, quoted_message_id, substring_start, substring_end)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![block_id, quoted_message_id, substring_start, substring_end],
                    )?;
                }
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Load draft blocks for a conversation. Returns an empty vec if no
    /// draft exists. Quote blocks include the resolved quoted text.
    pub fn load_draft(&self, conversation_id: i64) -> Result<Vec<DraftBlock>, StoreError> {
        let conn = self.conn()?;

        let draft_id: Option<i64> = conn
            .prepare("SELECT id FROM drafts WHERE conversation_id = ?1")?
            .query_row([conversation_id], |row| row.get(0))
            .optional()?;

        let draft_id = match draft_id {
            Some(id) => id,
            None => return Ok(Vec::new()),
        };

        let mut stmt = conn.prepare(
            "SELECT db.block_type, dbt.content,
                    dbq.quoted_message_id, dbq.substring_start, dbq.substring_end
             FROM draft_blocks db
             LEFT JOIN draft_block_text dbt ON dbt.block_id = db.id
             LEFT JOIN draft_block_quote dbq ON dbq.block_id = db.id
             WHERE db.draft_id = ?1
             ORDER BY db.position",
        )?;

        let blocks: Vec<DraftBlock> = stmt
            .query_map([draft_id], |row| {
                let block_type: String = row.get(0)?;
                match block_type.as_str() {
                    "quote" => {
                        let msg_id: i64 = row.get(2)?;
                        let start: i64 = row.get(3)?;
                        let end: i64 = row.get(4)?;
                        Ok(DraftBlock::Quote {
                            quoted_message_id: msg_id,
                            substring_start: start,
                            substring_end: end,
                            text: String::new(),
                        })
                    }
                    _ => Ok(DraftBlock::Text {
                        content: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    }),
                }
            })?
            .filter_map(|r| r.ok())
            .collect();

        let blocks = blocks
            .into_iter()
            .map(|b| match b {
                DraftBlock::Quote {
                    quoted_message_id,
                    substring_start,
                    substring_end,
                    ..
                } => {
                    let text = resolve_quote_text(&conn, quoted_message_id, substring_start, substring_end);
                    DraftBlock::Quote {
                        quoted_message_id,
                        substring_start,
                        substring_end,
                        text,
                    }
                }
                other => other,
            })
            .collect();

        Ok(blocks)
    }

    /// Promote a draft to a user message: moves blocks from draft tables
    /// into message tables in a single transaction. Returns the new message
    /// ID. Deletes the draft. Fails if no draft exists.
    pub fn promote_draft(&self, conversation_id: i64) -> Result<i64, StoreError> {
        let now = now_iso8601();
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let draft_id: i64 = tx
            .prepare("SELECT id FROM drafts WHERE conversation_id = ?1")?
            .query_row([conversation_id], |row| row.get(0))
            .map_err(|_| StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))?;

        tx.execute(
            "INSERT INTO messages (role, status, created_at) VALUES ('user', 'staged', ?1)",
            params![now],
        )?;
        let message_id = tx.last_insert_rowid();

        tx.execute(
            "INSERT INTO chat_messages (chat_id, message_id) VALUES (?1, ?2)",
            (conversation_id, message_id),
        )?;

        let block_ids: Vec<(i64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, block_type FROM draft_blocks
                 WHERE draft_id = ?1 ORDER BY position",
            )?;
            stmt.query_map([draft_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .filter_map(|r| r.ok())
                .collect()
        };

        for (draft_block_id, block_type) in &block_ids {
            tx.execute(
                "INSERT INTO message_blocks (message_id, position, block_type, created_at)
                 VALUES (?1, 0, ?2, ?3)",
                params![message_id, block_type, now],
            )?;
            let msg_block_id = tx.last_insert_rowid();

            match block_type.as_str() {
                "text" => {
                    tx.execute(
                        "INSERT INTO block_text (block_id, content)
                         SELECT ?1, content FROM draft_block_text WHERE block_id = ?2",
                        params![msg_block_id, draft_block_id],
                    )?;
                }
                "quote" => {
                    tx.execute(
                        "INSERT INTO block_quote (block_id, quoted_message_id, substring_start, substring_end)
                         SELECT ?1, quoted_message_id, substring_start, substring_end
                         FROM draft_block_quote WHERE block_id = ?2",
                        params![msg_block_id, draft_block_id],
                    )?;
                }
                _ => {}
            }
        }

        tx.execute("DELETE FROM drafts WHERE id = ?1", [draft_id])?;

        tx.commit()?;
        Ok(message_id)
    }

    pub fn delete_draft(&self, conversation_id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM drafts WHERE conversation_id = ?1",
            [conversation_id],
        )?;
        Ok(())
    }
}
