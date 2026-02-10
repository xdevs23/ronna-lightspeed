use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agent::types::AgentId;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub id: Uuid,
    pub from: AgentId,
    pub to: Recipient,
    pub payload: LatticeMessage,
    pub timestamp: DateTime<Utc>,
}

impl Envelope {
    pub fn new(from: AgentId, to: Recipient, payload: LatticeMessage) -> Self {
        Self {
            id: Uuid::new_v4(),
            from,
            to,
            payload,
            timestamp: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Recipient {
    Agent(AgentId),
    Broadcast,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LatticeMessage {
    Task { description: String },
    Chat { content: String },
    ActionRequest { action: crate::actions::Action },
    ActionResult { result: crate::actions::ActionResult },
    StatusUpdate { state: crate::agent::types::AgentState },
    Shutdown,
}
