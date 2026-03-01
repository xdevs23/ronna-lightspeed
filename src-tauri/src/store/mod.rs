mod agent_kv;
mod blocks;
mod code_executions;
mod conversations;
mod drafts;
mod messages;
mod migrations;
mod models;
mod projects;
mod providers;
mod sessions;
mod tool_calls;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::Connection;

use crate::reactivity::ChangeLog;

#[derive(Debug, Clone)]
pub struct PendingToolCall {
    pub block_id: i64,
    pub tool_call_id: String,
    pub name: String,
    pub input: String,
}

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
    pub pending_tool_call_id: Option<i64>,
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
    /// Fires whenever a relevant table changes. Backed by rusqlite's
    /// `update_hook`. Carries `(action, table, rowid)` per change.
    pub changes: ChangeLog,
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

        let changes = ChangeLog::new(|push| {
            conn.update_hook(Some(
                move |action: rusqlite::hooks::Action, _: &str, table: &str, rowid: i64| {
                    match table {
                        "messages" | "chat_messages" | "code_executions"
                        | "message_blocks" | "block_tool_call" | "block_tool_result"
                        | "pending_tool_calls" => push(action as i32, table, rowid),
                        _ => {}
                    }
                },
            ));
        });

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            changes,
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
}

/// ISO 8601 timestamp with local timezone offset.
/// e.g. `2026-03-01T19:17:09.524+02:00`
pub(crate) fn now_iso8601() -> String {
    chrono::Local::now()
        .fixed_offset()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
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
    use crate::chat::{Block, DraftBlock, InputBlock, MessageRole, MessageStatus};
    use crate::project::tracked::TrackedProject;
    use crate::session::types::{SessionConfig, SessionId};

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
        let tb = s.insert_thinking_block(m1).unwrap();
        let xb = s.insert_text_block(m1).unwrap();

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
        let _tb1 = s.insert_thinking_block(m1).unwrap();
        let _xb1 = s.insert_text_block(m1).unwrap();
        let _tb2 = s.insert_thinking_block(m1).unwrap();
        let _xb2 = s.insert_text_block(m1).unwrap();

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
