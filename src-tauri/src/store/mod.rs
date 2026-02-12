mod migrations;

use std::path::Path;
use std::sync::Mutex;

use rusqlite::Connection;
use serde::Deserialize;
use tracing::info;

use crate::llm::providers::{ModelProvider, ProviderType};
use crate::project::tracked::TrackedProject;
use crate::session::types::{SessionConfig, SessionId, SessionRow, SessionState};

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(db_path: &Path, config_dir: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(db_path)?;
        Self::init(conn, Some(config_dir))
    }

    pub fn in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn, None)
    }

    fn init(conn: Connection, config_dir: Option<&Path>) -> rusqlite::Result<Self> {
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

    // --- JSON migration (one-time) ---

    fn migrate_json(&self, config_dir: &Path) {
        self.migrate_json_file::<TrackedProject>(
            &config_dir.join("projects.json"),
            |store, items| {
                for p in items {
                    store.add_project(&p);
                }
            },
        );

        self.migrate_json_file::<ModelProvider>(
            &config_dir.join("providers.json"),
            |store, items| {
                for p in items {
                    store.save_provider(&p);
                }
            },
        );
    }

    fn migrate_json_file<T: for<'de> Deserialize<'de>>(
        &self,
        path: &Path,
        import: impl FnOnce(&Self, Vec<T>),
    ) {
        if !path.exists() {
            return;
        }

        let Ok(content) = std::fs::read_to_string(path) else {
            return;
        };

        let Ok(items) = serde_json::from_str::<Vec<T>>(&content) else {
            return;
        };

        let count = items.len();
        import(self, items);

        let migrated = path.with_extension("json.migrated");
        if std::fs::rename(path, &migrated).is_ok() {
            info!(
                file = %path.display(),
                count,
                "migrated JSON data to SQLite"
            );
        }
    }

    // --- Projects ---

    pub fn list_projects(&self) -> Vec<TrackedProject> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, path FROM projects ORDER BY name")
            .unwrap();

        stmt.query_map([], |row| {
            Ok(TrackedProject {
                id: row.get(0)?,
                name: row.get(1)?,
                path: row.get::<_, String>(2)?.into(),
            })
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
    }

    pub fn add_project(&self, project: &TrackedProject) {
        let conn = self.conn.lock().unwrap();
        let path_str = project.path.to_string_lossy();
        conn.execute(
            "INSERT OR IGNORE INTO projects (id, name, path) VALUES (?1, ?2, ?3)",
            (&project.id, &project.name, path_str.as_ref()),
        )
        .unwrap();
    }

    pub fn untrack_project(&self, id: &str) {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM projects WHERE id = ?1", [id])
            .unwrap();
    }

    // --- Providers ---

    pub fn list_providers(&self) -> Vec<ModelProvider> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, name, provider_type, api_key, base_url FROM providers ORDER BY name")
            .unwrap();

        stmt.query_map([], |row| {
            let type_str: String = row.get(2)?;
            Ok(ModelProvider {
                id: row.get(0)?,
                name: row.get(1)?,
                provider_type: parse_provider_type(&type_str),
                api_key: row.get(3)?,
                base_url: row.get(4)?,
            })
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
    }

    pub fn save_provider(&self, provider: &ModelProvider) {
        let conn = self.conn.lock().unwrap();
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
        )
        .unwrap();
    }

    pub fn delete_provider(&self, id: &str) {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM providers WHERE id = ?1", [id])
            .unwrap();
    }

    // --- Sessions ---

    pub fn list_sessions(&self) -> Vec<SessionRow> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, project_path, branch, created_at FROM sessions ORDER BY created_at")
            .unwrap();

        stmt.query_map([], |row| {
            Ok(SessionRow {
                id: row.get(0)?,
                project_path: row.get(1)?,
                branch: row.get(2)?,
                created_at: row.get(3)?,
            })
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
    }

    pub fn insert_session(&self, id: &SessionId, config: &SessionConfig) {
        let conn = self.conn.lock().unwrap();
        let path_str = config.project_path.to_string_lossy();
        conn.execute(
            "INSERT INTO sessions (id, project_path) VALUES (?1, ?2)",
            (id.to_string(), path_str.as_ref()),
        )
        .unwrap();
    }

    pub fn update_session(&self, id: &SessionId, state: SessionState, branch: Option<&str>) {
        let conn = self.conn.lock().unwrap();
        let state_str = session_state_str(state);
        conn.execute(
            "UPDATE sessions SET state = ?1, branch = ?2 WHERE id = ?3",
            (state_str, branch, id.to_string()),
        )
        .unwrap();
    }

    pub fn delete_session(&self, id: &SessionId) {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM sessions WHERE id = ?1", [id.to_string()])
            .unwrap();
    }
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
        "anthropic" => ProviderType::Anthropic,
        "openrouter" => ProviderType::Openrouter,
        _ => ProviderType::Openai,
    }
}

fn session_state_str(s: SessionState) -> &'static str {
    match s {
        SessionState::Draft => "draft",
        SessionState::Running => "running",
        SessionState::ShuttingDown => "shutting_down",
        SessionState::Stopped => "stopped",
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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
        });

        s.add_project(&TrackedProject {
            id: "2".into(),
            name: "beta".into(),
            path: PathBuf::from("/beta"),
        });

        assert_eq!(s.list_projects().len(), 2);

        // duplicate path ignored
        s.add_project(&TrackedProject {
            id: "3".into(),
            name: "gamma".into(),
            path: PathBuf::from("/alpha"),
        });
        assert_eq!(s.list_projects().len(), 2);

        s.untrack_project("1");
        let projects = s.list_projects();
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
        });

        assert_eq!(s.list_providers().len(), 1);
        assert_eq!(s.list_providers()[0].provider_type, ProviderType::Anthropic);

        // update existing
        s.save_provider(&ModelProvider {
            id: "p1".into(),
            name: "Updated".into(),
            provider_type: ProviderType::Openai,
            api_key: "sk-new".into(),
            base_url: Some("https://custom.api".into()),
        });

        let providers = s.list_providers();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name, "Updated");
        assert_eq!(providers[0].provider_type, ProviderType::Openai);

        s.delete_provider("p1");
        assert!(s.list_providers().is_empty());
    }

    #[test]
    fn sessions_crud() {
        let s = store();

        let id = SessionId::new();
        let config = SessionConfig {
            project_path: PathBuf::from("/project"),
        };

        s.insert_session(&id, &config);

        let sessions = s.list_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, id.to_string());
        assert_eq!(sessions[0].project_path, "/project");
        assert!(sessions[0].branch.is_none());

        s.update_session(&id, SessionState::Running, Some("main"));

        let sessions = s.list_sessions();
        assert_eq!(sessions[0].branch.as_deref(), Some("main"));

        s.delete_session(&id);
        assert!(s.list_sessions().is_empty());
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

        assert_eq!(s.list_projects().len(), 1);
        assert_eq!(s.list_projects()[0].name, "test");

        assert_eq!(s.list_providers().len(), 1);
        assert_eq!(s.list_providers()[0].name, "My Key");

        // originals renamed
        assert!(!dir.path().join("projects.json").exists());
        assert!(dir.path().join("projects.json.migrated").exists());
        assert!(!dir.path().join("providers.json").exists());
        assert!(dir.path().join("providers.json.migrated").exists());
    }
}
