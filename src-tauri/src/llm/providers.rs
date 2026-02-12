use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderType {
    Openai,
    Anthropic,
    Openrouter,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProvider {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub provider_type: ProviderType,
    pub api_key: String,
    pub base_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_roundtrip() {
        let provider = ModelProvider {
            id: "abc-123".into(),
            name: "My Anthropic".into(),
            provider_type: ProviderType::Anthropic,
            api_key: "sk-ant-test".into(),
            base_url: None,
        };

        let json = serde_json::to_string(&provider).unwrap();
        assert!(json.contains(r#""type":"anthropic"#));

        let parsed: ModelProvider = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.provider_type, ProviderType::Anthropic);
        assert_eq!(parsed.name, "My Anthropic");
    }
}
