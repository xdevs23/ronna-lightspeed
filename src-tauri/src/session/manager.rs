use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::info;

use super::Session;
use super::types::{SessionConfig, SessionId, SessionState};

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
        let mut session = Session::new(config);
        session.start().await;
        let id = session.id.clone();

        self.sessions.write().await.insert(id.clone(), session);
        info!(session = %id, "session created");
        id
    }

    pub async fn destroy(&self, id: &SessionId) {
        if let Some(mut session) = self.sessions.write().await.remove(id) {
            session.shutdown().await;
            info!(session = %id, "session destroyed");
        }
    }

    pub async fn list(&self) -> Vec<(SessionId, SessionState)> {
        self.sessions
            .read()
            .await
            .iter()
            .map(|(id, s)| (id.clone(), s.state))
            .collect()
    }

    pub async fn session_count(&self) -> usize {
        self.sessions.read().await.len()
    }
}
