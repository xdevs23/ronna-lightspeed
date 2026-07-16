//! Test groups B, E, F, H (docs/block-agency.md §12): the parallel-call
//! stall regression, cursor persistence ordering, frontier gate shapes, and
//! fork cursor initialization — all through the frontier oracle, off the
//! reactive stack. Group G lives with the scheduler in turns.rs.

use crate::chat::InputBlock;
use crate::store::conversations::{Continuation, ModelOverride};

use super::ratchet::oracle::Oracle;

// ─── B. The parallel-call stall regression (the flagship) ───────────────

/// Three parallel calls; results land staggered LATER-IDS-FIRST. Any
/// backward/latest-oriented read green-lights a turn off c3's result while
/// c1 dangles (§4); the frontier gate cannot express that state.
#[tokio::test]
async fn staggered_later_results_never_fire_while_the_earliest_dangles() {
    let mut o = Oracle::new().await;
    let user = o.user_text("run three things").await;
    let c1 = o.call("c1").await;
    o.call("c2").await;
    o.call("c3").await;

    // All three dangle: parked ON c1, cursor confirmed only up to the user
    // block, no turn owed.
    let outcome = o.drive().await;
    assert!(!outcome.owes_turn);
    assert!(outcome.parked);
    assert_eq!(outcome.cursor, user, "cursor parks at/before the dangling c1");
    o.expect_wakeup("c1");
    o.expect_silence();

    // c3 and c2 land — the tail now awaits the model, but the gate must not
    // fire: c1 still dangles, the cursor never reaches the tail. The parked
    // re-drive re-emits c1's wakeup (the ratchet IS the retry loop).
    o.result("c3").await;
    o.result("c2").await;
    let outcome = o.drive().await;
    assert!(!outcome.owes_turn, "a later sibling's result must not green-light the turn");
    assert!(outcome.parked);
    assert_eq!(outcome.cursor, user);
    o.expect_wakeup("c1");
    o.expect_silence();

    // The final result lands → exactly ONE turn owed against all three.
    let r1 = o.result("c1").await;
    let outcome = o.drive().await;
    assert!(outcome.owes_turn);
    assert!(!outcome.parked);
    assert_eq!(outcome.cursor, r1);
    o.expect_silence();
    let _ = c1;

    // The assistant's reply closes the gate again.
    o.assistant_text("done").await;
    let outcome = o.drive().await;
    assert!(!outcome.owes_turn);
    assert!(!outcome.parked);
}

#[tokio::test]
async fn in_order_resolution_first_result_alone_does_not_fire() {
    let mut o = Oracle::new().await;
    o.user_text("two calls").await;
    let c1 = o.call("c1").await;
    o.call("c2").await;

    o.drive().await;
    o.expect_wakeup("c1");

    // c1's result lands — the drive confirms c1 and parks on c2 (the
    // result itself sits beyond the park, unreachable this drive).
    o.result("c1").await;
    let outcome = o.drive().await;
    assert!(!outcome.owes_turn, "the first result alone must not fire");
    assert!(outcome.parked);
    assert_eq!(outcome.cursor, c1, "cursor confirmed the resolved c1");
    o.expect_wakeup("c2");
    o.expect_silence();

    let r2 = o.result("c2").await;
    let outcome = o.drive().await;
    assert!(outcome.owes_turn);
    assert_eq!(outcome.cursor, r2);
}

#[tokio::test]
async fn single_call_parks_then_fires_on_its_result() {
    let mut o = Oracle::new().await;
    o.user_text("one call").await;
    o.call("c1").await;

    let outcome = o.drive().await;
    assert!(!outcome.owes_turn);
    assert!(outcome.parked);
    o.expect_wakeup("c1");

    let r1 = o.result("c1").await;
    let outcome = o.drive().await;
    assert!(outcome.owes_turn);
    assert!(!outcome.parked);
    assert_eq!(outcome.cursor, r1);
    o.expect_silence();
}

// ─── E. Cursor persistence ordering ──────────────────────────────────────

/// The §3.1 crash window: run()'s awaited block persisted but the cursor
/// did not. The inclusive re-drive re-runs idempotent, now-done blocks —
/// nothing duplicates, the cursor catches up.
#[tokio::test]
async fn crash_behind_a_persisted_block_re_drives_without_duplicating() {
    let mut o = Oracle::new().await;
    let user = o.user_text("hi").await;
    o.call("c1").await;
    o.drive().await;
    o.expect_wakeup("c1");

    // The result lands (the out-of-band completion); the cursor is still
    // behind it — exactly the crash-window shape.
    let r1 = o.result("c1").await;
    assert_eq!(o.cursor().await, user);
    let before = o.ledger_ids().await;

    let outcome = o.drive().await;
    assert_eq!(o.ledger_ids().await, before, "re-drive appends nothing");
    assert_eq!(outcome.cursor, r1, "cursor caught up to the tail");
    assert!(outcome.owes_turn);
    o.expect_silence();
}

#[tokio::test]
async fn full_ledger_inclusive_redrive_repeated_changes_nothing() {
    let mut o = Oracle::new().await;
    o.user_text("hi").await;
    o.call("c1").await;
    o.result("c1").await;
    let tail = o.assistant_text("done").await;

    let mut outcomes = Vec::new();
    for _ in 0..3 {
        // Reset to 0 each sweep — the whole ledger re-drives inclusively.
        o.ctx.store.update_cursor(o.ctx.conversation_id, 0).await.unwrap();
        let before = o.ledger_ids().await;
        let outcome = o.drive().await;
        assert_eq!(o.ledger_ids().await, before);
        outcomes.push(outcome);
    }
    assert!(outcomes.iter().all(|out| *out == outcomes[0]));
    assert_eq!(outcomes[0].cursor, tail);
    assert!(!outcomes[0].owes_turn, "assistant tail rests");
    o.expect_silence();
}

/// A pre-v12 conversation carries cursor 0 — the drive re-derives the whole
/// ledger from the start and lands on the correct frontier.
#[tokio::test]
async fn legacy_cursor_zero_re_derives_cleanly() {
    let mut o = Oracle::new().await;
    o.user_text("hi").await;
    o.call("c1").await;
    o.result("c1").await;
    o.assistant_text("done").await;
    let user2 = o.user_text("and now?").await;

    assert_eq!(o.cursor().await, 0);
    let outcome = o.drive().await;
    assert!(outcome.owes_turn);
    assert!(!outcome.parked);
    assert_eq!(outcome.cursor, user2);
    o.expect_silence();
}

/// A stale anchor (its block gone from the ledger — e.g. a cleaned-up
/// streaming partial) re-derives from the start instead of failing.
#[tokio::test]
async fn stale_anchor_re_derives_from_the_start() {
    let mut o = Oracle::new().await;
    let user = o.user_text("hi").await;

    o.ctx.store.update_cursor(o.ctx.conversation_id, 999_999).await.unwrap();
    let outcome = o.drive().await;
    assert_eq!(outcome.cursor, user);
    assert!(outcome.owes_turn);
    o.expect_silence();
}

// ─── F. Frontier gate shapes ─────────────────────────────────────────────

#[tokio::test]
async fn user_text_tail_fires() {
    let o = Oracle::new().await;
    let user = o.user_text("hello").await;
    let outcome = o.drive().await;
    assert!(outcome.owes_turn);
    assert!(!outcome.parked);
    assert_eq!(outcome.cursor, user);
}

/// A date_marker is agency-inert (docs/block-agency.md §2.2): inserted by
/// the REAL user-append transaction BEFORE the message, the ratchet sails
/// past it in silence — the cursor drains to the user tail and the turn
/// fires exactly as without it.
#[tokio::test]
async fn the_ratchet_sails_past_a_date_marker() {
    let mut o = Oracle::new().await;
    let ids = o
        .ctx
        .store
        .insert_user_blocks(o.ctx.conversation_id, vec![InputBlock::Text { content: "hi".into() }])
        .await
        .unwrap();

    let ledger = o.ctx.store.list_blocks(o.ctx.conversation_id).await.unwrap();
    assert_eq!(ledger[0].block_type, "date_marker", "the marker precedes the message");

    let outcome = o.drive().await;
    assert!(outcome.owes_turn, "the marker never masks the owed turn");
    assert!(!outcome.parked, "…and never parks the cursor");
    assert_eq!(outcome.cursor, ids[0], "the cursor drained past the marker to the tail");
    o.expect_silence();
}

#[tokio::test]
async fn assistant_text_tail_rests() {
    let o = Oracle::new().await;
    o.user_text("hello").await;
    let tail = o.assistant_text("hi").await;
    let outcome = o.drive().await;
    assert!(!outcome.owes_turn);
    assert!(!outcome.parked);
    assert_eq!(outcome.cursor, tail);
}

#[tokio::test]
async fn interrupted_status_tail_caps_the_frontier() {
    let o = Oracle::new().await;
    o.user_text("hello").await;
    let tail = o.status("interrupted").await;
    let outcome = o.drive().await;
    assert!(!outcome.owes_turn, "no turn fires past a status cap");
    assert!(!outcome.parked, "the cap is cursor-inert — nothing is owed");
    assert_eq!(outcome.cursor, tail);
}

/// After an interrupt's status cap, a following user message re-opens the
/// gate — the cap parks nothing, it just isn't model-owed.
#[tokio::test]
async fn user_message_after_a_status_cap_fires_again() {
    let o = Oracle::new().await;
    o.user_text("hello").await;
    o.status("interrupted").await;
    assert!(!o.drive().await.owes_turn);

    let user = o.user_text("continue").await;
    let outcome = o.drive().await;
    assert!(outcome.owes_turn);
    assert_eq!(outcome.cursor, user);
}

/// F (§12): an approval-request tail rests — awaiting the `None` variant
/// parks the turn axis without parking the cursor. (The covered call here
/// is already resolved so only the tail's own ask is in play.)
#[tokio::test]
async fn approval_request_tail_rests() {
    let mut o = Oracle::new().await;
    o.user_text("go").await;
    let call = o.call("c1").await;
    o.result("c1").await;
    let request = o
        .ctx
        .store
        .insert_approval_request_block(o.ctx.conversation_id, call)
        .await
        .unwrap();

    let outcome = o.drive().await;
    assert!(!outcome.owes_turn, "a tail awaiting a human's UI action never fires a turn");
    assert!(!outcome.parked, "the request is cursor-inert");
    assert_eq!(outcome.cursor, request);
    o.expect_silence();
}

#[tokio::test]
async fn empty_ledger_rests() {
    let o = Oracle::new().await;
    let outcome = o.drive().await;
    assert_eq!(
        outcome,
        super::ratchet::Outcome { cursor: 0, owes_turn: false, parked: false, awaiting: None }
    );
}

/// The gate reads the tail ONLY once the cursor drains: a model-owed tail
/// behind a dangling call must not fire until the call resolves.
#[tokio::test]
async fn model_owed_tail_behind_a_dangling_call_waits_for_the_drain() {
    let mut o = Oracle::new().await;
    o.user_text("go").await;
    o.call("c1").await;
    o.result("other").await; // model-owed tail, but for an unrelated call

    let outcome = o.drive().await;
    assert!(!outcome.owes_turn, "the tail is model-owed but the cursor never reached it");
    assert!(outcome.parked);
    o.expect_wakeup("c1");

    let r1 = o.result("c1").await;
    let outcome = o.drive().await;
    assert!(outcome.owes_turn);
    assert_eq!(outcome.cursor, r1);
    o.expect_silence();
}

/// A mid-ledger model-owed block behind a LATER dangling call does not fire
/// a turn — and does not mask the later call's system work either.
#[tokio::test]
async fn mid_ledger_model_owed_block_behind_later_dangling_call_does_not_fire() {
    let mut o = Oracle::new().await;
    o.user_text("go").await;
    o.call("c1").await;
    let r1 = o.result("c1").await;
    o.call("c2").await;

    let outcome = o.drive().await;
    assert!(!outcome.owes_turn);
    assert!(outcome.parked);
    assert_eq!(outcome.cursor, r1, "cursor confirmed the resolved pair, parked on c2");
    o.expect_wakeup("c2");
    o.expect_silence();
}

// ─── H. Forks ────────────────────────────────────────────────────────────

/// A source with fully-driven history: user → resolved call → reply → user.
async fn driven_source() -> (Oracle, i64) {
    let mut o = Oracle::new().await;
    o.user_text("first").await;
    o.call("c1").await;
    o.drive().await;
    o.expect_wakeup("c1");
    o.result("c1").await;
    o.drive().await;
    o.assistant_text("answer").await;
    let anchor = o
        .ctx
        .store
        .insert_user_blocks(o.ctx.conversation_id, vec![InputBlock::Text { content: "again".into() }])
        .await
        .unwrap()[0];
    let outcome = o.drive().await;
    assert!(outcome.owes_turn);
    o.expect_silence();
    (o, anchor)
}

#[tokio::test]
async fn rerun_fork_confirms_inherited_history_and_drives_only_the_tail() {
    let (source, anchor) = driven_source().await;
    let source_ledger = source.ledger_ids().await;
    let source_cursor = source.cursor().await;

    let fork_id = source
        .ctx
        .store
        .fork_continuation(source.ctx.conversation_id, anchor, Continuation::Rerun, ModelOverride::default())
        .await
        .unwrap();
    let mut fork = source.scoped_to(fork_id);

    // Rerun shares everything through the anchor group — the anchor IS the
    // last inherited block.
    assert_eq!(fork.cursor().await, anchor, "fork cursor == last inherited block id");

    let outcome = fork.drive().await;
    assert!(outcome.owes_turn, "the shared user tail re-fires on the fork");
    assert_eq!(outcome.cursor, anchor);
    fork.expect_silence(); // the inherited resolved call is never re-driven

    assert_eq!(source.ledger_ids().await, source_ledger, "junction-shared blocks undisturbed");
    assert_eq!(source.cursor().await, source_cursor, "source cursor undisturbed");
}

#[tokio::test]
async fn edit_fork_confirms_inherited_history_and_drives_only_the_edit() {
    let (source, anchor) = driven_source().await;
    let source_ledger = source.ledger_ids().await;
    let last_inherited = source_ledger[source_ledger.len() - 2]; // the date_marker before the anchor group

    let fork_id = source
        .ctx
        .store
        .fork_continuation(
            source.ctx.conversation_id,
            anchor,
            Continuation::Edit(vec![InputBlock::Text { content: "edited".into() }]),
            ModelOverride::default(),
        )
        .await
        .unwrap();
    let mut fork = source.scoped_to(fork_id);

    assert_eq!(fork.cursor().await, last_inherited, "fork cursor == last inherited block id");

    let outcome = fork.drive().await;
    let fork_tail = *fork.ledger_ids().await.last().unwrap();
    assert!(outcome.owes_turn);
    assert_eq!(outcome.cursor, fork_tail, "first drive touched only the edited tail");
    fork.expect_silence();

    assert_eq!(source.ledger_ids().await, source_ledger, "junction-shared blocks undisturbed");
}

#[tokio::test]
async fn new_thread_fork_confirms_nothing_and_derives_its_own_ledger() {
    let (source, anchor) = driven_source().await;
    let source_ledger = source.ledger_ids().await;

    let fork_id = source
        .ctx
        .store
        .fork_continuation(source.ctx.conversation_id, anchor, Continuation::NewThread, ModelOverride::default())
        .await
        .unwrap();
    let mut fork = source.scoped_to(fork_id);

    // Nothing is junction-inherited from the source — the prompt and the
    // deep-copied group are fork-authored and never driven by anyone, so
    // under §3.2 nothing is confirmed: the cursor starts at 0.
    let fork_ledger = fork.ledger_ids().await;
    assert_eq!(fork.cursor().await, 0, "no inherited history — nothing confirmed");

    let outcome = fork.drive().await;
    assert!(outcome.owes_turn);
    assert_eq!(outcome.cursor, *fork_ledger.last().unwrap());
    fork.expect_silence();

    assert_eq!(source.ledger_ids().await, source_ledger, "source blocks undisturbed by the deep copy");
}

/// §3.2 as corrected — the fork cursor CAP, on an interrupt-shaped source:
/// a dangling unresolved call, the interrupt's status cap, then a later user
/// group. The source confirmed only up to the block BEFORE the dangle, so
/// the fork's cursor must sit there too — never at the inherited tail, which
/// would declare the dangling call confirmed (the forbidden skip-ahead: an
/// unpaired tool use on the wire forever). The fork's first drive re-drives
/// the dangle (the heal path) and, once a result lands, proceeds — while the
/// source stays undisturbed.
#[tokio::test]
async fn fork_cursor_never_passes_what_the_source_confirmed() {
    let mut o = Oracle::new().await;
    let user = o.user_text("run it").await;
    o.call("h-dangle").await;
    let outcome = o.drive().await;
    assert!(outcome.parked, "the source parks on the dangling call");
    assert_eq!(outcome.cursor, user);
    o.expect_wakeup("h-dangle");

    // The interrupt caps the frontier; the user appends and forks — the
    // source (latched in real life) is never driven again.
    o.status("interrupted").await;
    let anchor = o
        .ctx
        .store
        .insert_user_blocks(o.ctx.conversation_id, vec![InputBlock::Text { content: "continue".into() }])
        .await
        .unwrap()[0];
    let source_ledger = o.ledger_ids().await;

    let fork_id = o
        .ctx
        .store
        .fork_continuation(o.ctx.conversation_id, anchor, Continuation::Rerun, ModelOverride::default())
        .await
        .unwrap();
    let mut fork = o.scoped_to(fork_id);

    assert_eq!(
        fork.cursor().await,
        user,
        "capped at the source's confirmed cursor — at/before the dangling call, never the inherited tail"
    );

    // The heal path: the fork's first drive re-drives the dangle and re-emits.
    let outcome = fork.drive().await;
    assert!(outcome.parked);
    assert!(!outcome.owes_turn, "no turn while the inherited call dangles");
    fork.expect_wakeup("h-dangle");

    // A result lands in the fork — it proceeds to the settled tail.
    let healed = fork.result("h-dangle").await;
    let outcome = fork.drive().await;
    assert!(outcome.owes_turn, "exactly one turn against the settled ledger");
    assert!(!outcome.parked);
    assert_eq!(outcome.cursor, healed);
    fork.expect_silence();

    // The source is undisturbed: same ledger, same cursor, still dangling.
    assert_eq!(o.ledger_ids().await, source_ledger);
    assert_eq!(o.cursor().await, user);
}

/// Editing the very first group inherits nothing — the cursor stays 0 and
/// the first drive re-derives from the start over the edited blocks only.
#[tokio::test]
async fn edit_fork_at_the_first_group_leaves_cursor_zero() {
    let o = Oracle::new().await;
    let first = o
        .ctx
        .store
        .insert_user_blocks(o.ctx.conversation_id, vec![InputBlock::Text { content: "original".into() }])
        .await
        .unwrap()[0];
    o.assistant_text("reply").await;

    let fork_id = o
        .ctx
        .store
        .fork_continuation(
            o.ctx.conversation_id,
            first,
            Continuation::Edit(vec![InputBlock::Text { content: "edited".into() }]),
            ModelOverride::default(),
        )
        .await
        .unwrap();
    let fork = o.scoped_to(fork_id);

    assert_eq!(fork.cursor().await, 0, "nothing inherited — nothing confirmed");
    let outcome = fork.drive().await;
    assert!(outcome.owes_turn);
    assert_eq!(outcome.cursor, *fork.ledger_ids().await.last().unwrap());
}
