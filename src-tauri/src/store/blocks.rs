use rusqlite::Connection;
use serde_json::Value;

use crate::chat::{Block, Role};

use super::StoreError;
const BLOCKS_QUERY: &str = "SELECT b.id, b.role, b.block_type, b.created_at,
            bt.content,
            bq.start_block_id, bq.start_pos, bq.end_block_id, bq.end_pos,
            bc.language, bc.content,
            btc.tool_call_id, btc.name, btc.input,
            bstc.tool_call_id, bstc.name, bstc.input,
            btr.tool_call_id, btr.content,
            bte.tool_call_id, bte.error,
            bth.content, bth.title,
            bs.status, bs.subtitle
     FROM blocks b
     LEFT JOIN block_text bt ON bt.block_id = b.id
     LEFT JOIN block_quote bq ON bq.block_id = b.id
     LEFT JOIN block_code bc ON bc.block_id = b.id
     LEFT JOIN block_tool_call btc ON btc.block_id = b.id
     LEFT JOIN block_streaming_tool_call bstc ON bstc.block_id = b.id
     LEFT JOIN block_tool_result btr ON btr.block_id = b.id
     LEFT JOIN block_tool_error bte ON bte.block_id = b.id
     LEFT JOIN block_thinking bth ON bth.block_id = b.id
     LEFT JOIN block_status bs ON bs.block_id = b.id";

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

fn row_to_block(row: &rusqlite::Row<'_>) -> rusqlite::Result<Block> {
    let id: i64 = row.get(0)?;
    let role_str: String = row.get(1)?;
    let block_type: String = row.get(2)?;
    let created_at: String = row.get(3)?;

    let role = match role_str.as_str() {
        "assistant" => Role::Assistant,
        "system" => Role::System,
        "tool" => Role::Tool,
        _ => Role::User,
    };

    let mut fields = serde_json::Map::new();

    match block_type.as_str() {
        "text" | "streaming" | "system_prompt" => {
            fields.insert(
                "content".into(),
                Value::String(row.get::<_, Option<String>>(4)?.unwrap_or_default()),
            );
        }
        "quote" => {
            fields.insert(
                "start_block_id".into(),
                Value::Number(row.get::<_, i64>(5)?.into()),
            );
            fields.insert(
                "start_pos".into(),
                Value::Number(row.get::<_, i64>(6)?.into()),
            );
            fields.insert(
                "end_block_id".into(),
                Value::Number(row.get::<_, i64>(7)?.into()),
            );
            fields.insert(
                "end_pos".into(),
                Value::Number(row.get::<_, i64>(8)?.into()),
            );
            fields.insert("text".into(), Value::String(String::new()));
        }
        "code" => {
            let lang: Option<String> = row.get(9)?;
            fields.insert("language".into(), lang.map_or(Value::Null, Value::String));
            fields.insert(
                "content".into(),
                Value::String(row.get::<_, Option<String>>(10)?.unwrap_or_default()),
            );
        }
        "tool_call" => {
            fields.insert(
                "tool_call_id".into(),
                Value::String(row.get::<_, Option<String>>(11)?.unwrap_or_default()),
            );
            fields.insert(
                "name".into(),
                Value::String(row.get::<_, Option<String>>(12)?.unwrap_or_default()),
            );
            fields.insert(
                "input".into(),
                Value::String(row.get::<_, Option<String>>(13)?.unwrap_or_default()),
            );
        }
        "streaming_tool_call" => {
            fields.insert(
                "tool_call_id".into(),
                Value::String(row.get::<_, Option<String>>(14)?.unwrap_or_default()),
            );
            fields.insert(
                "name".into(),
                Value::String(row.get::<_, Option<String>>(15)?.unwrap_or_default()),
            );
            fields.insert(
                "input".into(),
                Value::String(row.get::<_, Option<String>>(16)?.unwrap_or_default()),
            );
        }
        "tool_result" => {
            fields.insert(
                "tool_call_id".into(),
                Value::String(row.get::<_, Option<String>>(17)?.unwrap_or_default()),
            );
            fields.insert(
                "content".into(),
                Value::String(row.get::<_, Option<String>>(18)?.unwrap_or_default()),
            );
        }
        "tool_error" => {
            fields.insert(
                "tool_call_id".into(),
                Value::String(row.get::<_, Option<String>>(19)?.unwrap_or_default()),
            );
            fields.insert(
                "error".into(),
                Value::String(row.get::<_, Option<String>>(20)?.unwrap_or_default()),
            );
        }
        "thinking" | "streaming_thinking" => {
            fields.insert(
                "content".into(),
                Value::String(row.get::<_, Option<String>>(21)?.unwrap_or_default()),
            );
        }
        "status" => {
            fields.insert(
                "status".into(),
                Value::String(row.get::<_, Option<String>>(23)?.unwrap_or_default()),
            );
            let subtitle: Option<String> = row.get(24)?;
            fields.insert(
                "subtitle".into(),
                subtitle.map_or(Value::Null, Value::String),
            );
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
