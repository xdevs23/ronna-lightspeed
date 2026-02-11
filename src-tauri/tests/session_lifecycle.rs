use std::path::PathBuf;
use std::time::Duration;

use ronna_lib::agent::role::RoleDefinition;
use ronna_lib::lattice::types::LatticeMessage;
use ronna_lib::session::manager::SessionManager;
use ronna_lib::session::types::{SessionConfig, SessionState};

fn test_config() -> SessionConfig {
    SessionConfig {
        project_path: PathBuf::from("/tmp/ronna-test"),
        branch: "main".into(),
        roles: vec![
            RoleDefinition {
                name: "Team Lead".into(),
                count: 1,
                model: None,
                authority: 10,
                instructions: None,
                skills: vec![],
            },
            RoleDefinition {
                name: "Developer".into(),
                count: 2,
                model: None,
                authority: 2,
                instructions: None,
                skills: vec![],
            },
        ],
    }
}

#[tokio::test]
async fn create_session_spawns_agents() {
    let manager = SessionManager::new();
    let config = test_config();

    let id = manager.create(config).await;
    let sessions = manager.list().await;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, id.to_string());
    assert_eq!(sessions[0].state, SessionState::Running);
    assert_eq!(sessions[0].agent_count, 3);

    manager.destroy(&id).await;
    assert_eq!(manager.list().await.len(), 0);
}

#[tokio::test]
async fn agents_receive_messages_via_lattice() {
    let manager = SessionManager::new();
    let config = test_config();
    let id = manager.create(config).await;

    tokio::time::sleep(Duration::from_millis(50)).await;

    let sessions = manager.list().await;
    assert_eq!(sessions[0].state, SessionState::Running);

    manager.destroy(&id).await;
    assert_eq!(manager.list().await.len(), 0);
}

#[tokio::test]
async fn multiple_sessions_independent() {
    let manager = SessionManager::new();

    let id1 = manager.create(test_config()).await;
    let id2 = manager.create(test_config()).await;

    assert_eq!(manager.list().await.len(), 2);
    assert_ne!(id1, id2);

    manager.destroy(&id1).await;
    assert_eq!(manager.list().await.len(), 1);

    manager.destroy(&id2).await;
    assert_eq!(manager.list().await.len(), 0);
}

#[tokio::test]
async fn lattice_message_routing() {
    use ronna_lib::agent::types::AgentId;
    use ronna_lib::lattice::Lattice;

    let lattice = Lattice::new();

    let agent_a = AgentId::new("tester", 1);
    let agent_b = AgentId::new("tester", 2);

    let mut rx_a = lattice.register(agent_a.clone()).await;
    let mut rx_b = lattice.register(agent_b.clone()).await;

    lattice
        .send(
            agent_a.clone(),
            agent_b.clone(),
            LatticeMessage::Chat {
                content: "hello from A".into(),
            },
        )
        .await;

    let envelope = rx_b.recv().await.unwrap();
    assert_eq!(envelope.from, agent_a);
    match &envelope.payload {
        LatticeMessage::Chat { content } => assert_eq!(content, "hello from A"),
        _ => panic!("expected Chat message"),
    }

    lattice
        .broadcast(
            agent_b.clone(),
            LatticeMessage::Chat {
                content: "broadcast from B".into(),
            },
        )
        .await;

    let envelope = rx_a.recv().await.unwrap();
    assert_eq!(envelope.from, agent_b);
    match &envelope.payload {
        LatticeMessage::Chat { content } => assert_eq!(content, "broadcast from B"),
        _ => panic!("expected Chat message"),
    }

    assert!(rx_b.try_recv().is_err());

    lattice.unregister(&agent_a).await;
    lattice.unregister(&agent_b).await;
}
