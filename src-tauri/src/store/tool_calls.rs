use rusqlite::params;

use crate::chat::Role;

use super::messages::insert_block;
use super::{Store, StoreError};

/// A pending tool call derived from block queries.
#[derive(Debug, Clone)]
pub struct PendingToolCall {
    pub block_id: i64,
    pub conversation_id: i64,
    pub tool_call_id: String,
    pub name: String,
    pub input: String,
}

impl Store {
    /// Find tool_call blocks without matching tool_result or tool_error blocks.
    pub async fn find_pending_tool_calls(&self, conversation_id: i64) -> Result<Vec<PendingToolCall>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT btc.block_id, cb.conversation_id, btc.tool_call_id, btc.name, btc.input
                 FROM block_tool_call btc
                 JOIN conversation_blocks cb ON cb.block_id = btc.block_id
                 WHERE cb.conversation_id = ?1
                   AND NOT EXISTS (
                       SELECT 1 FROM block_tool_result btr
                       WHERE btr.tool_call_id = btc.tool_call_id
                   )
                   AND NOT EXISTS (
                       SELECT 1 FROM block_tool_error bte
                       WHERE bte.tool_call_id = btc.tool_call_id
                   )"
            )?;
            let rows = stmt.query_map(params![conversation_id], |row| {
                Ok(PendingToolCall {
                    block_id: row.get(0)?,
                    conversation_id: row.get(1)?,
                    tool_call_id: row.get(2)?,
                    name: row.get(3)?,
                    input: row.get(4)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        }).await
    }

    /// Insert a tool_result block for a completed tool call.
    pub async fn complete_tool_call_block(
        &self,
        conversation_id: i64,
        tool_call_id: String,
        result: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, Role::Tool.as_str(), "tool_result")?;
            conn.execute(
                "INSERT INTO block_tool_result (block_id, tool_call_id, content) VALUES (?1, ?2, ?3)",
                params![block_id, tool_call_id, result],
            )?;
            Ok(block_id)
        }).await
    }

    /// Insert a tool_error block for a failed tool call.
    pub async fn fail_tool_call_block(
        &self,
        conversation_id: i64,
        tool_call_id: String,
        error: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let block_id = insert_block(conn, conversation_id, Role::Tool.as_str(), "tool_error")?;
            conn.execute(
                "INSERT INTO block_tool_error (block_id, tool_call_id, error) VALUES (?1, ?2, ?3)",
                params![block_id, tool_call_id, error],
            )?;
            Ok(block_id)
        }).await
    }
}