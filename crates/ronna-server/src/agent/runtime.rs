use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::lattice::types::{Envelope, LatticeMessage};
use crate::lattice::Lattice;
use super::types::{AgentId, AgentState};

pub struct AgentRuntime {
    pub id: AgentId,
    pub role: String,
    state: AgentState,
    rx: mpsc::Receiver<Envelope>,
    lattice: Arc<Lattice>,
    cancel: CancellationToken,
}

impl AgentRuntime {
    pub fn new(
        id: AgentId,
        role: String,
        rx: mpsc::Receiver<Envelope>,
        lattice: Arc<Lattice>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            id,
            role,
            state: AgentState::Idle,
            rx,
            lattice,
            cancel,
        }
    }

    pub async fn run(mut self) {
        info!(agent = %self.id, role = %self.role, "started");

        loop {
            tokio::select! {
                _ = self.cancel.cancelled() => {
                    self.state = AgentState::ShuttingDown;
                    info!(agent = %self.id, "shutdown signal received");
                    break;
                }
                msg = self.rx.recv() => {
                    match msg {
                        Some(envelope) => self.handle_envelope(envelope).await,
                        None => {
                            info!(agent = %self.id, "channel closed");
                            break;
                        }
                    }
                }
            }
        }

        self.lattice.unregister(&self.id).await;
        info!(agent = %self.id, "stopped");
    }

    async fn handle_envelope(&mut self, envelope: Envelope) {
        self.state = AgentState::Processing;
        info!(
            agent = %self.id,
            from = %envelope.from,
            msg_type = ?std::mem::discriminant(&envelope.payload),
            "received message"
        );

        match &envelope.payload {
            LatticeMessage::Shutdown => {
                info!(agent = %self.id, "received shutdown message");
                self.cancel.cancel();
            }
            LatticeMessage::Chat { content } => {
                info!(agent = %self.id, content = %content, "received chat");
                // Phase 3 will add LLM processing here
            }
            LatticeMessage::Task { description } => {
                info!(agent = %self.id, task = %description, "received task");
                // Phase 3 will add LLM processing here
            }
            LatticeMessage::ActionRequest { .. } => {
                warn!(agent = %self.id, "action execution not implemented yet");
            }
            LatticeMessage::ActionResult { .. } => {
                info!(agent = %self.id, "received action result");
            }
            LatticeMessage::StatusUpdate { state } => {
                info!(agent = %self.id, state = ?state, "received status update");
            }
        }

        self.state = AgentState::Idle;
    }
}
