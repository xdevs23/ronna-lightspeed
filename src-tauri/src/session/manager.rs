use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::info;

use crate::agent::types::AgentId;

use super::Session;
use super::profile;
use super::types::{SessionConfig, SessionId, SessionInfo};

pub struct SessionManager {
    sessions: Arc<RwLock<HashMap<SessionId, Session>>>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn create(&self, config: SessionConfig) -> SessionId {
        let session = Session::new(config);
        let id = session.id.clone();

        self.sessions.write().await.insert(id.clone(), session);
        info!(session = %id, "draft session created");
        id
    }

    pub async fn start_session(
        &self,
        id: &SessionId,
        profile_id: &str,
        branch: Option<String>,
    ) -> Result<(), String> {
        let project_path = {
            let sessions = self.sessions.read().await;
            let session = sessions
                .get(id)
                .ok_or_else(|| format!("session {id} not found"))?;
            session.config.project_path.clone()
        };

        crate::project::ensure_initialized(&project_path)
            .map_err(|e| format!("failed to initialize project: {e}"))?;

        let roles = profile::resolve(profile_id, &project_path)?;

        let mut sessions = self.sessions.write().await;
        let session = sessions
            .get_mut(id)
            .ok_or_else(|| format!("session {id} not found"))?;

        session.activate(branch, roles).await;
        Ok(())
    }

    pub async fn destroy(&self, id: &SessionId) {
        if let Some(mut session) = self.sessions.write().await.remove(id) {
            session.shutdown().await;
            info!(session = %id, "session destroyed");
        }
    }

    pub async fn list(&self) -> Vec<SessionInfo> {
        self.sessions
            .read()
            .await
            .values()
            .map(|s| SessionInfo {
                id: s.id.to_string(),
                state: s.state,
                project_path: s.config.project_path.to_string_lossy().to_string(),
                branch: s.branch.clone(),
                agent_count: s.agent_count(),
            })
            .collect()
    }

    pub async fn agent_info(&self, id: &SessionId) -> Vec<(AgentId, String)> {
        match self.sessions.read().await.get(id) {
            Some(session) => session
                .agent_roles()
                .into_iter()
                .map(|(id, role)| (id.clone(), role.to_string()))
                .collect(),
            None => Vec::new(),
        }
    }
}
