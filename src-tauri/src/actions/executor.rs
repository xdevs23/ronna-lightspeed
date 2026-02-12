use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use tracing::info;

use super::{Action, ActionResult};
use crate::sandbox::Sandbox;

pub struct ActionExecutor {
    worktree_path: PathBuf,
    sandbox: Sandbox,
}

impl ActionExecutor {
    pub fn new(worktree_path: PathBuf, sandbox: Sandbox) -> Self {
        Self {
            worktree_path,
            sandbox,
        }
    }

    pub async fn execute(&self, action: Action) -> ActionResult {
        match action {
            Action::ReadFile(params) => self.read_file(&params.path, params.offset, params.limit),
            Action::WriteFile(params) => self.write_file(&params.path, &params.content),
            Action::ListFiles(params) => self.list_files(&params.path, params.recursive),
            Action::SearchFiles(params) => {
                self.search_files(&params.pattern, params.path.as_deref()).await
            }
            Action::ExecuteCommand(params) => {
                let timeout = params.timeout_ms.map(Duration::from_millis);
                let workdir = params.workdir.as_deref().map(Path::new);
                self.execute_command(&params.command, workdir, timeout).await
            }
            Action::SendMessage(_) | Action::Broadcast(_) => {
                ActionResult::error("routing", "message actions are handled by the Lattice")
            }
            Action::QueryContext(_) | Action::UpdateContext(_) | Action::SearchContext(_) => {
                ActionResult::error("not_implemented", "context actions are handled in Phase 5")
            }
        }
    }

    fn resolve_path(&self, relative: &str) -> Result<PathBuf, ActionResult> {
        let path = self.worktree_path.join(relative);

        let normalized = normalize_path(&path);
        let worktree_normalized = normalize_path(&self.worktree_path);

        if !normalized.starts_with(&worktree_normalized) {
            return Err(ActionResult::error(
                "path_traversal",
                format!("path escapes worktree: {relative}"),
            ));
        }

        Ok(path)
    }

    fn read_file(&self, relative: &str, offset: Option<u64>, limit: Option<u64>) -> ActionResult {
        let path = match self.resolve_path(relative) {
            Ok(p) => p,
            Err(e) => return e,
        };

        match std::fs::read_to_string(&path) {
            Ok(content) => {
                let lines: Vec<&str> = content.lines().collect();
                let start = offset.unwrap_or(0) as usize;
                let end = limit
                    .map(|l| (start + l as usize).min(lines.len()))
                    .unwrap_or(lines.len());

                let slice = if start < lines.len() {
                    lines[start..end].join("\n")
                } else {
                    String::new()
                };

                ActionResult::success(json!({
                    "content": slice,
                    "total_lines": lines.len(),
                }))
            }
            Err(e) => ActionResult::error("read_error", e.to_string()),
        }
    }

    fn write_file(&self, relative: &str, content: &str) -> ActionResult {
        let path = match self.resolve_path(relative) {
            Ok(p) => p,
            Err(e) => return e,
        };

        if let Some(parent) = path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            return ActionResult::error("io_error", e.to_string());
        }

        match std::fs::write(&path, content) {
            Ok(()) => {
                info!(path = %path.display(), "wrote file");
                ActionResult::success(json!({ "path": relative, "bytes": content.len() }))
            }
            Err(e) => ActionResult::error("write_error", e.to_string()),
        }
    }

    fn list_files(&self, relative: &str, recursive: bool) -> ActionResult {
        let path = match self.resolve_path(relative) {
            Ok(p) => p,
            Err(e) => return e,
        };

        match collect_entries(&path, &self.worktree_path, recursive) {
            Ok(entries) => ActionResult::success(json!({ "files": entries })),
            Err(e) => ActionResult::error("list_error", e.to_string()),
        }
    }

    async fn search_files(&self, pattern: &str, path: Option<&str>) -> ActionResult {
        let search_dir = match path {
            Some(p) => match self.resolve_path(p) {
                Ok(p) => p,
                Err(e) => return e,
            },
            None => self.worktree_path.clone(),
        };

        let command = format!(
            "grep -rn --include='*' -E {} {}",
            shell_escape(pattern),
            shell_escape(&search_dir.display().to_string()),
        );

        match self.sandbox.execute(&command, None, None).await {
            Ok(output) => ActionResult::success(json!({
                "matches": output.stdout,
                "exit_code": output.exit_code,
            })),
            Err(e) => ActionResult::error("search_error", e.to_string()),
        }
    }

    async fn execute_command(
        &self,
        command: &str,
        working_dir: Option<&Path>,
        timeout: Option<Duration>,
    ) -> ActionResult {
        match self.sandbox.execute(command, working_dir, timeout).await {
            Ok(output) => ActionResult::success(json!({
                "stdout": output.stdout,
                "stderr": output.stderr,
                "exit_code": output.exit_code,
            })),
            Err(e) => ActionResult::error("command_error", e.to_string()),
        }
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            other => normalized.push(other),
        }
    }
    normalized
}

fn collect_entries(
    dir: &Path,
    worktree_root: &Path,
    recursive: bool,
) -> Result<Vec<String>, std::io::Error> {
    let mut entries = Vec::new();

    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(worktree_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();

        entries.push(relative);

        if recursive && path.is_dir() {
            entries.extend(collect_entries(&path, worktree_root, true)?);
        }
    }

    Ok(entries)
}

fn shell_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::sandbox::Sandbox;
    use crate::sandbox::profile::SandboxProfile;

    fn test_executor(dir: &Path) -> ActionExecutor {
        let profile = SandboxProfile::new(dir.to_path_buf());
        let sandbox = Sandbox::new(profile);
        ActionExecutor::new(dir.to_path_buf(), sandbox)
    }

    #[test]
    fn path_traversal_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let executor = test_executor(dir.path());
        let result = executor.resolve_path("../../etc/passwd");
        assert!(result.is_err());
    }

    #[test]
    fn valid_path_resolves() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.txt"), "hello").unwrap();
        let executor = test_executor(dir.path());
        let result = executor.resolve_path("test.txt");
        assert!(result.is_ok());
    }

    #[test]
    fn read_file_returns_content() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.txt"), "line1\nline2\nline3").unwrap();
        let executor = test_executor(dir.path());
        let result = executor.read_file("test.txt", None, None);
        match result {
            ActionResult::Success { data } => {
                assert_eq!(data["total_lines"], 3);
            }
            ActionResult::Error { message, .. } => panic!("expected success: {message}"),
        }
    }

    #[test]
    fn read_file_with_offset_and_limit() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.txt"), "a\nb\nc\nd\ne").unwrap();
        let executor = test_executor(dir.path());
        let result = executor.read_file("test.txt", Some(1), Some(2));
        match result {
            ActionResult::Success { data } => {
                assert_eq!(data["content"], "b\nc");
            }
            ActionResult::Error { message, .. } => panic!("expected success: {message}"),
        }
    }

    #[test]
    fn write_file_creates_and_writes() {
        let dir = tempfile::tempdir().unwrap();
        let executor = test_executor(dir.path());
        let result = executor.write_file("new.txt", "hello world");
        assert!(matches!(result, ActionResult::Success { .. }));
        assert_eq!(fs::read_to_string(dir.path().join("new.txt")).unwrap(), "hello world");
    }

    #[test]
    fn list_files_returns_entries() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "").unwrap();
        fs::write(dir.path().join("b.txt"), "").unwrap();
        let executor = test_executor(dir.path());
        let result = executor.list_files(".", false);
        match result {
            ActionResult::Success { data } => {
                let files = data["files"].as_array().unwrap();
                assert_eq!(files.len(), 2);
            }
            ActionResult::Error { message, .. } => panic!("expected success: {message}"),
        }
    }
}
