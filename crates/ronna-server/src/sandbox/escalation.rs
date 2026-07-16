use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EscalationRequest {
    pub id: String,
    pub agent_id: String,
    pub session_id: String,
    pub kind: EscalationKind,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EscalationKind {
    Network,
    ReadPath { path: PathBuf },
    WritePath { path: PathBuf },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EscalationResponse {
    pub request_id: String,
    pub approved: bool,
}

impl EscalationRequest {
    pub fn new(agent_id: String, session_id: String, kind: EscalationKind, reason: String) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            agent_id,
            session_id,
            kind,
            reason,
        }
    }
}
