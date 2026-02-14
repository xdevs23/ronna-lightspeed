use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationModel {
    pub id: i64,
    pub external_id: String,
    pub display_name: String,
    pub vendor: String,
    pub provider_id: String,
    pub provider_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Conversation {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub title: Option<String>,
    pub model: ConversationModel,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    pub id: i64,
    pub role: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BranchPoint {
    pub message_id: i64,
    pub branch_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: Option<i64>,
    pub external_id: String,
    pub display_name: String,
    pub vendor: String,
    pub provider_id: String,
    pub provider_name: String,
}
