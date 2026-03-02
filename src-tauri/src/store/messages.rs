use rusqlite::{OptionalExtension, params};

use crate::chat::{Block, InputBlock, Role};

use super::blocks::{load_blocks_for_conversation, load_single_block};
use super::{Store, StoreError, now_iso8601};

impl Store {
    // ─── Block queries ───────────────────────────────────────────────────

    pub fn list_blocks(&self, conversation_id: i64) -> Result<Vec<Block>, StoreError> {
        let conn = self.conn()?;
        load_blocks_for_conversation(&conn, conversation_id)
    }

    pub fn find_block(&self, block_id: i64) -> Result<Option<Block>, StoreError> {
        let conn = self.conn()?;
        load_single_block(&conn, block_id)
    }

    pub fn block_count(&self, conversation_id: i64) -> Result<usize, StoreError> {
        let conn = self.conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM conversation_blocks WHERE conversation_id = ?1",
            [conversation_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    // ─── Block insertion (generic) ───────────────────────────────────────

    /// Insert a block and link it to a conversation. Returns the block ID.
    pub(super) fn insert_block(
        &self,
        conn: &rusqlite::Connection,
        conversation_id: i64,
        role: &str,
        block_type: &str,
    ) -> Result<i64, StoreError> {
        let now = now_iso8601();
        conn.execute(
            "INSERT INTO blocks (role, block_type, created_at) VALUES (?1, ?2, ?3)",
            params![role, block_type, now],
        )?;
        let block_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO conversation_blocks (conversation_id, block_id) VALUES (?1, ?2)",
            params![conversation_id, block_id],
        )?;
        Ok(block_id)
    }

    // ─── Typed block insertion ───────────────────────────────────────────

    pub fn insert_text_block(
        &self,
        conversation_id: i64,
        role: Role,
        content: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        let block_id = self.insert_block(&conn, conversation_id, role.as_str(), "text")?;
        conn.execute(
            "INSERT INTO block_text (block_id, content) VALUES (?1, ?2)",
            params![block_id, content],
        )?;
        Ok(block_id)
    }

    pub fn insert_thinking_block(
        &self,
        conversation_id: i64,
        role: Role,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        let block_id = self.insert_block(&conn, conversation_id, role.as_str(), "thinking")?;
        conn.execute(
            "INSERT INTO block_thinking (block_id, content) VALUES (?1, '')",
            [block_id],
        )?;
        Ok(block_id)
    }

    pub fn insert_tool_call_block(
        &self,
        conversation_id: i64,
        role: Role,
        tool_call_id: &str,
        name: &str,
        input: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        let block_id = self.insert_block(&conn, conversation_id, role.as_str(), "tool_call")?;
        conn.execute(
            "INSERT INTO block_tool_call (block_id, tool_call_id, name, input) VALUES (?1, ?2, ?3, ?4)",
            params![block_id, tool_call_id, name, input],
        )?;
        Ok(block_id)
    }

    pub fn insert_tool_result_block(
        &self,
        conversation_id: i64,
        role: Role,
        tool_call_id: &str,
        content: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        let block_id = self.insert_block(&conn, conversation_id, role.as_str(), "tool_result")?;
        conn.execute(
            "INSERT INTO block_tool_result (block_id, tool_call_id, content) VALUES (?1, ?2, ?3)",
            params![block_id, tool_call_id, content],
        )?;
        Ok(block_id)
    }

    pub fn insert_status_block(
        &self,
        conversation_id: i64,
        role: Role,
        status: &str,
        subtitle: Option<&str>,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        let block_id = self.insert_block(&conn, conversation_id, role.as_str(), "status")?;
        conn.execute(
            "INSERT INTO block_status (block_id, status, subtitle) VALUES (?1, ?2, ?3)",
            params![block_id, status, subtitle],
        )?;
        Ok(block_id)
    }

    pub fn update_tool_call_block_input(
        &self,
        block_id: i64,
        input: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let now = now_iso8601();
        conn.execute(
            "UPDATE block_tool_call SET input = ?1 WHERE block_id = ?2",
            params![input, block_id],
        )?;
        conn.execute(
            "UPDATE blocks SET updated_at = ?1 WHERE id = ?2",
            params![now, block_id],
        )?;
        Ok(())
    }

    // ─── User block insertion (from composer) ────────────────────────────

    /// Insert user blocks from the composer into a conversation.
    /// Returns the IDs of the created blocks.
    pub fn insert_user_blocks(
        &self,
        conversation_id: i64,
        blocks: &[InputBlock],
    ) -> Result<Vec<i64>, StoreError> {
        let mut ids = Vec::with_capacity(blocks.len());
        let conn = self.conn()?;
        for block in blocks {
            match block {
                InputBlock::Text { content } => {
                    let block_id = self.insert_block(&conn, conversation_id, "user", "text")?;
                    conn.execute(
                        "INSERT INTO block_text (block_id, content) VALUES (?1, ?2)",
                        params![block_id, content],
                    )?;
                    ids.push(block_id);
                }
                InputBlock::Quote {
                    start_block_id,
                    start_pos,
                    end_block_id,
                    end_pos,
                } => {
                    let block_id = self.insert_block(&conn, conversation_id, "user", "quote")?;
                    conn.execute(
                        "INSERT INTO block_quote (block_id, start_block_id, start_pos, end_block_id, end_pos)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![block_id, start_block_id, start_pos, end_block_id, end_pos],
                    )?;
                    ids.push(block_id);
                }
            }
        }
        Ok(ids)
    }

    // ─── Streaming block operations ──────────────────────────────────────

    /// Append text to the most recent block of `block_type` in a conversation
    /// for the given role. Uses updated_at as a compare-and-swap guard.
    /// Returns `true` if a block was found and updated.
    pub fn append_to_latest_block(
        &self,
        conversation_id: i64,
        role: Role,
        block_type: &str,
        text: &str,
        updated_at: &str,
    ) -> Result<bool, StoreError> {
        let conn = self.conn()?;
        let table = match block_type {
            "thinking" => "block_thinking",
            _ => "block_text",
        };
        let rows = conn.execute(
            &format!(
                "UPDATE {table} SET content = content || ?1
                 WHERE block_id = (
                     SELECT b.id FROM blocks b
                     JOIN conversation_blocks cb ON cb.block_id = b.id
                     WHERE cb.conversation_id = ?2 AND b.role = ?3 AND b.block_type = ?4
                       AND (b.updated_at IS NULL OR b.updated_at <= ?5)
                     ORDER BY b.created_at DESC, b.id DESC LIMIT 1
                 )"
            ),
            params![text, conversation_id, role.as_str(), block_type, updated_at],
        )?;
        if rows > 0 {
            conn.execute(
                "UPDATE blocks SET updated_at = ?1
                 WHERE id = (
                     SELECT b.id FROM blocks b
                     JOIN conversation_blocks cb ON cb.block_id = b.id
                     WHERE cb.conversation_id = ?2 AND b.role = ?3 AND b.block_type = ?4
                     ORDER BY b.created_at DESC, b.id DESC LIMIT 1
                 )",
                params![updated_at, conversation_id, role.as_str(), block_type],
            )?;
        }
        Ok(rows > 0)
    }

    /// Overwrite the text of the most recent block of `block_type` in a conversation.
    /// When `before_ts` is set, only considers blocks created at or before that
    /// timestamp — used by ContentFinal to target the correct segment.
    pub fn set_latest_block_text(
        &self,
        conversation_id: i64,
        role: Role,
        block_type: &str,
        text: &str,
        updated_at: &str,
        before_ts: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let table = match block_type {
            "thinking" => "block_thinking",
            _ => "block_text",
        };

        let ts_filter = match before_ts {
            Some(_) => "AND b.created_at <= ?5",
            None => "",
        };

        let sql = format!(
            "UPDATE {table} SET content = ?1
             WHERE block_id = (
                 SELECT b.id FROM blocks b
                 JOIN conversation_blocks cb ON cb.block_id = b.id
                 WHERE cb.conversation_id = ?2 AND b.role = ?3 AND b.block_type = ?4
                   {ts_filter}
                 ORDER BY b.created_at DESC, b.id DESC LIMIT 1
             )"
        );

        match before_ts {
            Some(before) => {
                conn.execute(&sql, params![text, conversation_id, role.as_str(), block_type, before])?;
            }
            None => {
                conn.execute(&sql, params![text, conversation_id, role.as_str(), block_type])?;
            }
        }

        conn.execute(
            &format!(
                "UPDATE blocks SET updated_at = ?1
                 WHERE id = (
                     SELECT b.id FROM blocks b
                     JOIN conversation_blocks cb ON cb.block_id = b.id
                     WHERE cb.conversation_id = ?2 AND b.role = ?3 AND b.block_type = ?4
                     ORDER BY b.created_at DESC, b.id DESC LIMIT 1
                 )"
            ),
            params![updated_at, conversation_id, role.as_str(), block_type],
        )?;
        Ok(())
    }

    // ─── Block watcher support ───────────────────────────────────────────

    /// Resolve a block ID to its conversation ID.
    /// Used by the block watcher to map DB change events to bus events.
    pub fn conversation_for_block(&self, block_id: i64) -> Result<Option<i64>, StoreError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT conversation_id FROM conversation_blocks WHERE block_id = ?1 LIMIT 1",
            [block_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    // ─── Cleanup ─────────────────────────────────────────────────────────

    pub fn gc_orphan_blocks(&self) -> Result<u64, StoreError> {
        let conn = self.conn()?;
        let deleted = conn.execute(
            "DELETE FROM blocks WHERE id NOT IN (SELECT DISTINCT block_id FROM conversation_blocks)",
            [],
        )?;
        Ok(deleted as u64)
    }

    /// Check if a conversation has any undelivered user blocks
    /// (blocks newer than the last assistant block).
    pub fn has_pending_user_blocks(
        &self,
        conversation_id: i64,
    ) -> Result<bool, StoreError> {
        let conn = self.conn()?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM blocks b
                JOIN conversation_blocks cb ON cb.block_id = b.id
                WHERE cb.conversation_id = ?1 AND b.role = 'user'
                  AND b.created_at > COALESCE(
                      (SELECT MAX(b2.created_at) FROM blocks b2
                       JOIN conversation_blocks cb2 ON cb2.block_id = b2.id
                       WHERE cb2.conversation_id = ?1 AND b2.role = 'assistant'),
                      ''
                  )
            )",
            [conversation_id],
            |row| row.get(0),
        )?;
        Ok(exists)
    }
}
