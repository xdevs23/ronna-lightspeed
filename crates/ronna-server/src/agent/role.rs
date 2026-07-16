use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleDefinition {
    pub name: String,
    #[serde(default = "default_count")]
    pub count: u32,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_authority")]
    pub authority: u32,
    #[serde(default)]
    pub instructions: Option<RoleInstructions>,
    #[serde(default)]
    pub skills: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleInstructions {
    pub system: String,
}

fn default_count() -> u32 {
    1
}

fn default_authority() -> u32 {
    10
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_role_toml() {
        let toml_str = r#"
            name = "Developer"
            count = 2
            model = "claude-sonnet-4-5-20250929"
            authority = 2
            skills = ["frontend-design"]

            [instructions]
            system = "You are a senior developer."
        "#;
        let role: RoleDefinition = toml::from_str(toml_str).unwrap();
        assert_eq!(role.name, "Developer");
        assert_eq!(role.count, 2);
        assert_eq!(role.authority, 2);
        assert_eq!(role.skills, vec!["frontend-design"]);
    }

    #[test]
    fn defaults_applied() {
        let toml_str = r#"name = "Reviewer""#;
        let role: RoleDefinition = toml::from_str(toml_str).unwrap();
        assert_eq!(role.count, 1);
        assert_eq!(role.authority, 10);
        assert!(role.model.is_none());
    }
}
