use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryContext {
    pub topic: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateContext {
    pub topic: String,
    pub content: String,
    #[serde(default)]
    pub append: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchContext {
    pub query: String,
}
