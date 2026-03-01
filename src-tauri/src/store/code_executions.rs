use rusqlite::{OptionalExtension, params};

use super::{CodeExecution, Store, StoreError, now_iso8601};

impl Store {
    pub fn insert_code_execution(
        &self,
        conversation_id: i64,
        code: &str,
        pending_tool_call_id: Option<i64>,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO code_executions (conversation_id, code, pending_tool_call_id, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![conversation_id, code, pending_tool_call_id, now_iso8601()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn complete_code_execution(
        &self,
        id: i64,
        exit_code: i32,
        result_json: Option<&str>,
        stderr: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE code_executions
                SET exit_code = ?1, result_json = ?2, stderr = ?3,
                    completed_at = ?4
              WHERE id = ?5",
            params![exit_code, result_json, stderr, now_iso8601(), id],
        )?;
        Ok(())
    }

    pub fn find_code_execution(&self, id: i64) -> Result<Option<CodeExecution>, StoreError> {
        let conn = self.conn()?;
        conn.prepare(
            "SELECT id, conversation_id, code, exit_code, result_json, stderr,
                    created_at, completed_at, pending_tool_call_id
               FROM code_executions WHERE id = ?1",
        )?
        .query_row(params![id], row_to_code_execution)
        .optional()
        .map_err(Into::into)
    }

    pub fn find_pending_executions(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<CodeExecution>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, conversation_id, code, exit_code, result_json, stderr,
                    created_at, completed_at, pending_tool_call_id
               FROM code_executions
              WHERE conversation_id = ?1 AND exit_code IS NULL
              ORDER BY id",
        )?;
        let rows = stmt.query_map(params![conversation_id], row_to_code_execution)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }
}

fn row_to_code_execution(row: &rusqlite::Row<'_>) -> rusqlite::Result<CodeExecution> {
    Ok(CodeExecution {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        code: row.get(2)?,
        exit_code: row.get(3)?,
        result_json: row.get(4)?,
        stderr: row.get(5)?,
        created_at: row.get(6)?,
        completed_at: row.get(7)?,
        pending_tool_call_id: row.get(8)?,
    })
}
