pub mod role;
pub mod runtime;
pub mod types;

use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::lattice::Lattice;
use runtime::AgentRuntime;
use types::AgentId;

pub struct AgentHandle {
    pub id: AgentId,
    pub role: String,
    pub cancel: CancellationToken,
}

pub fn spawn(
    id: AgentId,
    role: String,
    lattice: Arc<Lattice>,
    tracker: &TaskTracker,
    cancel: CancellationToken,
) -> AgentHandle {
    let agent_cancel = cancel.child_token();

    let agent_id = id.clone();
    let agent_role = role.clone();
    let agent_lattice = lattice.clone();
    let agent_token = agent_cancel.clone();

    tracker.spawn(async move {
        let rx = agent_lattice.register(agent_id.clone()).await;
        let runtime = AgentRuntime::new(agent_id, agent_role, rx, agent_lattice, agent_token);
        runtime.run().await;
    });

    AgentHandle {
        id,
        role,
        cancel: agent_cancel,
    }
}
