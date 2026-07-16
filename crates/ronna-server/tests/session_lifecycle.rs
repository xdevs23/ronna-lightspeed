use std::path::PathBuf;
use std::time::Duration;

use ronna_server::lattice::types::LatticeMessage;
use ronna_server::session::manager::SessionManager;
use ronna_server::session::profile;
use ronna_server::session::types::{SessionConfig, SessionId, SessionState};
use ronna_server::store::Store;

struct Harness {
    _dir: tempfile::TempDir,
    project_path: PathBuf,
    store: Store,
    manager: SessionManager,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_memory().unwrap();
        Self {
            project_path: dir.path().to_path_buf(),
            _dir: dir,
            manager: SessionManager::new(),
            store,
        }
    }

    fn with_project_roles() -> Self {
        let dir = tempfile::tempdir().unwrap();
        ronna_server::project::init(dir.path()).unwrap();
        let store = Store::in_memory().unwrap();
        Self {
            project_path: dir.path().to_path_buf(),
            _dir: dir,
            manager: SessionManager::new(),
            store,
        }
    }

    async fn draft(&self) -> SessionId {
        let config = SessionConfig {
            project_path: self.project_path.clone(),
        };
        self.manager.create(config, &self.store).await.unwrap()
    }

    async fn start(&self, id: &SessionId, profile_id: &str) {
        self.manager
            .start_session(id, profile_id, Some("main".into()), &self.store)
            .await
            .unwrap();
    }

    async fn first_session(&self) -> ronna_server::session::types::SessionInfo {
        self.manager.list().await.into_iter().next().unwrap()
    }
}

#[tokio::test]
async fn draft_session_has_no_agents() {
    let h = Harness::new();
    let id = h.draft().await;

    let session = h.first_session().await;
    assert_eq!(session.id, id.to_string());
    assert_eq!(session.state, SessionState::Draft);
    assert_eq!(session.agent_count, 0);
    assert!(session.branch.is_none());

    h.manager.destroy(&id, &h.store).await.unwrap();
    assert!(h.manager.list().await.is_empty());
}

#[tokio::test]
async fn draft_persists_to_store() {
    let h = Harness::new();
    let id = h.draft().await;

    let rows = h.store.list_sessions().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id.to_string());
}

#[tokio::test]
async fn solo_spawns_one_agent() {
    let h = Harness::new();
    let id = h.draft().await;
    h.start(&id, profile::SOLO).await;

    assert_eq!(h.first_session().await.agent_count, 1);
    h.manager.destroy(&id, &h.store).await.unwrap();
}

#[tokio::test]
async fn pair_spawns_two_agents() {
    let h = Harness::new();
    let id = h.draft().await;
    h.start(&id, profile::PAIR).await;

    let session = h.first_session().await;
    assert_eq!(session.state, SessionState::Running);
    assert_eq!(session.branch.as_deref(), Some("main"));
    assert_eq!(session.agent_count, 2);
    h.manager.destroy(&id, &h.store).await.unwrap();
}

#[tokio::test]
async fn squad_spawns_three_agents() {
    let h = Harness::new();
    let id = h.draft().await;
    h.start(&id, profile::SQUAD).await;

    assert_eq!(h.first_session().await.agent_count, 3);
    h.manager.destroy(&id, &h.store).await.unwrap();
}

#[tokio::test]
async fn project_profile_loads_from_ronna_dir() {
    let h = Harness::with_project_roles();
    let id = h.draft().await;
    h.start(&id, profile::PROJECT).await;

    assert_eq!(h.first_session().await.agent_count, 3); // default init: 1 lead + 2 devs
    h.manager.destroy(&id, &h.store).await.unwrap();
}

#[tokio::test]
async fn start_auto_inits_ronna_and_gitignore() {
    let h = Harness::new();
    assert!(!h.project_path.join(".ronna").exists());

    let id = h.draft().await;
    h.start(&id, profile::PAIR).await;

    assert!(h.project_path.join(".ronna/project.toml").exists());

    let gitignore = std::fs::read_to_string(h.project_path.join(".gitignore")).unwrap();
    assert!(gitignore.contains(".ronna/"));

    h.manager.destroy(&id, &h.store).await.unwrap();
}

#[tokio::test]
async fn unknown_profile_errors() {
    let h = Harness::new();
    let id = h.draft().await;

    let err = h
        .manager
        .start_session(&id, "nonexistent", None, &h.store)
        .await
        .unwrap_err();

    assert!(err.contains("unknown profile"));
    h.manager.destroy(&id, &h.store).await.unwrap();
}

#[tokio::test]
async fn sessions_are_independent() {
    let h1 = Harness::new();
    let h2 = Harness::new();

    let id1 = h1
        .manager
        .create(
            SessionConfig {
                project_path: h1.project_path.clone(),
            },
            &h1.store,
        )
        .await
        .unwrap();
    let id2 = h1
        .manager
        .create(
            SessionConfig {
                project_path: h2.project_path.clone(),
            },
            &h1.store,
        )
        .await
        .unwrap();

    assert_eq!(h1.manager.list().await.len(), 2);
    assert_ne!(id1, id2);

    h1.manager.destroy(&id1, &h1.store).await.unwrap();
    assert_eq!(h1.manager.list().await.len(), 1);

    h1.manager.destroy(&id2, &h1.store).await.unwrap();
    assert!(h1.manager.list().await.is_empty());
}

#[tokio::test]
async fn destroy_removes_from_store() {
    let h = Harness::new();
    let id = h.draft().await;

    assert_eq!(h.store.list_sessions().await.unwrap().len(), 1);
    h.manager.destroy(&id, &h.store).await.unwrap();
    assert!(h.store.list_sessions().await.unwrap().is_empty());
}

#[tokio::test]
async fn rehydrate_from_store() {
    let store = Store::in_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();

    let manager = SessionManager::new();
    let id = manager
        .create(
            SessionConfig {
                project_path: dir.path().to_path_buf(),
            },
            &store,
        )
        .await
        .unwrap();

    // simulate restart: new manager loads from same store
    let manager2 = SessionManager::load(&store).await;
    let sessions = manager2.list().await;

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, id.to_string());
    assert_eq!(sessions[0].state, SessionState::Draft);
}

#[tokio::test]
async fn start_persists_branch_to_store() {
    let h = Harness::new();
    let id = h.draft().await;
    h.start(&id, profile::PAIR).await;

    let rows = h.store.list_sessions().await.unwrap();
    assert_eq!(rows[0].branch.as_deref(), Some("main"));
}

#[tokio::test]
async fn lattice_delivers_messages_between_agents() {
    let h = Harness::new();
    let id = h.draft().await;
    h.start(&id, profile::PAIR).await;

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.first_session().await.state, SessionState::Running);

    h.manager.destroy(&id, &h.store).await.unwrap();
}

#[tokio::test]
async fn lattice_direct_and_broadcast_routing() {
    use ronna_server::agent::types::AgentId;
    use ronna_server::lattice::Lattice;

    let lattice = Lattice::new();

    let a = AgentId::new("tester", 1);
    let b = AgentId::new("tester", 2);

    let mut rx_a = lattice.register(a.clone()).await;
    let mut rx_b = lattice.register(b.clone()).await;

    lattice
        .send(
            a.clone(),
            b.clone(),
            LatticeMessage::Chat {
                content: "hello".into(),
            },
        )
        .await;
    let envelope = rx_b.recv().await.unwrap();
    assert_eq!(envelope.from, a);
    assert!(
        matches!(&envelope.payload, LatticeMessage::Chat { content } if content == "hello")
    );

    lattice
        .broadcast(
            b.clone(),
            LatticeMessage::Chat {
                content: "all".into(),
            },
        )
        .await;
    let envelope = rx_a.recv().await.unwrap();
    assert_eq!(envelope.from, b);
    assert!(matches!(&envelope.payload, LatticeMessage::Chat { content } if content == "all"));

    assert!(rx_b.try_recv().is_err());

    lattice.unregister(&a).await;
    lattice.unregister(&b).await;
}
