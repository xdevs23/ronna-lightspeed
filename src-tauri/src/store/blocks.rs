use std::collections::HashMap;

use rusqlite::Connection;

use crate::chat::Block;

use super::StoreError;

const BLOCKS_QUERY: &str =
    "SELECT mb.id, mb.message_id, mb.position, mb.block_type,
            bt.content,
            bq.quoted_message_id, bq.substring_start, bq.substring_end,
            bc.language, bc.content,
            btc.tool_call_id, btc.name, btc.input,
            btr.tool_call_id, btr.content,
            bth.content, bth.title
     FROM message_blocks mb
     LEFT JOIN block_text bt ON bt.block_id = mb.id
     LEFT JOIN block_quote bq ON bq.block_id = mb.id
     LEFT JOIN block_code bc ON bc.block_id = mb.id
     LEFT JOIN block_tool_call btc ON btc.block_id = mb.id
     LEFT JOIN block_tool_result btr ON btr.block_id = mb.id
     LEFT JOIN block_thinking bth ON bth.block_id = mb.id";

pub(super) fn load_blocks_for_message(conn: &Connection, message_id: i64) -> Result<Vec<Block>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "{BLOCKS_QUERY} WHERE mb.message_id = ?1 ORDER BY mb.created_at, mb.id"
    ))?;
    let mut blocks: Vec<Block> = stmt
        .query_map([message_id], row_to_block)?
        .filter_map(|r| r.ok())
        .collect();
    resolve_quotes_in_blocks(conn, &mut blocks);
    Ok(blocks)
}

pub(super) fn load_blocks_batch(
    conn: &Connection,
    message_ids: &[i64],
) -> Result<HashMap<i64, Vec<Block>>, StoreError> {
    if message_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let placeholders = message_ids
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let sql = format!(
        "{BLOCKS_QUERY} WHERE mb.message_id IN ({placeholders}) ORDER BY mb.message_id, mb.created_at, mb.id"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        let msg_id: i64 = row.get(1)?;
        let block = row_to_block(row)?;
        Ok((msg_id, block))
    })?;

    let mut map: HashMap<i64, Vec<Block>> = HashMap::new();
    for row in rows {
        if let Ok((msg_id, block)) = row {
            map.entry(msg_id).or_default().push(block);
        }
    }
    for blocks in map.values_mut() {
        resolve_quotes_in_blocks(conn, blocks);
    }
    Ok(map)
}

fn row_to_block(row: &rusqlite::Row<'_>) -> rusqlite::Result<Block> {
    let block_id: i64 = row.get(0)?;
    let block_type: String = row.get(3)?;

    match block_type.as_str() {
        "text" => Ok(Block::Text {
            id: block_id,
            content: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        }),
        "quote" => Ok(Block::Quote {
            id: block_id,
            quoted_message_id: row.get(5)?,
            substring_start: row.get(6)?,
            substring_end: row.get(7)?,
            text: String::new(),
        }),
        "code" => Ok(Block::Code {
            id: block_id,
            language: row.get(8)?,
            content: row.get::<_, Option<String>>(9)?.unwrap_or_default(),
        }),
        "tool_call" => Ok(Block::ToolCall {
            id: block_id,
            tool_call_id: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
            name: row.get::<_, Option<String>>(11)?.unwrap_or_default(),
            input: row.get::<_, Option<String>>(12)?.unwrap_or_default(),
        }),
        "tool_result" => Ok(Block::ToolResult {
            id: block_id,
            tool_call_id: row.get::<_, Option<String>>(13)?.unwrap_or_default(),
            content: row.get::<_, Option<String>>(14)?.unwrap_or_default(),
        }),
        "thinking" => Ok(Block::Thinking {
            id: block_id,
            title: row.get::<_, Option<String>>(16)?,
            content: row.get::<_, Option<String>>(15)?.unwrap_or_default(),
        }),
        _ => Ok(Block::Text {
            id: block_id,
            content: String::new(),
        }),
    }
}

fn resolve_quotes_in_blocks(conn: &Connection, blocks: &mut [Block]) {
    for block in blocks.iter_mut() {
        if let Block::Quote {
            quoted_message_id,
            substring_start,
            substring_end,
            text,
            ..
        } = block
        {
            *text = resolve_quote_text(conn, *quoted_message_id, *substring_start, *substring_end);
        }
    }
}

pub(super) fn resolve_quote_text(conn: &Connection, message_id: i64, start: i64, end: i64) -> String {
    let full_text: String = conn
        .prepare(
            "SELECT COALESCE(bt.content, '')
             FROM message_blocks mb
             JOIN block_text bt ON bt.block_id = mb.id
             WHERE mb.message_id = ?1 AND mb.block_type = 'text'
             ORDER BY mb.created_at, mb.id",
        )
        .and_then(|mut stmt| {
            let parts: Vec<String> = stmt
                .query_map([message_id], |row| row.get(0))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(parts.join(""))
        })
        .unwrap_or_default();

    let start = start.max(0) as usize;
    let end = (end as usize).min(full_text.len());
    if start >= end {
        return String::new();
    }

    full_text
        .chars()
        .skip(start)
        .take(end - start)
        .collect()
}
