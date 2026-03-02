use rusqlite::params;

use crate::chat::Role;

use super::{Store, StoreError, now_iso8601};

/// A pending tool call row from the work queue.
#[derive(Debug, Clone)]
pub struct PendingToolCallRow {
    pub id: i64,
    pub conversation_id: i64,
    pub tool_call_id: String,
    pub name: String,
    pub input: String,
    pub result: Option<String>,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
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
            "INSERT INTO pending_tool_calls (conversation_id, tool_call_id, name, input, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![conversation_id, tool_call_id, name, input, now_iso8601()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Find new tool calls that haven't been started yet.
    pub fn find_new_tool_calls(&self, conversation_id: i64) -> Result<Vec<PendingToolCallRow>, StoreError> {
        self.find_tool_calls_where(conversation_id, "started_at IS NULL")
    }

    /// Find tool calls that are in progress (started but not completed).
    pub fn find_in_progress_tool_calls(&self, conversation_id: i64) -> Result<Vec<PendingToolCallRow>, StoreError> {
        self.find_tool_calls_where(conversation_id, "started_at IS NOT NULL AND result IS NULL AND error IS NULL")
    }

    /// Find tool calls that have completed (succeeded or failed).
    pub fn find_finished_tool_calls(&self, conversation_id: i64) -> Result<Vec<PendingToolCallRow>, StoreError> {
        self.find_tool_calls_where(conversation_id, "result IS NOT NULL OR error IS NOT NULL")
    }

    fn find_tool_calls_where(&self, conversation_id: i64, condition: &str) -> Result<Vec<PendingToolCallRow>, StoreError> {
        let conn = self.conn()?;
        let sql = format!(
            "SELECT id, conversation_id, tool_call_id, name, input, result, error, started_at, completed_at
               FROM pending_tool_calls
              WHERE conversation_id = ?1 AND ({condition})
              ORDER BY id"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![conversation_id], |row| {
            Ok(PendingToolCallRow {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                tool_call_id: row.get(2)?,
                name: row.get(3)?,
                input: row.get(4)?,
                result: row.get(5)?,
                error: row.get(6)?,
                started_at: row.get(7)?,
                completed_at: row.get(8)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Mark a tool call as started.
    pub fn mark_tool_call_started(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE pending_tool_calls SET started_at = ?1 WHERE id = ?2",
            params![now_iso8601(), id],
        )?;
        Ok(())
    }

    /// Write the result of a successful tool call.
    pub fn complete_tool_call(&self, id: i64, result: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE pending_tool_calls SET result = ?1, completed_at = ?2 WHERE id = ?3",
            params![result, now_iso8601(), id],
        )?;
        Ok(())
    }

    /// Write an error for a failed tool call.
    pub fn fail_tool_call(&self, id: i64, error: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE pending_tool_calls SET error = ?1, completed_at = ?2 WHERE id = ?3",
            params![error, now_iso8601(), id],
        )?;
        Ok(())
    }

    /// Remove a fully processed pending row.
    pub fn delete_pending_tool_call(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM pending_tool_calls WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Persist a tool result block and remove the pending row, atomically.
    pub fn finalize_tool_result(&self, row: &PendingToolCallRow) -> Result<i64, StoreError> {
        let content = row.result.as_deref().or(row.error.as_deref()).unwrap_or("");
        let conn = self.conn()?;
        let tx = conn.unchecked_transaction()?;
        let block_id = self.insert_block(&tx, row.conversation_id, Role::Tool.as_str(), "tool_result")?;
        tx.execute(
            "INSERT INTO block_tool_result (block_id, tool_call_id, content) VALUES (?1, ?2, ?3)",
            params![block_id, &row.tool_call_id, content],
        )?;
        tx.execute("DELETE FROM pending_tool_calls WHERE id = ?1", [row.id])?;
        tx.commit()?;
        Ok(block_id)
    }
}
