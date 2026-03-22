use rusqlite::Connection;
use serde_json::Value;

use crate::chat::{Block, Role};

use super::StoreError;

const BLOCKS_QUERY: &str = "SELECT
            b.id AS b_id, b.block_type AS b_type, b.created_at AS b_created_at,
            bt.role AS bt_role, bt.content AS bt_content,
            bq.role AS bq_role, bq.start_block_id, bq.start_pos, bq.end_block_id, bq.end_pos,
            bc.role AS bc_role, bc.language AS bc_language, bc.content AS bc_content,
            btc.role AS btc_role, btc.tool_call_id AS btc_tool_call_id, btc.name AS btc_name, btc.input AS btc_input,
            bstc.role AS bstc_role, bstc.tool_call_id AS bstc_tool_call_id, bstc.name AS bstc_name, bstc.input AS bstc_input,
            btr.tool_call_id AS btr_tool_call_id, btr.content AS btr_content,
            bte.tool_call_id AS bte_tool_call_id, bte.error AS bte_error,
            bth.role AS bth_role, bth.content AS bth_content, bth.title AS bth_title,
            bs.status AS bs_status, bs.subtitle AS bs_subtitle,
            bsa.tool_call_block_id AS bsa_tool_call, bsa.query AS bsa_query,
            bsr.activity_block_id AS bsr_activity, bsr.title AS bsr_title, bsr.url AS bsr_url, bsr.snippet AS bsr_snippet,
            bsc.activity_block_id AS bsc_activity,
            bfa.tool_call_block_id AS bfa_tool_call, bfa.url AS bfa_url,
            bfc.activity_block_id AS bfc_activity, bfc.mime AS bfc_mime, bfc.filename AS bfc_filename, bfc.total_bytes AS bfc_total_bytes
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
     LEFT JOIN block_search_activity bsa ON bsa.block_id = b.id AND b.block_type = 'search_activity'
     LEFT JOIN block_search_result bsr ON bsr.block_id = b.id AND b.block_type = 'search_result'
     LEFT JOIN block_search_complete bsc ON bsc.block_id = b.id AND b.block_type = 'search_complete'
     LEFT JOIN block_fetch_activity bfa ON bfa.block_id = b.id AND b.block_type = 'fetch_activity'
     LEFT JOIN block_fetch_complete bfc ON bfc.block_id = b.id AND b.block_type = 'fetch_complete'";

pub(super) fn load_blocks_for_conversation(
    conn: &Connection,
    conversation_id: i64,
) -> Result<Vec<Block>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "{BLOCKS_QUERY}
         JOIN conversation_blocks cb ON cb.block_id = b.id
         WHERE cb.conversation_id = ?1
         ORDER BY b.created_at, b.id"
    ))?;
    let blocks: Vec<Block> = stmt
        .query_map([conversation_id], row_to_block)?
        .filter_map(|r| r.ok())
        .collect();
    Ok(resolve_quotes(conn, blocks))
}

pub(super) fn load_single_block(
    conn: &Connection,
    block_id: i64,
) -> Result<Option<Block>, StoreError> {
    let mut stmt = conn.prepare(&format!("{BLOCKS_QUERY} WHERE b.id = ?1"))?;
    let block = stmt.query_row([block_id], row_to_block).ok();
    Ok(block.map(|b| resolve_quotes(conn, vec![b]).into_iter().next().unwrap()))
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
        }
        "status" => {
            fields.insert("status".into(), Value::String(col_str(row, "bs_status")?));
            let subtitle: Option<String> = col_opt(row, "bs_subtitle")?;
            fields.insert("subtitle".into(), subtitle.map_or(Value::Null, Value::String));
        }
        "search_activity" => {
            fields.insert("tool_call_block_id".into(), Value::Number(col::<i64>(row, "bsa_tool_call")?.into()));
            fields.insert("query".into(), Value::String(col_str(row, "bsa_query")?));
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
        "fetch_activity" => {
            fields.insert("tool_call_block_id".into(), Value::Number(col::<i64>(row, "bfa_tool_call")?.into()));
            fields.insert("url".into(), Value::String(col_str(row, "bfa_url")?));
        }
        "fetch_complete" => {
            fields.insert("activity_block_id".into(), Value::Number(col::<i64>(row, "bfc_activity")?.into()));
            fields.insert("mime".into(), Value::String(col_str(row, "bfc_mime")?));
            fields.insert("filename".into(), Value::String(col_str(row, "bfc_filename")?));
            fields.insert("total_bytes".into(), Value::Number(col::<i64>(row, "bfc_total_bytes")?.into()));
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
