use rusqlite::{OptionalExtension, params};
use tracing::warn;

use crate::chat::{ChatMessage, InputBlock, MessageRole, MessageStatus};

use super::PendingToolCall;

use super::blocks::{load_blocks_batch, load_blocks_for_message};
use super::{Store, StoreError, now_iso8601};

impl Store {
    /// Insert a message with a single text block. Convenience for the common
    /// case during the transition — full block-based insert comes in §2.
    pub fn insert_message(
        &self,
        chat_id: i64,
        role: &str,
        content: &str,
    ) -> Result<i64, StoreError> {
        let status = match role {
            "assistant" => "created",
            _ => "staged",
        };
        let now = now_iso8601();
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO messages (role, status, created_at) VALUES (?1, ?2, ?3)",
            params![role, status, now],
        )?;
        let message_id = tx.last_insert_rowid();

        tx.execute(
            "INSERT INTO chat_messages (chat_id, message_id) VALUES (?1, ?2)",
            (chat_id, message_id),
        )?;

        // Only create a text block if there's content. Assistant messages
        // start as empty containers — blocks are added dynamically as
        // stream events arrive (thinking, text, tool_use can interleave).
        if !content.is_empty() {
            tx.execute(
                "INSERT INTO message_blocks (message_id, position, block_type, created_at) VALUES (?1, 0, 'text', ?2)",
                params![message_id, now],
            )?;
            let block_id = tx.last_insert_rowid();

            tx.execute(
                "INSERT INTO block_text (block_id, content) VALUES (?1, ?2)",
                params![block_id, content],
            )?;
        }

        tx.commit()?;
        Ok(message_id)
    }

    /// Insert a user message with structured blocks from the composer.
    /// Each input block becomes a typed row in the block tables.
    pub fn insert_user_message(
        &self,
        chat_id: i64,
        blocks: &[InputBlock],
    ) -> Result<i64, StoreError> {
        let now = now_iso8601();
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO messages (role, status, created_at) VALUES ('user', 'staged', ?1)",
            params![now],
        )?;
        let message_id = tx.last_insert_rowid();

        tx.execute(
            "INSERT INTO chat_messages (chat_id, message_id) VALUES (?1, ?2)",
            (chat_id, message_id),
        )?;

        for block in blocks {
            match block {
                InputBlock::Text { content } => {
                    tx.execute(
                        "INSERT INTO message_blocks (message_id, position, block_type, created_at) VALUES (?1, 0, 'text', ?2)",
                        params![message_id, now],
                    )?;
                    let block_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO block_text (block_id, content) VALUES (?1, ?2)",
                        params![block_id, content],
                    )?;
                }
                InputBlock::Quote { quoted_message_id, substring_start, substring_end } => {
                    tx.execute(
                        "INSERT INTO message_blocks (message_id, position, block_type, created_at) VALUES (?1, 0, 'quote', ?2)",
                        params![message_id, now],
                    )?;
                    let block_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO block_quote (block_id, quoted_message_id, substring_start, substring_end) VALUES (?1, ?2, ?3, ?4)",
                        params![block_id, quoted_message_id, substring_start, substring_end],
                    )?;
                }
            }
        }

        tx.commit()?;
        Ok(message_id)
    }

    pub fn find_message(&self, id: i64) -> Result<Option<ChatMessage>, StoreError> {
        let conn = self.conn()?;
        let msg = conn
            .prepare(
                "SELECT id, role, status, progress_status, progress_subtitle, stop_reason, created_at
                 FROM messages WHERE id = ?1",
            )?
            .query_row([id], row_to_message_header)
            .optional()?;

        match msg {
            Some(mut m) => {
                m.blocks = load_blocks_for_message(&conn, m.id)?;
                Ok(Some(m))
            }
            None => Ok(None),
        }
    }

    pub fn list_messages(&self, chat_id: i64) -> Result<Vec<ChatMessage>, StoreError> {
        let conn = self.conn()?;

        let mut stmt = conn.prepare(
            "SELECT m.id, m.role, m.status, m.progress_status, m.progress_subtitle,
                    m.stop_reason, m.created_at
             FROM chat_messages cm
             JOIN messages m ON m.id = cm.message_id
             WHERE cm.chat_id = ?1
             ORDER BY cm.id",
        )?;
        let mut messages: Vec<ChatMessage> = stmt
            .query_map([chat_id], row_to_message_header)?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted message")).ok())
            .collect();

        if messages.is_empty() {
            return Ok(messages);
        }

        let message_ids: Vec<i64> = messages.iter().map(|m| m.id).collect();
        let blocks_by_message = load_blocks_batch(&conn, &message_ids)?;

        for msg in &mut messages {
            if let Some(blocks) = blocks_by_message.get(&msg.id) {
                msg.blocks = blocks.clone();
            }
        }

        Ok(messages)
    }

    pub fn update_message_status(
        &self,
        id: i64,
        status: MessageStatus,
        seq: i64,
        ts: i64,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE messages SET status = ?1, seq = ?2, ts = ?3
             WHERE id = ?4 AND (seq < ?2 OR ts < ?3)",
            params![status_to_str(status), seq, ts, id],
        )?;
        Ok(())
    }

    pub fn update_message_progress(
        &self,
        id: i64,
        progress_status: Option<&str>,
        progress_subtitle: Option<&str>,
        seq: i64,
        ts: i64,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE messages SET progress_status = ?1, progress_subtitle = ?2, seq = ?3, ts = ?4
             WHERE id = ?5 AND (seq < ?3 OR ts < ?4)",
            params![progress_status, progress_subtitle, seq, ts, id],
        )?;
        Ok(())
    }

    pub fn update_message_stop_reason(
        &self,
        id: i64,
        stop_reason: &str,
        seq: i64,
        ts: i64,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE messages SET stop_reason = ?1, seq = ?2, ts = ?3
             WHERE id = ?4 AND (seq < ?2 OR ts < ?3)",
            params![stop_reason, seq, ts, id],
        )?;
        Ok(())
    }

    /// Append text to a message's first text block (streaming accumulation).
    pub fn append_message_text(&self, id: i64, text: &str, seq: i64, ts: i64) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let updated = tx.execute(
            "UPDATE messages SET seq = ?1, ts = ?2
             WHERE id = ?3 AND (seq < ?1 OR ts < ?2)",
            params![seq, ts, id],
        )?;

        if updated > 0 {
            tx.execute(
                "UPDATE block_text SET content = content || ?1
                 WHERE block_id = (
                     SELECT mb.id FROM message_blocks mb
                     WHERE mb.message_id = ?2 AND mb.block_type = 'text'
                     ORDER BY mb.created_at, mb.id LIMIT 1
                 )",
                params![text, id],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// Replace the full text of a message's first text block.
    /// Used for final-persist after streaming to ensure data integrity.
    pub fn set_message_text(&self, id: i64, text: &str, seq: i64, ts: i64) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let updated = tx.execute(
            "UPDATE messages SET seq = ?1, ts = ?2
             WHERE id = ?3 AND (seq < ?1 OR ts < ?2)",
            params![seq, ts, id],
        )?;

        if updated > 0 {
            tx.execute(
                "UPDATE block_text SET content = ?1
                 WHERE block_id = (
                     SELECT mb.id FROM message_blocks mb
                     WHERE mb.message_id = ?2 AND mb.block_type = 'text'
                     ORDER BY mb.created_at, mb.id LIMIT 1
                 )",
                params![text, id],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    // ─── Block-level operations (dynamic block creation for streaming) ──

    /// Append text to the most recent block of `block_type` on a message.
    /// The target block is resolved via subquery — no caller-side lookup needed.
    /// Returns `true` if a block was found and updated, `false` if no block of
    /// that type exists (caller should create one).
    pub fn append_to_latest_block(
        &self,
        message_id: i64,
        block_type: &str,
        text: &str,
        seq: i64,
        ts: i64,
    ) -> Result<bool, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let updated = tx.execute(
            "UPDATE messages SET seq = ?1, ts = ?2
             WHERE id = ?3 AND (seq < ?1 OR ts < ?2)",
            params![seq, ts, message_id],
        )?;
        if updated == 0 {
            tx.commit()?;
            return Ok(false);
        }

        let table = match block_type {
            "thinking" => "block_thinking",
            _ => "block_text",
        };
        let rows = tx.execute(
            &format!(
                "UPDATE {table} SET content = content || ?1
                 WHERE block_id = (
                     SELECT id FROM message_blocks
                     WHERE message_id = ?2 AND block_type = ?3
                     ORDER BY created_at DESC, id DESC LIMIT 1
                 )"
            ),
            params![text, message_id, block_type],
        )?;

        tx.commit()?;
        Ok(rows > 0)
    }

    /// Overwrite the text of the most recent block of `block_type` on a message.
    /// When `before_ts` is set, only considers blocks created at or before that
    /// timestamp — used by ContentFinal to target the correct segment.
    pub fn set_latest_block_text(
        &self,
        message_id: i64,
        block_type: &str,
        text: &str,
        seq: i64,
        ts: i64,
        before_ts: Option<&str>,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let updated = tx.execute(
            "UPDATE messages SET seq = ?1, ts = ?2
             WHERE id = ?3 AND (seq < ?1 OR ts < ?2)",
            params![seq, ts, message_id],
        )?;
        if updated == 0 {
            tx.commit()?;
            return Ok(());
        }

        let table = match block_type {
            "thinking" => "block_thinking",
            _ => "block_text",
        };

        match before_ts {
            Some(before) => {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET content = ?1
                         WHERE block_id = (
                             SELECT id FROM message_blocks
                             WHERE message_id = ?2 AND block_type = ?3 AND created_at <= ?4
                             ORDER BY created_at DESC, id DESC LIMIT 1
                         )"
                    ),
                    params![text, message_id, block_type, before],
                )?;
            }
            None => {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET content = ?1
                         WHERE block_id = (
                             SELECT id FROM message_blocks
                             WHERE message_id = ?2 AND block_type = ?3
                             ORDER BY created_at DESC, id DESC LIMIT 1
                         )"
                    ),
                    params![text, message_id, block_type],
                )?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    pub fn insert_text_block(&self, message_id: i64) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO message_blocks (message_id, position, block_type, created_at) VALUES (?1, 0, 'text', ?2)",
            params![message_id, now_iso8601()],
        )?;
        let block_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO block_text (block_id, content) VALUES (?1, '')",
            [block_id],
        )?;
        Ok(block_id)
    }

    pub fn insert_thinking_block(&self, message_id: i64) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO message_blocks (message_id, position, block_type, created_at) VALUES (?1, 0, 'thinking', ?2)",
            params![message_id, now_iso8601()],
        )?;
        let block_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO block_thinking (block_id, content) VALUES (?1, '')",
            [block_id],
        )?;
        Ok(block_id)
    }

    pub fn insert_tool_call_block(
        &self,
        message_id: i64,
        tool_call_id: &str,
        name: &str,
        input: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO message_blocks (message_id, position, block_type, created_at) VALUES (?1, 0, 'tool_call', ?2)",
            params![message_id, now_iso8601()],
        )?;
        let block_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO block_tool_call (block_id, tool_call_id, name, input) VALUES (?1, ?2, ?3, ?4)",
            params![block_id, tool_call_id, name, input],
        )?;
        Ok(block_id)
    }

    pub fn update_tool_call_block_input(
        &self,
        block_id: i64,
        input: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE block_tool_call SET input = ?1 WHERE block_id = ?2",
            params![input, block_id],
        )?;
        Ok(())
    }

    pub fn insert_tool_result_block(
        &self,
        message_id: i64,
        tool_call_id: &str,
        content: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO message_blocks (message_id, position, block_type, created_at) VALUES (?1, 0, 'tool_result', ?2)",
            params![message_id, now_iso8601()],
        )?;
        let block_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO block_tool_result (block_id, tool_call_id, content) VALUES (?1, ?2, ?3)",
            params![block_id, tool_call_id, content],
        )?;
        Ok(block_id)
    }

    /// Find tool calls on assistant messages that have no matching tool_result yet.
    pub fn find_pending_tool_calls(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<PendingToolCall>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT btc.block_id, btc.tool_call_id, btc.name, btc.input
               FROM chat_messages cm
               JOIN messages m ON m.id = cm.message_id
               JOIN message_blocks mb ON mb.message_id = m.id AND mb.block_type = 'tool_call'
               JOIN block_tool_call btc ON btc.block_id = mb.id
              WHERE cm.chat_id = ?1 AND m.role = 'assistant'
                AND NOT EXISTS (
                    SELECT 1 FROM block_tool_result btr
                    WHERE btr.tool_call_id = btc.tool_call_id
                )
              ORDER BY mb.created_at, mb.id",
        )?;
        let rows = stmt.query_map(params![conversation_id], |row| {
            Ok(PendingToolCall {
                block_id: row.get(0)?,
                tool_call_id: row.get(1)?,
                name: row.get(2)?,
                input: row.get(3)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn append_block_text(
        &self,
        block_id: i64,
        text: &str,
        seq: i64,
        ts: i64,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let (message_id, block_type): (i64, String) = tx.query_row(
            "SELECT message_id, block_type FROM message_blocks WHERE id = ?1",
            [block_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        let updated = tx.execute(
            "UPDATE messages SET seq = ?1, ts = ?2
             WHERE id = ?3 AND (seq < ?1 OR ts < ?2)",
            params![seq, ts, message_id],
        )?;

        if updated > 0 {
            let table = match block_type.as_str() {
                "thinking" => "block_thinking",
                _ => "block_text",
            };
            tx.execute(
                &format!("UPDATE {table} SET content = content || ?1 WHERE block_id = ?2"),
                params![text, block_id],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn set_block_text(
        &self,
        block_id: i64,
        text: &str,
        seq: i64,
        ts: i64,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let (message_id, block_type): (i64, String) = tx.query_row(
            "SELECT message_id, block_type FROM message_blocks WHERE id = ?1",
            [block_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        let updated = tx.execute(
            "UPDATE messages SET seq = ?1, ts = ?2
             WHERE id = ?3 AND (seq < ?1 OR ts < ?2)",
            params![seq, ts, message_id],
        )?;

        if updated > 0 {
            let table = match block_type.as_str() {
                "thinking" => "block_thinking",
                _ => "block_text",
            };
            tx.execute(
                &format!("UPDATE {table} SET content = ?1 WHERE block_id = ?2"),
                params![text, block_id],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn message_count(&self, chat_id: i64) -> Result<usize, StoreError> {
        let conn = self.conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM chat_messages WHERE chat_id = ?1",
            [chat_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    /// Resolve a message_blocks rowid to its (message_id, conversation_id).
    /// Used by the block watcher to map DB change events to bus events.
    pub fn message_id_for_block(&self, block_rowid: i64) -> Result<Option<(i64, i64)>, StoreError> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT mb.message_id, cm.chat_id
             FROM message_blocks mb
             JOIN chat_messages cm ON cm.message_id = mb.message_id
             WHERE mb.id = ?1
             LIMIT 1",
            [block_rowid],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(Into::into)
    }

    // ─── Cleanup & delivery ─────────────────────────────────────────────

    pub fn gc_orphan_messages(&self) -> Result<u64, StoreError> {
        let conn = self.conn()?;
        let deleted = conn.execute(
            "DELETE FROM messages WHERE id NOT IN (SELECT DISTINCT message_id FROM chat_messages)",
            [],
        )?;
        Ok(deleted as u64)
    }

    pub fn mark_messages_delivered(&self, message_ids: &[i64]) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let now = now_iso8601();
        for &id in message_ids {
            conn.execute(
                "UPDATE messages SET delivered_at = ?1 WHERE id = ?2 AND delivered_at IS NULL",
                params![now, id],
            )?;
        }
        Ok(())
    }

    pub fn find_undelivered_user_messages(
        &self,
        conversation_id: i64,
    ) -> Result<bool, StoreError> {
        let conn = self.conn()?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM chat_messages cm
                JOIN messages m ON m.id = cm.message_id
                WHERE cm.chat_id = ?1 AND m.role = 'user' AND m.delivered_at IS NULL
            )",
            [conversation_id],
            |row| row.get(0),
        )?;
        Ok(exists)
    }
}

// ─── Row mapping helpers ────────────────────────────────────────────────

fn row_to_message_header(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatMessage> {
    let role_str: String = row.get(1)?;
    let status_str: String = row.get(2)?;

    Ok(ChatMessage {
        id: row.get(0)?,
        role: parse_role(&role_str),
        status: parse_status(&status_str),
        progress_status: row.get(3)?,
        progress_subtitle: row.get(4)?,
        stop_reason: row.get(5)?,
        blocks: Vec::new(),
        created_at: row.get(6)?,
    })
}

fn parse_role(s: &str) -> MessageRole {
    match s {
        "assistant" => MessageRole::Assistant,
        "system" => MessageRole::System,
        _ => MessageRole::User,
    }
}

fn parse_status(s: &str) -> MessageStatus {
    match s {
        "sending" => MessageStatus::Sending,
        "sent" => MessageStatus::Sent,
        "created" => MessageStatus::Created,
        "waiting_for_response" => MessageStatus::WaitingForResponse,
        "receiving_response" => MessageStatus::ReceivingResponse,
        "complete" => MessageStatus::Complete,
        _ => MessageStatus::Staged,
    }
}

fn status_to_str(s: MessageStatus) -> &'static str {
    match s {
        MessageStatus::Staged => "staged",
        MessageStatus::Sending => "sending",
        MessageStatus::Sent => "sent",
        MessageStatus::Created => "created",
        MessageStatus::WaitingForResponse => "waiting_for_response",
        MessageStatus::ReceivingResponse => "receiving_response",
        MessageStatus::Complete => "complete",
    }
}
