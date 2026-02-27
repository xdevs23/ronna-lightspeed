use std::path::Path;

use serde::Deserialize;
use tracing::{info, warn};

use crate::project::tracked::TrackedProject;

use super::{Store, StoreError, path_to_str};

impl Store {
    // ─── JSON migration (one-time) ──────────────────────────────────────

    pub(super) fn migrate_json(&self, config_dir: &Path) {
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
}
