pub mod manager;
pub mod profile;
pub mod types;

use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::info;

use crate::agent::{self, AgentHandle};
use crate::agent::role::RoleDefinition;
use crate::agent::types::AgentId;
use crate::lattice::Lattice;
use types::{SessionConfig, SessionId, SessionState};

pub struct Session {
    pub id: SessionId,
    pub config: SessionConfig,
    pub branch: Option<String>,
    pub state: SessionState,
    pub lattice: Arc<Lattice>,
    agents: Vec<AgentHandle>,
    tracker: TaskTracker,
    cancel: CancellationToken,
}

impl Session {
    pub fn new(config: SessionConfig) -> Self {
        Self::new_with_id(SessionId::new(), config)
    }

    pub fn new_with_id(id: SessionId, config: SessionConfig) -> Self {
        Self {
            id,
            config,
            branch: None,
            state: SessionState::Draft,
            lattice: Arc::new(Lattice::new()),
            agents: Vec::new(),
            tracker: TaskTracker::new(),
            cancel: CancellationToken::new(),
        }
    }

    pub async fn activate(&mut self, branch: Option<String>, roles: Vec<RoleDefinition>) {
        info!(session = %self.id, branch = ?branch, "activating session");
        self.branch = branch;

        for role in &roles {
            for i in 0..role.count {
                let id = AgentId::new(&role.name.to_lowercase().replace(' ', "-"), i + 1);
                let handle = agent::spawn(
                    id,
                    role.name.clone(),
                    self.lattice.clone(),
                    &self.tracker,
                    self.cancel.clone(),
                );
                self.agents.push(handle);
            }
        }

        self.state = SessionState::Running;
        info!(
            session = %self.id,
            agents = self.agents.len(),
            "session running"
        );
    }

    pub async fn shutdown(&mut self) {
        info!(session = %self.id, "shutting down");
        self.state = SessionState::ShuttingDown;

        self.cancel.cancel();
        self.tracker.close();
        self.tracker.wait().await;

        self.state = SessionState::Stopped;
        info!(session = %self.id, "session stopped");
    }

    pub fn agent_ids(&self) -> Vec<&AgentId> {
        self.agents.iter().map(|h| &h.id).collect()
    }

    pub fn agent_count(&self) -> usize {
        self.agents.len()
    }

    pub fn agent_roles(&self) -> Vec<(&AgentId, &str)> {
        self.agents.iter().map(|h| (&h.id, h.role.as_str())).collect()
    }
}
