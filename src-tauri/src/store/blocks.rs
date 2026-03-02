use rusqlite::Connection;

use crate::chat::{Block, BlockContent, Role};

use super::StoreError;

const BLOCKS_QUERY: &str =
    "SELECT b.id, b.role, b.block_type, b.created_at,
            bt.content,
            bq.start_block_id, bq.start_pos, bq.end_block_id, bq.end_pos,
            bc.language, bc.content,
            btc.tool_call_id, btc.name, btc.input,
            btr.tool_call_id, btr.content,
            bth.content, bth.title,
            bs.status, bs.subtitle
     FROM blocks b
     LEFT JOIN block_text bt ON bt.block_id = b.id
     LEFT JOIN block_quote bq ON bq.block_id = b.id
     LEFT JOIN block_code bc ON bc.block_id = b.id
     LEFT JOIN block_tool_call btc ON btc.block_id = b.id
     LEFT JOIN block_tool_result btr ON btr.block_id = b.id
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
    let mut stmt = conn.prepare(&format!(
        "{BLOCKS_QUERY} WHERE b.id = ?1"
    ))?;
    let block = stmt
        .query_row([block_id], row_to_block)
        .ok();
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
        _ => Role::User,
    };

    let content = match block_type.as_str() {
        "text" => BlockContent::Text {
            content: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        },
        "quote" => BlockContent::Quote {
            start_block_id: row.get(5)?,
            start_pos: row.get(6)?,
            end_block_id: row.get(7)?,
            end_pos: row.get(8)?,
            text: String::new(),
        },
        "code" => BlockContent::Code {
            language: row.get(9)?,
            content: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
        },
        "tool_call" => BlockContent::ToolCall {
            tool_call_id: row.get::<_, Option<String>>(11)?.unwrap_or_default(),
            name: row.get::<_, Option<String>>(12)?.unwrap_or_default(),
            input: row.get::<_, Option<String>>(13)?.unwrap_or_default(),
        },
        "tool_result" => BlockContent::ToolResult {
            tool_call_id: row.get::<_, Option<String>>(14)?.unwrap_or_default(),
            content: row.get::<_, Option<String>>(15)?.unwrap_or_default(),
        },
        "thinking" => BlockContent::Thinking {
            content: row.get::<_, Option<String>>(16)?.unwrap_or_default(),
            title: row.get::<_, Option<String>>(17)?,
        },
        "status" => BlockContent::Status {
            status: row.get::<_, Option<String>>(18)?.unwrap_or_default(),
            subtitle: row.get::<_, Option<String>>(19)?,
        },
        _ => BlockContent::Text {
            content: String::new(),
        },
    };

    Ok(Block { id, role, created_at, content })
}

fn resolve_quotes(conn: &Connection, mut blocks: Vec<Block>) -> Vec<Block> {
    for block in &mut blocks {
        if let BlockContent::Quote {
            start_block_id,
            start_pos,
            end_block_id,
            end_pos,
            text,
        } = &mut block.content
        {
            *text = resolve_quote_text(conn, *start_block_id, *start_pos, *end_block_id, *end_pos);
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
