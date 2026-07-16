pub mod reader;
pub mod search;
pub mod writer;

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::actions::ActionResult;

pub struct ContextStore {
    context_dir: PathBuf,
}

impl ContextStore {
    pub fn new(project_root: &Path) -> Self {
        Self {
            context_dir: project_root.join(".ronna").join("context"),
        }
    }

    pub fn query(&self, topic: &str) -> ActionResult {
        match reader::read_topic(&self.context_dir, topic) {
            Ok(content) => ActionResult::success(json!({
                "topic": topic,
                "content": content,
            })),
            Err(reader::ContextReadError::TopicNotFound(_)) => {
                let topics = reader::list_topics(&self.context_dir).unwrap_or_default();
                ActionResult::error(
                    "topic_not_found",
                    format!("topic '{topic}' not found. available: {}", topics.join(", ")),
                )
            }
            Err(e) => ActionResult::error("read_error", e.to_string()),
        }
    }

    pub fn update(&self, topic: &str, content: &str, append: bool) -> ActionResult {
        match writer::write_topic(&self.context_dir, topic, content, append) {
            Ok(()) => ActionResult::success(json!({
                "topic": topic,
                "append": append,
            })),
            Err(e) => ActionResult::error("write_error", e.to_string()),
        }
    }

    pub fn search(&self, query: &str) -> ActionResult {
        match search::search(&self.context_dir, query) {
            Ok(matches) => {
                let results: Vec<_> = matches
                    .iter()
                    .map(|m| {
                        json!({
                            "topic": m.topic,
                            "line_number": m.line_number,
                            "line": m.line,
                        })
                    })
                    .collect();
                ActionResult::success(json!({
                    "query": query,
                    "matches": results,
                    "total": matches.len(),
                }))
            }
            Err(e) => ActionResult::error("search_error", e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_existing_topic() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        std::fs::create_dir_all(project.join(".ronna/context")).unwrap();
        std::fs::write(
            project.join(".ronna/context/architecture.md"),
            "# Architecture\nEvent-driven system",
        )
        .unwrap();

        let store = ContextStore::new(project);
        match store.query("architecture") {
            ActionResult::Success { data } => {
                assert!(data["content"].as_str().unwrap().contains("Event-driven"));
            }
            ActionResult::Error { message, .. } => panic!("{message}"),
        }
    }

    #[test]
    fn query_missing_topic_lists_available() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        std::fs::create_dir_all(project.join(".ronna/context")).unwrap();
        std::fs::write(project.join(".ronna/context/style.md"), "").unwrap();

        let store = ContextStore::new(project);
        match store.query("nonexistent") {
            ActionResult::Error { message, .. } => {
                assert!(message.contains("style"));
            }
            ActionResult::Success { .. } => panic!("expected error"),
        }
    }

    #[test]
    fn update_creates_and_appends() {
        let dir = tempfile::tempdir().unwrap();
        let store = ContextStore::new(dir.path());

        store.update("lessons", "First lesson", false);
        store.update("lessons", "Second lesson", true);

        let content =
            std::fs::read_to_string(dir.path().join(".ronna/context/lessons.md")).unwrap();
        assert!(content.contains("First lesson"));
        assert!(content.contains("Second lesson"));
    }

    #[test]
    fn search_across_topics() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        std::fs::create_dir_all(project.join(".ronna/context")).unwrap();
        std::fs::write(project.join(".ronna/context/arch.md"), "uses Redis for caching").unwrap();
        std::fs::write(project.join(".ronna/context/stack.md"), "Redis 7.x cluster").unwrap();
        std::fs::write(project.join(".ronna/context/style.md"), "prefer simplicity").unwrap();

        let store = ContextStore::new(project);
        match store.search("redis") {
            ActionResult::Success { data } => {
                assert_eq!(data["total"], 2);
            }
            ActionResult::Error { message, .. } => panic!("{message}"),
        }
    }
}
