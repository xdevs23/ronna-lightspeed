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
                    start_block_id,
                    start_pos,
                    end_block_id,
                    end_pos,
                } => {
                    tx.execute(
                        "INSERT INTO draft_blocks (draft_id, position, block_type)
                         VALUES (?1, ?2, 'quote')",
                        params![draft_id, pos as i64],
                    )?;
                    let block_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO draft_block_quote (block_id, start_block_id, start_pos, end_block_id, end_pos)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![block_id, start_block_id, start_pos, end_block_id, end_pos],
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
                    dbq.start_block_id, dbq.start_pos, dbq.end_block_id, dbq.end_pos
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
                    "quote" => Ok(DraftBlock::Quote {
                        start_block_id: row.get(2)?,
                        start_pos: row.get(3)?,
                        end_block_id: row.get(4)?,
                        end_pos: row.get(5)?,
                        text: String::new(),
                    }),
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
                    start_block_id,
                    start_pos,
                    end_block_id,
                    end_pos,
                    ..
                } => {
                    let text = resolve_quote_text(&conn, start_block_id, start_pos, end_block_id, end_pos);
                    DraftBlock::Quote {
                        start_block_id,
                        start_pos,
                        end_block_id,
                        end_pos,
                        text,
                    }
                }
                other => other,
            })
            .collect();

        Ok(blocks)
    }

    /// Promote a draft to user blocks: moves blocks from draft tables
    /// into the conversation's block stream in a single transaction.
    /// Returns the IDs of the created blocks. Deletes the draft.
    pub fn promote_draft(&self, conversation_id: i64) -> Result<Vec<i64>, StoreError> {
        let now = now_iso8601();
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let draft_id: i64 = tx
            .prepare("SELECT id FROM drafts WHERE conversation_id = ?1")?
            .query_row([conversation_id], |row| row.get(0))
            .map_err(|_| StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))?;

        let draft_blocks: Vec<(i64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, block_type FROM draft_blocks
                 WHERE draft_id = ?1 ORDER BY position",
            )?;
            stmt.query_map([draft_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .filter_map(|r| r.ok())
                .collect()
        };

        let mut block_ids = Vec::with_capacity(draft_blocks.len());

        for (draft_block_id, block_type) in &draft_blocks {
            tx.execute(
                "INSERT INTO blocks (role, block_type, created_at) VALUES ('user', ?1, ?2)",
                params![block_type, now],
            )?;
            let block_id = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO conversation_blocks (conversation_id, block_id) VALUES (?1, ?2)",
                params![conversation_id, block_id],
            )?;

            match block_type.as_str() {
                "text" => {
                    tx.execute(
                        "INSERT INTO block_text (block_id, content)
                         SELECT ?1, content FROM draft_block_text WHERE block_id = ?2",
                        params![block_id, draft_block_id],
                    )?;
                }
                "quote" => {
                    tx.execute(
                        "INSERT INTO block_quote (block_id, start_block_id, start_pos, end_block_id, end_pos)
                         SELECT ?1, start_block_id, start_pos, end_block_id, end_pos
                         FROM draft_block_quote WHERE block_id = ?2",
                        params![block_id, draft_block_id],
                    )?;
                }
                _ => {}
            }

            block_ids.push(block_id);
        }

        tx.execute("DELETE FROM drafts WHERE id = ?1", [draft_id])?;

        tx.commit()?;
        Ok(block_ids)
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
