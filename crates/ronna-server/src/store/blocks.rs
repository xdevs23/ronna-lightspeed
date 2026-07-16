use rusqlite::Connection;
use serde_json::Value;

use crate::chat::{Block, Role};
use crate::llm::types::{OpaquePayload, ReasoningDetailEntry};

use super::StoreError;

const BLOCKS_QUERY: &str = "SELECT
            b.id AS b_id, b.block_type AS b_type, b.created_at AS b_created_at,
            bt.role AS bt_role, bt.content AS bt_content,
            bq.role AS bq_role, bq.start_block_id, bq.start_pos, bq.end_block_id, bq.end_pos,
            bc.role AS bc_role, bc.language AS bc_language, bc.content AS bc_content,
            btc.role AS btc_role, btc.tool_call_id AS btc_tool_call_id, btc.name AS btc_name, btc.input AS btc_input, btc.interactive AS btc_interactive,
            bstc.role AS bstc_role, bstc.tool_call_id AS bstc_tool_call_id, bstc.name AS bstc_name, bstc.input AS bstc_input,
            btr.tool_call_id AS btr_tool_call_id, btr.content AS btr_content,
            bte.tool_call_id AS bte_tool_call_id, bte.error AS bte_error,
            bth.role AS bth_role, bth.content AS bth_content, bth.title AS bth_title, bth.summary AS bth_summary,
            bth.opaque_kind AS bth_opaque_kind, bth.opaque_data AS bth_opaque_data, bth.opaque_item_id AS bth_opaque_item_id,
            bs.status AS bs_status, bs.subtitle AS bs_subtitle,
            bta.tool_call_block_id, bta.activity_type, bta.query AS bta_query,
            bsr.activity_block_id AS bsr_activity, bsr.title AS bsr_title, bsr.url AS bsr_url, bsr.snippet AS bsr_snippet,
            bsc.activity_block_id AS bsc_activity,
            bar.for_block_id AS bar_for_block_id,
            bad.for_block_id AS bad_for_block_id, bad.decision AS bad_decision, bad.system_reason AS bad_system_reason, bad.user_reason AS bad_user_reason,
            bdm.date AS bdm_date
     FROM blocks b
     LEFT JOIN block_text bt ON bt.block_id = b.id AND b.block_type IN ('text', 'streaming', 'system_prompt')
     LEFT JOIN block_quote bq ON bq.block_id = b.id AND b.block_type = 'quote'
     LEFT JOIN block_code bc ON bc.block_id = b.id AND b.block_type = 'code'
     LEFT JOIN block_tool_call btc ON btc.block_id = b.id AND b.block_type = 'tool_call'
     LEFT JOIN block_streaming_tool_call bstc ON bstc.block_id = b.id AND b.block_type = 'streaming_tool_call'
     LEFT JOIN block_tool_result btr ON btr.block_id = b.id AND b.block_type = 'tool_result'
     LEFT JOIN block_tool_error bte ON bte.block_id = b.id AND b.block_type = 'tool_error'
     LEFT JOIN block_thinking bth ON bth.block_id = b.id AND b.block_type IN ('thinking', 'streaming_thinking')
     LEFT JOIN block_status bs ON bs.block_id = b.id AND b.block_type = 'status'
     LEFT JOIN block_tool_activity bta ON bta.block_id = b.id AND b.block_type = 'tool_activity'
     LEFT JOIN block_search_result bsr ON bsr.block_id = b.id AND b.block_type = 'search_result'
     LEFT JOIN block_search_complete bsc ON bsc.block_id = b.id AND b.block_type = 'search_complete'
     LEFT JOIN block_approval_request bar ON bar.block_id = b.id AND b.block_type = 'approval_request'
     LEFT JOIN block_approval_decision bad ON bad.block_id = b.id AND b.block_type = 'approval_decision'
     LEFT JOIN block_date_marker bdm ON bdm.block_id = b.id AND b.block_type = 'date_marker'";

pub(super) fn load_blocks_for_conversation(
    conn: &Connection,
    conversation_id: i64,
) -> Result<Vec<Block>, StoreError> {
    // Ledger position IS the junction order (docs/block-agency.md §3.1):
    // strictly monotonic within a conversation regardless of how forks share
    // block rows. Deep-copied blocks keep their source created_at, so a
    // timestamp sort would misplace them relative to fork-inserted rows.
    let mut stmt = conn.prepare(&format!(
        "{BLOCKS_QUERY}
         JOIN conversation_blocks cb ON cb.block_id = b.id
         WHERE cb.conversation_id = ?1
         ORDER BY cb.id"
    ))?;
    let rows: Vec<rusqlite::Result<Block>> = stmt
        .query_map([conversation_id], row_to_block)?
        .collect();
    let mut blocks = Vec::with_capacity(rows.len());
    for row in rows {
        match row {
            Ok(block) => blocks.push(block),
            Err(e) => tracing::warn!(conversation_id, error = %e, "row_to_block failed — skipping block"),
        }
    }
    Ok(resolve_quotes(conn, resolve_reasoning_payloads(conn, blocks)))
}

pub(super) fn load_single_block(
    conn: &Connection,
    block_id: i64,
) -> Result<Option<Block>, StoreError> {
    let mut stmt = conn.prepare(&format!("{BLOCKS_QUERY} WHERE b.id = ?1"))?;
    let block = stmt.query_row([block_id], row_to_block).ok();
    Ok(block.map(|b| {
        resolve_quotes(conn, resolve_reasoning_payloads(conn, vec![b]))
            .into_iter()
            .next()
            .unwrap()
    }))
}

fn parse_role(s: Option<String>) -> Option<Role> {
    match s.as_deref() {
        Some("assistant") => Some(Role::Assistant),
        Some("system") => Some(Role::System),
        Some("tool") => Some(Role::Tool),
        Some("user") => Some(Role::User),
        _ => None,
    }
}

fn col<T: rusqlite::types::FromSql>(row: &rusqlite::Row<'_>, name: &str) -> rusqlite::Result<T> {
    row.get(name)
}

fn col_opt<T: rusqlite::types::FromSql>(row: &rusqlite::Row<'_>, name: &str) -> rusqlite::Result<Option<T>> {
    row.get(name)
}

fn col_str(row: &rusqlite::Row<'_>, name: &str) -> rusqlite::Result<String> {
    Ok(col_opt::<String>(row, name)?.unwrap_or_default())
}

fn row_to_block(row: &rusqlite::Row<'_>) -> rusqlite::Result<Block> {
    let id: i64 = col(row, "b_id")?;
    let block_type: String = col(row, "b_type")?;
    let created_at: String = col(row, "b_created_at")?;

    let mut fields = serde_json::Map::new();
    let mut role: Option<Role> = None;

    match block_type.as_str() {
        "text" | "streaming" | "system_prompt" => {
            role = parse_role(col_opt(row, "bt_role")?);
            fields.insert("content".into(), Value::String(col_str(row, "bt_content")?));
        }
        "quote" => {
            role = parse_role(col_opt(row, "bq_role")?);
            fields.insert("start_block_id".into(), Value::Number(col::<i64>(row, "start_block_id")?.into()));
            fields.insert("start_pos".into(), Value::Number(col::<i64>(row, "start_pos")?.into()));
            fields.insert("end_block_id".into(), Value::Number(col::<i64>(row, "end_block_id")?.into()));
            fields.insert("end_pos".into(), Value::Number(col::<i64>(row, "end_pos")?.into()));
            fields.insert("text".into(), Value::String(String::new()));
        }
        "code" => {
            role = parse_role(col_opt(row, "bc_role")?);
            let lang: Option<String> = col_opt(row, "bc_language")?;
            fields.insert("language".into(), lang.map_or(Value::Null, Value::String));
            fields.insert("content".into(), Value::String(col_str(row, "bc_content")?));
        }
        "tool_call" => {
            role = parse_role(col_opt(row, "btc_role")?);
            fields.insert("tool_call_id".into(), Value::String(col_str(row, "btc_tool_call_id")?));
            fields.insert("name".into(), Value::String(col_str(row, "btc_name")?));
            fields.insert("input".into(), Value::String(col_str(row, "btc_input")?));
            // The interactive stamp (§2.2) so the block answers who owes its
            // move from its own data on replay — never a tool-name match.
            fields.insert("interactive".into(), Value::Bool(col_opt::<i64>(row, "btc_interactive")?.unwrap_or(0) != 0));
        }
        "streaming_tool_call" => {
            role = parse_role(col_opt(row, "bstc_role")?);
            fields.insert("tool_call_id".into(), Value::String(col_str(row, "bstc_tool_call_id")?));
            fields.insert("name".into(), Value::String(col_str(row, "bstc_name")?));
            fields.insert("input".into(), Value::String(col_str(row, "bstc_input")?));
        }
        "tool_result" => {
            fields.insert("tool_call_id".into(), Value::String(col_str(row, "btr_tool_call_id")?));
            fields.insert("content".into(), Value::String(col_str(row, "btr_content")?));
        }
        "tool_error" => {
            fields.insert("tool_call_id".into(), Value::String(col_str(row, "bte_tool_call_id")?));
            fields.insert("error".into(), Value::String(col_str(row, "bte_error")?));
        }
        "thinking" | "streaming_thinking" => {
            role = parse_role(col_opt(row, "bth_role")?);
            fields.insert("content".into(), Value::String(col_str(row, "bth_content")?));
            // The display-only summary channel — surfaced for rendering,
            // never consumed by projection (agency/thinking.rs ignores it).
            if let Some(summary) = col_opt::<String>(row, "bth_summary")? {
                fields.insert("summary".into(), Value::String(summary));
            }
            // Raw opaque columns — reconstructed into one `opaque` field by
            // `resolve_reasoning_payloads` (which also fetches the OpenRouter
            // sidecar rows; a row callback has no connection to query with).
            if let Some(kind) = col_opt::<String>(row, "bth_opaque_kind")? {
                fields.insert("opaque_kind".into(), Value::String(kind));
                if let Some(data) = col_opt::<String>(row, "bth_opaque_data")? {
                    fields.insert("opaque_data".into(), Value::String(data));
                }
                if let Some(item_id) = col_opt::<String>(row, "bth_opaque_item_id")? {
                    fields.insert("opaque_item_id".into(), Value::String(item_id));
                }
            }
        }
        "status" => {
            fields.insert("status".into(), Value::String(col_str(row, "bs_status")?));
            let subtitle: Option<String> = col_opt(row, "bs_subtitle")?;
            fields.insert("subtitle".into(), subtitle.map_or(Value::Null, Value::String));
        }
        "tool_activity" => {
            fields.insert("tool_call_block_id".into(), Value::Number(col::<i64>(row, "tool_call_block_id")?.into()));
            fields.insert("activity_type".into(), Value::String(col_str(row, "activity_type")?));
            if let Some(q) = col_opt::<String>(row, "bta_query")? {
                fields.insert("query".into(), Value::String(q));
            }
        }
        "search_result" => {
            fields.insert("activity_block_id".into(), Value::Number(col::<i64>(row, "bsr_activity")?.into()));
            fields.insert("title".into(), Value::String(col_str(row, "bsr_title")?));
            fields.insert("url".into(), Value::String(col_str(row, "bsr_url")?));
            if let Some(s) = col_opt::<String>(row, "bsr_snippet")? {
                fields.insert("snippet".into(), Value::String(s));
            }
        }
        "search_complete" => {
            fields.insert("activity_block_id".into(), Value::Number(col::<i64>(row, "bsc_activity")?.into()));
        }
        // Roleless in the row — its System grouping is the KIND's projection
        // fact (agency/date_marker.rs), not a stored column.
        "date_marker" => {
            fields.insert("date".into(), Value::String(col_str(row, "bdm_date")?));
        }
        // The approval blocks are the human's (§7) — role user by nature,
        // not by column. Mechanically load-bearing: `find_group_bounds`
        // walks this RAW role (not the renderer's null-ing effective role),
        // so role User is what keeps approval blocks inside the surrounding
        // user-turn's fork/edit group boundary.
        "approval_request" => {
            role = Some(Role::User);
            fields.insert("for_block_id".into(), Value::Number(col::<i64>(row, "bar_for_block_id")?.into()));
        }
        "approval_decision" => {
            role = Some(Role::User);
            fields.insert("for_block_id".into(), Value::Number(col::<i64>(row, "bad_for_block_id")?.into()));
            fields.insert("decision".into(), Value::String(col_str(row, "bad_decision")?));
            let system_reason: Option<String> = col_opt(row, "bad_system_reason")?;
            fields.insert("system_reason".into(), system_reason.map_or(Value::Null, Value::String));
            let user_reason: Option<String> = col_opt(row, "bad_user_reason")?;
            fields.insert("user_reason".into(), user_reason.map_or(Value::Null, Value::String));
        }
        _ => {
            fields.insert("content".into(), Value::String(String::new()));
        }
    }

    Ok(Block {
        id,
        role,
        block_type,
        created_at,
        fields,
    })
}

/// Reconstruct each thinking block's stored `OpaquePayload` (§8.4 item 6)
/// from the raw `opaque_*` columns — plus the `block_reasoning_detail`
/// sidecar for the OpenRouter variant — replacing them with a single
/// `opaque` field the renderers deserialize into
/// `ContentPart::Reasoning { opaque }` on the next turn.
fn resolve_reasoning_payloads(conn: &Connection, mut blocks: Vec<Block>) -> Vec<Block> {
    for block in &mut blocks {
        let Some(Value::String(kind)) = block.fields.remove("opaque_kind") else {
            continue;
        };
        let data = match block.fields.remove("opaque_data") {
            Some(Value::String(s)) => Some(s),
            _ => None,
        };
        let item_id = match block.fields.remove("opaque_item_id") {
            Some(Value::String(s)) => Some(s),
            _ => None,
        };

        let payload = match kind.as_str() {
            "openai_responses" => match (item_id, data) {
                (Some(item_id), Some(encrypted_content)) => {
                    Some(OpaquePayload::OpenAiResponses { item_id, encrypted_content })
                }
                _ => {
                    tracing::warn!(block_id = block.id, "openai_responses payload missing item id or data");
                    None
                }
            },
            "anthropic" => data.map(|signature| OpaquePayload::Anthropic { signature }),
            "openrouter" => Some(OpaquePayload::OpenRouter {
                entries: load_reasoning_details(conn, block.id),
            }),
            "mistral" => Some(OpaquePayload::Mistral),
            other => {
                tracing::warn!(block_id = block.id, kind = other, "unknown opaque_kind — payload dropped");
                None
            }
        };

        if let Some(payload) = payload
            && let Ok(value) = serde_json::to_value(&payload)
        {
            block.fields.insert("opaque".into(), value);
        }
    }
    blocks
}

/// Fetch a block's OpenRouter sidecar rows in position order — the verbatim
/// rebuild order for the replayed `reasoning_details` array.
fn load_reasoning_details(conn: &Connection, block_id: i64) -> Vec<ReasoningDetailEntry> {
    conn.prepare(
        "SELECT position, entry_type, entry_id, upstream_format, idx, content, signature
         FROM block_reasoning_detail WHERE block_id = ?1 ORDER BY position",
    )
    .and_then(|mut stmt| {
        let rows: Vec<ReasoningDetailEntry> = stmt
            .query_map([block_id], |row| {
                Ok(ReasoningDetailEntry {
                    position: row.get::<_, i64>(0)? as u32,
                    entry_type: row.get(1)?,
                    entry_id: row.get(2)?,
                    upstream_format: row.get(3)?,
                    index: row.get::<_, Option<i64>>(4)?.map(|i| i as u32),
                    content: row.get(5)?,
                    signature: row.get(6)?,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    })
    .unwrap_or_default()
}

fn resolve_quotes(conn: &Connection, mut blocks: Vec<Block>) -> Vec<Block> {
    for block in &mut blocks {
        if block.block_type == "quote" {
            let start_block_id = block
                .fields
                .get("start_block_id")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let start_pos = block
                .fields
                .get("start_pos")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let end_block_id = block
                .fields
                .get("end_block_id")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let end_pos = block
                .fields
                .get("end_pos")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let text = resolve_quote_text(conn, start_block_id, start_pos, end_block_id, end_pos);
            block.fields.insert("text".into(), Value::String(text));
        }
    }
    blocks
}

/// Resolve quote text from a block range.
/// Collects text content from all text blocks between start_block and end_block,
/// then applies character offsets on the first and last blocks.
pub(super) fn resolve_quote_text(
    conn: &Connection,
    start_block_id: i64,
    start_pos: i64,
    end_block_id: i64,
    end_pos: i64,
) -> String {
    if start_block_id == end_block_id {
        // Single block quote — just substring
        let full: String = conn
            .query_row(
                "SELECT COALESCE(bt.content, '') FROM block_text bt WHERE bt.block_id = ?1",
                [start_block_id],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let s = start_pos.max(0) as usize;
        let e = (end_pos as usize).min(full.len());
        return if s < e {
            full.chars().skip(s).take(e - s).collect()
        } else {
            String::new()
        };
    }

    // Multi-block quote — gather all text blocks in the range
    let parts: Vec<(i64, String)> = conn
        .prepare(
            "SELECT b.id, COALESCE(bt.content, '')
             FROM blocks b
             JOIN block_text bt ON bt.block_id = b.id
             WHERE b.id >= ?1 AND b.id <= ?2
             ORDER BY b.created_at, b.id",
        )
        .and_then(|mut stmt| {
            let rows: Vec<(i64, String)> = stmt
                .query_map([start_block_id, end_block_id], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .unwrap_or_default();

    let mut result = String::new();
    for (id, text) in &parts {
        if *id == start_block_id {
            let s = start_pos.max(0) as usize;
            result.push_str(&text.chars().skip(s).collect::<String>());
        } else if *id == end_block_id {
            let e = (end_pos as usize).min(text.len());
            result.push_str(&text.chars().take(e).collect::<String>());
        } else {
            result.push_str(text);
        }
    }
    result
}
