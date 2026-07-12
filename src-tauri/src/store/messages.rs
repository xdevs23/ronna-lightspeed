use rusqlite::{Connection, OptionalExtension, params};

use crate::chat::{Block, InputBlock, Role};
use crate::llm::types::OpaquePayload;

use super::blocks::{load_blocks_for_conversation, load_single_block};
use super::{Store, StoreError, now_iso8601};

/// Decompose a payload into the `block_thinking` opaque columns (§8.4 item 1):
/// the variant tag, the scalar payload (encrypted_content / signature), and
/// the OpenAI reasoning-item id. OpenRouter's entries live in the
/// `block_reasoning_detail` sidecar instead of a scalar column.
fn opaque_columns(
    opaque: &Option<OpaquePayload>,
) -> (Option<&'static str>, Option<&str>, Option<&str>) {
    match opaque {
        None => (None, None, None),
        Some(OpaquePayload::OpenAiResponses { item_id, encrypted_content }) => {
            (Some("openai_responses"), Some(encrypted_content), Some(item_id))
        }
        Some(OpaquePayload::Anthropic { signature }) => (Some("anthropic"), Some(signature), None),
        Some(OpaquePayload::OpenRouter { .. }) => (Some("openrouter"), None, None),
        Some(OpaquePayload::Mistral) => (Some("mistral"), None, None),
    }
}

/// The ephemeral streaming block types — the ONLY rows a finalization may
/// delete. Block storage is append-only once promoted; streaming blocks are
/// the documented exception (DECISIONS.md "Streaming Persistence"): they are
/// replaced by their final blocks.
const STREAMING_TYPES_SQL: &str = "('streaming', 'streaming_thinking', 'streaming_tool_call')";

/// Delete one streaming block by id, type-guarded so this seam can never
/// touch a committed block. Cascades to the content table and junction rows.
fn delete_streaming_counterpart(conn: &Connection, block_id: i64) -> Result<bool, StoreError> {
    let deleted = conn.execute(
        &format!("DELETE FROM blocks WHERE id = ?1 AND block_type IN {STREAMING_TYPES_SQL}"),
        params![block_id],
    )?;
    Ok(deleted > 0)
}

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

    /// Finalize a streamed text: insert the final `text` block and delete its
    /// streaming counterpart in ONE transaction — the literal atomic replace
    /// of DECISIONS.md "Streaming Persistence" (streaming blocks are
    /// ephemeral; finals replace them). `replaces_streaming = None` covers
    /// the finalization events that never opened a streaming tail.
    pub async fn insert_final_text_block(
        &self,
        conversation_id: i64,
        role: Role,
        content: String,
        replaces_streaming: Option<i64>,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            let block_id = insert_block(&tx, conversation_id, "text")?;
            tx.execute(
                "INSERT INTO block_text (block_id, role, content) VALUES (?1, ?2, ?3)",
                params![block_id, role.as_str(), content],
            )?;
            if let Some(streaming_id) = replaces_streaming {
                delete_streaming_counterpart(&tx, streaming_id)?;
            }
            tx.commit()?;
            Ok(block_id)
        }).await
    }

    /// Discard one streaming block that can never finalize (a duplicate
    /// `ToolUseStart` orphan, an empty-input call, an empty thinking tail).
    /// Type-guarded — committed blocks are unreachable through this seam.
    pub async fn discard_streaming_block(&self, block_id: i64) -> Result<bool, StoreError> {
        self.run(move |conn| delete_streaming_counterpart(conn, block_id)).await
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

    /// Finalize a thinking block with its content, its display-only summary
    /// (the second reasoning channel — never projected) and, when captured,
    /// its opaque continuity payload — all in ONE transaction with the block
    /// insert (§8.4 item 2: blocks are immutable once promoted, so the
    /// payload rides the finalization INSERT; there is no UPDATE path).
    /// `replaces_streaming` is the streamed tail this final replaces,
    /// deleted in the SAME transaction (DECISIONS.md "Streaming
    /// Persistence": streaming blocks are ephemeral).
    pub async fn insert_thinking_block_with_content(
        &self,
        conversation_id: i64,
        role: Role,
        content: String,
        summary: Option<String>,
        opaque: Option<OpaquePayload>,
        replaces_streaming: Option<i64>,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            let block_id = insert_block(&tx, conversation_id, "thinking")?;
            let (kind, data, item_id) = opaque_columns(&opaque);
            tx.execute(
                "INSERT INTO block_thinking (block_id, role, content, summary, opaque_kind, opaque_data, opaque_item_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![block_id, role.as_str(), content, summary, kind, data, item_id],
            )?;
            if let Some(OpaquePayload::OpenRouter { entries }) = &opaque {
                for entry in entries {
                    tx.execute(
                        "INSERT INTO block_reasoning_detail
                             (block_id, position, entry_type, entry_id, upstream_format, idx, content, signature)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            block_id,
                            entry.position,
                            entry.entry_type,
                            entry.entry_id,
                            entry.upstream_format,
                            entry.index,
                            entry.content,
                            entry.signature,
                        ],
                    )?;
                }
            }
            if let Some(streaming_id) = replaces_streaming {
                delete_streaming_counterpart(&tx, streaming_id)?;
            }
            tx.commit()?;
            Ok(block_id)
        }).await
    }

    /// `interactive` is the §2.2 stamp — a fact about the tool at execution
    /// time, resolved from the tool definition by the inserting site and
    /// recorded on the block so it answers who owes its move from its own
    /// data on replay, never a tool-name match. `replaces_streaming` is the
    /// streamed input tail this final call replaces, deleted in the SAME
    /// transaction (DECISIONS.md "Streaming Persistence").
    pub async fn insert_tool_call_block(
        &self,
        conversation_id: i64,
        role: Role,
        tool_call_id: String,
        name: String,
        input: String,
        interactive: bool,
        replaces_streaming: Option<i64>,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            let block_id = insert_block(&tx, conversation_id, "tool_call")?;
            tx.execute(
                "INSERT INTO block_tool_call (block_id, role, tool_call_id, name, input, interactive)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![block_id, role.as_str(), tool_call_id, name, input, interactive],
            )?;
            if let Some(streaming_id) = replaces_streaming {
                delete_streaming_counterpart(&tx, streaming_id)?;
            }
            tx.commit()?;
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

    /// Read both reasoning channels off a thinking block: the verbatim
    /// content and the display-only summary (`None` when the provider never
    /// streamed one).
    pub async fn get_thinking_block_channels(
        &self,
        block_id: i64,
    ) -> Result<Option<(String, Option<String>)>, StoreError> {
        self.run(move |conn| {
            conn.query_row(
                "SELECT content, summary FROM block_thinking WHERE block_id = ?1",
                [block_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(Into::into)
        }).await
    }

    /// Append a summary delta to a streaming thinking block's `summary`
    /// channel. COALESCE turns the column's NULL (no summary yet) into the
    /// empty accumulation base on the first delta.
    pub async fn append_to_thinking_summary(
        &self,
        block_id: i64,
        text: String,
        updated_at: String,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            let rows = tx.execute(
                "UPDATE block_thinking SET summary = COALESCE(summary, '') || ?1 WHERE block_id = ?2",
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
        self.insert_user_blocks_dated(conversation_id, blocks, super::date_markers::today_local())
            .await
    }

    /// The injectable-date seam behind [`insert_user_blocks`]: one atomic
    /// transaction that runs the date_marker change-detection (DECISIONS.md
    /// "The Date Marker") BEFORE the user blocks land. Production always
    /// routes through `insert_user_blocks` with today's local date; tests
    /// drive midnight crossings deterministically.
    pub(crate) async fn insert_user_blocks_dated(
        &self,
        conversation_id: i64,
        blocks: Vec<InputBlock>,
        today: String,
    ) -> Result<Vec<i64>, StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            super::date_markers::ensure_date_marker(&tx, conversation_id, &today)?;
            let mut ids = Vec::with_capacity(blocks.len());
            for block in &blocks {
                match block {
                    InputBlock::Text { content } => {
                        let block_id = insert_block(&tx, conversation_id, "text")?;
                        tx.execute(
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
                        let block_id = insert_block(&tx, conversation_id, "quote")?;
                        tx.execute(
                            "INSERT INTO block_quote (block_id, role, start_block_id, start_pos, end_block_id, end_pos)
                             VALUES (?1, 'user', ?2, ?3, ?4, ?5)",
                            params![block_id, start_block_id, start_pos, end_block_id, end_pos],
                        )?;
                        ids.push(block_id);
                    }
                }
            }
            tx.commit()?;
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
}

/// Round-trip of the opaque reasoning payloads (§8.4 items 1–2 + 6): the
/// finalization INSERT writes the columns (and OpenRouter sidecar) in one
/// transaction; `list_blocks` reconstructs the exact variant onto the block's
/// `opaque` field; junction-shared continuations see the same payload with
/// zero copy code.
#[cfg(test)]
mod reasoning_payload_tests {
    use super::*;
    use crate::llm::types::{OpaquePayload, ReasoningDetailEntry};

    async fn fixture() -> (Store, i64) {
        let store = Store::in_memory().unwrap();
        let conv = store
            .create_conversation("p".into(), "m".into(), "m".into(), "".into())
            .await
            .unwrap();
        (store, conv)
    }

    async fn read_back(store: &Store, conv: i64, block_id: i64) -> OpaquePayload {
        let blocks = store.list_blocks(conv).await.unwrap();
        let block = blocks.iter().find(|b| b.id == block_id).expect("block listed");
        assert_eq!(block.block_type, "thinking");
        assert!(
            !block.fields.contains_key("opaque_kind"),
            "raw columns are resolved away, never leaked"
        );
        serde_json::from_value(block.fields["opaque"].clone()).expect("payload deserializes")
    }

    fn openrouter_payload() -> OpaquePayload {
        OpaquePayload::OpenRouter {
            entries: vec![
                ReasoningDetailEntry {
                    position: 0,
                    entry_type: "reasoning.text".into(),
                    entry_id: Some("rd_0".into()),
                    upstream_format: "anthropic-claude-v1".into(),
                    index: Some(0),
                    content: "step one".into(),
                    signature: Some("sig-1".into()),
                },
                ReasoningDetailEntry {
                    position: 1,
                    entry_type: "reasoning.encrypted".into(),
                    entry_id: None,
                    upstream_format: "google-gemini-v1".into(),
                    index: None,
                    content: "AAAA".into(),
                    signature: None,
                },
            ],
        }
    }

    /// Every scalar variant round-trips through its columns byte-exactly.
    #[tokio::test]
    async fn scalar_payload_variants_round_trip() {
        let (store, conv) = fixture().await;
        for payload in [
            OpaquePayload::OpenAiResponses {
                item_id: "rs_1".into(),
                encrypted_content: "gAAAA".into(),
            },
            OpaquePayload::Anthropic { signature: "sig-xyz".into() },
            OpaquePayload::Mistral,
        ] {
            let id = store
                .insert_thinking_block_with_content(
                    conv,
                    Role::Assistant,
                    "thought".into(),
                    None,
                    Some(payload.clone()),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(read_back(&store, conv, id).await, payload);
        }
    }

    /// The OpenRouter variant round-trips through the relational sidecar —
    /// entries come back in position order with every field intact.
    #[tokio::test]
    async fn openrouter_payload_round_trips_through_ordered_sidecar() {
        let (store, conv) = fixture().await;
        let payload = openrouter_payload();
        let id = store
            .insert_thinking_block_with_content(
                conv,
                Role::Assistant,
                "thought".into(),
                None,
                Some(payload.clone()),
                None,
            )
            .await
            .unwrap();
        assert_eq!(read_back(&store, conv, id).await, payload);
    }

    /// A payload-less thinking block (the common case) reads back with no
    /// `opaque` field at all — NULL kind means no continuity payload.
    #[tokio::test]
    async fn payload_less_block_has_no_opaque_field() {
        let (store, conv) = fixture().await;
        let id = store
            .insert_thinking_block_with_content(conv, Role::Assistant, "plain".into(), None, None, None)
            .await
            .unwrap();
        let blocks = store.list_blocks(conv).await.unwrap();
        let block = blocks.iter().find(|b| b.id == id).unwrap();
        assert!(!block.fields.contains_key("opaque"));
    }

    /// Junction share (§8.4 item 5): a Rerun continuation shares the payload-
    /// bearing thinking block via junction rows — the fork reads the SAME row,
    /// sidecar included, with zero copy code.
    #[tokio::test]
    async fn rerun_continuation_shares_payload_via_junction() {
        use crate::chat::InputBlock;
        use crate::store::conversations::{Continuation, ModelOverride};

        let (store, conv) = fixture().await;
        store.insert_text_block(conv, Role::User, "question".into()).await.unwrap();
        let payload = openrouter_payload();
        let thinking_id = store
            .insert_thinking_block_with_content(
                conv,
                Role::Assistant,
                "prior reasoning".into(),
                None,
                Some(payload.clone()),
                None,
            )
            .await
            .unwrap();
        store.insert_text_block(conv, Role::Assistant, "answer".into()).await.unwrap();
        let anchor = store
            .insert_user_blocks(conv, vec![InputBlock::Text { content: "again?".into() }])
            .await
            .unwrap()[0];

        let fork = store
            .fork_continuation(conv, anchor, Continuation::Rerun, ModelOverride::default())
            .await
            .unwrap();

        let fork_blocks = store.list_blocks(fork).await.unwrap();
        let shared = fork_blocks
            .iter()
            .find(|b| b.id == thinking_id)
            .expect("the fork shares the very same thinking block row");
        let read: OpaquePayload =
            serde_json::from_value(shared.fields["opaque"].clone()).unwrap();
        assert_eq!(read, payload, "payload + sidecar intact through the junction share");
    }
}
