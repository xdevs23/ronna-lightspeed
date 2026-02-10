pub mod types;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tracing::{info, warn};
use types::SkillDefinition;

#[derive(Debug, thiserror::Error)]
pub enum SkillsError {
    #[error("skill not found: {0}")]
    NotFound(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("toml parse error: {0}")]
    Parse(#[from] toml::de::Error),
}

pub struct SkillsManager {
    skills_dir: PathBuf,
    cache: HashMap<String, SkillDefinition>,
}

impl SkillsManager {
    pub fn new(project_root: &Path) -> Self {
        Self {
            skills_dir: project_root.join(".ronna").join("skills"),
            cache: HashMap::new(),
        }
    }

    pub fn load_all(&mut self) -> Result<(), SkillsError> {
        self.cache.clear();

        if !self.skills_dir.exists() {
            return Ok(());
        }

        for entry in std::fs::read_dir(&self.skills_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "toml") {
                match self.load_skill_file(&path) {
                    Ok(skill) => {
                        info!(skill = %skill.name, "loaded skill");
                        self.cache.insert(skill.name.clone(), skill);
                    }
                    Err(e) => {
                        warn!(path = %path.display(), error = %e, "failed to load skill");
                    }
                }
            }
        }

        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&SkillDefinition> {
        self.cache.get(name)
    }

    pub fn list(&self) -> Vec<&SkillDefinition> {
        let mut skills: Vec<_> = self.cache.values().collect();
        skills.sort_by_key(|s| &s.name);
        skills
    }

    pub fn resolve_for_role(&self, skill_names: &[String]) -> Vec<&SkillDefinition> {
        skill_names
            .iter()
            .filter_map(|name| self.cache.get(name))
            .collect()
    }

    pub fn build_system_prompt_addition(&self, skill_names: &[String]) -> String {
        let skills = self.resolve_for_role(skill_names);
        if skills.is_empty() {
            return String::new();
        }

        skills
            .iter()
            .map(|s| format!("## Skill: {}\n\n{}", s.name, s.instructions))
            .collect::<Vec<_>>()
            .join("\n\n---\n\n")
    }

    fn load_skill_file(&self, path: &Path) -> Result<SkillDefinition, SkillsError> {
        let content = std::fs::read_to_string(path)?;
        let skill: SkillDefinition = toml::from_str(&content)?;
        Ok(skill)
    }
}

pub fn load_roles(project_root: &Path) -> Result<Vec<crate::agent::role::RoleDefinition>, RolesError> {
    let roles_dir = project_root.join(".ronna").join("roles");
    if !roles_dir.exists() {
        return Ok(Vec::new());
    }

    let mut roles = Vec::new();
    for entry in std::fs::read_dir(&roles_dir).map_err(RolesError::Io)? {
        let entry = entry.map_err(RolesError::Io)?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "toml") {
            let content = std::fs::read_to_string(&path).map_err(RolesError::Io)?;
            let role: crate::agent::role::RoleDefinition =
                toml::from_str(&content).map_err(RolesError::Parse)?;
            roles.push(role);
        }
    }

    roles.sort_by_key(|r| r.authority);
    Ok(roles)
}

#[derive(Debug, thiserror::Error)]
pub enum RolesError {
    #[error("io error: {0}")]
    Io(std::io::Error),

    #[error("toml parse error: {0}")]
    Parse(#[from] toml::de::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_skills_from_directory() {
        let dir = tempfile::tempdir().unwrap();
        let skills_dir = dir.path().join(".ronna/skills");
        std::fs::create_dir_all(&skills_dir).unwrap();

        std::fs::write(
            skills_dir.join("frontend-design.toml"),
            r#"
name = "frontend-design"
description = "UI/UX design guidance"
instructions = "Create beautiful, accessible interfaces."
"#,
        )
        .unwrap();

        let mut manager = SkillsManager::new(dir.path());
        manager.load_all().unwrap();
        assert_eq!(manager.list().len(), 1);
        assert!(manager.get("frontend-design").is_some());
    }

    #[test]
    fn resolve_skills_for_role() {
        let dir = tempfile::tempdir().unwrap();
        let skills_dir = dir.path().join(".ronna/skills");
        std::fs::create_dir_all(&skills_dir).unwrap();

        std::fs::write(
            skills_dir.join("a.toml"),
            "name = \"a\"\ndescription = \"A\"\ninstructions = \"Do A\"",
        )
        .unwrap();
        std::fs::write(
            skills_dir.join("b.toml"),
            "name = \"b\"\ndescription = \"B\"\ninstructions = \"Do B\"",
        )
        .unwrap();

        let mut manager = SkillsManager::new(dir.path());
        manager.load_all().unwrap();

        let resolved = manager.resolve_for_role(&["a".into(), "nonexistent".into()]);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].name, "a");
    }

    #[test]
    fn system_prompt_addition() {
        let dir = tempfile::tempdir().unwrap();
        let skills_dir = dir.path().join(".ronna/skills");
        std::fs::create_dir_all(&skills_dir).unwrap();

        std::fs::write(
            skills_dir.join("design.toml"),
            "name = \"design\"\ndescription = \"D\"\ninstructions = \"Be creative\"",
        )
        .unwrap();

        let mut manager = SkillsManager::new(dir.path());
        manager.load_all().unwrap();

        let addition = manager.build_system_prompt_addition(&["design".into()]);
        assert!(addition.contains("Be creative"));
        assert!(addition.contains("## Skill: design"));
    }

    #[test]
    fn load_roles_from_directory() {
        let dir = tempfile::tempdir().unwrap();
        let roles_dir = dir.path().join(".ronna/roles");
        std::fs::create_dir_all(&roles_dir).unwrap();

        std::fs::write(
            roles_dir.join("team-lead.toml"),
            "name = \"Team Lead\"\nauthority = 1",
        )
        .unwrap();
        std::fs::write(
            roles_dir.join("developer.toml"),
            "name = \"Developer\"\ncount = 2\nauthority = 2",
        )
        .unwrap();

        let roles = load_roles(dir.path()).unwrap();
        assert_eq!(roles.len(), 2);
        assert_eq!(roles[0].name, "Team Lead");
        assert_eq!(roles[1].name, "Developer");
    }
}
