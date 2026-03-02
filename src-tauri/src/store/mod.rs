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
                        "blocks" | "conversation_blocks" | "code_executions"
                        | "block_text" | "block_thinking" | "block_code"
                        | "block_tool_call" | "block_tool_result" | "block_status"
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
    use crate::chat::{BlockContent, DraftBlock, InputBlock, Role};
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
    fn blocks_crud() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        let b1 = s.insert_text_block(c1, Role::User, "hello").unwrap();
        let b2 = s.insert_text_block(c1, Role::Assistant, "hi there").unwrap();

        let block = s.find_block(b1).unwrap().unwrap();
        assert_eq!(block.role, Role::User);
        assert!(matches!(&block.content, BlockContent::Text { content } if content == "hello"));

        let block2 = s.find_block(b2).unwrap().unwrap();
        assert_eq!(block2.role, Role::Assistant);

        let blocks = s.list_blocks(c1).unwrap();
        assert_eq!(blocks.len(), 2);
    }

    #[test]
    fn block_level_operations() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let now = now_iso8601();

        let _tb = s.insert_thinking_block(c1, Role::Assistant).unwrap();
        let _xb = s.insert_text_block(c1, Role::Assistant, "").unwrap();

        s.append_to_latest_block(c1, Role::Assistant, "thinking", "hmm", &now).unwrap();
        s.append_to_latest_block(c1, Role::Assistant, "thinking", " let me think", &now).unwrap();
        s.append_to_latest_block(c1, Role::Assistant, "text", "Hello", &now).unwrap();
        s.append_to_latest_block(c1, Role::Assistant, "text", " world", &now).unwrap();

        let blocks = s.list_blocks(c1).unwrap();
        assert_eq!(blocks.len(), 2);
        assert!(matches!(&blocks[0].content, BlockContent::Thinking { content, .. } if content == "hmm let me think"));
        assert!(matches!(&blocks[1].content, BlockContent::Text { content } if content == "Hello world"));

        s.set_latest_block_text(c1, Role::Assistant, "text", "Replaced", &now, None).unwrap();
        let blocks = s.list_blocks(c1).unwrap();
        assert!(matches!(&blocks[1].content, BlockContent::Text { content } if content == "Replaced"));
    }

    #[test]
    fn interleaved_thinking_text_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        s.insert_thinking_block(c1, Role::Assistant).unwrap();
        s.insert_text_block(c1, Role::Assistant, "").unwrap();
        s.insert_thinking_block(c1, Role::Assistant).unwrap();
        s.insert_text_block(c1, Role::Assistant, "").unwrap();

        let blocks = s.list_blocks(c1).unwrap();
        assert_eq!(blocks.len(), 4);
        assert!(matches!(&blocks[0].content, BlockContent::Thinking { .. }));
        assert!(matches!(&blocks[1].content, BlockContent::Text { .. }));
        assert!(matches!(&blocks[2].content, BlockContent::Thinking { .. }));
        assert!(matches!(&blocks[3].content, BlockContent::Text { .. }));
    }

    #[test]
    fn fork_conversation_shares_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "gpt-4");

        let b1 = s.insert_text_block(c1, Role::User, "hello").unwrap();
        let b2 = s.insert_text_block(c1, Role::Assistant, "hi").unwrap();
        let _b3 = s.insert_text_block(c1, Role::User, "how are you").unwrap();

        let c2 = s.fork_conversation(c1, b2, None, None, None, None).unwrap();
        let fork = s.find_conversation(c2).unwrap().unwrap();
        assert_eq!(fork.parent_id, Some(c1));

        let fork_blocks = s.list_blocks(c2).unwrap();
        assert_eq!(fork_blocks.len(), 2);
        assert_eq!(fork_blocks[0].id, b1);
        assert_eq!(fork_blocks[1].id, b2);

        assert_eq!(s.list_blocks(c1).unwrap().len(), 3);
    }

    #[test]
    fn branch_points() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        let _b1 = s.insert_text_block(c1, Role::User, "hello").unwrap();
        let b2 = s.insert_text_block(c1, Role::Assistant, "hi").unwrap();
        let b3 = s.insert_text_block(c1, Role::User, "how are you").unwrap();

        let _fork_a = s.fork_conversation(c1, b2, None, None, None, None).unwrap();
        let _fork_b = s.fork_conversation(c1, b2, None, None, None, None).unwrap();
        let _fork_c = s.fork_conversation(c1, b3, None, None, None, None).unwrap();

        let mut bps = s.branch_points(c1).unwrap();
        assert_eq!(bps.len(), 2);
        bps.sort_by_key(|bp| bp.block_id);
        assert_eq!(bps[0].block_id, b2);
        assert_eq!(bps[0].branch_count, 2);
        assert_eq!(bps[1].block_id, b3);
        assert_eq!(bps[1].branch_count, 1);
    }

    #[test]
    fn gc_orphan_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        s.insert_text_block(c1, Role::User, "hello").unwrap();
        s.insert_text_block(c1, Role::Assistant, "hi").unwrap();

        s.delete_conversation(c1).unwrap();
        let cleaned = s.gc_orphan_blocks().unwrap();
        assert_eq!(cleaned, 2);
    }

    #[test]
    fn drafts_save_load_delete() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");

        assert!(s.load_draft(c1).unwrap().is_empty());

        s.save_draft(c1, &[
            InputBlock::Text { content: "hello world".into() },
        ]).unwrap();

        let blocks = s.load_draft(c1).unwrap();
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            DraftBlock::Text { content } => assert_eq!(content, "hello world"),
            _ => panic!("expected text block"),
        }

        s.save_draft(c1, &[
            InputBlock::Text { content: "updated".into() },
            InputBlock::Text { content: "second block".into() },
        ]).unwrap();

        let blocks = s.load_draft(c1).unwrap();
        assert_eq!(blocks.len(), 2);

        s.delete_draft(c1).unwrap();
        assert!(s.load_draft(c1).unwrap().is_empty());
    }

    #[test]
    fn draft_quote_resolves_text() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let b1 = s.insert_text_block(c1, Role::Assistant, "The quick brown fox jumps over the lazy dog").unwrap();

        s.save_draft(c1, &[
            InputBlock::Quote {
                start_block_id: b1,
                start_pos: 4,
                end_block_id: b1,
                end_pos: 19,
            },
            InputBlock::Text { content: "I agree with this".into() },
        ]).unwrap();

        let blocks = s.load_draft(c1).unwrap();
        assert_eq!(blocks.len(), 2);
        match &blocks[0] {
            DraftBlock::Quote { text, start_block_id, .. } => {
                assert_eq!(*start_block_id, b1);
                assert_eq!(text, "quick brown fox");
            }
            _ => panic!("expected quote block"),
        }
    }

    #[test]
    fn promote_draft_creates_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let b1 = s.insert_text_block(c1, Role::Assistant, "some text to quote").unwrap();

        s.save_draft(c1, &[
            InputBlock::Text { content: "promoted text".into() },
            InputBlock::Quote {
                start_block_id: b1,
                start_pos: 0,
                end_block_id: b1,
                end_pos: 9,
            },
        ]).unwrap();

        let new_ids = s.promote_draft(c1).unwrap();
        assert_eq!(new_ids.len(), 2);

        let blocks = s.list_blocks(c1).unwrap();
        // 1 assistant block + 2 promoted user blocks
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].role, Role::Assistant);
        assert_eq!(blocks[1].role, Role::User);
        assert!(matches!(&blocks[1].content, BlockContent::Text { content } if content == "promoted text"));
        assert_eq!(blocks[2].role, Role::User);
        assert!(matches!(&blocks[2].content, BlockContent::Quote { text, .. } if text == "some text"));

        assert!(s.load_draft(c1).unwrap().is_empty());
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
