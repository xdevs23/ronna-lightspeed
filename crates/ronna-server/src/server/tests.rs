//! In-process axum + real WebSocket client tests for the wire layer: RPC
//! round-trips against a real store, upgrade auth, multi-client push
//! ordering, the gap-free attach proof, and the readiness probe.

use std::net::SocketAddr;
use std::sync::Arc;

use futures::{SinkExt, StreamExt};
use ronna_contracts::{RpcMethod, RpcRequest};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::auth::LocalTokenPolicy;
use crate::app_context::AppContext;
use crate::chat::BusEvent;
use crate::store::Store;
use crate::tools::ToolRegistry;
use crate::turns::EventBus;

const TOKEN: &str = "test-token";

type WsClient = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn test_server() -> (AppContext, SocketAddr) {
    let store = Store::in_memory().unwrap();
    let bus = Arc::new(EventBus::new());
    let ctx = AppContext::for_test(store, bus, Arc::new(ToolRegistry::new()));

    let app = super::router(ctx.clone(), Arc::new(LocalTokenPolicy::new(TOKEN.into())), None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (ctx, addr)
}

async fn connect(addr: SocketAddr, token: &str) -> WsClient {
    let (client, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws?token={token}"))
        .await
        .expect("ws connect");
    client
}

async fn send_rpc(client: &mut WsClient, id: u64, call: RpcMethod) {
    let frame = serde_json::to_string(&RpcRequest { id, call }).unwrap();
    client.send(Message::Text(frame.into())).await.unwrap();
}

/// Next frame, parsed. Panics (via timeout) rather than hanging forever.
async fn next_frame(client: &mut WsClient) -> Value {
    let message = tokio::time::timeout(std::time::Duration::from_secs(10), client.next())
        .await
        .expect("frame within timeout")
        .expect("stream open")
        .expect("frame ok");
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

/// Skip interleaved non-push frames (e.g. the subscribe response) and return
/// the next push frame.
async fn next_push(client: &mut WsClient) -> Value {
    loop {
        let frame = next_frame(client).await;
        if frame["kind"] == "push" {
            return frame;
        }
    }
}

/// Await the response frame for a correlation id (pushes may interleave).
async fn response_for(client: &mut WsClient, id: u64) -> Value {
    loop {
        let frame = next_frame(client).await;
        if frame["kind"] == "response" && frame["id"] == json!(id) {
            return frame;
        }
    }
}

// ─── RPC ─────────────────────────────────────────────────────────────────

/// A full RPC round-trip against a real store: create a conversation, then
/// snapshot its blocks — the same api functions the Tauri commands call.
#[tokio::test]
async fn rpc_round_trips_against_a_real_store() {
    let (_ctx, addr) = test_server().await;
    let mut client = connect(addr, TOKEN).await;

    send_rpc(
        &mut client,
        1,
        RpcMethod::CreateConversation {
            provider_id: "p1".into(),
            external_id: "model".into(),
            display_name: "Model".into(),
            vendor: "".into(),
        },
    )
    .await;
    let created = response_for(&mut client, 1).await;
    assert!(created.get("error").is_none(), "create failed: {created}");
    let conversation_id = created["result"].as_i64().expect("conversation id");

    send_rpc(&mut client, 2, RpcMethod::ListBlocks { conversation_id }).await;
    let blocks = response_for(&mut client, 2).await;
    let rows = blocks["result"].as_array().expect("block array");
    assert_eq!(rows.len(), 1, "a new conversation holds its system prompt");
    assert_eq!(rows[0]["type"], "system_prompt");
    assert!(blocks["seq"].is_u64(), "every response carries the push cursor");
}

/// Malformed frames get a typed bad_request error instead of a dropped
/// connection.
#[tokio::test]
async fn malformed_request_yields_bad_request() {
    let (_ctx, addr) = test_server().await;
    let mut client = connect(addr, TOKEN).await;

    client.send(Message::Text("{\"nope\":1}".into())).await.unwrap();
    let frame = next_frame(&mut client).await;
    assert_eq!(frame["kind"], "response");
    assert_eq!(frame["error"]["code"], "bad_request");
}

// ─── Auth ────────────────────────────────────────────────────────────────

/// The policy runs at the upgrade: bad or missing tokens never get a socket
/// (401 before the handshake completes); the lockfile token does.
#[tokio::test]
async fn upgrade_rejects_bad_and_missing_tokens_and_accepts_the_lockfile_token() {
    let (_ctx, addr) = test_server().await;

    for url in [
        format!("ws://{addr}/ws?token=wrong"),
        format!("ws://{addr}/ws"),
    ] {
        match tokio_tungstenite::connect_async(&url).await {
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                assert_eq!(response.status(), 401, "rejected at upgrade: {url}");
            }
            other => panic!("expected 401 rejection for {url}, got {other:?}"),
        }
    }

    // The exact flow a browser/CLI client performs: read the lockfile, use
    // its token.
    let tmp = tempfile::tempdir().unwrap();
    let guard = super::lockfile::write(tmp.path(), addr.port(), TOKEN).unwrap();
    let lockfile: ronna_contracts::Lockfile =
        serde_json::from_str(&std::fs::read_to_string(guard.path()).unwrap()).unwrap();
    let mut client = connect(addr, &lockfile.token).await;

    send_rpc(&mut client, 1, RpcMethod::ListConversations {}).await;
    let frame = response_for(&mut client, 1).await;
    assert!(frame.get("error").is_none());
}

// ─── Push fan-out ────────────────────────────────────────────────────────

/// Two clients see the SAME ordered stream — one global order, no per-client
/// emission path (docs/client-server.md §4).
#[tokio::test]
async fn two_clients_receive_the_same_ordered_push_stream() {
    let (ctx, addr) = test_server().await;

    let mut a = connect(addr, TOKEN).await;
    let mut b = connect(addr, TOKEN).await;
    send_rpc(&mut a, 1, RpcMethod::SubscribeEventBus { after: None }).await;
    send_rpc(&mut b, 1, RpcMethod::SubscribeEventBus { after: None }).await;
    response_for(&mut a, 1).await;
    response_for(&mut b, 1).await;

    for i in 1..=5 {
        ctx.bus.send(BusEvent::TitleUpdated {
            conversation_id: i,
            title: format!("t{i}"),
        });
    }

    let mut stream_a = Vec::new();
    let mut stream_b = Vec::new();
    for _ in 0..5 {
        stream_a.push(next_push(&mut a).await);
        stream_b.push(next_push(&mut b).await);
    }

    assert_eq!(stream_a, stream_b, "identical frames, identical order");
    let seqs: Vec<u64> = stream_a.iter().map(|f| f["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
    let titles: Vec<&str> = stream_a
        .iter()
        .map(|f| f["event"]["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec!["t1", "t2", "t3", "t4", "t5"]);
}

/// THE gap-free attach proof (docs/client-server.md §4): while a publisher
/// floods the bus, a client snapshots (the response pins the push cursor
/// `S`), then subscribes from `S`. Every event with seq > S arrives exactly
/// once, in order — events raced during the snapshot are neither lost (they
/// were in the replay window) nor duplicated (replay and live registration
/// happen under one lock).
#[tokio::test]
async fn gap_free_attach_under_a_racing_publisher() {
    const TOTAL: u64 = 600;

    let (ctx, addr) = test_server().await;
    let mut client = connect(addr, TOKEN).await;

    let bus = ctx.bus.clone();
    let publisher = tokio::spawn(async move {
        for i in 1..=TOTAL {
            bus.send(BusEvent::TitleUpdated {
                conversation_id: 1,
                title: i.to_string(),
            });
            if i % 16 == 0 {
                tokio::task::yield_now().await;
            }
        }
    });

    // Snapshot mid-flood: the response's `seq` is the cursor S as of the
    // snapshot.
    send_rpc(&mut client, 1, RpcMethod::ListConversations {}).await;
    let snapshot = response_for(&mut client, 1).await;
    let s = snapshot["seq"].as_u64().unwrap();
    assert!(s <= TOTAL);

    // Subscribe from S while the flood continues.
    send_rpc(&mut client, 2, RpcMethod::SubscribeEventBus { after: Some(s) }).await;

    let mut seen = Vec::new();
    while seen.last().copied() != Some(TOTAL) {
        let push = next_push(&mut client).await;
        seen.push(push["seq"].as_u64().unwrap());
    }
    publisher.await.unwrap();

    let expected: Vec<u64> = (s + 1..=TOTAL).collect();
    assert_eq!(
        seen, expected,
        "every event after S delivered exactly once, in order — no gaps, no duplicates"
    );
}

// ─── Probe ───────────────────────────────────────────────────────────────

/// Probe shape and the readiness gate: ready=false while the deferred init
/// has not published, true the moment every handle is set.
#[tokio::test]
async fn probe_reports_shape_and_readiness_gate() {
    let (ctx, addr) = test_server().await;
    let url = format!("http://{addr}/.well-known/ronna/environment");

    let cold: Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
    assert_eq!(
        cold,
        json!({
            "app": "ronna",
            "version": env!("CARGO_PKG_VERSION"),
            "ready": false,
        })
    );

    // Publish the deferred handles — what bootstrap::start does at the end
    // of its init.
    let tmp = tempfile::tempdir().unwrap();
    ctx.registry.handle().set(crate::llm::ProviderRegistry::new());
    ctx.sessions
        .handle()
        .set(crate::session::manager::SessionManager::load(&ctx.store).await);
    ctx.search.handle().set(crate::search::SearchRegistry::new());
    ctx.file_store.handle().set(Arc::new(
        crate::file_store::FileStore::new(ctx.store.clone(), tmp.path(), crate::http::client())
            .unwrap(),
    ));

    let warm: Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
    assert_eq!(warm["ready"], json!(true));
}
