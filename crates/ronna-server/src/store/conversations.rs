use rusqlite::{OptionalExtension, params};
use tracing::warn;

use crate::chat::{BranchPoint, Conversation, ConversationModel, InputBlock};

use super::block_cloner::BlockCloner;
use super::messages::insert_block;
use super::models::resolve_model;
use super::{Store, StoreError};

/// Grouped model override for fork operations.
/// When both `provider_id` and `external_id` are Some, the pair is applied;
/// otherwise the source conversation's model is inherited.
#[derive(Debug, Clone, Default)]
pub struct ModelOverride {
    pub provider_id: Option<String>,
    pub external_id: Option<String>,
    pub display_name: Option<String>,
    pub vendor: Option<String>,
    /// `None` = inherit from source. `Some(empty)` = clear. `Some(non-empty)` = set.
    pub search_provider_key: Option<String>,
    /// Reasoning level. `None` = inherit from source. `Some(empty)` = defer to
    /// provider default. `Some(non-empty)` = set the level.
    pub reasoning: Option<String>,
}

/// How the fork should carry the target user-message group forward.
///
/// - `Rerun`: the group is shared verbatim with the source via junction rows.
///   No blocks are inserted.
/// - `Edit`: the group is cut off before the user's first block and replaced
///   by `blocks` — the composer's edited payload.
/// - `NewThread`: the fork has no parent. The group's blocks are deep-copied
///   into fresh `blocks` rows. Quote-target blocks referenced by quotes in
///   the group are also duplicated as *detached* blocks (no junction row),
///   so deleting the source conversation cannot orphan the quotes.
pub enum Continuation {
    Rerun,
    Edit(Vec<InputBlock>),
    NewThread,
}

impl Store {
    pub async fn create_conversation(
        &self,
        provider_id: String,
        external_id: String,
        display_name: String,
        vendor: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let model_id = resolve_model(conn, &provider_id, &external_id, &display_name, &vendor)?;
            conn.execute(
                "INSERT INTO conversations (model_id) VALUES (?1)",
                [model_id],
            )?;
            Ok(conn.last_insert_rowid())
        }).await
    }

    pub async fn find_conversation(&self, id: i64) -> Result<Option<Conversation>, StoreError> {
        self.run(move |conn| {
            conn.prepare(CONVERSATION_SELECT)?
                .query_row([id], row_to_conversation)
                .optional()
                .map_err(Into::into)
        }).await
    }

    pub async fn list_conversations(&self) -> Result<Vec<Conversation>, StoreError> {
        self.run(|conn| {
            let mut stmt = conn.prepare(&format!(
                "{CONVERSATION_SELECT_BASE} ORDER BY c.created_at DESC"
            ))?;
            let rows = stmt
                .query_map([], row_to_conversation)?
                .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted conversation")).ok())
                .collect();
            Ok(rows)
        }).await
    }

    pub async fn list_branches(&self, parent_id: i64) -> Result<Vec<Conversation>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "{CONVERSATION_SELECT_BASE} WHERE c.parent_id = ?1 ORDER BY c.created_at"
            ))?;
            let rows = stmt
                .query_map([parent_id], row_to_conversation)?
                .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted conversation")).ok())
                .collect();
            Ok(rows)
        }).await
    }

    pub async fn set_conversation_search_provider(
        &self,
        id: i64,
        key: Option<String>,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "UPDATE conversations SET search_provider_key = ?1 WHERE id = ?2",
                params![key, id],
            )?;
            Ok(())
        }).await
    }

    pub async fn set_conversation_reasoning(
        &self,
        id: i64,
        reasoning: Option<String>,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "UPDATE conversations SET reasoning = ?1 WHERE id = ?2",
                params![reasoning, id],
            )?;
            Ok(())
        }).await
    }

    pub async fn delete_conversation(&self, id: i64) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
            Ok(())
        }).await
    }

    // ─── The processed cursor ───────────────────────────────────────────

    /// How far the ratchet has CONFIRMED driving this conversation's ledger
    /// (docs/block-agency.md §3). 0 = nothing confirmed — the drive
    /// re-derives from the start.
    pub async fn cursor(&self, conversation_id: i64) -> Result<i64, StoreError> {
        self.run(move |conn| {
            conn.query_row(
                "SELECT last_processed_block_id FROM conversations WHERE id = ?1",
                [conversation_id],
                |row| row.get(0),
            )
            .map_err(Into::into)
        }).await
    }

    /// Advance the processed cursor — the ONE mutable single-field write on
    /// a conversation's orchestration state (§3.1); block storage stays
    /// append-only and immutable.
    pub async fn update_cursor(&self, conversation_id: i64, block_id: i64) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "UPDATE conversations SET last_processed_block_id = ?1 WHERE id = ?2",
                params![block_id, conversation_id],
            )?;
            Ok(())
        }).await
    }

    // ─── Forking ────────────────────────────────────────────────────────

    pub async fn fork_conversation(
        &self,
        source_id: i64,
        up_to_block_id: i64,
        override_provider_id: Option<String>,
        override_external_id: Option<String>,
        override_display_name: Option<String>,
        override_vendor: Option<String>,
        override_search_provider_key: Option<String>,
        override_reasoning: Option<String>,
    ) -> Result<i64, StoreError> {
        let model = ModelOverride {
            provider_id: override_provider_id,
            external_id: override_external_id,
            display_name: override_display_name,
            vendor: override_vendor,
            search_provider_key: override_search_provider_key,
            reasoning: override_reasoning,
        };
        self.run(move |conn| {
            let model_id = resolve_model_for_fork(conn, source_id, &model)?;
            let search_key = resolve_search_key_for_fork(conn, source_id, &model)?;
            let reasoning = resolve_reasoning_for_fork(conn, source_id, &model)?;

            let tx = conn.transaction()?;
            let fork_id = insert_conversation(&tx, Some(source_id), model_id, search_key, reasoning)?;
            copy_junction_up_to(&tx, source_id, fork_id, up_to_block_id)?;
            confirm_inherited_history(&tx, source_id, fork_id)?;
            tx.commit()?;
            Ok(fork_id)
        }).await
    }

    /// Fork a conversation carrying a user-message group forward via the
    /// specified `Continuation`. Runs entirely in one transaction so the
    /// scheduler sees a single atomic change via the update_hook.
    ///
    /// `block_id` identifies *any* block inside the target user message;
    /// the group bounds are walked internally (contiguous by role).
    pub async fn fork_continuation(
        &self,
        source_id: i64,
        block_id: i64,
        continuation: Continuation,
        model: ModelOverride,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            let model_id = resolve_model_for_fork(conn, source_id, &model)?;
            let search_key = resolve_search_key_for_fork(conn, source_id, &model)?;
            let reasoning = resolve_reasoning_for_fork(conn, source_id, &model)?;

            let tx = conn.transaction()?;

            let group = find_group_bounds(&tx, source_id, block_id)?;

            let new_id = match &continuation {
                Continuation::Rerun => {
                    let new_id = insert_conversation(&tx, Some(source_id), model_id, search_key, reasoning)?;
                    copy_junction_up_to(&tx, source_id, new_id, group.last_block_id)?;
                    confirm_inherited_history(&tx, source_id, new_id)?;
                    new_id
                }
                Continuation::Edit(blocks) => {
                    let new_id = insert_conversation(&tx, Some(source_id), model_id, search_key, reasoning)?;
                    copy_junction_before(&tx, source_id, new_id, group.first_block_id)?;
                    confirm_inherited_history(&tx, source_id, new_id)?;
                    // The edited message is fresh user content owing a turn, so
                    // it gets the same date change-detection as any append —
                    // an edit resubmitted a day after the source was last
                    // written must correct the inherited date, not carry it
                    // stale (DECISIONS.md "The Date Marker").
                    super::date_markers::ensure_date_marker(
                        &tx,
                        new_id,
                        &super::date_markers::today_local(),
                    )?;
                    for block in blocks {
                        insert_input_block(&tx, new_id, block)?;
                    }
                    new_id
                }
                Continuation::NewThread => {
                    // Nothing is junction-inherited from the source — the
                    // prompt and the deep-copied group are fork-authored and
                    // never driven by anyone, so under §3.2 nothing is
                    // confirmed: the cursor stays 0 and the first drive
                    // derives the whole (tiny) ledger.
                    let new_id = insert_conversation(&tx, None, model_id, search_key, reasoning)?;
                    insert_system_prompt_block(&tx, new_id)?;
                    // The deep-copied group is the fresh thread's first turn,
                    // owed to the model today — precede it with the date marker
                    // so the model knows the date on turn one (same intent as
                    // the append path; the thread has no inherited marker).
                    super::date_markers::ensure_date_marker(
                        &tx,
                        new_id,
                        &super::date_markers::today_local(),
                    )?;
                    deep_copy_group_into(&tx, new_id, &group)?;
                    new_id
                }
            };

            tx.commit()?;
            Ok(new_id)
        }).await
    }

    pub async fn unlink_conversation(&self, id: i64) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute("UPDATE conversations SET parent_id = NULL WHERE id = ?1", [id])?;
            Ok(())
        }).await
    }

    pub async fn branch_points(&self, conversation_id: i64) -> Result<Vec<BranchPoint>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT fork_cb.block_id, COUNT(*) as branch_count
                 FROM conversations c
                 JOIN (
                     SELECT cb.conversation_id, MAX(cb.id) as max_junction_id
                     FROM conversation_blocks cb
                     WHERE cb.conversation_id IN (SELECT id FROM conversations WHERE parent_id = ?1)
                     AND cb.block_id IN (SELECT block_id FROM conversation_blocks WHERE conversation_id = ?1)
                     GROUP BY cb.conversation_id
                 ) last_shared ON last_shared.conversation_id = c.id
                 JOIN conversation_blocks fork_cb ON fork_cb.id = last_shared.max_junction_id
                 WHERE c.parent_id = ?1
                 GROUP BY fork_cb.block_id",
            )?;
            let rows = stmt
                .query_map([conversation_id], |row| {
                    Ok(BranchPoint {
                        block_id: row.get(0)?,
                        branch_count: row.get(1)?,
                    })
                })?
                .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted branch_point")).ok())
                .collect();
            Ok(rows)
        }).await
    }
}

// ─── Fork helpers ───────────────────────────────────────────────────────

/// The block-ids that form a single role-contiguous user message.
struct GroupBounds {
    first_block_id: i64,
    last_block_id: i64,
    block_ids: Vec<i64>,
}

fn resolve_model_for_fork(
    conn: &rusqlite::Connection,
    source_id: i64,
    model: &ModelOverride,
) -> Result<i64, StoreError> {
    match (&model.provider_id, &model.external_id) {
        (Some(pid), Some(eid)) => {
            let name = model.display_name.as_deref().unwrap_or(eid);
            let vendor = model.vendor.as_deref().unwrap_or("");
            resolve_model(conn, pid, eid, name, vendor)
        }
        _ => Ok(conn.query_row(
            "SELECT model_id FROM conversations WHERE id = ?1",
            [source_id],
            |row| row.get(0),
        )?),
    }
}

/// Resolve a fork override against the source's stored value, with the shared
/// `None` = inherit, `Some(empty)` = clear, `Some(non-empty)` = set semantics.
fn resolve_override_for_fork(
    conn: &rusqlite::Connection,
    source_id: i64,
    column: &str,
    override_value: &Option<String>,
) -> Result<Option<String>, StoreError> {
    match override_value {
        Some(v) if v.is_empty() => Ok(None),
        Some(v) => Ok(Some(v.clone())),
        None => Ok(conn.query_row(
            &format!("SELECT {column} FROM conversations WHERE id = ?1"),
            [source_id],
            |row| row.get(0),
        )?),
    }
}

fn resolve_search_key_for_fork(
    conn: &rusqlite::Connection,
    source_id: i64,
    model: &ModelOverride,
) -> Result<Option<String>, StoreError> {
    resolve_override_for_fork(conn, source_id, "search_provider_key", &model.search_provider_key)
}

fn resolve_reasoning_for_fork(
    conn: &rusqlite::Connection,
    source_id: i64,
    model: &ModelOverride,
) -> Result<Option<String>, StoreError> {
    resolve_override_for_fork(conn, source_id, "reasoning", &model.reasoning)
}

/// Walk the source conversation to find the role-contiguous group
/// containing `anchor_block_id`.
fn find_group_bounds(
    conn: &rusqlite::Connection,
    source_id: i64,
    anchor_block_id: i64,
) -> Result<GroupBounds, StoreError> {
    let blocks = super::blocks::load_blocks_for_conversation(conn, source_id)?;
    let idx = blocks
        .iter()
        .position(|b| b.id == anchor_block_id)
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let target_role = blocks[idx].role;

    let mut start = idx;
    while start > 0 && blocks[start - 1].role == target_role {
        start -= 1;
    }
    let mut end = idx;
    while end + 1 < blocks.len() && blocks[end + 1].role == target_role {
        end += 1;
    }

    let block_ids: Vec<i64> = blocks[start..=end].iter().map(|b| b.id).collect();
    Ok(GroupBounds {
        first_block_id: blocks[start].id,
        last_block_id: blocks[end].id,
        block_ids,
    })
}

fn insert_conversation(
    conn: &rusqlite::Connection,
    parent_id: Option<i64>,
    model_id: i64,
    search_key: Option<String>,
    reasoning: Option<String>,
) -> Result<i64, StoreError> {
    conn.execute(
        "INSERT INTO conversations (parent_id, model_id, search_provider_key, reasoning)
         VALUES (?1, ?2, ?3, ?4)",
        params![parent_id, model_id, search_key, reasoning],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Initialize a fork's processed cursor to
/// **min(the source's confirmed cursor, the last inherited ledger position)**
/// (docs/block-agency.md §3.2): inherited history is confirmed only insofar
/// as the SOURCE confirmed it. Stamping past a block the source never drove
/// to done is a skip-ahead — a dangling call would be declared confirmed and
/// render as an unpaired tool use on the wire forever. Capped, the fork's
/// first drive re-drives from the source's frontier and heals anything the
/// source had not settled, exactly as the source itself would. Called at the
/// point in the fork transaction where the inherited junction rows end;
/// derived from what the transaction actually junctioned, never assumed. No
/// junction rows (or a never-driven source) leaves the default 0 — re-derive
/// from the start. Comparing raw block ids is sound because every junction
/// append points at a just-created block (and copies preserve order), so ids
/// ascend along junction order in every conversation.
fn confirm_inherited_history(
    conn: &rusqlite::Connection,
    source_id: i64,
    conversation_id: i64,
) -> Result<(), StoreError> {
    let inherited_tail: Option<i64> = conn
        .query_row(
            "SELECT block_id FROM conversation_blocks
             WHERE conversation_id = ?1 ORDER BY id DESC LIMIT 1",
            [conversation_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(inherited_tail) = inherited_tail else {
        return Ok(());
    };
    let source_cursor: i64 = conn.query_row(
        "SELECT last_processed_block_id FROM conversations WHERE id = ?1",
        [source_id],
        |row| row.get(0),
    )?;
    let confirmed = inherited_tail.min(source_cursor);
    if confirmed > 0 {
        conn.execute(
            "UPDATE conversations SET last_processed_block_id = ?1 WHERE id = ?2",
            params![confirmed, conversation_id],
        )?;
    }
    Ok(())
}

/// Copy source junction rows up to and including `last_block_id`.
fn copy_junction_up_to(
    conn: &rusqlite::Connection,
    source_id: i64,
    dst_id: i64,
    last_block_id: i64,
) -> Result<(), StoreError> {
    let cutoff: i64 = conn.query_row(
        "SELECT id FROM conversation_blocks WHERE conversation_id = ?1 AND block_id = ?2",
        (source_id, last_block_id),
        |row| row.get(0),
    )?;
    conn.execute(
        "INSERT INTO conversation_blocks (conversation_id, block_id)
         SELECT ?1, block_id FROM conversation_blocks
         WHERE conversation_id = ?2 AND id <= ?3
         ORDER BY id",
        (dst_id, source_id, cutoff),
    )?;
    Ok(())
}

/// Copy source junction rows strictly before `first_block_id`.
fn copy_junction_before(
    conn: &rusqlite::Connection,
    source_id: i64,
    dst_id: i64,
    first_block_id: i64,
) -> Result<(), StoreError> {
    let cutoff: i64 = conn.query_row(
        "SELECT id FROM conversation_blocks WHERE conversation_id = ?1 AND block_id = ?2",
        (source_id, first_block_id),
        |row| row.get(0),
    )?;
    conn.execute(
        "INSERT INTO conversation_blocks (conversation_id, block_id)
         SELECT ?1, block_id FROM conversation_blocks
         WHERE conversation_id = ?2 AND id < ?3
         ORDER BY id",
        (dst_id, source_id, cutoff),
    )?;
    Ok(())
}

fn insert_input_block(
    conn: &rusqlite::Connection,
    conversation_id: i64,
    block: &InputBlock,
) -> Result<(), StoreError> {
    match block {
        InputBlock::Text { content } => {
            let id = insert_block(conn, conversation_id, "text")?;
            conn.execute(
                "INSERT INTO block_text (block_id, role, content) VALUES (?1, 'user', ?2)",
                params![id, content],
            )?;
        }
        InputBlock::Quote {
            start_block_id,
            start_pos,
            end_block_id,
            end_pos,
        } => {
            let id = insert_block(conn, conversation_id, "quote")?;
            conn.execute(
                "INSERT INTO block_quote
                    (block_id, role, start_block_id, start_pos, end_block_id, end_pos)
                 VALUES (?1, 'user', ?2, ?3, ?4, ?5)",
                params![id, start_block_id, start_pos, end_block_id, end_pos],
            )?;
        }
    }
    Ok(())
}

fn insert_system_prompt_block(
    conn: &rusqlite::Connection,
    conversation_id: i64,
) -> Result<(), StoreError> {
    let id = insert_block(conn, conversation_id, "system_prompt")?;
    conn.execute(
        "INSERT INTO block_text (block_id, role, content) VALUES (?1, 'system', ?2)",
        params![id, crate::chat::SYSTEM_PROMPT],
    )?;
    Ok(())
}

/// For each quote block in `group`, collect the ids of the text-content
/// blocks its range touches that are *not* already in the group. These are
/// the blocks that must be deep-copied as detached rows for a new thread.
fn collect_quote_targets(
    conn: &rusqlite::Connection,
    group_block_ids: &[i64],
) -> Result<Vec<i64>, StoreError> {
    let group: std::collections::HashSet<i64> = group_block_ids.iter().copied().collect();
    let mut seen: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut ordered: Vec<i64> = Vec::new();

    for &block_id in group_block_ids {
        let block_type: String = conn.query_row(
            "SELECT block_type FROM blocks WHERE id = ?1",
            [block_id],
            |row| row.get(0),
        )?;
        if block_type != "quote" {
            continue;
        }
        let (sb, eb): (i64, i64) = conn.query_row(
            "SELECT start_block_id, end_block_id FROM block_quote WHERE block_id = ?1",
            [block_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let mut stmt = conn.prepare(
            "SELECT b.id FROM blocks b
             JOIN block_text bt ON bt.block_id = b.id
             WHERE b.id >= ?1 AND b.id <= ?2
             ORDER BY b.created_at, b.id",
        )?;
        let ids: Vec<i64> = stmt
            .query_map([sb, eb], |row| row.get::<_, i64>(0))?
            .filter_map(Result::ok)
            .collect();
        for id in ids {
            if !group.contains(&id) && seen.insert(id) {
                ordered.push(id);
            }
        }
    }
    Ok(ordered)
}

/// Deep-copy a user-message group into a fresh conversation. Group members
/// are cloned and linked to `dst_id`; every text block reachable through
/// quotes in the group is cloned as a *detached* block (no junction row),
/// so the new thread's quotes stay resolvable even if the source is deleted.
fn deep_copy_group_into(
    conn: &rusqlite::Connection,
    dst_id: i64,
    group: &GroupBounds,
) -> Result<(), StoreError> {
    let detached_targets = collect_quote_targets(conn, &group.block_ids)?;
    let mut cloner = BlockCloner::new(conn);

    // Detached first — populates the remap so any quote in the group below
    // picks up the rewritten start/end ids when it's cloned.
    for target in detached_targets {
        cloner.clone_detached(target)?;
    }
    for &block_id in &group.block_ids {
        cloner.clone_linked(block_id, dst_id)?;
    }
    Ok(())
}

// ─── Row mapping ─────────────────────────────────────────────────────────

const CONVERSATION_SELECT_BASE: &str =
    "SELECT c.id, c.parent_id, c.created_at,
            m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
            COALESCE(p.name, m.provider_id),
            c.search_provider_key,
            c.reasoning,
            latest_title.content
     FROM conversations c
     JOIN models m ON m.id = c.model_id
     LEFT JOIN provider_instances p ON p.id = m.provider_id
     LEFT JOIN metadata latest_title
       ON latest_title.conversation_id = c.id
      AND latest_title.meta_type = 'title_response'
      AND latest_title.id = (
          SELECT MAX(mt.id) FROM metadata mt
          WHERE mt.conversation_id = c.id AND mt.meta_type = 'title_response'
      )";

const CONVERSATION_SELECT: &str =
    "SELECT c.id, c.parent_id, c.created_at,
            m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
            COALESCE(p.name, m.provider_id),
            c.search_provider_key,
            c.reasoning,
            latest_title.content
     FROM conversations c
     JOIN models m ON m.id = c.model_id
     LEFT JOIN provider_instances p ON p.id = m.provider_id
     LEFT JOIN metadata latest_title
       ON latest_title.conversation_id = c.id
      AND latest_title.meta_type = 'title_response'
      AND latest_title.id = (
          SELECT MAX(mt.id) FROM metadata mt
          WHERE mt.conversation_id = c.id AND mt.meta_type = 'title_response'
      )
     WHERE c.id = ?1";

fn row_to_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        created_at: row.get(2)?,
        title: row.get(11)?,
        model: ConversationModel {
            id: row.get(3)?,
            external_id: row.get(4)?,
            display_name: row.get(5)?,
            vendor: row.get(6)?,
            provider_id: row.get(7)?,
            provider_name: row.get(8)?,
        },
        search_provider_key: row.get(9)?,
        reasoning: row
            .get::<_, Option<String>>(10)?
            .as_deref()
            .and_then(crate::llm::types::ReasoningLevel::from_key),
    })
}
