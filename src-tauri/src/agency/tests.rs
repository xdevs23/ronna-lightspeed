//! Test group A (docs/block-agency.md §12): per-kind owed-set equivalence
//! against the §2.2 table, plus the adversarial id-keying and re-emit cases.

use tokio::sync::broadcast::error::TryRecvError;

use crate::chat::Role;

use super::*;

const INERT_TYPES: [&str; 9] = [
    "thinking",
    "system_prompt",
    "status",
    "streaming",
    "streaming_thinking",
    "streaming_tool_call",
    "tool_activity",
    "search_result",
    "search_complete",
];

const AUTHORED_TYPES: [&str; 3] = ["text", "quote", "code"];

struct Rig {
    ctx: AgencyCtx,
    rx: tokio::sync::broadcast::Receiver<crate::chat::BusEvent>,
}

async fn rig() -> Rig {
    let store = Store::in_memory().unwrap();
    let conversation_id = store
        .create_conversation("p1".into(), "model".into(), "model".into(), "".into())
        .await
        .unwrap();
    let bus = Arc::new(EventBus::new());
    let rx = bus.subscribe_internal();
    Rig { ctx: AgencyCtx { conversation_id, store, bus }, rx }
}

fn bare_block(block_type: &str, role: Option<Role>) -> Block {
    Block {
        id: 1,
        role,
        block_type: block_type.into(),
        created_at: String::new(),
        fields: serde_json::Map::new(),
    }
}

fn kind(block_type: &str, role: Option<Role>) -> BlockKind {
    BlockKind::from_block(&bare_block(block_type, role))
}

async fn stored_kind(rig: &Rig, block_id: i64) -> BlockKind {
    let ledger = rig.ctx.store.list_blocks(rig.ctx.conversation_id).await.unwrap();
    let block = ledger.iter().find(|b| b.id == block_id).unwrap();
    BlockKind::from_block(block)
}

async fn insert_call(rig: &Rig, tool_call_id: &str) -> i64 {
    rig.ctx
        .store
        .insert_tool_call_block(
            rig.ctx.conversation_id,
            Role::Assistant,
            tool_call_id.into(),
            "read_file".into(),
            "{}".into(),
        )
        .await
        .unwrap()
}

#[track_caller]
fn assert_silent(rx: &mut tokio::sync::broadcast::Receiver<crate::chat::BusEvent>) {
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)), "expected no bus emission");
}

#[track_caller]
fn assert_wakeup(
    rx: &mut tokio::sync::broadcast::Receiver<crate::chat::BusEvent>,
    conversation_id: i64,
    tool_call_id: &str,
) {
    match rx.try_recv().expect("expected a ToolCallReady wakeup") {
        crate::chat::BusEvent::ToolCallReady { conversation_id: c, tool_call_id: id } => {
            assert_eq!(c, conversation_id);
            assert_eq!(id, tool_call_id);
        }
        other => panic!("expected ToolCallReady, got {other:?}"),
    }
}

// ─── Parsing ─────────────────────────────────────────────────────────────

#[test]
fn every_stored_type_parses_to_its_variant() {
    assert!(matches!(kind("text", None), BlockKind::Text(_)));
    assert!(matches!(kind("quote", None), BlockKind::Quote(_)));
    assert!(matches!(kind("code", None), BlockKind::Code(_)));
    assert!(matches!(kind("thinking", None), BlockKind::Thinking(_)));
    assert!(matches!(kind("tool_call", None), BlockKind::ToolCall(_)));
    assert!(matches!(kind("tool_result", None), BlockKind::ToolResult(_)));
    assert!(matches!(kind("tool_error", None), BlockKind::ToolError(_)));
    assert!(matches!(kind("status", None), BlockKind::Status(_)));
    assert!(matches!(kind("system_prompt", None), BlockKind::SystemPrompt(_)));
    assert!(matches!(kind("streaming", None), BlockKind::Streaming(_)));
    assert!(matches!(kind("streaming_thinking", None), BlockKind::StreamingThinking(_)));
    assert!(matches!(kind("streaming_tool_call", None), BlockKind::StreamingToolCall(_)));
    assert!(matches!(kind("tool_activity", None), BlockKind::ToolActivity(_)));
    assert!(matches!(kind("search_result", None), BlockKind::SearchResult(_)));
    assert!(matches!(kind("search_complete", None), BlockKind::SearchComplete(_)));
    assert!(matches!(kind("holographic_block", None), BlockKind::Unknown(_)));
}

// ─── awaiting() per the §2.2 table ───────────────────────────────────────

#[test]
fn user_authored_blocks_await_the_model() {
    for block_type in AUTHORED_TYPES {
        assert_eq!(kind(block_type, Some(Role::User)).awaiting(), Some(Awaiting::Model));
    }
}

#[test]
fn non_user_authored_blocks_await_nothing() {
    for block_type in AUTHORED_TYPES {
        for role in [Some(Role::Assistant), Some(Role::System), Some(Role::Tool), None] {
            assert_eq!(kind(block_type, role).awaiting(), None);
        }
    }
}

#[test]
fn inert_kinds_have_no_ask() {
    for block_type in INERT_TYPES {
        assert_eq!(kind(block_type, Some(Role::Assistant)).awaiting(), None);
    }
}

#[test]
fn tool_outcomes_await_the_model() {
    assert_eq!(kind("tool_result", None).awaiting(), Some(Awaiting::Model));
    assert_eq!(kind("tool_error", None).awaiting(), Some(Awaiting::Model));
}

#[test]
fn regular_call_awaits_the_system_interactive_awaits_the_user() {
    assert_eq!(kind("tool_call", Some(Role::Assistant)).awaiting(), Some(Awaiting::System));

    let mut block = bare_block("tool_call", Some(Role::Assistant));
    block.fields.insert("interactive".into(), serde_json::Value::Bool(true));
    assert_eq!(BlockKind::from_block(&block).awaiting(), Some(Awaiting::User));
}

// ─── run() doneness and silence for the trivially-done kinds ─────────────

#[tokio::test]
async fn inert_and_model_owed_kinds_run_done_and_silent() {
    let mut rig = rig().await;
    for block_type in INERT_TYPES
        .into_iter()
        .chain(AUTHORED_TYPES)
        .chain(["tool_result", "tool_error", "holographic_block"])
    {
        assert!(
            kind(block_type, Some(Role::User)).run(&rig.ctx).await.unwrap(),
            "{block_type} must run trivially done"
        );
    }
    assert_silent(&mut rig.rx);
}

#[tokio::test]
async fn every_kind_defaults_gate_and_post_gate_inert() {
    let rig = rig().await;
    for block_type in INERT_TYPES
        .into_iter()
        .chain(AUTHORED_TYPES)
        .chain(["tool_call", "tool_result", "tool_error", "holographic_block"])
    {
        let k = kind(block_type, Some(Role::User));
        assert_eq!(k.gate(&rig.ctx).await, GateDecision::Proceed);
        assert_eq!(k.post_gate_id(&[]), None);
        k.run_post_gate(&rig.ctx).await.unwrap();
    }
}

#[tokio::test]
async fn unknown_type_is_fully_inert() {
    let mut rig = rig().await;
    let k = kind("holographic_block", Some(Role::User));
    assert!(matches!(k, BlockKind::Unknown(_)));
    assert_eq!(k.awaiting(), None);
    assert!(k.run(&rig.ctx).await.unwrap());
    assert_silent(&mut rig.rx);
}

// ─── tool_call run(): park, wakeup, settle ───────────────────────────────

#[tokio::test]
async fn unresolved_tool_call_parks_and_emits_the_wakeup() {
    let mut rig = rig().await;
    let block_id = insert_call(&rig, "call_1").await;
    let call = stored_kind(&rig, block_id).await;

    assert_eq!(call.awaiting(), Some(Awaiting::System));
    assert!(!call.run(&rig.ctx).await.unwrap());
    assert_wakeup(&mut rig.rx, rig.ctx.conversation_id, "call_1");
    assert_silent(&mut rig.rx);
}

#[tokio::test]
async fn matching_result_settles_the_call_silently() {
    let mut rig = rig().await;
    let block_id = insert_call(&rig, "call_1").await;
    rig.ctx
        .store
        .insert_tool_result_block(rig.ctx.conversation_id, "call_1".into(), "ok".into())
        .await
        .unwrap();

    let call = stored_kind(&rig, block_id).await;
    assert!(call.run(&rig.ctx).await.unwrap());
    assert_silent(&mut rig.rx);
}

#[tokio::test]
async fn matching_error_settles_the_call_silently() {
    let mut rig = rig().await;
    let block_id = insert_call(&rig, "call_1").await;
    rig.ctx
        .store
        .insert_tool_error_block(rig.ctx.conversation_id, "call_1".into(), "boom".into())
        .await
        .unwrap();

    let call = stored_kind(&rig, block_id).await;
    assert!(call.run(&rig.ctx).await.unwrap());
    assert_silent(&mut rig.rx);
}

#[tokio::test]
async fn unrelated_result_never_settles_a_call() {
    let mut rig = rig().await;
    let block_id = insert_call(&rig, "call_1").await;
    rig.ctx
        .store
        .insert_tool_result_block(rig.ctx.conversation_id, "call_2".into(), "ok".into())
        .await
        .unwrap();
    rig.ctx
        .store
        .insert_tool_error_block(rig.ctx.conversation_id, "call_3".into(), "boom".into())
        .await
        .unwrap();

    let call = stored_kind(&rig, block_id).await;
    assert!(!call.run(&rig.ctx).await.unwrap());
    assert_wakeup(&mut rig.rx, rig.ctx.conversation_id, "call_1");
}

#[tokio::test]
async fn a_result_preceding_the_call_does_not_settle_it() {
    let mut rig = rig().await;
    rig.ctx
        .store
        .insert_tool_result_block(rig.ctx.conversation_id, "call_1".into(), "stale".into())
        .await
        .unwrap();
    let block_id = insert_call(&rig, "call_1").await;

    let call = stored_kind(&rig, block_id).await;
    assert!(!call.run(&rig.ctx).await.unwrap());
    assert_wakeup(&mut rig.rx, rig.ctx.conversation_id, "call_1");
}

#[tokio::test]
async fn interactive_call_runs_done_and_stays_silent() {
    let mut rig = rig().await;
    let mut block = bare_block("tool_call", Some(Role::Assistant));
    block
        .fields
        .insert("tool_call_id".into(), serde_json::Value::String("call_1".into()));
    block.fields.insert("interactive".into(), serde_json::Value::Bool(true));
    let call = BlockKind::from_block(&block);

    assert_eq!(call.awaiting(), Some(Awaiting::User));
    assert!(call.run(&rig.ctx).await.unwrap());
    assert_silent(&mut rig.rx);
}

/// The interactive stamp survives the store round-trip (§2.2): the block
/// loader surfaces `block_tool_call.interactive`, so a call flagged in the DB
/// answers Awaiting::User and does no system work — a bare hand-set block
/// (above) can't catch a loader that silently drops the column.
#[tokio::test]
async fn interactive_stamp_round_trips_through_the_store() {
    let mut rig = rig().await;
    let block_id = insert_call(&rig, "call_1").await;
    rig.ctx
        .store
        .run(move |conn| {
            conn.execute(
                "UPDATE block_tool_call SET interactive = 1 WHERE block_id = ?1",
                [block_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let call = stored_kind(&rig, block_id).await;
    assert_eq!(call.awaiting(), Some(Awaiting::User));
    assert!(call.run(&rig.ctx).await.unwrap(), "an interactive call is inert-true");
    assert_silent(&mut rig.rx);
}

#[tokio::test]
async fn re_driving_an_unresolved_call_re_emits_until_the_result_lands() {
    let mut rig = rig().await;
    let block_id = insert_call(&rig, "call_1").await;
    let call = stored_kind(&rig, block_id).await;

    for _ in 0..3 {
        assert!(!call.run(&rig.ctx).await.unwrap());
    }
    for _ in 0..3 {
        assert_wakeup(&mut rig.rx, rig.ctx.conversation_id, "call_1");
    }
    assert_silent(&mut rig.rx);

    rig.ctx
        .store
        .insert_tool_result_block(rig.ctx.conversation_id, "call_1".into(), "ok".into())
        .await
        .unwrap();
    assert!(call.run(&rig.ctx).await.unwrap());
    assert_silent(&mut rig.rx);
}
