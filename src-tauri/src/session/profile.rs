use std::path::Path;

use serde::Serialize;

use crate::agent::role::{RoleDefinition, RoleInstructions};
use crate::skills;

pub const PROJECT: &str = "project";
pub const SOLO: &str = "solo";
pub const PAIR: &str = "pair";
pub const SQUAD: &str = "squad";

#[derive(Debug, Clone, Serialize)]
pub struct SessionProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: ProfileSource,
    pub agents: Vec<ProfileAgent>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSource {
    Project,
    Builtin,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProfileAgent {
    pub name: String,
    pub count: u32,
}

struct BuiltinEntry {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    agents: &'static [(&'static str, u32)],
    roles: fn() -> Vec<RoleDefinition>,
}

const BUILTINS: &[BuiltinEntry] = &[
    BuiltinEntry {
        id: SOLO,
        name: "Solo",
        description: "Single agent handles everything.",
        agents: &[("Developer", 1)],
        roles: || vec![dev_role(1)],
    },
    BuiltinEntry {
        id: PAIR,
        name: "Pair",
        description: "Lead coordinates, developer executes.",
        agents: &[("Team Lead", 1), ("Developer", 1)],
        roles: || vec![lead_role(), dev_role(1)],
    },
    BuiltinEntry {
        id: SQUAD,
        name: "Squad",
        description: "Parallel execution on larger tasks.",
        agents: &[("Team Lead", 1), ("Developer", 2)],
        roles: || vec![lead_role(), dev_role(2)],
    },
];

pub fn available_profiles(project_path: &Path) -> Vec<SessionProfile> {
    let mut profiles = Vec::new();

    if let Ok(roles) = skills::load_roles(project_path) {
        if !roles.is_empty() {
            profiles.push(SessionProfile {
                id: PROJECT.into(),
                name: "Project".into(),
                description: "Roles defined in .ronna/roles/".into(),
                source: ProfileSource::Project,
                agents: roles
                    .iter()
                    .map(|r| ProfileAgent { name: r.name.clone(), count: r.count })
                    .collect(),
            });
        }
    }

    profiles.extend(BUILTINS.iter().map(|b| SessionProfile {
        id: b.id.into(),
        name: b.name.into(),
        description: b.description.into(),
        source: ProfileSource::Builtin,
        agents: b.agents.iter().map(|(name, count)| ProfileAgent {
            name: (*name).into(),
            count: *count,
        }).collect(),
    }));

    profiles
}

pub fn resolve(id: &str, project_path: &Path) -> Result<Vec<RoleDefinition>, String> {
    if id == PROJECT {
        let roles = skills::load_roles(project_path)
            .map_err(|e| format!("failed to load project roles: {e}"))?;
        if roles.is_empty() {
            return Err("no roles defined in .ronna/roles/".into());
        }
        return Ok(roles);
    }

    BUILTINS
        .iter()
        .find(|b| b.id == id)
        .map(|b| (b.roles)())
        .ok_or_else(|| format!("unknown profile: {id}"))
}

fn lead_role() -> RoleDefinition {
    RoleDefinition {
        name: "Team Lead".into(),
        count: 1,
        model: None,
        authority: 1,
        instructions: Some(RoleInstructions {
            system: "You are the team lead. Coordinate the team, break down tasks, review work, and ensure quality.".into(),
        }),
        skills: vec![],
    }
}

fn dev_role(count: u32) -> RoleDefinition {
    RoleDefinition {
        name: "Developer".into(),
        count,
        model: None,
        authority: 10,
        instructions: Some(RoleInstructions {
            system: "You are a senior developer. Write clean, tested code following the project's conventions.".into(),
        }),
        skills: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_with_custom_roles() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let roles_dir = dir.path().join(".ronna/roles");
        std::fs::create_dir_all(&roles_dir).unwrap();

        std::fs::write(
            roles_dir.join("lead.toml"),
            "name = \"Architect\"\nauthority = 1\ncount = 1",
        ).unwrap();
        std::fs::write(
            roles_dir.join("dev.toml"),
            "name = \"Engineer\"\nauthority = 5\ncount = 3",
        ).unwrap();

        dir
    }

    #[test]
    fn available_includes_project_when_roles_exist() {
        let dir = project_with_custom_roles();
        let profiles = available_profiles(dir.path());

        assert_eq!(profiles[0].id, PROJECT);
        assert_eq!(profiles[0].agents.len(), 2);
        assert_eq!(profiles.len(), 1 + BUILTINS.len());
    }

    #[test]
    fn available_omits_project_when_no_roles() {
        let dir = tempfile::tempdir().unwrap();
        let profiles = available_profiles(dir.path());

        assert_eq!(profiles.len(), BUILTINS.len());
        assert_eq!(profiles[0].id, SOLO);
    }

    #[test]
    fn resolve_project_loads_from_disk() {
        let dir = project_with_custom_roles();
        let roles = resolve(PROJECT, dir.path()).unwrap();

        assert_eq!(roles.len(), 2);
        assert_eq!(roles[0].name, "Architect");
    }

    #[test]
    fn resolve_each_builtin() {
        let dir = tempfile::tempdir().unwrap();

        let solo = resolve(SOLO, dir.path()).unwrap();
        assert_eq!(solo.iter().map(|r| r.count).sum::<u32>(), 1);

        let pair = resolve(PAIR, dir.path()).unwrap();
        assert_eq!(pair.iter().map(|r| r.count).sum::<u32>(), 2);

        let squad = resolve(SQUAD, dir.path()).unwrap();
        assert_eq!(squad.iter().map(|r| r.count).sum::<u32>(), 3);
    }

    #[test]
    fn resolve_unknown_errors() {
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve("nonexistent", dir.path()).is_err());
    }
}
