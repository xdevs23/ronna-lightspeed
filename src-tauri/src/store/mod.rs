mod migrations;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use tracing::{info, warn};

use crate::chat::{BranchPoint, ChatMessage, Conversation, ConversationModel, ModelEntry};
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

    // --- Models ---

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
                    COALESCE(p.name, m.provider_id) as provider_name
             FROM models m
             JOIN conversations c ON c.model_id = m.id
             LEFT JOIN providers p ON p.id = m.provider_id
             GROUP BY m.id
             ORDER BY MAX(c.created_at) DESC
             LIMIT ?1",
        )?;

        let rows = stmt
            .query_map([limit as i64], |row| {
                Ok(ModelEntry {
                    id: Some(row.get(0)?),
                    external_id: row.get(1)?,
                    display_name: row.get(2)?,
                    vendor: row.get(3)?,
                    provider_id: row.get(4)?,
                    provider_name: row.get(5)?,
                })
            })?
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
            exclude_ids
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",")
        };

        let sql = format!(
            "SELECT m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
                    COALESCE(p.name, m.provider_id) as provider_name
             FROM models m
             JOIN conversations c ON c.model_id = m.id
             JOIN chat_messages cm ON cm.chat_id = c.id
             LEFT JOIN providers p ON p.id = m.provider_id
             WHERE m.id NOT IN ({placeholders})
             GROUP BY m.id
             ORDER BY COUNT(cm.id) DESC
             LIMIT ?1"
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map([limit as i64], |row| {
                Ok(ModelEntry {
                    id: Some(row.get(0)?),
                    external_id: row.get(1)?,
                    display_name: row.get(2)?,
                    vendor: row.get(3)?,
                    provider_id: row.get(4)?,
                    provider_name: row.get(5)?,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();

        Ok(rows)
    }

    // --- Conversations ---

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
            "INSERT INTO conversations (model_id) VALUES (?1)",
            [model_id],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn find_conversation(&self, id: i64) -> Result<Option<Conversation>, StoreError> {
        let conn = self.conn()?;
        let result = conn
            .prepare(
                "SELECT c.id, c.parent_id, c.title, c.created_at,
                        m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
                        COALESCE(p.name, m.provider_id)
                 FROM conversations c
                 JOIN models m ON m.id = c.model_id
                 LEFT JOIN providers p ON p.id = m.provider_id
                 WHERE c.id = ?1",
            )?
            .query_row([id], |row| {
                Ok(Conversation {
                    id: row.get(0)?,
                    parent_id: row.get(1)?,
                    title: row.get(2)?,
                    created_at: row.get(3)?,
                    model: ConversationModel {
                        id: row.get(4)?,
                        external_id: row.get(5)?,
                        display_name: row.get(6)?,
                        vendor: row.get(7)?,
                        provider_id: row.get(8)?,
                        provider_name: row.get(9)?,
                    },
                })
            })
            .optional()?;

        Ok(result)
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT c.id, c.parent_id, c.title, c.created_at,
                    m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
                    COALESCE(p.name, m.provider_id)
             FROM conversations c
             JOIN models m ON m.id = c.model_id
             LEFT JOIN providers p ON p.id = m.provider_id
             ORDER BY c.created_at DESC",
        )?;

        let rows = stmt
            .query_map([], row_to_conversation)?
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted conversation row"))
                    .ok()
            })
            .collect();

        Ok(rows)
    }

    pub fn list_branches(&self, parent_id: i64) -> Result<Vec<Conversation>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT c.id, c.parent_id, c.title, c.created_at,
                    m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
                    COALESCE(p.name, m.provider_id)
             FROM conversations c
             JOIN models m ON m.id = c.model_id
             LEFT JOIN providers p ON p.id = m.provider_id
             WHERE c.parent_id = ?1
             ORDER BY c.created_at",
        )?;

        let rows = stmt
            .query_map([parent_id], row_to_conversation)?
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted conversation row"))
                    .ok()
            })
            .collect();

        Ok(rows)
    }

    pub fn update_conversation_title(&self, id: i64, title: &str) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE conversations SET title = ?1 WHERE id = ?2",
            (title, id),
        )?;
        Ok(())
    }

    pub fn delete_conversation(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
        Ok(())
    }

    // --- Messages ---

    pub fn insert_message(
        &self,
        chat_id: i64,
        role: &str,
        content: &str,
    ) -> Result<i64, StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO messages (role, content) VALUES (?1, ?2)",
            (role, content),
        )?;
        let message_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO chat_messages (chat_id, message_id) VALUES (?1, ?2)",
            (chat_id, message_id),
        )?;
        Ok(message_id)
    }

    pub fn list_messages(&self, chat_id: i64) -> Result<Vec<ChatMessage>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT m.id, m.role, m.content, m.created_at
             FROM chat_messages cm
             JOIN messages m ON m.id = cm.message_id
             WHERE cm.chat_id = ?1
             ORDER BY cm.id",
        )?;

        let rows = stmt
            .query_map([chat_id], |row| {
                Ok(ChatMessage {
                    id: row.get(0)?,
                    role: row.get(1)?,
                    content: row.get(2)?,
                    created_at: row.get(3)?,
                })
            })?
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted message row"))
                    .ok()
            })
            .collect();

        Ok(rows)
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

    // --- Forking ---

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
            "INSERT INTO conversations (parent_id, model_id) VALUES (?1, ?2)",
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
        conn.execute(
            "UPDATE conversations SET parent_id = NULL WHERE id = ?1",
            [id],
        )?;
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
            .filter_map(|r| {
                r.map_err(|e| warn!(error = %e, "skipping corrupted branch_point row"))
                    .ok()
            })
            .collect();

        Ok(rows)
    }

    // --- Cleanup ---

    pub fn gc_orphan_messages(&self) -> Result<u64, StoreError> {
        let conn = self.conn()?;
        let deleted = conn.execute(
            "DELETE FROM messages WHERE id NOT IN (SELECT DISTINCT message_id FROM chat_messages)",
            [],
        )?;
        Ok(deleted as u64)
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

fn row_to_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        title: row.get(2)?,
        created_at: row.get(3)?,
        model: ConversationModel {
            id: row.get(4)?,
            external_id: row.get(5)?,
            display_name: row.get(6)?,
            vendor: row.get(7)?,
            provider_id: row.get(8)?,
            provider_name: row.get(9)?,
        },
    })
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

    fn make_conv(s: &Store, provider_id: &str, model: &str) -> i64 {
        s.create_conversation(provider_id, model, model, "").unwrap()
    }

    #[test]
    fn conversations_crud() {
        let s = store();

        let c1 = make_conv(&s, "provider-1", "gpt-4");
        let c2 = make_conv(&s, "provider-1", "claude-sonnet-4-5-20250929");
        assert_ne!(c1, c2);

        let convs = s.list_conversations().unwrap();
        assert_eq!(convs.len(), 2);
        assert!(convs[0].title.is_none());
        assert!(convs[0].parent_id.is_none());

        s.update_conversation_title(c1, "Test chat").unwrap();
        let conv = s.find_conversation(c1).unwrap().unwrap();
        assert_eq!(conv.title.as_deref(), Some("Test chat"));
        assert_eq!(conv.model.external_id, "gpt-4");
        assert_eq!(conv.model.provider_id, "provider-1");

        assert!(s.find_conversation(999999).unwrap().is_none());

        s.delete_conversation(c1).unwrap();
        assert_eq!(s.list_conversations().unwrap().len(), 1);
    }

    #[test]
    fn messages_crud() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let c2 = make_conv(&s, "p1", "model");

        s.insert_message(c1, "user", "hello").unwrap();
        s.insert_message(c1, "assistant", "hi there").unwrap();
        s.insert_message(c1, "user", "how are you").unwrap();

        let msgs = s.list_messages(c1).unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].role, "user");
        assert_eq!(msgs[0].content, "hello");
        assert_eq!(msgs[1].role, "assistant");
        assert_eq!(msgs[2].content, "how are you");

        assert!(s.list_messages(c2).unwrap().is_empty());
    }

    #[test]
    fn delete_conversation_cascades_junction() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        s.insert_message(c1, "user", "hello").unwrap();
        s.insert_message(c1, "assistant", "hi").unwrap();

        s.delete_conversation(c1).unwrap();
        assert!(s.list_messages(c1).unwrap().is_empty());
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
        assert_eq!(fork.model.external_id, "gpt-4");

        let fork_msgs = s.list_messages(c2).unwrap();
        assert_eq!(fork_msgs.len(), 2);
        assert_eq!(fork_msgs[0].content, "hello");
        assert_eq!(fork_msgs[1].content, "hi");

        assert_eq!(s.list_messages(c1).unwrap().len(), 3);

        assert_eq!(fork_msgs[0].id, m1);
        assert_eq!(fork_msgs[1].id, m2);

        let branches = s.list_branches(c1).unwrap();
        assert_eq!(branches.len(), 1);
        assert_eq!(branches[0].id, c2);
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
    fn fork_parent_deletion_preserves_children() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let m1 = s.insert_message(c1, "user", "hello").unwrap();

        let c2 = s.fork_conversation(c1, m1, None, None, None, None).unwrap();
        s.delete_conversation(c1).unwrap();

        let fork = s.find_conversation(c2).unwrap().unwrap();
        assert!(fork.parent_id.is_none());

        let msgs = s.list_messages(c2).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].content, "hello");
    }

    #[test]
    fn file_based_persistence_across_connections() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("persist.db");
        let session_id;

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

        {
            let s = Store::open(&db_path, dir.path()).unwrap();
            let sessions = s.list_sessions().unwrap();
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id, session_id.to_string());
            assert_eq!(sessions[0].project_path, "/my/project");
            assert_eq!(sessions[0].branch.as_deref(), Some("feature-x"));
        }
    }

    #[test]
    fn fork_conversation_with_model_override() {
        let s = store();
        let c1 = make_conv(&s, "provider-1", "gpt-4");

        let m1 = s.insert_message(c1, "user", "hello").unwrap();
        let _m2 = s.insert_message(c1, "assistant", "hi").unwrap();

        let c2 = s
            .fork_conversation(
                c1, m1,
                Some("provider-2"), Some("claude-sonnet-4-5-20250929"),
                Some("Claude Sonnet"), Some("Anthropic"),
            )
            .unwrap();

        let fork = s.find_conversation(c2).unwrap().unwrap();
        assert_eq!(fork.parent_id, Some(c1));
        assert_eq!(fork.model.provider_id, "provider-2");
        assert_eq!(fork.model.external_id, "claude-sonnet-4-5-20250929");
        assert_eq!(fork.model.display_name, "Claude Sonnet");
        assert_eq!(fork.model.vendor, "Anthropic");

        let original = s.find_conversation(c1).unwrap().unwrap();
        assert_eq!(original.model.provider_id, "provider-1");
        assert_eq!(original.model.external_id, "gpt-4");

        let fork_msgs = s.list_messages(c2).unwrap();
        assert_eq!(fork_msgs.len(), 1);
        assert_eq!(fork_msgs[0].id, m1);
    }

    #[test]
    fn unlink_conversation() {
        let s = store();
        let c1 = make_conv(&s, "p1", "model");
        let msg = s.insert_message(c1, "user", "hello").unwrap();

        let c2 = s.fork_conversation(c1, msg, None, None, None, None).unwrap();
        assert_eq!(
            s.find_conversation(c2).unwrap().unwrap().parent_id,
            Some(c1)
        );

        s.unlink_conversation(c2).unwrap();
        assert!(s.find_conversation(c2).unwrap().unwrap().parent_id.is_none());

        assert_eq!(s.list_messages(c2).unwrap().len(), 1);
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

        let bps = s.branch_points(c1).unwrap();
        assert_eq!(bps.len(), 2);

        let mut bps = bps;
        bps.sort_by_key(|bp| bp.message_id);

        assert_eq!(bps[0].message_id, m2);
        assert_eq!(bps[0].branch_count, 2);
        assert_eq!(bps[1].message_id, m3);
        assert_eq!(bps[1].branch_count, 1);

        let empty = s.branch_points(_fork_a).unwrap();
        assert!(empty.is_empty());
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

    #[test]
    fn recent_models_ordering() {
        let s = store();
        let _c1 = s.create_conversation("p1", "model-a", "Model A", "Vendor").unwrap();
        let _c2 = s.create_conversation("p1", "model-b", "Model B", "Vendor").unwrap();
        let _c3 = s.create_conversation("p1", "model-c", "Model C", "Vendor").unwrap();

        let recents = s.recent_models(5).unwrap();
        assert_eq!(recents.len(), 3);
        assert_eq!(recents[0].external_id, "model-c");
        assert_eq!(recents[1].external_id, "model-b");
        assert_eq!(recents[2].external_id, "model-a");
    }

    #[test]
    fn frequent_models_ordering() {
        let s = store();
        let c1 = s.create_conversation("p1", "model-a", "Model A", "V").unwrap();
        let c2 = s.create_conversation("p1", "model-b", "Model B", "V").unwrap();

        s.insert_message(c1, "user", "hi").unwrap();
        s.insert_message(c2, "user", "hi").unwrap();
        s.insert_message(c2, "user", "more").unwrap();
        s.insert_message(c2, "assistant", "ok").unwrap();

        let freq = s.frequent_models(5, &[]).unwrap();
        assert_eq!(freq.len(), 2);
        assert_eq!(freq[0].external_id, "model-b");
        assert_eq!(freq[1].external_id, "model-a");
    }
}
