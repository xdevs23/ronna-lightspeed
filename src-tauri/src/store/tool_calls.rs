use rusqlite::{params, OptionalExtension};

use crate::chat::ToolCallResult;

use super::messages::insert_block;
use super::{Store, StoreError};

impl Store {
    /// Insert a tool_result block for a completed tool call.
    /// `source_block_id` is the block_id of the tool_call block this answers.
    pub async fn complete_tool_call_block(
        &self,
        conversation_id: i64,
        tool_call_id: String,
        result: String,
        source_block_id: i64,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "tool_result")?;
            conn.execute(
                "INSERT INTO block_tool_result (block_id, tool_call_id, content, source_block_id) VALUES (?1, ?2, ?3, ?4)",
                params![block_id, tool_call_id, result, source_block_id],
            )?;
            Ok(block_id)
        }).await
    }

    /// Look up a completed tool call by its block_id (rowid from the DB change hook).
    /// Returns `(conversation_id, tool_call_id, result)` if found.
    pub async fn lookup_tool_completion(&self, block_id: i64) -> Result<Option<(i64, String, ToolCallResult)>, StoreError> {
        self.run(move |conn| {
            // Try tool_result first.
            let mut stmt = conn.prepare(
                "SELECT cb.conversation_id, btr.tool_call_id, btr.content
                 FROM block_tool_result btr
                 JOIN conversation_blocks cb ON cb.block_id = btr.block_id
                 WHERE btr.block_id = ?1"
            )?;
            if let Some(row) = stmt.query_row(params![block_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
            }).optional()? {
                return Ok(Some((row.0, row.1, ToolCallResult::Success { content: row.2 })));
            }

            // Try tool_error.
            let mut stmt = conn.prepare(
                "SELECT cb.conversation_id, bte.tool_call_id, bte.error
                 FROM block_tool_error bte
                 JOIN conversation_blocks cb ON cb.block_id = bte.block_id
                 WHERE bte.block_id = ?1"
            )?;
            if let Some(row) = stmt.query_row(params![block_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
            }).optional()? {
                return Ok(Some((row.0, row.1, ToolCallResult::Error { error: row.2 })));
            }

            Ok(None)
        }).await
    }

    /// Insert a tool_error block for a failed tool call.
    /// `source_block_id` is the block_id of the tool_call block this answers.
    pub async fn fail_tool_call_block(
        &self,
        conversation_id: i64,
        tool_call_id: String,
        error: String,
        source_block_id: i64,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, "tool_error")?;
            conn.execute(
                "INSERT INTO block_tool_error (block_id, tool_call_id, error, source_block_id) VALUES (?1, ?2, ?3, ?4)",
                params![block_id, tool_call_id, error, source_block_id],
            )?;
            Ok(block_id)
        }).await
    }
}