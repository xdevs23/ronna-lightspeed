use rusqlite::{OptionalExtension, params};

use super::{CodeExecution, Store, StoreError, now_iso8601};

/// The outcome of an idempotent execution enqueue: the row this call
/// created, or the row that already covered the same tool call — the
/// durable exactly-once guard (docs/block-agency.md §6: truth is durable
/// state; the in-memory IN_FLIGHT set is an optimization, never the
/// correctness guard).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionInsert {
    Inserted(i64),
    AlreadyPresent(i64),
}

impl Store {
    /// Idempotent per tool CALL BLOCK: within one transaction, insert ONLY
    /// if no `code_executions` row exists for this `(conversation_id,
    /// tool_call_id, source_block_id)` — any prior row, pending or finished,
    /// means this call's execution already exists. The `source_block_id` is
    /// part of the key on purpose: a provider tool_call_id can repeat across
    /// turns (the same disambiguation `superseded_by_ledger` relies on), so
    /// keying on the ledger BLOCK lets a genuinely distinct later call
    /// enqueue while a re-drive of the SAME block — which carries the same
    /// stable block id — still dedupes. `IS` (not `=`) so a NULL
    /// source_block_id matches a NULL one. No unique index backs this (live
    /// databases already carry duplicate rows from the pre-fix era; an
    /// index would break their migration) — the transactional check on the
    /// single-writer store actor is the guard. Keyless (manual) executions
    /// always insert.
    pub async fn insert_code_execution(
        &self,
        conversation_id: i64,
        code: String,
        tool_call_id: Option<String>,
        source_block_id: Option<i64>,
    ) -> Result<ExecutionInsert, StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            if let Some(call_id) = &tool_call_id {
                let existing: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM code_executions
                         WHERE conversation_id = ?1 AND tool_call_id = ?2
                           AND source_block_id IS ?3
                         ORDER BY id LIMIT 1",
                        params![conversation_id, call_id, source_block_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(id) = existing {
                    tracing::info!(
                        conversation_id,
                        tool_call_id = %call_id,
                        execution_id = id,
                        "code execution already enqueued for this tool call — skipping duplicate"
                    );
                    return Ok(ExecutionInsert::AlreadyPresent(id));
                }
            }
            tx.execute(
                "INSERT INTO code_executions (conversation_id, code, tool_call_id, source_block_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![conversation_id, code, tool_call_id, source_block_id, now_iso8601()],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            Ok(ExecutionInsert::Inserted(id))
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