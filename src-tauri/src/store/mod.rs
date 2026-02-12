mod migrations;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use tracing::{info, warn};

use crate::chat::{ChatMessage, Conversation};
use crate::llm::providers::{ModelProvider, ProviderType};
use crate::project::tracked::TrackedProject;
use crate::session::types::{SessionConfig, SessionId, SessionRow};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("lock poisoned")]
    LockPoisoned,
    #[error("path is not valid UTF-8: {0}")]
    InvalidPath(String),
}

pub struct Store {
    conn: Mutex<Connection>,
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
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrations::run(&conn)?;

        let store = Self {
            conn: Mutex::new(conn),
        };

        if let Some(dir) = config_dir {
            store.migrate_json(dir);
        }

        Ok(store)
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::LockPoisoned)
    }

    // --- JSON migration (one-time) ---

    fn migrate_json(&self, config_dir: &Path) {
        self.migrate_json_projects(&config_dir.join("projects.json"));
        self.migrate_json_providers(&config_dir.join("providers.json"));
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

    fn migrate_json_providers(&self, path: &Path) {
        let items = match Self::read_json_file::<ModelProvider>(path) {
            Some(items) => items,
            None => return,
        };

        let count = items.len();
        match self.import_providers(&items) {
            Ok(()) => Self::rename_migrated(path, count),
            Err(e) => warn!(file = %path.display(), error = %e, "failed to import providers"),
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

    fn import_providers(&self, items: &[ModelProvider]) -> Result<(), StoreError> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        for p in items {
            let type_str = provider_type_str(p.provider_type);
            tx.execute(
                "INSERT INTO providers (id, name, provider_type, api_key, base_url)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                     name = excluded.name,
                     provider_type = excluded.provider_type,
                     api_key = excluded.api_key,
                     base_url = excluded.base_url",
                (&p.id, &p.name, type_str, &p.api_key, &p.base_url),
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

    // --- Projects ---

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
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted project row"))
                    .ok()
            })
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

    // --- Providers ---

    pub fn list_providers(&self) -> Result<Vec<ModelProvider>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, provider_type, api_key, base_url FROM providers ORDER BY name",
        )?;

        let rows = stmt
            .query_map([], |row| {
                let type_str: String = row.get(2)?;
                Ok(ModelProvider {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    provider_type: parse_provider_type(&type_str),
                    api_key: row.get(3)?,
                    base_url: row.get(4)?,
                })
            })?
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted provider row"))
                    .ok()
            })
            .collect();

        Ok(rows)
    }

    pub fn save_provider(&self, provider: &ModelProvider) -> Result<(), StoreError> {
        let conn = self.conn()?;
        let type_str = provider_type_str(provider.provider_type);
        conn.execute(
            "INSERT INTO providers (id, name, provider_type, api_key, base_url)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 provider_type = excluded.provider_type,
                 api_key = excluded.api_key,
                 base_url = excluded.base_url",
            (
                &provider.id,
                &provider.name,
                type_str,
                &provider.api_key,
                &provider.base_url,
            ),
        )?;
        Ok(())
    }

    pub fn delete_provider(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM providers WHERE id = ?1", [id])?;
        Ok(())
    }

    // --- Sessions ---
    // Sessions rehydrate as Draft on restart. Agents/lattice are ephemeral
    // runtime state — only id, project_path, branch, and created_at persist.

    pub fn list_sessions(&self) -> Result<Vec<SessionRow>, StoreError> {
        let conn = self.conn()?;
        let mut stmt =
            conn.prepare("SELECT id, project_path, branch, created_at FROM sessions ORDER BY created_at")?;

        let rows = stmt
            .query_map([], |row| {
                Ok(SessionRow {
                    id: row.get(0)?,
                    project_path: row.get(1)?,
                    branch: row.get(2)?,
                    created_at: row.get(3)?,
                })
            })?
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted session row"))
                    .ok()
            })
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

    // --- Providers (lookup) ---

    pub fn find_provider(&self, id: &str) -> Result<Option<ModelProvider>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, provider_type, api_key, base_url FROM providers WHERE id = ?1",
        )?;

        let result = stmt
            .query_row([id], |row| {
                let type_str: String = row.get(2)?;
                Ok(ModelProvider {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    provider_type: parse_provider_type(&type_str),
                    api_key: row.get(3)?,
                    base_url: row.get(4)?,
                })
            })
            .optional()?;

        Ok(result)
    }

    // --- Conversations ---

    pub fn create_conversation(
        &self,
        id: &str,
        provider_id: &str,
        model: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO conversations (id, provider_id, model) VALUES (?1, ?2, ?3)",
            (id, provider_id, model),
        )?;
        Ok(())
    }

    pub fn find_conversation(&self, id: &str) -> Result<Option<Conversation>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, title, provider_id, model, created_at
             FROM conversations WHERE id = ?1",
        )?;

        let result = stmt
            .query_row([id], |row| {
                Ok(Conversation {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    provider_id: row.get(2)?,
                    model: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })
            .optional()?;

        Ok(result)
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, title, provider_id, model, created_at
             FROM conversations ORDER BY created_at DESC",
        )?;

        let rows = stmt
            .query_map([], |row| {
                Ok(Conversation {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    provider_id: row.get(2)?,
                    model: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })?
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted conversation row"))
                    .ok()
            })
            .collect();

        Ok(rows)
    }

    pub fn update_conversation_title(&self, id: &str, title: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE conversations SET title = ?1 WHERE id = ?2",
            (title, id),
        )?;
        Ok(())
    }

    pub fn delete_conversation(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
        Ok(())
    }

    // --- Messages ---

    pub fn insert_message(
        &self,
        id: &str,
        conversation_id: &str,
        role: &str,
        content: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO messages (id, conversation_id, role, content) VALUES (?1, ?2, ?3, ?4)",
            (id, conversation_id, role, content),
        )?;
        Ok(())
    }

    pub fn list_messages(&self, conversation_id: &str) -> Result<Vec<ChatMessage>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, conversation_id, role, content, created_at
             FROM messages WHERE conversation_id = ?1 ORDER BY created_at",
        )?;

        let rows = stmt
            .query_map([conversation_id], |row| {
                Ok(ChatMessage {
                    id: row.get(0)?,
                    conversation_id: row.get(1)?,
                    role: row.get(2)?,
                    content: row.get(3)?,
                    created_at: row.get(4)?,
                })
            })?
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted message row"))
                    .ok()
            })
            .collect();

        Ok(rows)
    }
}

fn path_to_str(path: &Path) -> Result<&str, StoreError> {
    path.to_str()
        .ok_or_else(|| StoreError::InvalidPath(path.to_string_lossy().into_owned()))
}

fn provider_type_str(t: ProviderType) -> &'static str {
    match t {
        ProviderType::Openai => "openai",
        ProviderType::Anthropic => "anthropic",
        ProviderType::Openrouter => "openrouter",
    }
}

fn parse_provider_type(s: &str) -> ProviderType {
    match s {
        "openai" => ProviderType::Openai,
        "anthropic" => ProviderType::Anthropic,
        "openrouter" => ProviderType::Openrouter,
        other => {
            warn!(value = other, "unknown provider type in database, defaulting to openai");
            ProviderType::Openai
        }
    }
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
        })
        .unwrap();

        s.add_project(&TrackedProject {
            id: "2".into(),
            name: "beta".into(),
            path: PathBuf::from("/beta"),
        })
        .unwrap();

        assert_eq!(s.list_projects().unwrap().len(), 2);

        // duplicate path ignored
        s.add_project(&TrackedProject {
            id: "3".into(),
            name: "gamma".into(),
            path: PathBuf::from("/alpha"),
        })
        .unwrap();
        assert_eq!(s.list_projects().unwrap().len(), 2);

        s.untrack_project("1").unwrap();
        let projects = s.list_projects().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].id, "2");
    }

    #[test]
    fn providers_crud() {
        let s = store();

        s.save_provider(&ModelProvider {
            id: "p1".into(),
            name: "Test".into(),
            provider_type: ProviderType::Anthropic,
            api_key: "sk-test".into(),
            base_url: None,
        })
        .unwrap();

        assert_eq!(s.list_providers().unwrap().len(), 1);
        assert_eq!(
            s.list_providers().unwrap()[0].provider_type,
            ProviderType::Anthropic
        );

        // update existing
        s.save_provider(&ModelProvider {
            id: "p1".into(),
            name: "Updated".into(),
            provider_type: ProviderType::Openai,
            api_key: "sk-new".into(),
            base_url: Some("https://custom.api".into()),
        })
        .unwrap();

        let providers = s.list_providers().unwrap();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name, "Updated");
        assert_eq!(providers[0].provider_type, ProviderType::Openai);

        s.delete_provider("p1").unwrap();
        assert!(s.list_providers().unwrap().is_empty());
    }

    #[test]
    fn sessions_crud() {
        let s = store();

        let id = SessionId::new();
        let config = SessionConfig {
            project_path: PathBuf::from("/project"),
        };

        s.insert_session(&id, &config).unwrap();

        let sessions = s.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, id.to_string());
        assert_eq!(sessions[0].project_path, "/project");
        assert!(sessions[0].branch.is_none());

        s.update_session_branch(&id, Some("main")).unwrap();

        let sessions = s.list_sessions().unwrap();
        assert_eq!(sessions[0].branch.as_deref(), Some("main"));

        s.delete_session(&id).unwrap();
        assert!(s.list_sessions().unwrap().is_empty());
    }

    #[test]
    fn session_null_branch_roundtrip() {
        let s = store();
        let id = SessionId::new();
        let config = SessionConfig {
            project_path: PathBuf::from("/project"),
        };

        s.insert_session(&id, &config).unwrap();

        let sessions = s.list_sessions().unwrap();
        assert!(sessions[0].branch.is_none());

        // set branch then clear it
        s.update_session_branch(&id, Some("feature")).unwrap();
        assert_eq!(
            s.list_sessions().unwrap()[0].branch.as_deref(),
            Some("feature")
        );

        s.update_session_branch(&id, None).unwrap();
        assert!(s.list_sessions().unwrap()[0].branch.is_none());
    }

    #[test]
    fn untrack_project_cascades_to_sessions() {
        let s = store();

        s.add_project(&TrackedProject {
            id: "p1".into(),
            name: "test".into(),
            path: PathBuf::from("/test"),
        })
        .unwrap();

        let sid = SessionId::new();
        s.insert_session(
            &sid,
            &SessionConfig {
                project_path: PathBuf::from("/test"),
            },
        )
        .unwrap();

        assert_eq!(s.list_sessions().unwrap().len(), 1);

        s.untrack_project("p1").unwrap();
        assert!(s.list_projects().unwrap().is_empty());
        assert!(s.list_sessions().unwrap().is_empty());
    }

    #[test]
    fn json_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.db");

        std::fs::write(
            dir.path().join("projects.json"),
            r#"[{"id":"1","name":"test","path":"/test"}]"#,
        )
        .unwrap();

        std::fs::write(
            dir.path().join("providers.json"),
            r#"[{"id":"p1","name":"My Key","type":"anthropic","api_key":"sk-ant","base_url":null}]"#,
        )
        .unwrap();

        let s = Store::open(&db_path, dir.path()).unwrap();

        assert_eq!(s.list_projects().unwrap().len(), 1);
        assert_eq!(s.list_projects().unwrap()[0].name, "test");

        assert_eq!(s.list_providers().unwrap().len(), 1);
        assert_eq!(s.list_providers().unwrap()[0].name, "My Key");

        // originals renamed
        assert!(!dir.path().join("projects.json").exists());
        assert!(dir.path().join("projects.json.migrated").exists());
        assert!(!dir.path().join("providers.json").exists());
        assert!(dir.path().join("providers.json.migrated").exists());
    }

    #[test]
    fn concurrent_access() {
        let s = Arc::new(store());
        let mut handles = Vec::new();

        for i in 0..8 {
            let store = Arc::clone(&s);
            handles.push(thread::spawn(move || {
                store
                    .add_project(&TrackedProject {
                        id: format!("p{i}"),
                        name: format!("project-{i}"),
                        path: PathBuf::from(format!("/path/{i}")),
                    })
                    .unwrap();

                store.list_projects().unwrap();
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        assert_eq!(s.list_projects().unwrap().len(), 8);
    }

    #[test]
    fn conversations_crud() {
        let s = store();

        s.create_conversation("c1", "provider-1", "gpt-4").unwrap();
        s.create_conversation("c2", "provider-1", "claude-sonnet-4-5-20250929").unwrap();

        let convs = s.list_conversations().unwrap();
        assert_eq!(convs.len(), 2);
        assert!(convs[0].title.is_none());

        s.update_conversation_title("c1", "Test chat").unwrap();
        let conv = s.find_conversation("c1").unwrap().unwrap();
        assert_eq!(conv.title.as_deref(), Some("Test chat"));
        assert_eq!(conv.model, "gpt-4");

        assert!(s.find_conversation("nonexistent").unwrap().is_none());

        s.delete_conversation("c1").unwrap();
        assert_eq!(s.list_conversations().unwrap().len(), 1);
    }

    #[test]
    fn messages_crud() {
        let s = store();
        s.create_conversation("c1", "p1", "model").unwrap();

        s.insert_message("m1", "c1", "user", "hello").unwrap();
        s.insert_message("m2", "c1", "assistant", "hi there").unwrap();
        s.insert_message("m3", "c1", "user", "how are you").unwrap();

        let msgs = s.list_messages("c1").unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[0].content, "hello");
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[2].content, "how are you");

        // messages from another conversation don't leak
        assert!(s.list_messages("c2").unwrap().is_empty());
    }

    #[test]
    fn delete_conversation_cascades_to_messages() {
        let s = store();
        s.create_conversation("c1", "p1", "model").unwrap();
        s.insert_message("m1", "c1", "user", "hello").unwrap();
        s.insert_message("m2", "c1", "assistant", "hi").unwrap();

        s.delete_conversation("c1").unwrap();
        assert!(s.list_messages("c1").unwrap().is_empty());
    }

    #[test]
    fn file_based_persistence_across_connections() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("persist.db");
        let session_id;

        // first "app launch": create a session
        {
            let s = Store::open(&db_path, dir.path()).unwrap();
            session_id = SessionId::new();
            s.insert_session(
                &session_id,
                &SessionConfig {
                    project_path: PathBuf::from("/my/project"),
                },
            )
            .unwrap();
            s.update_session_branch(&session_id, Some("feature-x"))
                .unwrap();

            assert_eq!(s.list_sessions().unwrap().len(), 1);
        }
        // Store dropped — connection closed

        // second "app launch": open same DB, verify data survived
        {
            let s = Store::open(&db_path, dir.path()).unwrap();
            let sessions = s.list_sessions().unwrap();
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id, session_id.to_string());
            assert_eq!(sessions[0].project_path, "/my/project");
            assert_eq!(sessions[0].branch.as_deref(), Some("feature-x"));
        }
    }
}
