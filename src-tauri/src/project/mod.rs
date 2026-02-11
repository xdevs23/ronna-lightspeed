pub mod tracked;

use std::path::Path;

use tracing::info;

#[derive(Debug, thiserror::Error)]
pub enum InitError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error(".ronna directory already exists")]
    AlreadyExists,
}

pub fn init(project_root: &Path) -> Result<(), InitError> {
    let ronna_dir = project_root.join(".ronna");
    if ronna_dir.exists() {
        return Err(InitError::AlreadyExists);
    }

    std::fs::create_dir_all(ronna_dir.join("roles"))?;
    std::fs::create_dir_all(ronna_dir.join("context"))?;
    std::fs::create_dir_all(ronna_dir.join("skills"))?;

    std::fs::write(
        ronna_dir.join("project.toml"),
        r#"[project]
name = ""
description = ""

[defaults]
model = "claude-sonnet-4-5-20250929"
"#,
    )?;

    std::fs::write(
        ronna_dir.join("roles/team-lead.toml"),
        r#"name = "Team Lead"
count = 1
authority = 1

[instructions]
system = "You are the team lead. Coordinate the team, break down tasks, review work, and ensure quality."
"#,
    )?;

    std::fs::write(
        ronna_dir.join("roles/developer.toml"),
        r#"name = "Developer"
count = 2
authority = 2

[instructions]
system = "You are a senior developer. Write clean, tested code following the project's conventions."
"#,
    )?;

    std::fs::write(
        ronna_dir.join("context/architecture.md"),
        "# Architecture\n\nDescribe your system architecture here.\n",
    )?;

    std::fs::write(
        ronna_dir.join("context/code-style.md"),
        "# Code Style\n\nDescribe your coding conventions here.\n",
    )?;

    std::fs::write(
        ronna_dir.join("context/lessons.md"),
        "# Lessons Learned\n\nCapture insights and lessons here.\n",
    )?;

    info!(path = %project_root.display(), "initialized .ronna project");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_creates_structure() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();

        let ronna = dir.path().join(".ronna");
        assert!(ronna.join("project.toml").exists());
        assert!(ronna.join("roles/team-lead.toml").exists());
        assert!(ronna.join("roles/developer.toml").exists());
        assert!(ronna.join("context/architecture.md").exists());
        assert!(ronna.join("context/code-style.md").exists());
        assert!(ronna.join("context/lessons.md").exists());
        assert!(ronna.join("skills").is_dir());
    }

    #[test]
    fn init_fails_if_exists() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();
        assert!(matches!(init(dir.path()), Err(InitError::AlreadyExists)));
    }

    #[test]
    fn generated_roles_parse() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path()).unwrap();

        let roles = crate::skills::load_roles(dir.path()).unwrap();
        assert_eq!(roles.len(), 2);
        assert_eq!(roles[0].authority, 1); // team lead
        assert_eq!(roles[1].authority, 2); // developer
    }
}
