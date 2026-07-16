pub mod types;

use std::path::{Path, PathBuf};

use git2::Repository;
use tracing::info;

use types::{ProjectHash, WorktreeInfo};

#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("git error: {0}")]
    Git(#[from] git2::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("worktree already exists: {0}")]
    AlreadyExists(String),

    #[error("worktree not found: {0}")]
    NotFound(String),
}

pub struct WorktreeManager {
    base_dir: PathBuf,
}

impl WorktreeManager {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            base_dir: data_dir.join("worktrees"),
        }
    }

    pub fn create(
        &self,
        repo_path: &Path,
        branch: &str,
        session_name: &str,
    ) -> Result<WorktreeInfo, WorktreeError> {
        let repo = Repository::open(repo_path)?;
        let project_hash = ProjectHash::from_repo_path(repo_path);
        let worktree_path = self
            .base_dir
            .join(project_hash.as_ref())
            .join(session_name);

        if worktree_path.exists() {
            return Err(WorktreeError::AlreadyExists(session_name.to_string()));
        }

        std::fs::create_dir_all(worktree_path.parent().unwrap())?;

        let reference = format!("refs/heads/{branch}");
        let reference = repo
            .find_reference(&reference)
            .or_else(|_| repo.find_reference(&format!("refs/remotes/origin/{branch}")))?;

        repo.worktree(session_name, &worktree_path, Some(git2::WorktreeAddOptions::new().reference(Some(&reference))))?;

        info!(
            session = session_name,
            branch,
            path = %worktree_path.display(),
            "created worktree"
        );

        Ok(WorktreeInfo {
            name: session_name.to_string(),
            path: worktree_path,
            branch: branch.to_string(),
        })
    }

    pub fn remove(&self, repo_path: &Path, session_name: &str) -> Result<(), WorktreeError> {
        let repo = Repository::open(repo_path)?;
        let project_hash = ProjectHash::from_repo_path(repo_path);
        let worktree_path = self
            .base_dir
            .join(project_hash.as_ref())
            .join(session_name);

        if !worktree_path.exists() {
            return Err(WorktreeError::NotFound(session_name.to_string()));
        }

        let worktree = repo.find_worktree(session_name)?;
        worktree.prune(Some(
            git2::WorktreePruneOptions::new()
                .valid(true)
                .working_tree(true),
        ))?;

        if worktree_path.exists() {
            std::fs::remove_dir_all(&worktree_path)?;
        }

        info!(session = session_name, "removed worktree");
        Ok(())
    }

    pub fn list(&self, repo_path: &Path) -> Result<Vec<WorktreeInfo>, WorktreeError> {
        let repo = Repository::open(repo_path)?;
        let project_hash = ProjectHash::from_repo_path(repo_path);
        let project_dir = self.base_dir.join(project_hash.as_ref());

        let worktree_names = repo.worktrees()?;
        let mut infos = Vec::new();

        for name in worktree_names.iter() {
            let Some(name) = name else { continue };
            let path = project_dir.join(name);
            if !path.exists() {
                continue;
            }

            let branch = match repo.find_worktree(name) {
                Ok(wt) => {
                    let wt_repo = Repository::open_from_worktree(&wt)?;
                    wt_repo
                        .head()
                        .ok()
                        .and_then(|h| h.shorthand().map(String::from))
                        .unwrap_or_else(|| "detached".to_string())
                }
                Err(_) => "unknown".to_string(),
            };

            infos.push(WorktreeInfo {
                name: name.to_string(),
                path,
                branch,
            });
        }

        Ok(infos)
    }

    pub fn worktree_path(
        &self,
        repo_path: &Path,
        session_name: &str,
    ) -> PathBuf {
        let project_hash = ProjectHash::from_repo_path(repo_path);
        self.base_dir
            .join(project_hash.as_ref())
            .join(session_name)
    }
}
