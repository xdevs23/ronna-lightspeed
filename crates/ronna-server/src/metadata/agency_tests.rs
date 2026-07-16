//! Test group I (docs/block-agency.md §12): the metadata ledger on the
//! generic ratchet — a request parks its OWN ratchet and its response
//! settles it; duplicate/stale fulfillment wakeups collapse at delivery;
//! the conversation cursor and the metadata cursor never interact; the
//! latch rests both the drive and the delivery; the policy watcher's
//! existing semantics are pinned.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::agency::ratchet::oracle::Oracle;
use crate::app_context::AppContext;
use crate::chat::BusEvent;
use crate::llm::ProviderRequest;
use crate::reactivity::{WriteSignal, create_signal};
use crate::tools::ToolRegistry;

use super::{FulfillmentThrottle, fulfillment_loop, metadata_tick, policy_tick};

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

/// The real delivery loop over a plainly-constructed [`AppContext`], with a
/// bare channel as the fulfillment stub pre-cached as the provider — the lazy
/// bind never touches a registry, and the stub's receiver counts stream
/// requests.
struct FulfillmentRig {
    o: Oracle,
    stub_rx: tokio::sync::mpsc::UnboundedReceiver<ProviderRequest>,
    write_latched: WriteSignal<bool>,
    throttle: Arc<FulfillmentThrottle>,
    actor: tokio::task::JoinHandle<()>,
}

impl FulfillmentRig {
    async fn new(latched: bool) -> Self {
        let o = Oracle::new().await;
        let ctx = AppContext::for_test(
            o.ctx.store.clone(),
            Arc::clone(&o.ctx.bus),
            Arc::new(ToolRegistry::new()),
        );

        let (stub_tx, stub_rx) = tokio::sync::mpsc::unbounded_channel();
        let (read_latched, write_latched) = create_signal(latched);
        let throttle = Arc::new(FulfillmentThrottle::new());
        let subscribers_before = o.ctx.bus.receiver_count();
        // The stub provider tx is pre-cached, so the loop's lazy bind never
        // touches the (unresolved) registry Deferred.
        let actor = tokio::spawn(fulfillment_loop(
            o.ctx.conversation_id,
            ctx,
            read_latched,
            Some(stub_tx),
            Arc::clone(&throttle),
        ));
        while o.ctx.bus.receiver_count() == subscribers_before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Self { o, stub_rx, write_latched, throttle, actor }
    }

    fn send_wakeup(&self, request_id: i64) {
        self.o.ctx.bus.send(BusEvent::MetadataRequestReady {
            conversation_id: self.o.ctx.conversation_id,
            request_id,
        });
    }

    /// The next stream request's blocks, awaited up to `window` — panics if
    /// none arrives (the dispatch was expected).
    async fn next_stream_blocks(&mut self, window: Duration) -> Vec<crate::chat::Block> {
        let deadline = Instant::now() + window;
        loop {
            match self.stub_rx.try_recv() {
                Ok(ProviderRequest::Stream { blocks, .. }) => return blocks,
                Ok(_) => {}
                Err(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(_) => panic!("expected a stream request within the window"),
            }
        }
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

// ─── The fulfillment throttle (backoff at delivery) ──────────────────────

/// The schedule itself, deterministic: 1s doubling per consecutive failure
/// to the 60s cap; success resets the streak and the window.
#[test]
fn backoff_schedule_doubles_to_the_cap_and_resets_on_success() {
    let throttle = FulfillmentThrottle::new();
    let expected_secs = [1, 2, 4, 8, 16, 32, 60, 60];
    for (i, secs) in expected_secs.into_iter().enumerate() {
        let (failures, delay) = throttle.record_failure();
        assert_eq!(failures as usize, i + 1);
        assert_eq!(delay, Duration::from_secs(secs), "delay after failure {}", i + 1);
    }
    assert!(throttle.suppressed(), "inside the window after failures");
    assert_eq!(throttle.next_attempt(), 9);

    throttle.record_success();
    assert!(!throttle.suppressed(), "success clears the window");
    assert_eq!(throttle.next_attempt(), 1, "…and the streak");
}

/// Backoff consulted at DELIVERY: wakeups landing inside the window are
/// dropped like latched ones — no stream request goes out no matter how
/// many rapid ticks re-emit — and a success reopens delivery.
#[tokio::test]
async fn wakeups_inside_the_backoff_window_are_dropped() {
    let mut rig = FulfillmentRig::new(false).await;
    rig.o.user_text("hello").await;
    let request = title_request(&rig.o).await;

    rig.throttle.record_failure(); // 1s window opens
    for _ in 0..5 {
        rig.send_wakeup(request);
    }
    assert_eq!(
        rig.stream_requests(Duration::from_millis(150)).await,
        0,
        "every wakeup inside the window is suppressed"
    );

    rig.throttle.record_success();
    rig.send_wakeup(request);
    assert_eq!(
        rig.stream_requests(Duration::from_millis(300)).await,
        1,
        "a cleared throttle dispatches again"
    );
}

/// The failure signal reaches the throttle from the REAL ingestion reader:
/// a provider error opens the window and releases the in-flight flag.
#[tokio::test]
async fn ingestion_error_records_the_failure_and_releases_streaming() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let o = Oracle::new().await;
    let ctx = AppContext::for_test(
        o.ctx.store.clone(),
        Arc::clone(&o.ctx.bus),
        Arc::new(ToolRegistry::new()),
    );

    let throttle = Arc::new(FulfillmentThrottle::new());
    let streaming = Arc::new(AtomicBool::new(true));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let reader = tokio::spawn(super::run_fulfillment_ingestion(
        o.ctx.conversation_id,
        ctx,
        rx,
        Arc::clone(&streaming),
        Arc::clone(&throttle),
    ));

    tx.send(crate::llm::ProviderResponse::Error("404 No endpoints found".into())).unwrap();
    drop(tx);
    reader.await.unwrap();

    assert!(throttle.suppressed(), "the deterministic failure opened the backoff window");
    assert!(!streaming.load(Ordering::Relaxed), "the in-flight flag is released for the retry");
}

/// The title request carries PROSE only: user/assistant text through the
/// projection surface — no tool calls, no tool results, no reasoning, no
/// system rows — plus the trailing instruction. The neutral render of the
/// dispatched blocks contains zero tool parts.
#[tokio::test]
async fn title_request_carries_only_prose() {
    let mut rig = FulfillmentRig::new(false).await;
    let store = rig.o.ctx.store.clone();
    let conv = rig.o.ctx.conversation_id;

    store.insert_system_prompt(conv, "be terse".into()).await.unwrap();
    rig.o.user_text("what is a ratchet?").await;
    store
        .insert_thinking_block_with_content(conv, crate::chat::Role::Assistant, "pondering".into(), None, None, None)
        .await
        .unwrap();
    store
        .insert_tool_call_block(conv, crate::chat::Role::Assistant, "c1".into(), "read_file".into(), "{}".into(), false, None)
        .await
        .unwrap();
    rig.o.result("c1").await;
    rig.o.assistant_text("a one-way advance").await;

    let request = title_request(&rig.o).await;
    rig.send_wakeup(request);

    let blocks = rig.next_stream_blocks(Duration::from_secs(2)).await;
    let types: Vec<&str> = blocks.iter().map(|b| b.block_type.as_str()).collect();
    assert_eq!(
        types,
        vec!["text", "text", "text"],
        "user prose, assistant prose, the instruction — nothing else"
    );

    let messages = crate::llm::render::blocks_to_messages(&blocks);
    assert!(
        messages
            .iter()
            .all(|m| matches!(m.content, crate::llm::types::MessageContent::Text(_))),
        "no message renders as native parts — no tool shapes on the wire"
    );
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
