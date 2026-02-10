pub mod router;
pub mod types;

use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};

use crate::agent::types::AgentId;
use router::Router;
use types::{Envelope, LatticeMessage, Recipient};

const CHANNEL_BUFFER: usize = 256;

pub struct Lattice {
    router: Arc<RwLock<Router>>,
}

impl Default for Lattice {
    fn default() -> Self {
        Self::new()
    }
}

impl Lattice {
    pub fn new() -> Self {
        Self {
            router: Arc::new(RwLock::new(Router::new())),
        }
    }

    pub async fn register(&self, id: AgentId) -> mpsc::Receiver<Envelope> {
        let (tx, rx) = mpsc::channel(CHANNEL_BUFFER);
        self.router.write().await.register(id, tx);
        rx
    }

    pub async fn unregister(&self, id: &AgentId) {
        self.router.write().await.unregister(id);
    }

    pub async fn send(&self, from: AgentId, to: AgentId, message: LatticeMessage) {
        let envelope = Envelope::new(from, Recipient::Agent(to), message);
        self.router.read().await.route(envelope).await;
    }

    pub async fn broadcast(&self, from: AgentId, message: LatticeMessage) {
        let envelope = Envelope::new(from, Recipient::Broadcast, message);
        self.router.read().await.route(envelope).await;
    }

    pub async fn agent_count(&self) -> usize {
        self.router.read().await.agent_count()
    }

    pub async fn agent_ids(&self) -> Vec<AgentId> {
        self.router.read().await.agent_ids()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn direct_message_delivery() {
        let lattice = Lattice::new();

        let alice = AgentId::new("developer", 1);
        let bob = AgentId::new("reviewer", 1);

        let mut alice_rx = lattice.register(alice.clone()).await;
        let _bob_rx = lattice.register(bob.clone()).await;

        lattice
            .send(
                bob.clone(),
                alice.clone(),
                LatticeMessage::Chat {
                    content: "review this".into(),
                },
            )
            .await;

        let envelope = alice_rx.try_recv().unwrap();
        assert_eq!(envelope.from, bob);
        if let LatticeMessage::Chat { content } = &envelope.payload {
            assert_eq!(content, "review this");
        } else {
            panic!("expected Chat message");
        }
    }

    #[tokio::test]
    async fn broadcast_reaches_all_except_sender() {
        let lattice = Lattice::new();

        let lead = AgentId::new("team-lead", 1);
        let dev1 = AgentId::new("developer", 1);
        let dev2 = AgentId::new("developer", 2);

        let mut lead_rx = lattice.register(lead.clone()).await;
        let mut dev1_rx = lattice.register(dev1.clone()).await;
        let mut dev2_rx = lattice.register(dev2.clone()).await;

        lattice
            .broadcast(
                lead.clone(),
                LatticeMessage::Task {
                    description: "implement auth".into(),
                },
            )
            .await;

        assert!(dev1_rx.try_recv().is_ok());
        assert!(dev2_rx.try_recv().is_ok());
        assert!(lead_rx.try_recv().is_err()); // sender excluded
    }

    #[tokio::test]
    async fn unregistered_agent_message_dropped() {
        let lattice = Lattice::new();

        let alice = AgentId::new("developer", 1);
        let ghost = AgentId::new("ghost", 1);

        let _alice_rx = lattice.register(alice.clone()).await;

        // should not panic
        lattice
            .send(
                alice.clone(),
                ghost,
                LatticeMessage::Chat {
                    content: "hello?".into(),
                },
            )
            .await;
    }
}
