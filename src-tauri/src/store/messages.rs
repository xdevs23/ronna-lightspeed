use rusqlite::{Connection, OptionalExtension, params};

use crate::chat::{Block, InputBlock, Role};

use super::blocks::{load_blocks_for_conversation, load_single_block};
use super::{Store, StoreError, now_iso8601};

/// Insert a block row and link it to a conversation. Returns the block ID.
pub(super) fn insert_block(
    conn: &Connection,
    conversation_id: i64,
    block_type: &str,
) -> Result<i64, StoreError> {
    let now = now_iso8601();
    conn.execute(
        "INSERT INTO blocks (block_type, created_at) VALUES (?1, ?2)",
        params![block_type, now],
    )?;
    let block_id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO conversation_blocks (conversation_id, block_id) VALUES (?1, ?2)",
        params![conversation_id, block_id],
    )?;
    Ok(block_id)
}

impl Store {
    // ─── Block queries ───────────────────────────────────────────────────

    pub async fn list_blocks(&self, conversation_id: i64) -> Result<Vec<Block>, StoreError> {
        self.run(move |conn| load_blocks_for_conversation(conn, conversation_id)).await
    }

    pub async fn find_block(&self, block_id: i64) -> Result<Option<Block>, StoreError> {
        self.run(move |conn| load_single_block(conn, block_id)).await
    }

    pub async fn block_count(&self, conversation_id: i64) -> Result<usize, StoreError> {
        self.run(move |conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM conversation_blocks WHERE conversation_id = ?1",
                [conversation_id],
                |row| row.get(0),
            )?;
            Ok(count as usize)
        }).await
    }

    // ─── Typed block insertion ───────────────────────────────────────────

    pub async fn insert_text_block(
        &self,
        conversation_id: i64,
        role: Role,
        content: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "text")?;
            conn.execute(
                "INSERT INTO block_text (block_id, role, content) VALUES (?1, ?2, ?3)",
                params![block_id, role.as_str(), content],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_system_prompt(
        &self,
        conversation_id: i64,
        content: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "system_prompt")?;
            conn.execute(
                "INSERT INTO block_text (block_id, role, content) VALUES (?1, 'system', ?2)",
                params![block_id, content],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_streaming_block(
        &self,
        conversation_id: i64,
        role: Role,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "streaming")?;
            conn.execute(
                "INSERT INTO block_text (block_id, role, content) VALUES (?1, ?2, '')",
                params![block_id, role.as_str()],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_thinking_block(
        &self,
        conversation_id: i64,
        role: Role,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "thinking")?;
            conn.execute(
                "INSERT INTO block_thinking (block_id, role, content) VALUES (?1, ?2, '')",
                params![block_id, role.as_str()],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_streaming_thinking_block(
        &self,
        conversation_id: i64,
        role: Role,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "streaming_thinking")?;
            conn.execute(
                "INSERT INTO block_thinking (block_id, role, content) VALUES (?1, ?2, '')",
                params![block_id, role.as_str()],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_thinking_block_with_content(
        &self,
        conversation_id: i64,
        role: Role,
        content: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "thinking")?;
            conn.execute(
                "INSERT INTO block_thinking (block_id, role, content) VALUES (?1, ?2, ?3)",
                params![block_id, role.as_str(), content],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_tool_call_block(
        &self,
        conversation_id: i64,
        role: Role,
        tool_call_id: String,
        name: String,
        input: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "tool_call")?;
            conn.execute(
                "INSERT INTO block_tool_call (block_id, role, tool_call_id, name, input) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![block_id, role.as_str(), tool_call_id, name, input],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_streaming_tool_call_block(
        &self,
        conversation_id: i64,
        role: Role,
        tool_call_id: String,
        name: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "streaming_tool_call")?;
            conn.execute(
                "INSERT INTO block_streaming_tool_call (block_id, role, tool_call_id, name, input) VALUES (?1, ?2, ?3, ?4, '')",
                params![block_id, role.as_str(), tool_call_id, name],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn append_to_streaming_tool_call(
        &self,
        block_id: i64,
        input_delta: String,
        updated_at: String,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "UPDATE block_streaming_tool_call SET input = input || ?1 WHERE block_id = ?2",
                params![input_delta, block_id],
            )?;
            tx.execute(
                "UPDATE blocks SET updated_at = ?1 WHERE id = ?2",
                params![updated_at, block_id],
            )?;
            tx.commit()?;
            Ok(())
        }).await
    }

    pub async fn get_streaming_tool_call_input(
        &self,
        block_id: i64,
    ) -> Result<Option<String>, StoreError> {
        self.run(move |conn| {
            conn.query_row(
                "SELECT input FROM block_streaming_tool_call WHERE block_id = ?1",
                [block_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
        }).await
    }

    pub async fn get_thinking_block_content(
        &self,
        block_id: i64,
    ) -> Result<Option<String>, StoreError> {
        self.run(move |conn| {
            conn.query_row(
                "SELECT content FROM block_thinking WHERE block_id = ?1",
                [block_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
        }).await
    }

    pub async fn insert_tool_result_block(
        &self,
        conversation_id: i64,
        tool_call_id: String,
        content: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "tool_result")?;
            conn.execute(
                "INSERT INTO block_tool_result (block_id, tool_call_id, content) VALUES (?1, ?2, ?3)",
                params![block_id, tool_call_id, content],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_tool_error_block(
        &self,
        conversation_id: i64,
        tool_call_id: String,
        error: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "tool_error")?;
            conn.execute(
                "INSERT INTO block_tool_error (block_id, tool_call_id, error) VALUES (?1, ?2, ?3)",
                params![block_id, tool_call_id, error],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn insert_status_block(
        &self,
        conversation_id: i64,
        status: String,
        subtitle: Option<String>,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "status")?;
            conn.execute(
                "INSERT INTO block_status (block_id, status, subtitle) VALUES (?1, ?2, ?3)",
                params![block_id, status, subtitle],
            )?;
            Ok(block_id)
        }).await
    }

    pub async fn update_tool_call_block_input(
        &self,
        block_id: i64,
        input: String,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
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
        }).await
    }

    // ─── User block insertion (from composer) ────────────────────────────

    pub async fn insert_user_blocks(
        &self,
        conversation_id: i64,
        blocks: Vec<InputBlock>,
    ) -> Result<Vec<i64>, StoreError> {
        self.run(move |conn| {
            let mut ids = Vec::with_capacity(blocks.len());
            for block in &blocks {
                match block {
                    InputBlock::Text { content } => {
                        let block_id = insert_block(conn, conversation_id, "text")?;
                        conn.execute(
                            "INSERT INTO block_text (block_id, role, content) VALUES (?1, 'user', ?2)",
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
                        let block_id = insert_block(conn, conversation_id, "quote")?;
                        conn.execute(
                            "INSERT INTO block_quote (block_id, role, start_block_id, start_pos, end_block_id, end_pos)
                             VALUES (?1, 'user', ?2, ?3, ?4, ?5)",
                            params![block_id, start_block_id, start_pos, end_block_id, end_pos],
                        )?;
                        ids.push(block_id);
                    }
                }
            }
            Ok(ids)
        }).await
    }

    pub async fn append_to_latest_block(
        &self,
        conversation_id: i64,
        role: Role,
        block_type: String,
        text: String,
        updated_at: String,
    ) -> Result<bool, StoreError> {
        self.run(move |conn| {
            let table = match block_type.as_str() {
                "thinking" | "streaming_thinking" => "block_thinking",
                _ => "block_text",
            };
            let rows = conn.execute(
                &format!(
                    "UPDATE {table} SET content = content || ?1
                     WHERE block_id = (
                         SELECT b.id FROM blocks b
                         JOIN conversation_blocks cb ON cb.block_id = b.id
                         JOIN {table} ct ON ct.block_id = b.id
                         WHERE cb.conversation_id = ?2 AND ct.role = ?3 AND b.block_type = ?4
                         ORDER BY b.created_at DESC, b.id DESC LIMIT 1
                     )"
                ),
                params![text, conversation_id, role.as_str(), block_type],
            )?;
            if rows > 0 {
                conn.execute(
                    &format!(
                        "UPDATE blocks SET updated_at = ?1
                         WHERE id = (
                             SELECT b.id FROM blocks b
                             JOIN conversation_blocks cb ON cb.block_id = b.id
                             JOIN {table} ct ON ct.block_id = b.id
                             WHERE cb.conversation_id = ?2 AND ct.role = ?3 AND b.block_type = ?4
                             ORDER BY b.created_at DESC, b.id DESC LIMIT 1
                         )"
                    ),
                    params![updated_at, conversation_id, role.as_str(), block_type],
                )?;
            }
            Ok(rows > 0)
        }).await
    }

    pub async fn append_to_block_by_id(
        &self,
        block_id: i64,
        table: &'static str,
        text: String,
        updated_at: String,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            
            // Note: `table` is statically known in our codebase, so string interpolation is safe here
            // but we must be careful not to expose it to user input.
            // Expected values: "block_text" or "block_thinking"
            let rows = tx.execute(
                &format!("UPDATE {table} SET content = content || ?1 WHERE block_id = ?2"),
                params![text, block_id],
            )?;
            
            if rows > 0 {
                tx.execute(
                    "UPDATE blocks SET updated_at = ?1 WHERE id = ?2",
                    params![updated_at, block_id],
                )?;
            }
            tx.commit()?;
            Ok(())
        }).await
    }

    pub async fn get_block_content(
        &self,
        block_id: i64,
        table: &'static str,
    ) -> Result<Option<String>, StoreError> {
        self.run(move |conn| {
            conn.query_row(
                &format!("SELECT content FROM {table} WHERE block_id = ?1"),
                [block_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
        }).await
    }

    pub async fn set_latest_block_text(
        &self,
        conversation_id: i64,
        role: Role,
        block_type: String,
        text: String,
        updated_at: String,
        before_ts: Option<String>,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            let table = match block_type.as_str() {
                "thinking" | "streaming_thinking" => "block_thinking",
                _ => "block_text",
            };

            let ts_filter = if before_ts.is_some() {
                "AND b.created_at <= ?5"
            } else {
                ""
            };

            let sql = format!(
                "UPDATE {table} SET content = ?1
                 WHERE block_id = (
                     SELECT b.id FROM blocks b
                     JOIN conversation_blocks cb ON cb.block_id = b.id
                     JOIN {table} ct ON ct.block_id = b.id
                     WHERE cb.conversation_id = ?2 AND ct.role = ?3 AND b.block_type = ?4
                       {ts_filter}
                     ORDER BY b.created_at DESC, b.id DESC LIMIT 1
                 )"
            );

            match &before_ts {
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
                         JOIN {table} ct ON ct.block_id = b.id
                         WHERE cb.conversation_id = ?2 AND ct.role = ?3 AND b.block_type = ?4
                         ORDER BY b.created_at DESC, b.id DESC LIMIT 1
                     )"
                ),
                params![updated_at, conversation_id, role.as_str(), block_type],
            )?;
            Ok(())
        }).await
    }

    // ─── Block watcher support ───────────────────────────────────────────

    pub async fn conversation_for_block(&self, block_id: i64) -> Result<Option<i64>, StoreError> {
        self.run(move |conn| {
            conn.query_row(
                "SELECT conversation_id FROM conversation_blocks WHERE block_id = ?1 LIMIT 1",
                [block_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
        }).await
    }

    // ─── Cleanup ─────────────────────────────────────────────────────────

    /// Restart-clean: delete every still-streaming block for a conversation.
    ///
    /// Targets only the transient `streaming` / `streaming_thinking` /
    /// `streaming_tool_call` block types — the uncommitted partials a dropped
    /// stream left behind. Committed `text` / `thinking` / `tool_call` blocks
    /// and all `tool_result` / `tool_error` rows are untouched, so a regenerated
    /// turn starts from the last committed message with no duplication. Returns
    /// the number of streaming blocks removed. Deleting the `blocks` rows
    /// cascades to their sub-tables and `conversation_blocks` links via the
    /// schema's `ON DELETE CASCADE`.
    pub async fn delete_streaming_blocks(&self, conversation_id: i64) -> Result<u64, StoreError> {
        self.run(move |conn| {
            let deleted = conn.execute(
                "DELETE FROM blocks
                 WHERE block_type IN ('streaming', 'streaming_thinking', 'streaming_tool_call')
                   AND id IN (
                       SELECT block_id FROM conversation_blocks WHERE conversation_id = ?1
                   )",
                params![conversation_id],
            )?;
            tracing::debug!(conversation_id, deleted, "deleted streaming blocks (restart-clean)");
            Ok(deleted as u64)
        }).await
    }

    pub async fn gc_orphan_blocks(&self) -> Result<u64, StoreError> {
        self.run(move |conn| {
            let deleted = conn.execute(
                "DELETE FROM blocks WHERE id NOT IN (SELECT DISTINCT block_id FROM conversation_blocks)",
                [],
            )?;
            Ok(deleted as u64)
        }).await
    }

    pub async fn get_unanswered_blocks(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<i64>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT b.id FROM blocks b
                 JOIN conversation_blocks cb ON cb.block_id = b.id
                 WHERE cb.conversation_id = ?1
                   AND (
                       EXISTS (SELECT 1 FROM block_text bt WHERE bt.block_id = b.id AND bt.role = 'user')
                       OR EXISTS (SELECT 1 FROM block_quote bq WHERE bq.block_id = b.id AND bq.role = 'user')
                       OR b.block_type IN ('tool_result', 'tool_error')
                   )
                   AND NOT EXISTS (
                       SELECT 1 FROM blocks b2
                       JOIN conversation_blocks cb2 ON cb2.block_id = b2.id
                       WHERE cb2.conversation_id = ?1
                         AND b2.id > b.id
                         AND (
                             EXISTS (SELECT 1 FROM block_text bt WHERE bt.block_id = b2.id AND bt.role = 'assistant')
                             OR EXISTS (SELECT 1 FROM block_thinking bth WHERE bth.block_id = b2.id AND bth.role = 'assistant')
                         )
                   )
                 ORDER BY b.id ASC"
            )?;
            let rows: Result<Vec<i64>, _> = stmt
                .query_map([conversation_id], |row| row.get(0))?
                .collect();
            Ok(rows?)
        }).await
    }
}
