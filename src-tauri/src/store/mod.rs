pub mod attachments;
mod activities;
mod agent_kv;
mod approvals;
mod block_cloner;
mod block_content;
mod blocks;
mod code_executions;
pub mod conversations;
mod date_markers;
mod drafts;
mod messages;
mod metadata;
mod migrations;
mod models;
mod projects;
mod providers;
mod sessions;
mod tool_calls;

use std::path::Path;

use rusqlite::Connection;
use tokio::sync::{mpsc, oneshot};

use crate::reactivity::ChangeLog;

pub use code_executions::ExecutionInsert;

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
    pub tool_call_id: Option<String>,
    pub source_block_id: Option<i64>,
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
    #[error("store actor stopped")]
    ActorStopped,
    #[error("path is not valid UTF-8: {0}")]
    InvalidPath(String),
    #[error("{0}")]
    Other(String),
}

/// An operation sent to the store actor thread.
pub enum StoreOp {
    /// A domain submits its migrations. The actor runs them and signals
    /// completion via `done`. All queries for this domain block until this fires.
    Migration {
        domain: &'static str,
        sqls: Vec<&'static str>,
        done: oneshot::Sender<Result<(), StoreError>>,
    },
    /// A domain query. Runs immediately if the domain's migrations have
    /// completed; deferred otherwise.
    Query {
        domain: &'static str,
        f: Box<dyn FnOnce(&mut Connection) + Send>,
    },
}

/// Handle to the store actor's channel. Domain-specific stores hold this
/// to send closures to the shared actor thread.
pub type StoreTx = mpsc::UnboundedSender<StoreOp>;

#[derive(Clone)]
pub struct Store {
    tx: StoreTx,
    /// Fires whenever a relevant table changes. Backed by rusqlite's
    /// `update_hook`. Carries `(action, table, rowid)` per change.
    pub changes: ChangeLog,
}

impl Store {
    /// Clone the actor channel sender for use by domain-specific stores.
    pub fn tx(&self) -> StoreTx {
        self.tx.clone()
    }

    pub fn open(db_path: &Path, config_dir: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(db_path)?;
        Self::init(conn, Some(config_dir))
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn, None)
    }

    fn init(conn: Connection, config_dir: Option<&Path>) -> Result<Self, StoreError> {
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
                        | "block_tool_call" | "block_tool_result" | "block_tool_error"
                        | "block_status"
                        | "block_tool_activity" | "block_search_result"
                        | "block_search_complete"
                        | "pending_tool_calls"
                        | "conversations" => push(action as i32, table, rowid),
                        _ => {}
                    }
                },
            ));
        });

        if let Some(dir) = config_dir {
            // Run JSON migration synchronously before spawning the actor.
            // Uses a temporary Store with a direct conn reference.
            Self::migrate_json_with_conn(&conn, dir);
        }

        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::spawn(move || Self::actor(rx, conn));

        Ok(Self { tx, changes })
    }

    /// The actor loop — owns the connection, executes operations sequentially.
    /// Migrations for each domain run before any queries for that domain.
    fn actor(mut rx: mpsc::UnboundedReceiver<StoreOp>, mut conn: Connection) {
        use std::collections::{HashMap, HashSet, VecDeque};

        let mut migrated: HashSet<&'static str> = HashSet::new();
        let mut deferred: HashMap<&'static str, VecDeque<Box<dyn FnOnce(&mut Connection) + Send>>> =
            HashMap::new();

        // Core domain is pre-migrated (runs in init before actor starts).
        migrated.insert("core");

        while let Some(op) = rx.blocking_recv() {
            match op {
                StoreOp::Migration { domain, sqls, done } => {
                    let result = (|| {
                        conn.execute_batch(
                            "CREATE TABLE IF NOT EXISTS domain_migrations (
                                domain TEXT PRIMARY KEY,
                                version INTEGER NOT NULL DEFAULT 0
                            );"
                        )?;

                        let current_version: usize = match conn.query_row(
                            "SELECT version FROM domain_migrations WHERE domain = ?1",
                            [domain],
                            |row| row.get(0)
                        ) {
                            Ok(v) => v,
                            Err(rusqlite::Error::QueryReturnedNoRows) => 0,
                            Err(e) => return Err(e),
                        };

                        for (i, sql) in sqls.iter().enumerate() {
                            let version = i + 1;
                            if version > current_version {
                                conn.execute_batch(sql)?;
                                conn.execute(
                                    "INSERT INTO domain_migrations (domain, version) VALUES (?1, ?2)
                                     ON CONFLICT(domain) DO UPDATE SET version = excluded.version",
                                    rusqlite::params![domain, version],
                                )?;
                                tracing::info!(domain, version, "applied domain migration");
                            }
                        }
                        Ok(())
                    })();

                    if result.is_ok() {
                        migrated.insert(domain);
                    }
                    let _ = done.send(result.map_err(StoreError::from));

                    // Drain any deferred queries for this domain.
                    if let Some(queue) = deferred.remove(domain) {
                        for f in queue {
                            f(&mut conn);
                        }
                    }
                }
                StoreOp::Query { domain, f } => {
                    if migrated.contains(domain) {
                        f(&mut conn);
                    } else {
                        deferred.entry(domain).or_default().push_back(f);
                    }
                }
            }
        }
    }

    /// Send a closure to the actor and await the result.
    pub async fn run<F, R>(&self, f: F) -> Result<R, StoreError>
    where
        F: FnOnce(&mut Connection) -> Result<R, StoreError> + Send + 'static,
        R: Send + 'static,
    {
        domain_run(&self.tx, "core", f).await
    }

}

/// Run a closure inside a transaction. Commits on Ok, rolls back on Err.
pub fn transact<F, T>(conn: &mut Connection, f: F) -> Result<T, StoreError>
where
    F: FnOnce(&rusqlite::Transaction<'_>) -> Result<T, StoreError>,
{
    let tx = conn.transaction()?;
    let result = f(&tx)?;
    tx.commit()?;
    Ok(result)
}

// ─── Domain store helpers ────────────────────────────────────────────────────

/// Submit a query for a specific domain. Blocks behind that domain's
/// migrations if they haven't completed yet.
pub async fn domain_run<F, R>(tx: &StoreTx, domain: &'static str, f: F) -> Result<R, StoreError>
where
    F: FnOnce(&mut Connection) -> Result<R, StoreError> + Send + 'static,
    R: Send + 'static,
{
    let (resp_tx, resp_rx) = oneshot::channel();
    tx.send(StoreOp::Query {
        domain,
        f: Box::new(move |conn| { let _ = resp_tx.send(f(conn)); }),
    }).map_err(|_| StoreError::ActorStopped)?;
    resp_rx.await.map_err(|_| StoreError::ActorStopped)?
}

/// Submit migrations for a domain. Returns when all migrations have been
/// executed on the actor thread. Queries for this domain that were submitted
/// before this call will wait; queries submitted after will proceed normally.
pub async fn domain_migrate(
    tx: &StoreTx,
    domain: &'static str,
    sqls: Vec<&'static str>,
) -> Result<(), StoreError> {
    let (done_tx, done_rx) = oneshot::channel();
    tx.send(StoreOp::Migration { domain, sqls, done: done_tx })
        .map_err(|_| StoreError::ActorStopped)?;
    done_rx.await.map_err(|_| StoreError::ActorStopped)?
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

    use super::*;
    use crate::chat::{DraftBlock, InputBlock, Role};
    use crate::project::tracked::TrackedProject;
    use crate::session::types::{SessionConfig, SessionId};

    fn store() -> Store {
        Store::in_memory().unwrap()
    }

    async fn make_conv(s: &Store, provider_id: &str, model: &str) -> i64 {
        s.create_conversation(provider_id.into(), model.into(), model.into(), "".into()).await.unwrap()
    }

    #[tokio::test]
    async fn projects_crud() {
        let s = store();
        s.add_project(TrackedProject {
            id: "1".into(), name: "alpha".into(), path: PathBuf::from("/alpha"),
        }).await.unwrap();
        s.add_project(TrackedProject {
            id: "2".into(), name: "beta".into(), path: PathBuf::from("/beta"),
        }).await.unwrap();

        assert_eq!(s.list_projects().await.unwrap().len(), 2);

        s.add_project(TrackedProject {
            id: "3".into(), name: "gamma".into(), path: PathBuf::from("/alpha"),
        }).await.unwrap();
        assert_eq!(s.list_projects().await.unwrap().len(), 2);

        s.untrack_project("1".into()).await.unwrap();
        let projects = s.list_projects().await.unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].id, "2");
    }

    #[tokio::test]
    async fn provider_instances_crud() {
        let s = store();
        s.save_provider_instance(ProviderInstance {
            id: "p1".into(), provider_type: "anthropic".into(), name: "Test".into(),
        }).await.unwrap();

        assert_eq!(s.list_provider_instances().await.unwrap().len(), 1);

        s.save_provider_instance(ProviderInstance {
            id: "p1".into(), provider_type: "openai".into(), name: "Updated".into(),
        }).await.unwrap();

        let instances = s.list_provider_instances().await.unwrap();
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].name, "Updated");

        s.delete_provider_instance("p1".into()).await.unwrap();
        assert!(s.list_provider_instances().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn sessions_crud() {
        let s = store();
        let id = SessionId::new();
        let config = SessionConfig { project_path: PathBuf::from("/project") };

        s.insert_session(id.clone(), config).await.unwrap();
        let sessions = s.list_sessions().await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].branch.is_none());

        s.update_session_branch(id.clone(), Some("main".into())).await.unwrap();
        assert_eq!(s.list_sessions().await.unwrap()[0].branch.as_deref(), Some("main"));

        s.delete_session(id).await.unwrap();
        assert!(s.list_sessions().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn concurrent_access() {
        let s = Arc::new(store());
        let mut handles = Vec::new();
        for i in 0..8 {
            let store = Arc::clone(&s);
            handles.push(tokio::spawn(async move {
                store.add_project(TrackedProject {
                    id: format!("p{i}"),
                    name: format!("project-{i}"),
                    path: PathBuf::from(format!("/path/{i}")),
                }).await.unwrap();
                store.list_projects().await.unwrap();
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        assert_eq!(s.list_projects().await.unwrap().len(), 8);
    }

    #[tokio::test]
    async fn conversations_crud() {
        let s = store();
        let c1 = make_conv(&s, "p1", "gpt-4").await;
        let c2 = make_conv(&s, "p1", "claude-sonnet").await;

        let convs = s.list_conversations().await.unwrap();
        assert_eq!(convs.len(), 2);

        let conv = s.find_conversation(c1).await.unwrap().unwrap();
        assert_eq!(conv.model.external_id, "gpt-4");

        s.delete_conversation(c1).await.unwrap();
        assert_eq!(s.list_conversations().await.unwrap().len(), 1);
        let _ = c2;
    }

    #[tokio::test]
    async fn blocks_crud() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        let b1 = s.insert_text_block(c1, Role::User, "hello".into()).await.unwrap();
        let b2 = s.insert_text_block(c1, Role::Assistant, "hi there".into()).await.unwrap();

        let block = s.find_block(b1).await.unwrap().unwrap();
        assert_eq!(block.role, Some(Role::User));
        assert_eq!(block.block_type, "text");
        assert_eq!(block.fields["content"].as_str().unwrap(), "hello");

        let block2 = s.find_block(b2).await.unwrap().unwrap();
        assert_eq!(block2.role, Some(Role::Assistant));

        let blocks = s.list_blocks(c1).await.unwrap();
        assert_eq!(blocks.len(), 2);
    }

    #[tokio::test]
    async fn delete_streaming_blocks_keeps_committed() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;
        // A second conversation whose streaming block must survive — delete is
        // scoped per conversation.
        let c2 = make_conv(&s, "p1", "model").await;

        // Committed blocks that MUST survive a restart-clean.
        let committed_text = s.insert_text_block(c1, Role::Assistant, "committed".into()).await.unwrap();
        let committed_thinking = s
            .insert_thinking_block_with_content(c1, Role::Assistant, "reasoned".into(), None, None, None)
            .await
            .unwrap();
        let committed_tool_call = s
            .insert_tool_call_block(c1, Role::Assistant, "call_1".into(), "search".into(), "{}".into(), false, None)
            .await
            .unwrap();
        let tool_result = s
            .insert_tool_result_block(c1, "call_1".into(), "result text".into())
            .await
            .unwrap();

        // Uncommitted streaming partials left by a dropped stream.
        let _streaming_text = s.insert_streaming_block(c1, Role::Assistant).await.unwrap();
        let _streaming_thinking = s.insert_streaming_thinking_block(c1, Role::Assistant).await.unwrap();
        let _streaming_tool = s
            .insert_streaming_tool_call_block(c1, Role::Assistant, "call_2".into(), "edit".into())
            .await
            .unwrap();

        // Another conversation's streaming block — must be untouched.
        let other_streaming = s.insert_streaming_block(c2, Role::Assistant).await.unwrap();

        assert_eq!(s.list_blocks(c1).await.unwrap().len(), 7);

        let deleted = s.delete_streaming_blocks(c1).await.unwrap();
        assert_eq!(deleted, 3, "exactly the 3 streaming_* blocks are removed");

        // Committed blocks + tool_result survive.
        let remaining = s.list_blocks(c1).await.unwrap();
        let remaining_ids: Vec<i64> = remaining.iter().map(|b| b.id).collect();
        assert_eq!(remaining.len(), 4);
        assert!(remaining_ids.contains(&committed_text));
        assert!(remaining_ids.contains(&committed_thinking));
        assert!(remaining_ids.contains(&committed_tool_call));
        assert!(remaining_ids.contains(&tool_result));
        assert!(remaining.iter().all(|b| !b.block_type.starts_with("streaming")));

        // The other conversation's streaming block is untouched.
        assert!(s.find_block(other_streaming).await.unwrap().is_some());
        assert_eq!(s.list_blocks(c2).await.unwrap().len(), 1);

        // Idempotent: a second call deletes nothing.
        assert_eq!(s.delete_streaming_blocks(c1).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn block_level_operations() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;
        let now = now_iso8601();

        s.insert_thinking_block(c1, Role::Assistant).await.unwrap();
        s.insert_text_block(c1, Role::Assistant, "".into()).await.unwrap();

        s.append_to_latest_block(c1, Role::Assistant, "thinking".into(), "hmm".into(), now.clone()).await.unwrap();
        s.append_to_latest_block(c1, Role::Assistant, "thinking".into(), " let me think".into(), now.clone()).await.unwrap();
        s.append_to_latest_block(c1, Role::Assistant, "text".into(), "Hello".into(), now.clone()).await.unwrap();
        s.append_to_latest_block(c1, Role::Assistant, "text".into(), " world".into(), now.clone()).await.unwrap();

        let blocks = s.list_blocks(c1).await.unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].block_type, "thinking");
        assert_eq!(blocks[0].fields["content"].as_str().unwrap(), "hmm let me think");
        assert_eq!(blocks[1].block_type, "text");
        assert_eq!(blocks[1].fields["content"].as_str().unwrap(), "Hello world");

        s.set_latest_block_text(c1, Role::Assistant, "text".into(), "Replaced".into(), now, None).await.unwrap();
        let blocks = s.list_blocks(c1).await.unwrap();
        assert_eq!(blocks[1].fields["content"].as_str().unwrap(), "Replaced");
    }

    #[tokio::test]
    async fn interleaved_thinking_text_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        s.insert_thinking_block(c1, Role::Assistant).await.unwrap();
        s.insert_text_block(c1, Role::Assistant, "".into()).await.unwrap();
        s.insert_thinking_block(c1, Role::Assistant).await.unwrap();
        s.insert_text_block(c1, Role::Assistant, "".into()).await.unwrap();

        let blocks = s.list_blocks(c1).await.unwrap();
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].block_type, "thinking");
        assert_eq!(blocks[1].block_type, "text");
        assert_eq!(blocks[2].block_type, "thinking");
        assert_eq!(blocks[3].block_type, "text");
    }

    #[tokio::test]
    async fn fork_conversation_shares_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "gpt-4").await;

        let b1 = s.insert_text_block(c1, Role::User, "hello".into()).await.unwrap();
        let b2 = s.insert_text_block(c1, Role::Assistant, "hi".into()).await.unwrap();
        s.insert_text_block(c1, Role::User, "how are you".into()).await.unwrap();

        let c2 = s.fork_conversation(c1, b2, None, None, None, None, None, None).await.unwrap();
        let fork = s.find_conversation(c2).await.unwrap().unwrap();
        assert_eq!(fork.parent_id, Some(c1));

        let fork_blocks = s.list_blocks(c2).await.unwrap();
        assert_eq!(fork_blocks.len(), 2);
        assert_eq!(fork_blocks[0].id, b1);
        assert_eq!(fork_blocks[1].id, b2);

        assert_eq!(s.list_blocks(c1).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn fork_continuation_rerun_shares_group_via_junction() {
        use crate::store::conversations::{Continuation, ModelOverride};
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        let b1 = s.insert_text_block(c1, Role::User, "hi".into()).await.unwrap();
        let b2 = s.insert_text_block(c1, Role::Assistant, "hello".into()).await.unwrap();
        let b3 = s.insert_user_blocks(c1, vec![
            InputBlock::Text { content: "a".into() },
            InputBlock::Text { content: "b".into() },
        ]).await.unwrap();
        let (u_a, u_b) = (b3[0], b3[1]);

        let c2 = s.fork_continuation(c1, u_a, Continuation::Rerun, ModelOverride::default())
            .await.unwrap();

        // insert_user_blocks prepends the day's date_marker — it is shared
        // through the junction like every other inherited block.
        let marker = s.list_blocks(c1).await.unwrap()
            .iter().find(|b| b.block_type == "date_marker").unwrap().id;
        let fork_blocks = s.list_blocks(c2).await.unwrap();
        let fork_ids: Vec<i64> = fork_blocks.iter().map(|b| b.id).collect();
        assert_eq!(fork_ids, vec![b1, b2, marker, u_a, u_b], "rerun shares entire group via junction");
    }

    #[tokio::test]
    async fn fork_continuation_edit_replaces_group() {
        use crate::store::conversations::{Continuation, ModelOverride};
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        let b1 = s.insert_text_block(c1, Role::User, "hi".into()).await.unwrap();
        let b2 = s.insert_text_block(c1, Role::Assistant, "hello".into()).await.unwrap();
        let b3 = s.insert_user_blocks(c1, vec![
            InputBlock::Text { content: "original".into() },
        ]).await.unwrap();

        let c2 = s.fork_continuation(
            c1,
            b3[0],
            Continuation::Edit(vec![InputBlock::Text { content: "edited".into() }]),
            ModelOverride::default(),
        ).await.unwrap();

        let fork_blocks = s.list_blocks(c2).await.unwrap();
        assert_eq!(fork_blocks.len(), 4, "b1, b2, the shared date_marker, the edited block");
        assert_eq!(fork_blocks[0].id, b1);
        assert_eq!(fork_blocks[1].id, b2);
        assert_eq!(fork_blocks[2].block_type, "date_marker");
        assert_ne!(fork_blocks[3].id, b3[0], "edit should insert a fresh block");
    }

    /// An edit resubmitted on a LATER day than the source was last written
    /// gets a fresh date_marker — the inherited (stale) marker is not carried
    /// forward as the current date. Seeds the source with a past-dated marker,
    /// then edits today.
    #[tokio::test]
    async fn edit_fork_on_a_new_day_inserts_a_fresh_marker() {
        use crate::store::conversations::{Continuation, ModelOverride};
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        let seeded = s
            .insert_user_blocks_dated(c1, vec![InputBlock::Text { content: "original".into() }], "2020-01-01".into())
            .await
            .unwrap();

        let c2 = s
            .fork_continuation(
                c1,
                seeded[0],
                Continuation::Edit(vec![InputBlock::Text { content: "edited".into() }]),
                ModelOverride::default(),
            )
            .await
            .unwrap();

        let markers: Vec<String> = s
            .list_blocks(c2)
            .await
            .unwrap()
            .iter()
            .filter(|b| b.block_type == "date_marker")
            .map(|b| b.fields["date"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(markers.len(), 2, "the inherited past marker plus a fresh one for today");
        assert_eq!(markers[0], "2020-01-01", "the inherited marker rides the junction unchanged");
        assert_eq!(markers[1], super::date_markers::today_local(), "the edit's own day is recorded");
    }

    #[tokio::test]
    async fn fork_continuation_new_thread_deep_copies_group_and_detaches_quote_targets() {
        use crate::store::conversations::{Continuation, ModelOverride};
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        s.insert_text_block(c1, Role::User, "hi".into()).await.unwrap();
        let a1 = s.insert_text_block(c1, Role::Assistant, "The quick brown fox".into()).await.unwrap();
        let user_blocks = s.insert_user_blocks(c1, vec![
            InputBlock::Text { content: "quoting:".into() },
            InputBlock::Quote {
                start_block_id: a1,
                start_pos: 0,
                end_block_id: a1,
                end_pos: 9,
            },
        ]).await.unwrap();

        let c2 = s.fork_continuation(c1, user_blocks[0], Continuation::NewThread, ModelOverride::default())
            .await.unwrap();

        let fork = s.find_conversation(c2).await.unwrap().unwrap();
        assert_eq!(fork.parent_id, None, "NewThread has no parent");

        let fork_blocks = s.list_blocks(c2).await.unwrap();
        // system_prompt + fresh date_marker + cloned group (text + quote) —
        // the new thread's first turn owes the model today's date.
        assert_eq!(fork_blocks.len(), 4);
        let types: Vec<&str> = fork_blocks.iter().map(|b| b.block_type.as_str()).collect();
        assert_eq!(types, vec!["system_prompt", "date_marker", "text", "quote"]);
        for fb in &fork_blocks {
            assert!(!user_blocks.contains(&fb.id), "blocks must be freshly cloned, not shared");
        }

        // Deleting the source must not break the fork's quote resolution —
        // the target text block was deep-copied as a detached row.
        s.delete_conversation(c1).await.unwrap();
        let post = s.list_blocks(c2).await.unwrap();
        let quote = post.iter().find(|b| b.block_type == "quote").expect("quote survives");
        let text = quote.fields.get("text").and_then(|v| v.as_str()).unwrap_or("");
        assert_eq!(text, "The quick");
    }

    #[tokio::test]
    async fn branch_points() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        s.insert_text_block(c1, Role::User, "hello".into()).await.unwrap();
        let b2 = s.insert_text_block(c1, Role::Assistant, "hi".into()).await.unwrap();
        let b3 = s.insert_text_block(c1, Role::User, "how are you".into()).await.unwrap();

        s.fork_conversation(c1, b2, None, None, None, None, None, None).await.unwrap();
        s.fork_conversation(c1, b2, None, None, None, None, None, None).await.unwrap();
        s.fork_conversation(c1, b3, None, None, None, None, None, None).await.unwrap();

        let mut bps = s.branch_points(c1).await.unwrap();
        assert_eq!(bps.len(), 2);
        bps.sort_by_key(|bp| bp.block_id);
        assert_eq!(bps[0].block_id, b2);
        assert_eq!(bps[0].branch_count, 2);
        assert_eq!(bps[1].block_id, b3);
        assert_eq!(bps[1].branch_count, 1);
    }

    #[tokio::test]
    async fn gc_orphan_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;
        s.insert_text_block(c1, Role::User, "hello".into()).await.unwrap();
        s.insert_text_block(c1, Role::Assistant, "hi".into()).await.unwrap();

        s.delete_conversation(c1).await.unwrap();
        let cleaned = s.gc_orphan_blocks().await.unwrap();
        assert_eq!(cleaned, 2);
    }

    #[tokio::test]
    async fn drafts_save_load_delete() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        assert!(s.load_draft(c1).await.unwrap().is_empty());

        s.save_draft(c1, vec![
            InputBlock::Text { content: "hello world".into() },
        ]).await.unwrap();

        let blocks = s.load_draft(c1).await.unwrap();
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            DraftBlock::Text { content } => assert_eq!(content, "hello world"),
            _ => panic!("expected text block"),
        }

        s.save_draft(c1, vec![
            InputBlock::Text { content: "updated".into() },
            InputBlock::Text { content: "second block".into() },
        ]).await.unwrap();

        let blocks = s.load_draft(c1).await.unwrap();
        assert_eq!(blocks.len(), 2);

        s.delete_draft(c1).await.unwrap();
        assert!(s.load_draft(c1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn draft_quote_resolves_text() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;
        let b1 = s.insert_text_block(c1, Role::Assistant, "The quick brown fox jumps over the lazy dog".into()).await.unwrap();

        s.save_draft(c1, vec![
            InputBlock::Quote {
                start_block_id: b1,
                start_pos: 4,
                end_block_id: b1,
                end_pos: 19,
            },
            InputBlock::Text { content: "I agree with this".into() },
        ]).await.unwrap();

        let blocks = s.load_draft(c1).await.unwrap();
        assert_eq!(blocks.len(), 2);
        match &blocks[0] {
            DraftBlock::Quote { text, start_block_id, .. } => {
                assert_eq!(*start_block_id, b1);
                assert_eq!(text, "quick brown fox");
            }
            _ => panic!("expected quote block"),
        }
    }

    #[tokio::test]
    async fn promote_draft_creates_blocks() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;
        let b1 = s.insert_text_block(c1, Role::Assistant, "some text to quote".into()).await.unwrap();

        s.save_draft(c1, vec![
            InputBlock::Text { content: "promoted text".into() },
            InputBlock::Quote {
                start_block_id: b1,
                start_pos: 0,
                end_block_id: b1,
                end_pos: 9,
            },
        ]).await.unwrap();

        let new_ids = s.promote_draft(c1).await.unwrap();
        assert_eq!(new_ids.len(), 2);

        // The promote transaction prepends the day's date_marker before the
        // promoted user blocks (DECISIONS.md "The Date Marker").
        let blocks = s.list_blocks(c1).await.unwrap();
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].role, Some(Role::Assistant));
        assert_eq!(blocks[1].block_type, "date_marker");
        assert_eq!(blocks[2].role, Some(Role::User));
        assert_eq!(blocks[2].block_type, "text");
        assert_eq!(blocks[2].fields["content"].as_str().unwrap(), "promoted text");
        assert_eq!(blocks[3].role, Some(Role::User));
        assert_eq!(blocks[3].block_type, "quote");
        assert_eq!(blocks[3].fields["text"].as_str().unwrap(), "some text");

        assert!(s.load_draft(c1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn promote_draft_fails_without_draft() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;
        assert!(s.promote_draft(c1).await.is_err());
    }

    #[tokio::test]
    async fn draft_deleted_on_conversation_delete() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model").await;

        s.save_draft(c1, vec![
            InputBlock::Text { content: "draft content".into() },
        ]).await.unwrap();
        assert_eq!(s.load_draft(c1).await.unwrap().len(), 1);

        s.delete_conversation(c1).await.unwrap();
        assert!(s.load_draft(c1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn resolve_model_idempotent() {
        let s = store();
        let id1 = s.resolve_model("p1".into(), "gpt-4".into(), "GPT-4".into(), "OpenAI".into()).await.unwrap();
        let id2 = s.resolve_model("p1".into(), "gpt-4".into(), "GPT-4".into(), "OpenAI".into()).await.unwrap();
        assert_eq!(id1, id2);

        let id3 = s.resolve_model("p2".into(), "gpt-4".into(), "GPT-4".into(), "OpenAI".into()).await.unwrap();
        assert_ne!(id1, id3);
    }
}
