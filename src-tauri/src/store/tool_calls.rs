use rusqlite::params;

use super::{Store, StoreError};

/// A completed tool call ready to be drained into the chat.
#[derive(Debug, Clone)]
pub struct CompletedToolCall {
    pub id: i64,
    pub conversation_id: i64,
    pub tool_call_id: String,
    pub name: String,
    pub result: String,
}

impl Store {
    /// Enqueue a tool call for async execution.
    pub fn enqueue_tool_call(
        &self,
        conversation_id: i64,
        tool_call_id: &str,
        name: &str,
        input: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO pending_tool_calls (conversation_id, tool_call_id, name, input)
             VALUES (?1, ?2, ?3, ?4)",
            params![conversation_id, tool_call_id, name, input],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Handler writes its result back to the queue row.
    pub fn complete_tool_call(&self, id: i64, result: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE pending_tool_calls SET result = ?1 WHERE id = ?2",
            params![result, id],
        )?;
        Ok(())
    }

    /// Find tool calls with results ready to be drained into the chat.
    pub fn find_completed_tool_calls(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<CompletedToolCall>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, conversation_id, tool_call_id, name, result
               FROM pending_tool_calls
              WHERE conversation_id = ?1 AND result IS NOT NULL
              ORDER BY id",
        )?;
        let rows = stmt.query_map(params![conversation_id], |row| {
            Ok(CompletedToolCall {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                tool_call_id: row.get(2)?,
                name: row.get(3)?,
                result: row.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Find tool calls still waiting for a handler to complete them.
    pub fn find_pending_tool_call_queue(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<(i64, String, String, String)>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, tool_call_id, name, input
               FROM pending_tool_calls
              WHERE conversation_id = ?1 AND result IS NULL
              ORDER BY id",
        )?;
        let rows = stmt.query_map(params![conversation_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Atomically remove a drained pending row.
    pub fn delete_pending_tool_call(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM pending_tool_calls WHERE id = ?1", [id])?;
        Ok(())
    }
}
