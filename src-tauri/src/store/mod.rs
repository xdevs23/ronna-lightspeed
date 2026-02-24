mod migrations;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use tracing::{info, warn};

use crate::chat::{
    Block, BranchPoint, ChatMessage, Conversation, ConversationModel, ConversationState,
    DraftBlock, InactiveReason, InputBlock, MessageRole, MessageStatus, ModelEntry,
};
use crate::llm::types::MessageContent;
use crate::project::tracked::TrackedProject;
use crate::session::types::{SessionConfig, SessionId, SessionRow};

#[derive(Debug, Clone, serde::Serialize)]
pub struct CodeExecution {
    pub id: i64,
    pub conversation_id: i64,
    pub code: String,
    pub exit_code: Option<i32>,
    pub result_json: Option<String>,
    pub stderr: Option<String>,
    pub created_at: String,
    pub completed_at: Option<String>,
}

/// Minimal shared registry row — just identity, no config.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProviderInstance {
    pub id: String,
    #[serde(rename = "type")]
    pub provider_type: String,
    pub name: String,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("lock poisoned")]
    LockPoisoned,
    #[error("path is not valid UTF-8: {0}")]
    InvalidPath(String),
    #[error("{0}")]
    Other(String),
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(db_path: &Path, config_dir: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(db_path)?;
        Self::init(conn, Some(config_dir))
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn, None)
    }

    fn init(conn: Connection, config_dir: Option<&Path>) -> Result<Self, StoreError> {
        // §15: SQLite persistence strategy
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "cache_size", -8000)?;

        migrations::run(&conn)?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };

        if let Some(dir) = config_dir {
            store.migrate_json(dir);
        }

        Ok(store)
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::LockPoisoned)
    }

    /// Run a closure with exclusive DB access. The mutex is acquired once,
    /// the closure runs, and the lock is released — callers never see the guard.
    pub fn with_conn<F, R>(&self, f: F) -> Result<R, StoreError>
    where
        F: FnOnce(&Connection) -> Result<R, StoreError>,
    {
        let conn = self.conn()?;
        f(&conn)
    }

    // ─── JSON migration (one-time) ──────────────────────────────────────

    fn migrate_json(&self, config_dir: &Path) {
        self.migrate_json_projects(&config_dir.join("projects.json"));
    }

    fn migrate_json_projects(&self, path: &Path) {
        let items = match Self::read_json_file::<TrackedProject>(path) {
            Some(items) => items,
            None => return,
        };

        let count = items.len();
        match self.import_projects(&items) {
            Ok(()) => Self::rename_migrated(path, count),
            Err(e) => warn!(file = %path.display(), error = %e, "failed to import projects"),
        }
    }

    fn import_projects(&self, items: &[TrackedProject]) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        for p in items {
            let path_str = path_to_str(&p.path)?;
            tx.execute(
                "INSERT OR IGNORE INTO projects (id, name, path) VALUES (?1, ?2, ?3)",
                (&p.id, &p.name, path_str),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn read_json_file<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<Vec<T>> {
        if !path.exists() {
            return None;
        }
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                warn!(file = %path.display(), error = %e, "failed to read JSON for migration");
                return None;
            }
        };
        match serde_json::from_str::<Vec<T>>(&content) {
            Ok(items) => Some(items),
            Err(e) => {
                warn!(file = %path.display(), error = %e, "failed to parse JSON for migration");
                None
            }
        }
    }

    fn rename_migrated(path: &Path, count: usize) {
        let migrated = path.with_extension("json.migrated");
        match std::fs::rename(path, &migrated) {
            Ok(()) => info!(file = %path.display(), count, "migrated JSON data to SQLite"),
            Err(e) => warn!(
                file = %path.display(),
                error = %e,
                "migrated data but failed to rename JSON file"
            ),
        }
    }

    // ─── Projects ───────────────────────────────────────────────────────

    pub fn list_projects(&self) -> Result<Vec<TrackedProject>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare("SELECT id, name, path FROM projects ORDER BY name")?;
        let rows = stmt
            .query_map([], |row| {
                Ok(TrackedProject {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    path: row.get::<_, String>(2)?.into(),
                })
            })?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted project row")).ok())
            .collect();
        Ok(rows)
    }

    pub fn add_project(&self, project: &TrackedProject) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let path_str = path_to_str(&project.path)?;
        conn.execute(
            "INSERT OR IGNORE INTO projects (id, name, path) VALUES (?1, ?2, ?3)",
            (&project.id, &project.name, path_str),
        )?;
        Ok(())
    }

    pub fn untrack_project(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM sessions WHERE project_path = (SELECT path FROM projects WHERE id = ?1)",
            [id],
        )?;
        conn.execute("DELETE FROM projects WHERE id = ?1", [id])?;
        Ok(())
    }

    // ─── Provider instances ─────────────────────────────────────────────

    pub fn list_provider_instances(&self) -> Result<Vec<ProviderInstance>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, type, name FROM provider_instances ORDER BY name",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ProviderInstance {
                    id: row.get(0)?,
                    provider_type: row.get(1)?,
                    name: row.get(2)?,
                })
            })?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted provider row")).ok())
            .collect();
        Ok(rows)
    }

    pub fn find_provider_instance(&self, id: &str) -> Result<Option<ProviderInstance>, StoreError> {
        let conn = self.conn()?;
        conn.prepare("SELECT id, type, name FROM provider_instances WHERE id = ?1")?
            .query_row([id], |row| {
                Ok(ProviderInstance {
                    id: row.get(0)?,
                    provider_type: row.get(1)?,
                    name: row.get(2)?,
                })
            })
            .optional()
            .map_err(Into::into)
    }

    pub fn save_provider_instance(&self, instance: &ProviderInstance) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO provider_instances (id, type, name)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET type = excluded.type, name = excluded.name",
            (&instance.id, &instance.provider_type, &instance.name),
        )?;
        Ok(())
    }

    pub fn delete_provider_instance(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM provider_instances WHERE id = ?1", [id])?;
        Ok(())
    }

    // ─── Sessions ───────────────────────────────────────────────────────

    pub fn list_sessions(&self) -> Result<Vec<SessionRow>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, project_path, branch, created_at FROM sessions ORDER BY created_at",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SessionRow {
                    id: row.get(0)?,
                    project_path: row.get(1)?,
                    branch: row.get(2)?,
                    created_at: row.get(3)?,
                })
            })?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted session row")).ok())
            .collect();
        Ok(rows)
    }

    pub fn insert_session(&self, id: &SessionId, config: &SessionConfig) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let path_str = path_to_str(&config.project_path)?;
        conn.execute(
            "INSERT INTO sessions (id, project_path) VALUES (?1, ?2)",
            (id.to_string(), path_str),
        )?;
        Ok(())
    }

    pub fn update_session_branch(&self, id: &SessionId, branch: Option<&str>) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE sessions SET branch = ?1 WHERE id = ?2",
            (branch, id.to_string()),
        )?;
        Ok(())
    }

    pub fn delete_session(&self, id: &SessionId) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM sessions WHERE id = ?1", [id.to_string()])?;
        Ok(())
    }

    // ─── Claude Code sessions ───────────────────────────────────────────

    pub fn get_claude_code_session(&self, conversation_id: i64) -> Result<Option<String>, StoreError> {
        let conn = self.conn()?;
        conn.prepare(
            "SELECT session_id FROM provider_claude_code_sessions WHERE conversation_id = ?1",
        )?
        .query_row([conversation_id], |row| row.get(0))
        .optional()
        .map_err(Into::into)
    }

    pub fn save_claude_code_session(
        &self,
        conversation_id: i64,
        provider_id: &str,
        session_id: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO provider_claude_code_sessions (conversation_id, provider_id, session_id)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(conversation_id) DO UPDATE SET session_id = excluded.session_id",
            (conversation_id, provider_id, session_id),
        )?;
        Ok(())
    }

    // ─── Provider cache ──────────────────────────────────────────────────

    /// Retrieve a cached provider representation for a message.
    /// Returns `None` on cache miss or deserialization failure.
    pub fn get_cached_representation(
        &self,
        message_id: i64,
        provider_type: &str,
    ) -> Result<Option<MessageContent>, StoreError> {
        let conn = self.conn()?;
        let json: Option<String> = conn
            .prepare(
                "SELECT representation FROM provider_cache
                 WHERE message_id = ?1 AND provider_type = ?2",
            )?
            .query_row(params![message_id, provider_type], |row| row.get(0))
            .optional()?;

        match json {
            Some(s) => Ok(serde_json::from_str(&s).ok()),
            None => Ok(None),
        }
    }

    /// Cache a provider's rendered representation for a message.
    pub fn cache_representation(
        &self,
        message_id: i64,
        provider_type: &str,
        content: &MessageContent,
    ) -> Result<(), StoreError> {
        let json = serde_json::to_string(content)
            .map_err(|e| StoreError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(e))))?;
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO provider_cache (message_id, provider_type, representation)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(message_id, provider_type) DO UPDATE SET
               representation = excluded.representation,
               cached_at = datetime('now')",
            params![message_id, provider_type, json],
        )?;
        Ok(())
    }

    // ─── Models ─────────────────────────────────────────────────────────

    pub fn resolve_model(
        &self,
        provider_id: &str,
        external_id: &str,
        display_name: &str,
        vendor: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT OR IGNORE INTO models (external_id, display_name, vendor, provider_id)
             VALUES (?1, ?2, ?3, ?4)",
            (external_id, display_name, vendor, provider_id),
        )?;
        let id: i64 = conn.query_row(
            "SELECT id FROM models WHERE external_id = ?1 AND provider_id = ?2",
            (external_id, provider_id),
            |row| row.get(0),
        )?;
        Ok(id)
    }

    pub fn recent_models(&self, limit: usize) -> Result<Vec<ModelEntry>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
                    COALESCE(p.name, m.provider_id)
             FROM models m
             JOIN conversations c ON c.model_id = m.id
             LEFT JOIN provider_instances p ON p.id = m.provider_id
             GROUP BY m.id
             ORDER BY MAX(c.created_at) DESC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([limit as i64], row_to_model_entry)?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }

    pub fn frequent_models(
        &self,
        limit: usize,
        exclude_ids: &[i64],
    ) -> Result<Vec<ModelEntry>, StoreError> {
        let conn = self.conn()?;
        let placeholders = if exclude_ids.is_empty() {
            "SELECT NULL WHERE 0".to_string()
        } else {
            exclude_ids.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(",")
        };
        let sql = format!(
            "SELECT m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
                    COALESCE(p.name, m.provider_id)
             FROM models m
             JOIN conversations c ON c.model_id = m.id
             JOIN chat_messages cm ON cm.chat_id = c.id
             LEFT JOIN provider_instances p ON p.id = m.provider_id
             WHERE m.id NOT IN ({placeholders})
             GROUP BY m.id
             ORDER BY COUNT(cm.id) DESC
             LIMIT ?1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map([limit as i64], row_to_model_entry)?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }

    // ─── Conversations ──────────────────────────────────────────────────

    pub fn create_conversation(
        &self,
        provider_id: &str,
        external_id: &str,
        display_name: &str,
        vendor: &str,
    ) -> Result<i64, StoreError> {
        let model_id = self.resolve_model(provider_id, external_id, display_name, vendor)?;
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO conversations (model_id, state, inactive_reason)
             VALUES (?1, 'inactive', 'stop')",
            [model_id],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn find_conversation(&self, id: i64) -> Result<Option<Conversation>, StoreError> {
        let conn = self.conn()?;
        conn.prepare(CONVERSATION_SELECT)?
            .query_row([id], row_to_conversation)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "{CONVERSATION_SELECT_BASE} ORDER BY c.created_at DESC"
        ))?;
        let rows = stmt
            .query_map([], row_to_conversation)?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted conversation")).ok())
            .collect();
        Ok(rows)
    }

    pub fn list_branches(&self, parent_id: i64) -> Result<Vec<Conversation>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "{CONVERSATION_SELECT_BASE} WHERE c.parent_id = ?1 ORDER BY c.created_at"
        ))?;
        let rows = stmt
            .query_map([parent_id], row_to_conversation)?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted conversation")).ok())
            .collect();
        Ok(rows)
    }

    pub fn update_conversation_title(
        &self,
        id: i64,
        title: &str,
        volatile: bool,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE conversations SET title = ?1, title_volatile = ?2 WHERE id = ?3",
            params![title, volatile, id],
        )?;
        Ok(())
    }

    pub fn update_conversation_state(
        &self,
        id: i64,
        state: ConversationState,
        reason: Option<InactiveReason>,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let state_str = match state {
            ConversationState::Active => "active",
            ConversationState::Inactive => "inactive",
        };
        let reason_str = reason.map(|r| match r {
            InactiveReason::Stop => "stop",
            InactiveReason::Interrupted => "interrupted",
            InactiveReason::Error => "error",
            InactiveReason::Latch => "latch",
        });
        conn.execute(
            "UPDATE conversations SET state = ?1, inactive_reason = ?2 WHERE id = ?3",
            params![state_str, reason_str, id],
        )?;
        Ok(())
    }

    /// Latch all active conversations on startup (§7).
    pub fn latch_active_conversations(&self) -> Result<u64, StoreError> {
        let conn = self.conn()?;
        let count = conn.execute(
            "UPDATE conversations SET state = 'inactive', inactive_reason = 'latch'
             WHERE state = 'active'",
            [],
        )?;
        Ok(count as u64)
    }

    pub fn delete_conversation(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
        Ok(())
    }

    // ─── Messages ───────────────────────────────────────────────────────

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
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO messages (role, status) VALUES (?1, ?2)",
            (role, status),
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
                "INSERT INTO message_blocks (message_id, position, block_type) VALUES (?1, 0, 'text')",
                [message_id],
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
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO messages (role, status) VALUES ('user', 'staged')",
            [],
        )?;
        let message_id = tx.last_insert_rowid();

        tx.execute(
            "INSERT INTO chat_messages (chat_id, message_id) VALUES (?1, ?2)",
            (chat_id, message_id),
        )?;

        for (pos, block) in blocks.iter().enumerate() {
            match block {
                InputBlock::Text { content } => {
                    tx.execute(
                        "INSERT INTO message_blocks (message_id, position, block_type) VALUES (?1, ?2, 'text')",
                        params![message_id, pos as i64],
                    )?;
                    let block_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO block_text (block_id, content) VALUES (?1, ?2)",
                        params![block_id, content],
                    )?;
                }
                InputBlock::Quote { quoted_message_id, substring_start, substring_end } => {
                    tx.execute(
                        "INSERT INTO message_blocks (message_id, position, block_type) VALUES (?1, ?2, 'quote')",
                        params![message_id, pos as i64],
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

        // Load message headers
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

        // Batch-load all blocks for these messages in one query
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
                     ORDER BY mb.position LIMIT 1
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
                     ORDER BY mb.position LIMIT 1
                 )",
                params![text, id],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    // ─── Block-level operations (dynamic block creation for streaming) ──

    /// Insert a new text block on a message at the given position.
    pub fn insert_text_block(&self, message_id: i64, position: i64) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO message_blocks (message_id, position, block_type) VALUES (?1, ?2, 'text')",
            params![message_id, position],
        )?;
        let block_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO block_text (block_id, content) VALUES (?1, '')",
            [block_id],
        )?;
        Ok(block_id)
    }

    /// Insert a new thinking block on a message at the given position.
    pub fn insert_thinking_block(&self, message_id: i64, position: i64) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO message_blocks (message_id, position, block_type) VALUES (?1, ?2, 'thinking')",
            params![message_id, position],
        )?;
        let block_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO block_thinking (block_id, content) VALUES (?1, '')",
            [block_id],
        )?;
        Ok(block_id)
    }

    /// Append text to a specific block. Seq-guarded via the parent message.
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

    /// Replace text of a specific block. For data integrity final persist.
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

    // ─── Forking ────────────────────────────────────────────────────────

    pub fn fork_conversation(
        &self,
        source_id: i64,
        up_to_message_id: i64,
        override_provider_id: Option<&str>,
        override_external_id: Option<&str>,
        override_display_name: Option<&str>,
        override_vendor: Option<&str>,
    ) -> Result<i64, StoreError> {
        let fork_model_id = match (override_provider_id, override_external_id) {
            (Some(pid), Some(eid)) => {
                let name = override_display_name.unwrap_or(eid);
                let vendor = override_vendor.unwrap_or("");
                self.resolve_model(pid, eid, name, vendor)?
            }
            _ => {
                let conn = self.conn()?;
                conn.query_row(
                    "SELECT model_id FROM conversations WHERE id = ?1",
                    [source_id],
                    |row| row.get(0),
                )?
            }
        };

        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO conversations (parent_id, model_id, state, inactive_reason)
             VALUES (?1, ?2, 'inactive', 'stop')",
            (source_id, fork_model_id),
        )?;
        let fork_id = tx.last_insert_rowid();

        let cutoff: i64 = tx.query_row(
            "SELECT id FROM chat_messages WHERE chat_id = ?1 AND message_id = ?2",
            (source_id, up_to_message_id),
            |row| row.get(0),
        )?;

        tx.execute(
            "INSERT INTO chat_messages (chat_id, message_id)
             SELECT ?1, message_id FROM chat_messages
             WHERE chat_id = ?2 AND id <= ?3
             ORDER BY id",
            (fork_id, source_id, cutoff),
        )?;

        tx.commit()?;
        Ok(fork_id)
    }

    pub fn unlink_conversation(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("UPDATE conversations SET parent_id = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn branch_points(&self, conversation_id: i64) -> Result<Vec<BranchPoint>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT fork_msg.message_id, COUNT(*) as branch_count
             FROM conversations c
             JOIN (
                 SELECT cm.chat_id, MAX(cm.id) as max_junction_id
                 FROM chat_messages cm
                 WHERE cm.chat_id IN (SELECT id FROM conversations WHERE parent_id = ?1)
                 AND cm.message_id IN (SELECT message_id FROM chat_messages WHERE chat_id = ?1)
                 GROUP BY cm.chat_id
             ) last_shared ON last_shared.chat_id = c.id
             JOIN chat_messages fork_msg ON fork_msg.id = last_shared.max_junction_id
             WHERE c.parent_id = ?1
             GROUP BY fork_msg.message_id",
        )?;
        let rows = stmt
            .query_map([conversation_id], |row| {
                Ok(BranchPoint {
                    message_id: row.get(0)?,
                    branch_count: row.get(1)?,
                })
            })?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted branch_point")).ok())
            .collect();
        Ok(rows)
    }

    // ─── Drafts ─────────────────────────────────────────────────────────

    /// Replace the draft for a conversation with the given blocks.
    /// Creates the draft row if it doesn't exist, or clears and rewrites
    /// the blocks if it does. Runs in a single transaction.
    pub fn save_draft(
        &self,
        conversation_id: i64,
        blocks: &[InputBlock],
    ) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        // Upsert the draft row
        tx.execute(
            "INSERT INTO drafts (conversation_id, updated_at)
             VALUES (?1, datetime('now'))
             ON CONFLICT(conversation_id) DO UPDATE SET updated_at = datetime('now')",
            [conversation_id],
        )?;
        let draft_id: i64 = tx.query_row(
            "SELECT id FROM drafts WHERE conversation_id = ?1",
            [conversation_id],
            |row| row.get(0),
        )?;

        // Clear existing blocks (CASCADE handles content tables)
        tx.execute("DELETE FROM draft_blocks WHERE draft_id = ?1", [draft_id])?;

        // Insert new blocks
        for (pos, block) in blocks.iter().enumerate() {
            match block {
                InputBlock::Text { content } => {
                    tx.execute(
                        "INSERT INTO draft_blocks (draft_id, position, block_type)
                         VALUES (?1, ?2, 'text')",
                        params![draft_id, pos as i64],
                    )?;
                    let block_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO draft_block_text (block_id, content) VALUES (?1, ?2)",
                        params![block_id, content],
                    )?;
                }
                InputBlock::Quote {
                    quoted_message_id,
                    substring_start,
                    substring_end,
                } => {
                    tx.execute(
                        "INSERT INTO draft_blocks (draft_id, position, block_type)
                         VALUES (?1, ?2, 'quote')",
                        params![draft_id, pos as i64],
                    )?;
                    let block_id = tx.last_insert_rowid();
                    tx.execute(
                        "INSERT INTO draft_block_quote (block_id, quoted_message_id, substring_start, substring_end)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![block_id, quoted_message_id, substring_start, substring_end],
                    )?;
                }
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Load draft blocks for a conversation. Returns an empty vec if no
    /// draft exists. Quote blocks include the resolved quoted text.
    pub fn load_draft(&self, conversation_id: i64) -> Result<Vec<DraftBlock>, StoreError> {
        let conn = self.conn()?;

        let draft_id: Option<i64> = conn
            .prepare("SELECT id FROM drafts WHERE conversation_id = ?1")?
            .query_row([conversation_id], |row| row.get(0))
            .optional()?;

        let draft_id = match draft_id {
            Some(id) => id,
            None => return Ok(Vec::new()),
        };

        let mut stmt = conn.prepare(
            "SELECT db.block_type, dbt.content,
                    dbq.quoted_message_id, dbq.substring_start, dbq.substring_end
             FROM draft_blocks db
             LEFT JOIN draft_block_text dbt ON dbt.block_id = db.id
             LEFT JOIN draft_block_quote dbq ON dbq.block_id = db.id
             WHERE db.draft_id = ?1
             ORDER BY db.position",
        )?;

        let blocks: Vec<DraftBlock> = stmt
            .query_map([draft_id], |row| {
                let block_type: String = row.get(0)?;
                match block_type.as_str() {
                    "quote" => {
                        let msg_id: i64 = row.get(2)?;
                        let start: i64 = row.get(3)?;
                        let end: i64 = row.get(4)?;
                        Ok(DraftBlock::Quote {
                            quoted_message_id: msg_id,
                            substring_start: start,
                            substring_end: end,
                            text: String::new(), // resolved below
                        })
                    }
                    _ => Ok(DraftBlock::Text {
                        content: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    }),
                }
            })?
            .filter_map(|r| r.ok())
            .collect();

        // Resolve quoted text for quote blocks
        let blocks = blocks
            .into_iter()
            .map(|b| match b {
                DraftBlock::Quote {
                    quoted_message_id,
                    substring_start,
                    substring_end,
                    ..
                } => {
                    let text = resolve_quote_text(&conn, quoted_message_id, substring_start, substring_end);
                    DraftBlock::Quote {
                        quoted_message_id,
                        substring_start,
                        substring_end,
                        text,
                    }
                }
                other => other,
            })
            .collect();

        Ok(blocks)
    }

    /// Promote a draft to a user message: moves blocks from draft tables
    /// into message tables in a single transaction. Returns the new message
    /// ID. Deletes the draft. Fails if no draft exists.
    pub fn promote_draft(&self, conversation_id: i64) -> Result<i64, StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        let draft_id: i64 = tx
            .prepare("SELECT id FROM drafts WHERE conversation_id = ?1")?
            .query_row([conversation_id], |row| row.get(0))
            .map_err(|_| StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))?;

        // Create the message
        tx.execute(
            "INSERT INTO messages (role, status) VALUES ('user', 'staged')",
            [],
        )?;
        let message_id = tx.last_insert_rowid();

        tx.execute(
            "INSERT INTO chat_messages (chat_id, message_id) VALUES (?1, ?2)",
            (conversation_id, message_id),
        )?;

        // Copy draft blocks → message blocks
        let block_ids: Vec<(i64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, block_type FROM draft_blocks
                 WHERE draft_id = ?1 ORDER BY position",
            )?;
            stmt.query_map([draft_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .filter_map(|r| r.ok())
                .collect()
        };

        for (pos, (draft_block_id, block_type)) in block_ids.iter().enumerate() {
            tx.execute(
                "INSERT INTO message_blocks (message_id, position, block_type)
                 VALUES (?1, ?2, ?3)",
                params![message_id, pos as i64, block_type],
            )?;
            let msg_block_id = tx.last_insert_rowid();

            match block_type.as_str() {
                "text" => {
                    tx.execute(
                        "INSERT INTO block_text (block_id, content)
                         SELECT ?1, content FROM draft_block_text WHERE block_id = ?2",
                        params![msg_block_id, draft_block_id],
                    )?;
                }
                "quote" => {
                    tx.execute(
                        "INSERT INTO block_quote (block_id, quoted_message_id, substring_start, substring_end)
                         SELECT ?1, quoted_message_id, substring_start, substring_end
                         FROM draft_block_quote WHERE block_id = ?2",
                        params![msg_block_id, draft_block_id],
                    )?;
                }
                _ => {}
            }
        }

        // Delete the draft (CASCADE cleans up draft_blocks + content)
        tx.execute("DELETE FROM drafts WHERE id = ?1", [draft_id])?;

        tx.commit()?;
        Ok(message_id)
    }

    /// Delete the draft for a conversation (e.g. after promoting to message).
    pub fn delete_draft(&self, conversation_id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM drafts WHERE conversation_id = ?1",
            [conversation_id],
        )?;
        Ok(())
    }

    // ─── Cleanup ────────────────────────────────────────────────────────

    pub fn gc_orphan_messages(&self) -> Result<u64, StoreError> {
        let conn = self.conn()?;
        let deleted = conn.execute(
            "DELETE FROM messages WHERE id NOT IN (SELECT DISTINCT message_id FROM chat_messages)",
            [],
        )?;
        Ok(deleted as u64)
    }

    // ─── Agent key-value store ─────────────────────────────────────────

    pub fn agent_store_get(
        &self,
        conversation_id: i64,
        key: &str,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        let conn = self.conn()?;
        let json: Option<String> = conn
            .prepare(
                "SELECT value FROM agent_kv WHERE conversation_id = ?1 AND key = ?2",
            )?
            .query_row(params![conversation_id, key], |row| row.get(0))
            .optional()?;

        match json {
            Some(s) => Ok(serde_json::from_str(&s).ok()),
            None => Ok(None),
        }
    }

    pub fn agent_store_set(
        &self,
        conversation_id: i64,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let json = serde_json::to_string(value)
            .map_err(|e| StoreError::Other(e.to_string()))?;
        conn.execute(
            "INSERT INTO agent_kv (conversation_id, key, value, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(conversation_id, key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![conversation_id, key, json, now],
        )?;
        Ok(())
    }

    pub fn agent_store_delete(
        &self,
        conversation_id: i64,
        key: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM agent_kv WHERE conversation_id = ?1 AND key = ?2",
            params![conversation_id, key],
        )?;
        Ok(())
    }

    pub fn agent_store_list(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<(String, serde_json::Value)>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT key, value FROM agent_kv WHERE conversation_id = ?1 ORDER BY key",
        )?;
        let rows = stmt.query_map(params![conversation_id], |row| {
            let key: String = row.get(0)?;
            let json: String = row.get(1)?;
            Ok((key, json))
        })?;

        let mut entries = Vec::new();
        for row in rows {
            let (key, json) = row?;
            if let Ok(value) = serde_json::from_str(&json) {
                entries.push((key, value));
            }
        }
        Ok(entries)
    }

    // ─── Code executions ──────────────────────────────────────────────────

    pub fn insert_code_execution(
        &self,
        conversation_id: i64,
        code: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO code_executions (conversation_id, code) VALUES (?1, ?2)",
            params![conversation_id, code],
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
                    completed_at = datetime('now')
              WHERE id = ?4",
            params![exit_code, result_json, stderr, id],
        )?;
        Ok(())
    }

    pub fn find_code_execution(&self, id: i64) -> Result<Option<CodeExecution>, StoreError> {
        let conn = self.conn()?;
        conn.prepare(
            "SELECT id, conversation_id, code, exit_code, result_json, stderr,
                    created_at, completed_at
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
                    created_at, completed_at
               FROM code_executions
              WHERE conversation_id = ?1 AND exit_code IS NULL
              ORDER BY id",
        )?;
        let rows = stmt.query_map(params![conversation_id], row_to_code_execution)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }
}

// ─── Row mapping helpers ────────────────────────────────────────────────

const CONVERSATION_SELECT_BASE: &str =
    "SELECT c.id, c.parent_id, c.title, c.title_volatile, c.state, c.inactive_reason,
            c.created_at,
            m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
            COALESCE(p.name, m.provider_id)
     FROM conversations c
     JOIN models m ON m.id = c.model_id
     LEFT JOIN provider_instances p ON p.id = m.provider_id";

const CONVERSATION_SELECT: &str =
    "SELECT c.id, c.parent_id, c.title, c.title_volatile, c.state, c.inactive_reason,
            c.created_at,
            m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
            COALESCE(p.name, m.provider_id)
     FROM conversations c
     JOIN models m ON m.id = c.model_id
     LEFT JOIN provider_instances p ON p.id = m.provider_id
     WHERE c.id = ?1";

fn row_to_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    let state_str: String = row.get(4)?;
    let reason_str: Option<String> = row.get(5)?;

    Ok(Conversation {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        title: row.get(2)?,
        title_volatile: row.get::<_, i64>(3)? != 0,
        state: parse_conversation_state(&state_str),
        inactive_reason: reason_str.as_deref().map(parse_inactive_reason),
        created_at: row.get(6)?,
        model: ConversationModel {
            id: row.get(7)?,
            external_id: row.get(8)?,
            display_name: row.get(9)?,
            vendor: row.get(10)?,
            provider_id: row.get(11)?,
            provider_name: row.get(12)?,
        },
    })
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
    })
}

fn row_to_model_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<ModelEntry> {
    Ok(ModelEntry {
        id: Some(row.get(0)?),
        external_id: row.get(1)?,
        display_name: row.get(2)?,
        vendor: row.get(3)?,
        provider_id: row.get(4)?,
        provider_name: row.get(5)?,
    })
}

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

fn parse_conversation_state(s: &str) -> ConversationState {
    match s {
        "active" => ConversationState::Active,
        _ => ConversationState::Inactive,
    }
}

fn parse_inactive_reason(s: &str) -> InactiveReason {
    match s {
        "interrupted" => InactiveReason::Interrupted,
        "error" => InactiveReason::Error,
        "latch" => InactiveReason::Latch,
        _ => InactiveReason::Stop,
    }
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

// ─── Block loading ──────────────────────────────────────────────────────

const BLOCKS_QUERY: &str =
    "SELECT mb.id, mb.message_id, mb.position, mb.block_type,
            bt.content,
            bq.quoted_message_id, bq.substring_start, bq.substring_end,
            bc.language, bc.content,
            btc.tool_call_id, btc.name, btc.input,
            btr.tool_call_id, btr.content,
            bth.content, bth.title
     FROM message_blocks mb
     LEFT JOIN block_text bt ON bt.block_id = mb.id
     LEFT JOIN block_quote bq ON bq.block_id = mb.id
     LEFT JOIN block_code bc ON bc.block_id = mb.id
     LEFT JOIN block_tool_call btc ON btc.block_id = mb.id
     LEFT JOIN block_tool_result btr ON btr.block_id = mb.id
     LEFT JOIN block_thinking bth ON bth.block_id = mb.id";

fn load_blocks_for_message(conn: &Connection, message_id: i64) -> Result<Vec<Block>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "{BLOCKS_QUERY} WHERE mb.message_id = ?1 ORDER BY mb.position"
    ))?;
    let mut blocks: Vec<Block> = stmt
        .query_map([message_id], row_to_block)?
        .filter_map(|r| r.ok())
        .collect();
    resolve_quotes_in_blocks(conn, &mut blocks);
    Ok(blocks)
}

fn load_blocks_batch(
    conn: &Connection,
    message_ids: &[i64],
) -> Result<HashMap<i64, Vec<Block>>, StoreError> {
    if message_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let placeholders = message_ids
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let sql = format!(
        "{BLOCKS_QUERY} WHERE mb.message_id IN ({placeholders}) ORDER BY mb.message_id, mb.position"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        let msg_id: i64 = row.get(1)?;
        let block = row_to_block(row)?;
        Ok((msg_id, block))
    })?;

    let mut map: HashMap<i64, Vec<Block>> = HashMap::new();
    for row in rows {
        if let Ok((msg_id, block)) = row {
            map.entry(msg_id).or_default().push(block);
        }
    }
    for blocks in map.values_mut() {
        resolve_quotes_in_blocks(conn, blocks);
    }
    Ok(map)
}

fn row_to_block(row: &rusqlite::Row<'_>) -> rusqlite::Result<Block> {
    let block_id: i64 = row.get(0)?;
    let block_type: String = row.get(3)?;

    match block_type.as_str() {
        "text" => Ok(Block::Text {
            id: block_id,
            content: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        }),
        "quote" => Ok(Block::Quote {
            id: block_id,
            quoted_message_id: row.get(5)?,
            substring_start: row.get(6)?,
            substring_end: row.get(7)?,
            text: String::new(), // resolved in a second pass
        }),
        "code" => Ok(Block::Code {
            id: block_id,
            language: row.get(8)?,
            content: row.get::<_, Option<String>>(9)?.unwrap_or_default(),
        }),
        "tool_call" => Ok(Block::ToolCall {
            id: block_id,
            tool_call_id: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
            name: row.get::<_, Option<String>>(11)?.unwrap_or_default(),
            input: row.get::<_, Option<String>>(12)?.unwrap_or_default(),
        }),
        "tool_result" => Ok(Block::ToolResult {
            id: block_id,
            tool_call_id: row.get::<_, Option<String>>(13)?.unwrap_or_default(),
            content: row.get::<_, Option<String>>(14)?.unwrap_or_default(),
        }),
        "thinking" => Ok(Block::Thinking {
            id: block_id,
            title: row.get::<_, Option<String>>(16)?,
            content: row.get::<_, Option<String>>(15)?.unwrap_or_default(),
        }),
        _ => Ok(Block::Text {
            id: block_id,
            content: String::new(),
        }),
    }
}

/// Fill in the `text` field for all Quote blocks by resolving from referenced messages.
fn resolve_quotes_in_blocks(conn: &Connection, blocks: &mut [Block]) {
    for block in blocks.iter_mut() {
        if let Block::Quote {
            quoted_message_id,
            substring_start,
            substring_end,
            text,
            ..
        } = block
        {
            *text = resolve_quote_text(conn, *quoted_message_id, *substring_start, *substring_end);
        }
    }
}

/// Resolve the quoted text substring from a message's text blocks.
fn resolve_quote_text(conn: &Connection, message_id: i64, start: i64, end: i64) -> String {
    let full_text: String = conn
        .prepare(
            "SELECT COALESCE(bt.content, '')
             FROM message_blocks mb
             JOIN block_text bt ON bt.block_id = mb.id
             WHERE mb.message_id = ?1 AND mb.block_type = 'text'
             ORDER BY mb.position",
        )
        .and_then(|mut stmt| {
            let parts: Vec<String> = stmt
                .query_map([message_id], |row| row.get(0))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(parts.join(""))
        })
        .unwrap_or_default();

    let start = start.max(0) as usize;
    let end = (end as usize).min(full_text.len());
    if start >= end {
        return String::new();
    }

    full_text
        .chars()
        .skip(start)
        .take(end - start)
        .collect()
}

fn path_to_str(path: &Path) -> Result<&str, StoreError> {
    path.to_str()
        .ok_or_else(|| StoreError::InvalidPath(path.to_string_lossy().into_owned()))
}


#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::thread;

    use super::*;

    fn store() -> Store {
        Store::in_memory().unwrap()
    }

    #[test]
    fn projects_crud() {
        let s = store();
        s.add_project(&TrackedProject {
            id: "1".into(),
            name: "alpha".into(),
            path: PathBuf::from("/alpha"),
        }).unwrap();
        s.add_project(&TrackedProject {
            id: "2".into(),
            name: "beta".into(),
            path: PathBuf::from("/beta"),
        }).unwrap();

        assert_eq!(s.list_projects().unwrap().len(), 2);

        s.add_project(&TrackedProject {
            id: "3".into(),
            name: "gamma".into(),
            path: PathBuf::from("/alpha"),
        }).unwrap();
        assert_eq!(s.list_projects().unwrap().len(), 2);

        s.untrack_project("1").unwrap();
        let projects = s.list_projects().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].id, "2");
    }

    #[test]
    fn provider_instances_crud() {
        let s = store();
        s.save_provider_instance(&ProviderInstance {
            id: "p1".into(),
            provider_type: "anthropic".into(),
            name: "Test".into(),
        }).unwrap();

        assert_eq!(s.list_provider_instances().unwrap().len(), 1);

        s.save_provider_instance(&ProviderInstance {
            id: "p1".into(),
            provider_type: "openai".into(),
            name: "Updated".into(),
        }).unwrap();

        let instances = s.list_provider_instances().unwrap();
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].name, "Updated");

        s.delete_provider_instance("p1").unwrap();
        assert!(s.list_provider_instances().unwrap().is_empty());
    }

    #[test]
    fn sessions_crud() {
        let s = store();
        let id = SessionId::new();
        let config = SessionConfig { project_path: PathBuf::from("/project") };

        s.insert_session(&id, &config).unwrap();
        let sessions = s.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].branch.is_none());

        s.update_session_branch(&id, Some("main")).unwrap();
        assert_eq!(s.list_sessions().unwrap()[0].branch.as_deref(), Some("main"));

        s.delete_session(&id).unwrap();
        assert!(s.list_sessions().unwrap().is_empty());
    }

    #[test]
    fn concurrent_access() {
        let s = Arc::new(store());
        let mut handles = Vec::new();
        for i in 0..8 {
            let store = Arc::clone(&s);
            handles.push(thread::spawn(move || {
                store.add_project(&TrackedProject {
                    id: format!("p{i}"),
                    name: format!("project-{i}"),
                    path: PathBuf::from(format!("/path/{i}")),
                }).unwrap();
                store.list_projects().unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(s.list_projects().unwrap().len(), 8);
    }

    fn make_conv(s: &Store, provider_id: &str, model: &str) -> i64 {
        s.create_conversation(provider_id, model, model, "").unwrap()
    }

    #[test]
    fn conversations_crud() {
        let s = store();
        let c1 = make_conv(&s, "p1", "gpt-4");
        let c2 = make_conv(&s, "p1", "claude-sonnet");

        let convs = s.list_conversations().unwrap();
        assert_eq!(convs.len(), 2);
        assert!(convs[0].title.is_none());
        assert!(convs[0].title_volatile);
        assert_eq!(convs[0].state, ConversationState::Inactive);
        assert_eq!(convs[0].inactive_reason, Some(InactiveReason::Stop));

        s.update_conversation_title(c1, "Test chat", false).unwrap();
        let conv = s.find_conversation(c1).unwrap().unwrap();
        assert_eq!(conv.title.as_deref(), Some("Test chat"));
        assert!(!conv.title_volatile);
        assert_eq!(conv.model.external_id, "gpt-4");

        s.delete_conversation(c1).unwrap();
        assert_eq!(s.list_conversations().unwrap().len(), 1);
        let _ = c2;
    }

    #[test]
    fn conversation_state_machine() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        s.update_conversation_state(c1, ConversationState::Active, None).unwrap();
        let conv = s.find_conversation(c1).unwrap().unwrap();
        assert_eq!(conv.state, ConversationState::Active);
        assert!(conv.inactive_reason.is_none());

        s.update_conversation_state(c1, ConversationState::Inactive, Some(InactiveReason::Error)).unwrap();
        let conv = s.find_conversation(c1).unwrap().unwrap();
        assert_eq!(conv.state, ConversationState::Inactive);
        assert_eq!(conv.inactive_reason, Some(InactiveReason::Error));
    }

    #[test]
    fn latch_active_conversations() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let c2 = make_conv(&s, "p1", "model");

        s.update_conversation_state(c1, ConversationState::Active, None).unwrap();
        s.update_conversation_state(c2, ConversationState::Active, None).unwrap();

        let latched = s.latch_active_conversations().unwrap();
        assert_eq!(latched, 2);

        let conv1 = s.find_conversation(c1).unwrap().unwrap();
        assert_eq!(conv1.state, ConversationState::Inactive);
        assert_eq!(conv1.inactive_reason, Some(InactiveReason::Latch));
    }

    #[test]
    fn messages_with_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        let m1 = s.insert_message(c1, "user", "hello").unwrap();
        let m2 = s.insert_message(c1, "assistant", "hi there").unwrap();

        let msg = s.find_message(m1).unwrap().unwrap();
        assert_eq!(msg.role, MessageRole::User);
        assert_eq!(msg.status, MessageStatus::Staged);
        assert_eq!(msg.blocks.len(), 1);
        match &msg.blocks[0] {
            Block::Text { content, .. } => assert_eq!(content, "hello"),
            _ => panic!("expected text block"),
        }

        let msg2 = s.find_message(m2).unwrap().unwrap();
        assert_eq!(msg2.role, MessageRole::Assistant);
        assert_eq!(msg2.status, MessageStatus::Created);

        let msgs = s.list_messages(c1).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].blocks.len(), 1);
        assert_eq!(msgs[1].blocks.len(), 1);
    }

    #[test]
    fn message_status_updates() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let m1 = s.insert_message(c1, "user", "hello").unwrap();

        s.update_message_status(m1, MessageStatus::Sending, 1, 1).unwrap();
        assert_eq!(s.find_message(m1).unwrap().unwrap().status, MessageStatus::Sending);

        s.update_message_status(m1, MessageStatus::Sent, 2, 2).unwrap();
        assert_eq!(s.find_message(m1).unwrap().unwrap().status, MessageStatus::Sent);
    }

    #[test]
    fn message_progress_and_stop_reason() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let m1 = s.insert_message(c1, "assistant", "").unwrap();

        s.update_message_progress(m1, Some("resolving_binary"), Some("Claude Code"), 1, 1).unwrap();
        let msg = s.find_message(m1).unwrap().unwrap();
        assert_eq!(msg.progress_status.as_deref(), Some("resolving_binary"));
        assert_eq!(msg.progress_subtitle.as_deref(), Some("Claude Code"));

        s.update_message_stop_reason(m1, "end_turn", 2, 2).unwrap();
        assert_eq!(s.find_message(m1).unwrap().unwrap().stop_reason.as_deref(), Some("end_turn"));
    }

    #[test]
    fn append_message_text() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let m1 = s.insert_message(c1, "user", "initial").unwrap();

        s.append_message_text(m1, " more", 1, 1).unwrap();
        s.append_message_text(m1, " text", 2, 2).unwrap();

        let msg = s.find_message(m1).unwrap().unwrap();
        match &msg.blocks[0] {
            Block::Text { content, .. } => assert_eq!(content, "initial more text"),
            _ => panic!("expected text block"),
        }
    }

    #[test]
    fn block_level_operations() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let m1 = s.insert_message(c1, "assistant", "").unwrap();

        // Empty assistant has no blocks
        assert!(s.find_message(m1).unwrap().unwrap().blocks.is_empty());

        // Insert thinking block, then text block
        let tb = s.insert_thinking_block(m1, 0).unwrap();
        let xb = s.insert_text_block(m1, 1).unwrap();

        // Append to thinking block
        s.append_block_text(tb, "hmm", 1, 1).unwrap();
        s.append_block_text(tb, " let me think", 2, 2).unwrap();

        // Append to text block
        s.append_block_text(xb, "Hello", 3, 3).unwrap();
        s.append_block_text(xb, " world", 4, 4).unwrap();

        let msg = s.find_message(m1).unwrap().unwrap();
        assert_eq!(msg.blocks.len(), 2);
        match &msg.blocks[0] {
            Block::Thinking { content, .. } => assert_eq!(content, "hmm let me think"),
            _ => panic!("expected thinking block"),
        }
        match &msg.blocks[1] {
            Block::Text { content, .. } => assert_eq!(content, "Hello world"),
            _ => panic!("expected text block"),
        }

        // set_block_text replaces content
        s.set_block_text(xb, "Replaced", 5, 5).unwrap();
        let msg = s.find_message(m1).unwrap().unwrap();
        match &msg.blocks[1] {
            Block::Text { content, .. } => assert_eq!(content, "Replaced"),
            _ => panic!("expected text block"),
        }
    }

    #[test]
    fn interleaved_thinking_text_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let m1 = s.insert_message(c1, "assistant", "").unwrap();

        // Simulate: thinking → text → thinking → text
        let _tb1 = s.insert_thinking_block(m1, 0).unwrap();
        let _xb1 = s.insert_text_block(m1, 1).unwrap();
        let _tb2 = s.insert_thinking_block(m1, 2).unwrap();
        let _xb2 = s.insert_text_block(m1, 3).unwrap();

        let msg = s.find_message(m1).unwrap().unwrap();
        assert_eq!(msg.blocks.len(), 4);
        assert!(matches!(&msg.blocks[0], Block::Thinking { .. }));
        assert!(matches!(&msg.blocks[1], Block::Text { .. }));
        assert!(matches!(&msg.blocks[2], Block::Thinking { .. }));
        assert!(matches!(&msg.blocks[3], Block::Text { .. }));
    }

    #[test]
    fn fork_conversation_shares_messages() {
        let s = store();
        let c1 = make_conv(&s, "p1", "gpt-4");

        let m1 = s.insert_message(c1, "user", "hello").unwrap();
        let m2 = s.insert_message(c1, "assistant", "hi").unwrap();
        let _m3 = s.insert_message(c1, "user", "how are you").unwrap();

        let c2 = s.fork_conversation(c1, m2, None, None, None, None).unwrap();
        let fork = s.find_conversation(c2).unwrap().unwrap();
        assert_eq!(fork.parent_id, Some(c1));

        let fork_msgs = s.list_messages(c2).unwrap();
        assert_eq!(fork_msgs.len(), 2);
        assert_eq!(fork_msgs[0].id, m1);
        assert_eq!(fork_msgs[1].id, m2);

        assert_eq!(s.list_messages(c1).unwrap().len(), 3);
    }

    #[test]
    fn branch_points() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        let _m1 = s.insert_message(c1, "user", "hello").unwrap();
        let m2 = s.insert_message(c1, "assistant", "hi").unwrap();
        let m3 = s.insert_message(c1, "user", "how are you").unwrap();

        let _fork_a = s.fork_conversation(c1, m2, None, None, None, None).unwrap();
        let _fork_b = s.fork_conversation(c1, m2, None, None, None, None).unwrap();
        let _fork_c = s.fork_conversation(c1, m3, None, None, None, None).unwrap();

        let mut bps = s.branch_points(c1).unwrap();
        assert_eq!(bps.len(), 2);
        bps.sort_by_key(|bp| bp.message_id);
        assert_eq!(bps[0].message_id, m2);
        assert_eq!(bps[0].branch_count, 2);
        assert_eq!(bps[1].message_id, m3);
        assert_eq!(bps[1].branch_count, 1);
    }

    #[test]
    fn gc_orphan_messages() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        s.insert_message(c1, "user", "hello").unwrap();
        s.insert_message(c1, "assistant", "hi").unwrap();

        s.delete_conversation(c1).unwrap();
        let cleaned = s.gc_orphan_messages().unwrap();
        assert_eq!(cleaned, 2);
    }

    #[test]
    fn drafts_save_load_delete() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        // No draft initially
        assert!(s.load_draft(c1).unwrap().is_empty());

        // Save a text-only draft
        s.save_draft(c1, &[
            InputBlock::Text { content: "hello world".into() },
        ]).unwrap();

        let blocks = s.load_draft(c1).unwrap();
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            DraftBlock::Text { content } => assert_eq!(content, "hello world"),
            _ => panic!("expected text block"),
        }

        // Overwrite with new blocks
        s.save_draft(c1, &[
            InputBlock::Text { content: "updated".into() },
            InputBlock::Text { content: "second block".into() },
        ]).unwrap();

        let blocks = s.load_draft(c1).unwrap();
        assert_eq!(blocks.len(), 2);

        // Delete draft
        s.delete_draft(c1).unwrap();
        assert!(s.load_draft(c1).unwrap().is_empty());
    }

    #[test]
    fn draft_quote_resolves_text() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let m1 = s.insert_message(c1, "assistant", "The quick brown fox jumps over the lazy dog").unwrap();

        s.save_draft(c1, &[
            InputBlock::Quote {
                quoted_message_id: m1,
                substring_start: 4,
                substring_end: 19,
            },
            InputBlock::Text { content: "I agree with this".into() },
        ]).unwrap();

        let blocks = s.load_draft(c1).unwrap();
        assert_eq!(blocks.len(), 2);
        match &blocks[0] {
            DraftBlock::Quote { text, quoted_message_id, .. } => {
                assert_eq!(*quoted_message_id, m1);
                assert_eq!(text, "quick brown fox");
            }
            _ => panic!("expected quote block"),
        }
    }

    #[test]
    fn promote_draft_creates_message() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let m1 = s.insert_message(c1, "assistant", "some text to quote").unwrap();

        s.save_draft(c1, &[
            InputBlock::Text { content: "promoted text".into() },
            InputBlock::Quote {
                quoted_message_id: m1,
                substring_start: 0,
                substring_end: 9,
            },
        ]).unwrap();

        let msg_id = s.promote_draft(c1).unwrap();
        let msg = s.find_message(msg_id).unwrap().unwrap();
        assert_eq!(msg.role, MessageRole::User);
        assert_eq!(msg.status, MessageStatus::Staged);
        assert_eq!(msg.blocks.len(), 2);
        match &msg.blocks[0] {
            Block::Text { content, .. } => assert_eq!(content, "promoted text"),
            _ => panic!("expected text block"),
        }
        match &msg.blocks[1] {
            Block::Quote { text, .. } => assert_eq!(text, "some text"),
            _ => panic!("expected quote block"),
        }

        // Draft should be deleted
        assert!(s.load_draft(c1).unwrap().is_empty());

        // Message should appear in conversation (alongside the existing assistant message)
        let msgs = s.list_messages(c1).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].id, m1);
        assert_eq!(msgs[1].id, msg_id);
    }

    #[test]
    fn promote_draft_fails_without_draft() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        assert!(s.promote_draft(c1).is_err());
    }

    #[test]
    fn draft_deleted_on_conversation_delete() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        s.save_draft(c1, &[
            InputBlock::Text { content: "draft content".into() },
        ]).unwrap();
        assert_eq!(s.load_draft(c1).unwrap().len(), 1);

        // CASCADE should clean up draft
        s.delete_conversation(c1).unwrap();
        assert!(s.load_draft(c1).unwrap().is_empty());
    }

    #[test]
    fn resolve_model_idempotent() {
        let s = store();
        let id1 = s.resolve_model("p1", "gpt-4", "GPT-4", "OpenAI").unwrap();
        let id2 = s.resolve_model("p1", "gpt-4", "GPT-4", "OpenAI").unwrap();
        assert_eq!(id1, id2);

        let id3 = s.resolve_model("p2", "gpt-4", "GPT-4", "OpenAI").unwrap();
        assert_ne!(id1, id3);
    }
}
