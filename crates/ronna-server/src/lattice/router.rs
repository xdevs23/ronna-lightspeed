use std::collections::HashMap;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::agent::types::AgentId;
use super::types::{Envelope, Recipient};

pub struct Router {
    channels: HashMap<AgentId, mpsc::Sender<Envelope>>,
}

impl Default for Router {
    fn default() -> Self {
        Self::new()
    }
}

impl Router {
    pub fn new() -> Self {
        Self {
            channels: HashMap::new(),
        }
    }

    pub fn register(&mut self, id: AgentId, sender: mpsc::Sender<Envelope>) {
        info!(agent = %id, "registered with lattice");
        self.channels.insert(id, sender);
    }

    pub fn unregister(&mut self, id: &AgentId) {
        if self.channels.remove(id).is_some() {
            info!(agent = %id, "unregistered from lattice");
        }
    }

    pub async fn route(&self, envelope: Envelope) {
        let Envelope { from, to, payload, .. } = envelope;
        match to {
            Recipient::Agent(target) => {
                let env = Envelope::new(from, Recipient::Agent(target.clone()), payload);
                self.send_to(&target, env).await;
            }
            Recipient::Broadcast => {
                for (id, sender) in &self.channels {
                    if *id != from {
                        let env = Envelope::new(
                            from.clone(),
                            Recipient::Agent(id.clone()),
                            payload.clone(),
                        );
                        if sender.try_send(env).is_err() {
                            warn!(agent = %id, "channel full, message dropped");
                        }
                    }
                }
            }
        }
    }

    pub fn agent_ids(&self) -> Vec<AgentId> {
        self.channels.keys().cloned().collect()
    }

    pub fn agent_count(&self) -> usize {
        self.channels.len()
    }

    async fn send_to(&self, target: &AgentId, envelope: Envelope) {
        match self.channels.get(target) {
            Some(sender) => {
                if sender.try_send(envelope).is_err() {
                    warn!(agent = %target, "channel full, message dropped");
                }
            }
            None => {
                warn!(agent = %target, "unknown agent, message dropped");
            }
        }
    }
}
