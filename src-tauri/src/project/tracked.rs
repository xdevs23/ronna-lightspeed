use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackedProject {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

pub struct ProjectStore {
    projects: Mutex<Vec<TrackedProject>>,
    store_path: PathBuf,
}

impl ProjectStore {
    pub fn load(config_dir: &Path) -> Self {
        let store_path = config_dir.join("projects.json");

        let projects = if store_path.exists() {
            std::fs::read_to_string(&store_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        tracing::info!(count = projects.len(), "loaded tracked projects");

        Self {
            projects: Mutex::new(projects),
            store_path,
        }
    }

    pub fn list(&self) -> Vec<TrackedProject> {
        self.projects.lock().unwrap().clone()
    }

    pub fn add(&self, project: TrackedProject) {
        let mut projects = self.projects.lock().unwrap();

        if projects.iter().any(|p| p.path == project.path) {
            return;
        }

        projects.push(project);
        self.persist(&projects);
    }

    pub fn untrack(&self, id: &str) {
        let mut projects = self.projects.lock().unwrap();
        projects.retain(|p| p.id != id);
        self.persist(&projects);
    }

    fn persist(&self, projects: &[TrackedProject]) {
        if let Err(e) =
            std::fs::write(&self.store_path, serde_json::to_string_pretty(projects).unwrap())
        {
            tracing::error!(error = %e, "failed to write projects.json");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_and_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::load(dir.path());

        store.add(TrackedProject {
            id: "1".into(),
            name: "my-project".into(),
            path: PathBuf::from("/home/user/my-project"),
        });

        assert_eq!(store.list().len(), 1);
        assert_eq!(store.list()[0].name, "my-project");
    }

    #[test]
    fn no_duplicate_paths() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::load(dir.path());

        store.add(TrackedProject {
            id: "1".into(),
            name: "first".into(),
            path: PathBuf::from("/same/path"),
        });

        store.add(TrackedProject {
            id: "2".into(),
            name: "second".into(),
            path: PathBuf::from("/same/path"),
        });

        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn untrack_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::load(dir.path());

        store.add(TrackedProject {
            id: "1".into(),
            name: "keep".into(),
            path: PathBuf::from("/a"),
        });

        store.add(TrackedProject {
            id: "2".into(),
            name: "remove".into(),
            path: PathBuf::from("/b"),
        });

        store.untrack("2");

        let list = store.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "1");
    }

    #[test]
    fn persist_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::load(dir.path());

        store.add(TrackedProject {
            id: "1".into(),
            name: "test".into(),
            path: PathBuf::from("/test"),
        });

        let store2 = ProjectStore::load(dir.path());
        assert_eq!(store2.list().len(), 1);
        assert_eq!(store2.list()[0].name, "test");
    }
}
