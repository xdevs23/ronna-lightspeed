//! Test group I (docs/block-agency.md §12): the metadata ledger on the
//! generic ratchet — a request parks its OWN ratchet and its response
//! settles it; duplicate/stale fulfillment wakeups collapse at delivery;
//! the conversation cursor and the metadata cursor never interact; the
//! latch rests both the drive and the delivery; the policy watcher's
//! existing semantics are pinned.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::Manager;
use tauri::test::MockRuntime;

use crate::agency::ratchet::oracle::Oracle;
use crate::chat::BusEvent;
use crate::llm::ProviderRequest;
use crate::reactivity::{WriteSignal, create_signal};

use super::{fulfillment_loop, metadata_tick, policy_tick};

async fn title_request(o: &Oracle) -> i64 {
    o.ctx
        .store
        .insert_metadata(o.ctx.conversation_id, "title_request", None, None)
        .await
        .unwrap()
}

async fn title_response(o: &Oracle) -> i64 {
    o.ctx
        .store
        .insert_metadata(o.ctx.conversation_id, "title_response", None, Some("A Title"))
        .await
        .unwrap()
}

async fn metadata_cursor(o: &Oracle) -> i64 {
    o.ctx.store.metadata_cursor(o.ctx.conversation_id).await.unwrap()
}

#[track_caller]
fn expect_request_wakeup(o: &mut Oracle, request_id: i64) {
    match o.rx.try_recv().expect("expected a MetadataRequestReady wakeup") {
        BusEvent::MetadataRequestReady { conversation_id, request_id: id } => {
            assert_eq!(conversation_id, o.ctx.conversation_id);
            assert_eq!(id, request_id);
        }
        other => panic!("expected MetadataRequestReady, got {other:?}"),
    }
}

fn drain_bus(o: &mut Oracle) {
    while o.rx.try_recv().is_ok() {}
}

// ─── The metadata ratchet: park, re-emit, settle ─────────────────────────

#[tokio::test]
async fn title_request_parks_the_metadata_ratchet_until_its_response() {
    let mut o = Oracle::new().await;
    let request = title_request(&o).await;

    // Parked ON the request: the cursor stays before it, and every tick
    // re-emits the fulfillment wakeup — the ratchet IS the retry loop (§6).
    for _ in 0..3 {
        let outcome = metadata_tick(&o.ctx, false).await.unwrap();
        assert!(outcome.parked);
        assert!(!outcome.owes_turn);
        assert_eq!(outcome.cursor, 0, "the cursor stays before the request");
        expect_request_wakeup(&mut o, request);
        o.expect_silence();
    }
    assert_eq!(metadata_cursor(&o).await, 0);

    // The response lands: the cursor advances past BOTH rows, in silence.
    let response = title_response(&o).await;
    let outcome = metadata_tick(&o.ctx, false).await.unwrap();
    assert!(!outcome.parked);
    assert!(!outcome.owes_turn, "the metadata frontier never owes a model turn");
    assert_eq!(outcome.cursor, response);
    assert_eq!(metadata_cursor(&o).await, response);
    o.expect_silence();

    // Settled for good: further ticks change nothing and emit nothing.
    let outcome = metadata_tick(&o.ctx, false).await.unwrap();
    assert_eq!(outcome.cursor, response);
    o.expect_silence();
}

/// An unrecognized meta_type parses to the Unknown fail-safe: fully inert,
/// the cursor sails past it.
#[tokio::test]
async fn unknown_meta_type_is_inert_and_confirmed() {
    let mut o = Oracle::new().await;
    let row = o
        .ctx
        .store
        .insert_metadata(o.ctx.conversation_id, "summary_request", None, None)
        .await
        .unwrap();

    let outcome = metadata_tick(&o.ctx, false).await.unwrap();
    assert!(!outcome.parked);
    assert_eq!(outcome.cursor, row);
    o.expect_silence();
}

// ─── The two cursors never interact ──────────────────────────────────────

#[tokio::test]
async fn the_two_cursors_never_interact() {
    let mut o = Oracle::new().await;

    // Interleave appends to BOTH ledgers.
    o.user_text("hi").await;
    let request = title_request(&o).await;
    let reply = o.assistant_text("yo").await;

    // Driving conversation blocks moves ONLY last_processed_block_id.
    let outcome = o.drive().await;
    assert_eq!(outcome.cursor, reply);
    assert_eq!(metadata_cursor(&o).await, 0, "the conversation drive never touches the metadata cursor");
    o.expect_silence();

    // Driving metadata moves ONLY last_processed_metadata_id (here: parks).
    let outcome = metadata_tick(&o.ctx, false).await.unwrap();
    assert!(outcome.parked);
    expect_request_wakeup(&mut o, request);
    assert_eq!(o.cursor().await, reply, "the metadata drive never touches the conversation cursor");

    // More interleaving: the response lands, then another user message.
    let response = title_response(&o).await;
    let user2 = o.user_text("more").await;

    let outcome = metadata_tick(&o.ctx, false).await.unwrap();
    assert_eq!(outcome.cursor, response);
    assert_eq!(o.cursor().await, reply, "conversation cursor still untouched");

    let outcome = o.drive().await;
    assert_eq!(outcome.cursor, user2);
    assert_eq!(metadata_cursor(&o).await, response, "metadata cursor still untouched");
    o.expect_silence();
}

// ─── The fulfillment actor at delivery ───────────────────────────────────

/// The real delivery loop over the mock runtime, with a bare channel as the
/// fulfillment stub pre-cached as the provider — the lazy bind never touches
/// a registry, and the stub's receiver counts stream requests.
struct FulfillmentRig {
    o: Oracle,
    _app: tauri::App<MockRuntime>,
    stub_rx: tokio::sync::mpsc::UnboundedReceiver<ProviderRequest>,
    write_latched: WriteSignal<bool>,
    actor: tokio::task::JoinHandle<()>,
}

impl FulfillmentRig {
    async fn new(latched: bool) -> Self {
        let o = Oracle::new().await;
        let app = tokio::task::spawn_blocking(tauri::test::mock_app).await.unwrap();
        app.manage(o.ctx.store.clone());
        app.manage(Arc::clone(&o.ctx.bus));

        let (stub_tx, stub_rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_latched, write_latched) = create_signal(latched);
        let subscribers_before = o.ctx.bus.receiver_count();
        let actor = tokio::spawn(fulfillment_loop(
            o.ctx.conversation_id,
            app.handle().clone(),
            read_latched,
            Some(stub_tx),
        ));
        while o.ctx.bus.receiver_count() == subscribers_before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Self { o, _app: app, stub_rx, write_latched, actor }
    }

    fn send_wakeup(&self, request_id: i64) {
        self.o.ctx.bus.send(BusEvent::MetadataRequestReady {
            conversation_id: self.o.ctx.conversation_id,
            request_id,
        });
    }

    /// Count the stream requests reaching the stub within the window.
    async fn stream_requests(&mut self, window: Duration) -> usize {
        let deadline = Instant::now() + window;
        let mut count = 0;
        loop {
            match self.stub_rx.try_recv() {
                Ok(ProviderRequest::Stream { .. }) => count += 1,
                Ok(_) => {}
                Err(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(_) => break,
            }
        }
        count
    }
}

impl Drop for FulfillmentRig {
    fn drop(&mut self) {
        self.actor.abort();
    }
}

/// §6 at the fulfillment chokepoint: N re-emitted wakeups for one unanswered
/// request collapse to AT MOST one stream request — the in-flight guard
/// holds while the response is pending, the ledger check is the correctness
/// guard.
#[tokio::test]
async fn duplicate_wakeups_collapse_to_one_stream_request() {
    let mut rig = FulfillmentRig::new(false).await;
    rig.o.user_text("hello").await; // the derivation streams over the conversation blocks
    let request = title_request(&rig.o).await;

    for _ in 0..5 {
        rig.send_wakeup(request);
    }
    assert_eq!(
        rig.stream_requests(Duration::from_millis(300)).await,
        1,
        "five deliveries, one stream request"
    );
}

/// Ledger-keyed idempotency at delivery, independent of the in-flight flag:
/// a stale wakeup for an already-settled request — and one for an id the
/// ledger does not know — dispatch nothing.
#[tokio::test]
async fn stale_wakeup_for_a_settled_request_is_a_no_op() {
    let mut rig = FulfillmentRig::new(false).await;
    rig.o.user_text("hello").await;
    let request = title_request(&rig.o).await;
    title_response(&rig.o).await; // settled before anything was ever in flight

    rig.send_wakeup(request);
    rig.send_wakeup(request + 999);
    assert_eq!(
        rig.stream_requests(Duration::from_millis(150)).await,
        0,
        "the ledger settles stale wakeups, not the in-flight flag"
    );
}

/// §5 end to end on the metadata side: latched, the ratchet drives nothing
/// and the actor DROPS a delivered wakeup (not defers); on unlatch the
/// parked request re-emits and heals to exactly one response flow.
#[tokio::test]
async fn latched_metadata_rests_drops_deliveries_and_heals_on_unlatch() {
    let mut rig = FulfillmentRig::new(true).await;
    rig.o.user_text("hello").await;
    let request = title_request(&rig.o).await;

    // The latched ratchet rests entirely: no drive, no wakeup, no cursor.
    for _ in 0..3 {
        assert!(metadata_tick(&rig.o.ctx, true).await.is_none());
    }
    rig.o.expect_silence();
    assert_eq!(metadata_cursor(&rig.o).await, 0);

    // A wakeup delivered while latched is dropped.
    rig.send_wakeup(request);
    assert_eq!(rig.stream_requests(Duration::from_millis(100)).await, 0);
    drain_bus(&mut rig.o);

    // Unlatch: the tick re-emits, the actor dispatches exactly once.
    rig.write_latched.set(false);
    let outcome = metadata_tick(&rig.o.ctx, false).await.unwrap();
    assert!(outcome.parked);
    expect_request_wakeup(&mut rig.o, request);
    assert_eq!(
        rig.stream_requests(Duration::from_millis(300)).await,
        1,
        "exactly one response flow after unlatch"
    );

    // The response lands: the ratchet settles in silence — nothing further
    // ever reaches the actor.
    let response = title_response(&rig.o).await;
    let outcome = metadata_tick(&rig.o.ctx, false).await.unwrap();
    assert!(!outcome.parked);
    assert_eq!(outcome.cursor, response);
    rig.o.expect_silence();
    assert_eq!(rig.stream_requests(Duration::from_millis(100)).await, 0);
}

// ─── The policy watcher's semantics, pinned ──────────────────────────────

#[tokio::test]
async fn policy_inserts_the_request_once_and_only_when_eligible() {
    let o = Oracle::new().await;
    let store = &o.ctx.store;
    let conv = o.ctx.conversation_id;

    // Empty conversation: no intent.
    policy_tick(store, conv).await;
    assert!(!store.has_metadata(conv, "title_request").await.unwrap());

    // The user spoke but the assistant has not: still no intent.
    let first = o.user_text("hi").await;
    policy_tick(store, conv).await;
    assert!(!store.has_metadata(conv, "title_request").await.unwrap());

    // The assistant spoke: exactly one request, anchored on the first
    // block, inserted once no matter how often the policy re-runs.
    o.assistant_text("hello").await;
    policy_tick(store, conv).await;
    policy_tick(store, conv).await;
    let ledger = store.list_metadata_blocks(conv).await.unwrap();
    let requests: Vec<_> = ledger.iter().filter(|b| b.block_type == "title_request").collect();
    assert_eq!(requests.len(), 1, "the ledger is the once-only guard");
    assert_eq!(requests[0].fields["source_block_id"], Value::from(first));

    // A response present means the flow is complete — no fresh request
    // (regeneration is a future explicit intent, not this policy's).
    store.insert_metadata(conv, "title_response", None, Some("T")).await.unwrap();
    policy_tick(store, conv).await;
    let ledger = store.list_metadata_blocks(conv).await.unwrap();
    assert_eq!(ledger.iter().filter(|b| b.block_type == "title_request").count(), 1);
}

#[tokio::test]
async fn policy_skips_conversations_beyond_the_derivation_window() {
    let o = Oracle::new().await;
    for i in 0..5 {
        o.user_text(&format!("m{i}")).await;
        o.assistant_text("r").await;
    }
    policy_tick(&o.ctx.store, o.ctx.conversation_id).await;
    assert!(
        !o.ctx.store.has_metadata(o.ctx.conversation_id, "title_request").await.unwrap(),
        "past the window the conversation keeps its provisional title"
    );
}
