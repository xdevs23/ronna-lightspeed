use rusqlite::{OptionalExtension, params};

use super::{CodeExecution, Store, StoreError, now_iso8601};

impl Store {
    pub async fn insert_code_execution(
        &self,
        conversation_id: i64,
        code: String,
        tool_call_id: Option<String>,
        source_block_id: Option<i64>,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO code_executions (conversation_id, code, tool_call_id, source_block_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![conversation_id, code, tool_call_id, source_block_id, now_iso8601()],
            )?;
            Ok(conn.last_insert_rowid())
        }).await
    }

    pub async fn complete_code_execution(
        &self,
        id: i64,
        exit_code: i32,
        result_json: Option<String>,
        stderr: Option<String>,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "UPDATE code_executions
                    SET exit_code = ?1, result_json = ?2, stderr = ?3,
                        completed_at = ?4
                  WHERE id = ?5",
                params![exit_code, result_json, stderr, now_iso8601(), id],
            )?;
            Ok(())
        }).await
    }

    pub async fn find_code_execution(&self, id: i64) -> Result<Option<CodeExecution>, StoreError> {
        self.run(move |conn| {
            conn.prepare(
                "SELECT id, conversation_id, code, exit_code, result_json, stderr,
                        created_at, completed_at, tool_call_id, source_block_id
                   FROM code_executions WHERE id = ?1",
            )?
            .query_row(params![id], row_to_code_execution)
            .optional()
            .map_err(Into::into)
        }).await
    }

    pub async fn find_pending_executions(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<CodeExecution>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, conversation_id, code, exit_code, result_json, stderr,
                        created_at, completed_at, tool_call_id, source_block_id
                   FROM code_executions
                  WHERE conversation_id = ?1 AND exit_code IS NULL
                  ORDER BY id",
            )?;
            let rows = stmt.query_map(params![conversation_id], row_to_code_execution)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        }).await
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
        tool_call_id: row.get(8)?,
        source_block_id: row.get(9)?,
    })
}