//! Test groups C and D (docs/block-agency.md §12): cursor × redispatch
//! exactly-once through the REAL tick machinery (ratchet drive AND
//! redispatch walk, many ticks) feeding the REAL runner chokepoint, plus
//! multiple-parked-block ordering and the live-tail parallelism pin — all
//! against a test-only gated tool registered into a test ToolRegistry over
//! the mock Tauri runtime.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;
use tauri::test::MockRuntime;

use crate::agency::ratchet;
use crate::agency::ratchet::oracle::Oracle;
use crate::chat::{ApprovalChoice, Role};
use crate::llm::render::blocks_to_messages;
use crate::turns::{insert_streamed_tool_call, scheduler_tick, submit_approval};

use super::*;

struct GatedProbe {
    executions: Arc<AtomicUsize>,
    decision: GateDecision,
}

#[async_trait::async_trait]
impl ToolHandler<MockRuntime> for GatedProbe {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "gated_probe".into(),
            description: "a test-only gated tool".into(),
            parameters: serde_json::json!({ "type": "object" }),
        }
    }

    fn gated(&self) -> bool {
        true
    }

    async fn gate(&self, _input: &str) -> GateDecision {
        self.decision.clone()
    }

    async fn execute(&self, _input: &str, _ctx: ToolContext<'_, MockRuntime>) -> ToolOutcome {
        self.executions.fetch_add(1, Ordering::SeqCst);
        ToolOutcome::Done("cleared".into())
    }
}

struct GateRig {
    o: Oracle,
    app: tauri::App<MockRuntime>,
    registry: ToolRegistry<MockRuntime>,
    executions: Arc<AtomicUsize>,
}

impl GateRig {
    async fn with_gate(decision: GateDecision) -> Self {
        let executions = Arc::new(AtomicUsize::new(0));
        let mut registry = ToolRegistry::new();
        registry.register(
            "gated_probe",
            GatedProbe { executions: Arc::clone(&executions), decision },
        );
        let app = tokio::task::spawn_blocking(tauri::test::mock_app).await.unwrap();
        Self { o: Oracle::new().await, app, registry, executions }
    }

    async fn new() -> Self {
        Self::with_gate(GateDecision::Defer).await
    }

    fn conv(&self) -> i64 {
        self.o.ctx.conversation_id
    }

    fn store(&self) -> &Store {
        &self.o.ctx.store
    }

    fn executions(&self) -> usize {
        self.executions.load(Ordering::SeqCst)
    }

    async fn tick(&self) -> ratchet::Outcome {
        tick(&self.o).await
    }

    /// Feed every pending wakeup to the REAL runner chokepoint. Returns how
    /// many wakeups were consumed.
    async fn pump(&mut self) -> usize {
        let mut consumed = 0;
        while let Ok(event) = self.o.rx.try_recv() {
            if let BusEvent::ToolCallReady { conversation_id, tool_call_id } = event {
                assert_eq!(conversation_id, self.conv());
                execute_ready_call(
                    conversation_id,
                    &tool_call_id,
                    &self.o.ctx.store,
                    &self.registry,
                    self.app.handle(),
                )
                .await;
                consumed += 1;
            }
        }
        consumed
    }

    async fn blocks_of(&self, block_type: &str) -> Vec<Block> {
        self.store()
            .list_blocks(self.conv())
            .await
            .unwrap()
            .into_iter()
            .filter(|b| b.block_type == block_type)
            .collect()
    }

    async fn ledger_ids(&self) -> Vec<i64> {
        self.o.ledger_ids().await
    }

    /// Insert a gated call through the live-tail path, unlatched.
    async fn live_call(&self, tool_call_id: &str) -> i64 {
        insert_streamed_tool_call(
            &self.o.ctx,
            &self.registry,
            false,
            tool_call_id.into(),
            "gated_probe".into(),
            "{}".into(),
            None,
        )
        .await
        .unwrap()
    }

    /// User text + a gated call via the live-tail path, one tick + pump —
    /// the deferring gate appends exactly one approval request. Returns
    /// (call block id, request block id).
    async fn deferred_call(&mut self, tool_call_id: &str) -> (i64, i64) {
        self.o.user_text("go").await;
        let call = self.live_call(tool_call_id).await;
        self.tick().await;
        self.pump().await;
        let requests = self.blocks_of("approval_request").await;
        assert_eq!(requests.len(), 1, "the gate deferred exactly one request");
        assert_eq!(requests[0].fields["for_block_id"], Value::from(call));
        (call, requests[0].id)
    }
}

async fn tick(o: &Oracle) -> ratchet::Outcome {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    scheduler_tick(&o.ctx, false, &tx).await.expect("unlatched tick drives")
}

fn drain(rx: &mut tokio::sync::broadcast::Receiver<BusEvent>) -> Vec<String> {
    let mut ids = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let BusEvent::ToolCallReady { tool_call_id, .. } = event {
            ids.push(tool_call_id);
        }
    }
    ids
}

// ─── C. Cursor × redispatch exactly-once ─────────────────────────────────

/// The full gated flow: many real ticks emit MANY wakeups (live-tail +
/// cursor re-drives + walk unwinds — assert ≥2 observed) and the runner's
/// ledger idempotency collapses them into EXACTLY one body execution after
/// the approval — proving the idempotency, not a lucky single wakeup.
#[tokio::test]
async fn gated_flow_executes_exactly_once_after_approval() {
    let mut rig = GateRig::new().await;
    rig.o.user_text("go").await;
    let call = rig.live_call("cg-approve").await;

    let mut wakeups = 0;
    for _ in 0..3 {
        let outcome = rig.tick().await;
        assert!(outcome.parked, "the gated call parks the cursor");
        assert!(!outcome.owes_turn, "no turn fires while clearance is pending");
        wakeups += rig.pump().await;
    }
    assert_eq!(rig.executions(), 0, "no execution before the decision");
    let requests = rig.blocks_of("approval_request").await;
    assert_eq!(requests.len(), 1, "re-received wakeups append nothing");
    assert_eq!(requests[0].fields["for_block_id"], Value::from(call));

    submit_approval(rig.store(), rig.conv(), requests[0].id, ApprovalChoice::Approved, None, None)
        .await
        .unwrap();

    for _ in 0..3 {
        rig.tick().await;
        wakeups += rig.pump().await;
    }
    assert!(wakeups >= 2, "multiple triggers actually fired (got {wakeups})");
    assert_eq!(rig.executions(), 1, "the body ran EXACTLY once");
    assert_eq!(rig.blocks_of("tool_result").await.len(), 1);

    let outcome = rig.tick().await;
    assert!(outcome.owes_turn, "the drained frontier owes one turn against the result");
    assert!(!outcome.parked);
}

/// Deny path: many ticks, ZERO executions, exactly one tool error carrying
/// who denied and why — and the error tail hands the model its re-plan turn.
#[tokio::test]
async fn denied_call_never_executes_and_carries_the_reason() {
    let mut rig = GateRig::new().await;
    let (_call, request) = rig.deferred_call("cg-deny").await;

    submit_approval(
        rig.store(),
        rig.conv(),
        request,
        ApprovalChoice::Denied,
        None,
        Some("too spicy".into()),
    )
    .await
    .unwrap();

    for _ in 0..4 {
        rig.tick().await;
        rig.pump().await;
    }
    assert_eq!(rig.executions(), 0, "a denied body NEVER runs");
    let errors = rig.blocks_of("tool_error").await;
    assert_eq!(errors.len(), 1, "exactly one tool error resolves the call");
    let text = errors[0].fields["error"].as_str().unwrap();
    assert!(text.contains("The user denied this action"), "who is named: {text}");
    assert!(text.contains("too spicy"), "the reason is carried: {text}");

    let outcome = rig.tick().await;
    assert!(outcome.owes_turn, "the model re-plans off the error tail");
}

/// Crash AFTER the body ran: cursor reset to 0, in-flight wakeups lost, the
/// walk stateless by construction — the replay re-derives everything and
/// never re-executes, appending nothing.
#[tokio::test]
async fn crash_replay_never_re_executes_a_completed_body() {
    let mut rig = GateRig::new().await;
    let (_call, request) = rig.deferred_call("cg-crash").await;
    submit_approval(rig.store(), rig.conv(), request, ApprovalChoice::Approved, None, None)
        .await
        .unwrap();
    rig.tick().await;
    rig.pump().await;
    assert_eq!(rig.executions(), 1);
    let snapshot = rig.ledger_ids().await;

    rig.store().update_cursor(rig.conv(), 0).await.unwrap();
    while rig.o.rx.try_recv().is_ok() {}

    for _ in 0..3 {
        rig.tick().await;
        rig.pump().await;
    }
    assert_eq!(rig.executions(), 1, "replay never re-runs the body");
    assert_eq!(rig.ledger_ids().await, snapshot, "replay appends nothing");
}

/// Crash BETWEEN approval and execution: the pending wakeups die with the
/// process, the cursor resets — the re-drive re-emits and the approved body
/// recovers to exactly one run.
#[tokio::test]
async fn crash_between_approval_and_execution_recovers_to_one_run() {
    let mut rig = GateRig::new().await;
    let (_call, request) = rig.deferred_call("cg-resume").await;
    submit_approval(rig.store(), rig.conv(), request, ApprovalChoice::Approved, None, None)
        .await
        .unwrap();

    rig.store().update_cursor(rig.conv(), 0).await.unwrap();
    while rig.o.rx.try_recv().is_ok() {}

    for _ in 0..3 {
        rig.tick().await;
        rig.pump().await;
    }
    assert_eq!(rig.executions(), 1, "the re-emitted wakeup recovers exactly one run");
    assert_eq!(rig.blocks_of("tool_result").await.len(), 1);
}

/// The id-keyed regression trap: an UNRELATED result landing after the
/// decision must not close the approve route — a by-kind "a result
/// followed" match would wrongly settle it and strand the approved body.
#[tokio::test]
async fn unrelated_result_after_the_decision_does_not_close_the_approve_route() {
    let mut rig = GateRig::new().await;
    let (_call, request) = rig.deferred_call("cg-trap").await;
    submit_approval(rig.store(), rig.conv(), request, ApprovalChoice::Approved, None, None)
        .await
        .unwrap();
    rig.o.result("some-other-call").await;

    for _ in 0..3 {
        rig.tick().await;
        rig.pump().await;
    }
    assert_eq!(rig.executions(), 1, "the approved body still ran");
    let results = rig.blocks_of("tool_result").await;
    assert!(
        results.iter().any(|b| b.fields["tool_call_id"] == Value::from("cg-trap")),
        "the call's OWN result landed"
    );
}

/// Double-submit race: the second decision write fails cleanly — exactly
/// one decision block, and the losing denial's error never lands.
#[tokio::test]
async fn double_submit_loses_cleanly_with_exactly_one_decision() {
    let mut rig = GateRig::new().await;
    let (_call, request) = rig.deferred_call("cg-race").await;

    submit_approval(rig.store(), rig.conv(), request, ApprovalChoice::Approved, None, None)
        .await
        .unwrap();
    let lost = submit_approval(
        rig.store(),
        rig.conv(),
        request,
        ApprovalChoice::Denied,
        None,
        Some("wait, no".into()),
    )
    .await;
    assert!(lost.is_err(), "the loser gets a clean error");

    let decisions = rig.blocks_of("approval_decision").await;
    assert_eq!(decisions.len(), 1, "exactly one decision block");
    assert_eq!(decisions[0].fields["decision"], Value::from("approved"));
    assert!(rig.blocks_of("tool_error").await.is_empty(), "the losing denial's error never lands");
}

/// A conditionally-gated tool whose gate proceeds runs immediately, with no
/// request in the ledger (§7 item 4: no request → not deferred → not held).
#[tokio::test]
async fn conditionally_gated_proceed_runs_without_a_request() {
    let mut rig = GateRig::with_gate(GateDecision::Proceed).await;
    rig.o.user_text("go").await;
    rig.live_call("cg-waived").await;
    rig.tick().await;
    rig.pump().await;
    assert_eq!(rig.executions(), 1);
    assert!(rig.blocks_of("approval_request").await.is_empty(), "a waiving gate defers nothing");
}

/// A refusing gate resolves the call with the refusal reason — the body
/// never runs and nothing waits on a human.
#[tokio::test]
async fn gate_refusal_records_the_reason_and_skips_the_body() {
    let mut rig =
        GateRig::with_gate(GateDecision::Refuse { reason: "forbidden in this sandbox".into() })
            .await;
    rig.o.user_text("go").await;
    rig.live_call("cg-refused").await;
    rig.tick().await;
    rig.pump().await;
    assert_eq!(rig.executions(), 0);
    let errors = rig.blocks_of("tool_error").await;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].fields["error"], Value::from("forbidden in this sandbox"));
    assert!(rig.blocks_of("approval_request").await.is_empty());
}

/// The request/decision blocks never reach the model: the neutral messages
/// are identical with and without the approval blocks — no content, no
/// message boundary, no empty user message leaking that permission was
/// asked or decided.
#[tokio::test]
async fn approval_blocks_never_reach_the_model() {
    let mut rig = GateRig::new().await;
    let (_call, request) = rig.deferred_call("cg-render").await;

    let ledger = rig.store().list_blocks(rig.conv()).await.unwrap();
    assert_model_view_ignores_approvals(&ledger);

    submit_approval(rig.store(), rig.conv(), request, ApprovalChoice::Approved, None, None)
        .await
        .unwrap();
    rig.tick().await;
    rig.pump().await;

    let ledger = rig.store().list_blocks(rig.conv()).await.unwrap();
    assert!(ledger.iter().any(|b| b.block_type == "approval_decision"));
    assert!(ledger.iter().any(|b| b.block_type == "tool_result"));
    assert_model_view_ignores_approvals(&ledger);
}

fn assert_model_view_ignores_approvals(ledger: &[Block]) {
    let stripped: Vec<Block> = ledger
        .iter()
        .filter(|b| !matches!(b.block_type.as_str(), "approval_request" | "approval_decision"))
        .cloned()
        .collect();
    let with = serde_json::to_value(blocks_to_messages(ledger)).unwrap();
    let without = serde_json::to_value(blocks_to_messages(&stripped)).unwrap();
    assert_eq!(with, without, "the model's view is identical with or without approval blocks");
}

// ─── D. Multiple parked blocks ───────────────────────────────────────────

/// The cursor parks on the FIRST unresolved call: the second is not driven
/// BY THE CURSOR while the first dangles, and is driven once it resolves.
#[tokio::test]
async fn cursor_drives_the_second_call_only_after_the_first_resolves() {
    let mut o = Oracle::new().await;
    o.user_text("two").await;
    o.call("d1-first").await;
    o.call("d1-second").await;

    tick(&o).await;
    assert_eq!(drain(&mut o.rx), vec!["d1-first"]);
    tick(&o).await;
    assert_eq!(
        drain(&mut o.rx),
        vec!["d1-first"],
        "the second call is never driven by the cursor while the first dangles"
    );

    o.result("d1-first").await;
    tick(&o).await;
    assert_eq!(
        drain(&mut o.rx),
        vec!["d1-second"],
        "the resolved first lets the cursor advance and drive the second"
    );
}

/// The never-done-first starvation contract (§3), asserted explicitly at
/// ratchet level: a block with no completion path parks the cursor forever
/// and starves everything behind it — documented, tested, not a surprise.
#[tokio::test]
async fn never_done_first_call_starves_everything_behind_it() {
    let mut o = Oracle::new().await;
    let user = o.user_text("go").await;
    o.call("d2-stuck").await;
    o.user_text("hello? anyone?").await;

    for _ in 0..5 {
        let outcome = tick(&o).await;
        assert!(outcome.parked);
        assert!(!outcome.owes_turn, "the model-owed tail behind the park never fires");
        assert_eq!(outcome.cursor, user, "the cursor never passes the stuck call");
        assert_eq!(drain(&mut o.rx), vec!["d2-stuck"]);
    }
}

/// PARALLELISM: two sibling calls inserted via the live-tail path both emit
/// wakeups BEFORE either resolves and before any tick — the test that fails
/// if the live-tail drive is ever removed (the cursor alone parks on the
/// first sibling and would never emit the second's wakeup).
#[tokio::test]
async fn live_tail_siblings_emit_wakeups_before_either_resolves() {
    let registry = ToolRegistry::<MockRuntime>::new();
    let mut o = Oracle::new().await;
    o.user_text("fan out").await;
    insert_streamed_tool_call(&o.ctx, &registry, false, "d3-sib1".into(), "read_file".into(), "{}".into(), None)
        .await
        .unwrap();
    insert_streamed_tool_call(&o.ctx, &registry, false, "d3-sib2".into(), "read_file".into(), "{}".into(), None)
        .await
        .unwrap();

    o.expect_wakeup("d3-sib1");
    o.expect_wakeup("d3-sib2");
    o.expect_silence();
}

/// The coverage gap the audit traced by hand: TWO gated calls, both
/// approved in one burst. The cursor (parked on the earlier call) and the
/// redispatch walk (anchored on the later decision) each carry one wakeup,
/// the runner's ledger idempotency keeps each body at exactly one run, and
/// ONE turn fires only after both results land.
#[tokio::test]
async fn two_gated_calls_approved_in_one_burst_execute_once_each_then_one_turn() {
    let mut rig = GateRig::new().await;
    rig.o.user_text("fan out").await;
    let c1 = rig.live_call("burst-1").await;
    let c2 = rig.live_call("burst-2").await;
    rig.tick().await;
    rig.pump().await; // both live-tail wakeups defer — two requests, no bodies
    assert_eq!(rig.executions(), 0);
    let requests = rig.blocks_of("approval_request").await;
    assert_eq!(requests.len(), 2, "one request per call");
    let request_for = |call: i64| {
        requests
            .iter()
            .find(|r| r.fields["for_block_id"] == Value::from(call))
            .expect("a request covers the call")
            .id
    };

    // One burst: both decisions land back-to-back before any tick runs.
    submit_approval(rig.store(), rig.conv(), request_for(c1), ApprovalChoice::Approved, None, None)
        .await
        .unwrap();
    submit_approval(rig.store(), rig.conv(), request_for(c2), ApprovalChoice::Approved, None, None)
        .await
        .unwrap();

    for _ in 0..4 {
        let outcome = rig.tick().await;
        if rig.blocks_of("tool_result").await.len() < 2 {
            assert!(!outcome.owes_turn, "no turn fires before both results land");
        }
        rig.pump().await;
    }
    assert_eq!(rig.executions(), 2, "each body ran exactly once");
    let results = rig.blocks_of("tool_result").await;
    assert_eq!(results.len(), 2);
    for id in ["burst-1", "burst-2"] {
        assert_eq!(
            results.iter().filter(|b| b.fields["tool_call_id"] == Value::from(id)).count(),
            1,
            "{id} resolved exactly once"
        );
    }

    let outcome = rig.tick().await;
    assert!(outcome.owes_turn, "exactly one turn against both results");
    assert!(!outcome.parked);
}

/// §5's accepted consequence, end to end: an interrupt races the mid-stream
/// insert and leaves a dangling call; it stays dangling WHILE latched (ticks
/// rest entirely — no drive, no walk, no signal, no execution); after the
/// unlatch (a user message — user intent is what resumes the world) the
/// ratchet re-drives it, the body executes, the result lands, and exactly
/// one turn fires against the settled ledger.
#[tokio::test]
async fn dangling_call_stays_dangling_while_latched_and_heals_on_unlatch() {
    let mut rig = GateRig::with_gate(GateDecision::Proceed).await;
    rig.o.user_text("go").await;
    insert_streamed_tool_call(
        &rig.o.ctx,
        &rig.registry,
        true, // the interrupt won the race — recorded, not driven
        "heal".into(),
        "gated_probe".into(),
        "{}".into(),
        None,
    )
    .await
    .unwrap();
    rig.o.status("interrupted").await;
    rig.o.expect_silence();

    let (blocks_ready, mut blocks_ready_rx) = tokio::sync::mpsc::unbounded_channel();
    for _ in 0..3 {
        assert_eq!(
            scheduler_tick(&rig.o.ctx, true, &blocks_ready).await,
            None,
            "latched ticks rest entirely"
        );
    }
    rig.o.expect_silence();
    assert_eq!(rig.executions(), 0, "the dangle stays dangling while latched");
    assert_eq!(rig.o.cursor().await, 0, "the cursor never moves while latched");

    // The unlatch: the user's message lands and ticks resume.
    rig.o.user_text("continue").await;
    let outcome = scheduler_tick(&rig.o.ctx, false, &blocks_ready).await.unwrap();
    assert!(outcome.parked, "the ratchet parks on the dangle and re-emits");
    assert!(blocks_ready_rx.try_recv().is_err(), "no turn while the call dangles");
    rig.pump().await;
    assert_eq!(rig.executions(), 1, "the body executes exactly once after unlatch");

    let outcome = scheduler_tick(&rig.o.ctx, false, &blocks_ready).await.unwrap();
    assert!(outcome.owes_turn && !outcome.parked);
    assert!(blocks_ready_rx.try_recv().is_ok(), "one turn fires against the settled ledger");
    assert!(blocks_ready_rx.try_recv().is_err(), "…and only one");
}

/// §5 at the runner: a wakeup DELIVERED while latched is dropped, not
/// deferred — after unlatch the dropped call stays unresolved (the
/// ratchet's re-emit is the recovery, never a runner-side queue), while a
/// fresh post-unlatch wakeup executes normally.
#[tokio::test]
async fn latched_runner_drops_a_delivered_wakeup() {
    let executions = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    registry.register(
        "gated_probe",
        GatedProbe { executions: Arc::clone(&executions), decision: GateDecision::Proceed },
    );
    let app = tokio::task::spawn_blocking(tauri::test::mock_app).await.unwrap();
    let o = Oracle::new().await;
    app.manage(o.ctx.store.clone());
    app.manage(Arc::clone(&o.ctx.bus));
    app.manage(registry);

    let conv = o.ctx.conversation_id;
    let (latched, write_latched) = crate::reactivity::create_signal(true);
    let subscribers_before = o.ctx.bus.receiver_count();
    let executor = tokio::spawn(run_executor(conv, app.handle().clone(), latched));
    while o.ctx.bus.receiver_count() == subscribers_before {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    let insert = |id: &str| {
        o.ctx.store.insert_tool_call_block(
            conv,
            Role::Assistant,
            id.into(),
            "gated_probe".into(),
            "{}".into(),
            false,
            None,
        )
    };
    insert("dropped").await.unwrap();
    o.ctx.bus.send(BusEvent::ToolCallReady { conversation_id: conv, tool_call_id: "dropped".into() });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(executions.load(Ordering::SeqCst), 0, "the latched wakeup is dropped");

    write_latched.set(false);
    insert("after-unlatch").await.unwrap();
    o.ctx.bus.send(BusEvent::ToolCallReady {
        conversation_id: conv,
        tool_call_id: "after-unlatch".into(),
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while executions.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    // The fresh wakeup ran — the executor was alive and subscribed all
    // along, so the latched one was truly dropped, not deferred.
    assert_eq!(executions.load(Ordering::SeqCst), 1, "only the post-unlatch wakeup ran");
    let results: Vec<Block> = o
        .ctx
        .store
        .list_blocks(conv)
        .await
        .unwrap()
        .into_iter()
        .filter(|b| b.block_type == "tool_result")
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].fields["tool_call_id"], Value::from("after-unlatch"));
    executor.abort();
}

// ─── The interactive stamp (§2.2) ────────────────────────────────────────

struct InteractiveProbe;

#[async_trait::async_trait]
impl ToolHandler<MockRuntime> for InteractiveProbe {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ask_human".into(),
            description: "a test-only interactive tool".into(),
            parameters: serde_json::json!({ "type": "object" }),
        }
    }

    fn interactive(&self) -> bool {
        true
    }

    async fn execute(&self, _input: &str, _ctx: ToolContext<'_, MockRuntime>) -> ToolOutcome {
        ToolOutcome::Error("an interactive call is the human's — the system never executes it".into())
    }
}

/// §2.2: `interactive` is stamped at insert, read off the tool definition by
/// the one seam with registry access — the block then answers Awaiting::User
/// from its own data on replay: no wakeup at insert, no cursor park, no
/// model turn, and the frontier publishes the human's ask.
#[tokio::test]
async fn interactive_stamp_lands_at_insert_from_the_registry() {
    let mut registry = ToolRegistry::new();
    registry.register("ask_human", InteractiveProbe);
    let mut o = Oracle::new().await;
    o.user_text("go").await;
    let call = insert_streamed_tool_call(
        &o.ctx,
        &registry,
        false,
        "iv-1".into(),
        "ask_human".into(),
        "{}".into(),
        None,
    )
    .await
    .unwrap();

    o.expect_silence(); // an interactive call emits no wakeup — the human owes the reply
    let block = o.ctx.store.find_block(call).await.unwrap().unwrap();
    assert_eq!(block.fields["interactive"], Value::from(true), "stamped through the real write path");

    let outcome = o.drive().await;
    assert!(!outcome.parked, "an interactive call never parks the cursor");
    assert!(!outcome.owes_turn, "and never green-lights a model turn");
    assert_eq!(
        outcome.awaiting,
        Some(crate::agency::Awaiting::User),
        "the frontier publishes the human's ask"
    );
}
