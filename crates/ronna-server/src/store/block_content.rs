//! Typed representation of a single block's content row(s).
//!
//! Blocks in the schema are two-part: a header row in `blocks` (id,
//! block_type, created_at) plus a content row in a per-type table
//! (`block_text`, `block_quote`, `block_code`, …). `BlockContent` captures
//! just the content-row side as a typed value — read, rewrite, write — so
//! that any operation that needs to move or copy a block has one abstraction
//! to reach for instead of open-coding the per-type SQL.

use std::collections::HashMap;

use rusqlite::{Connection, params};

use crate::chat::Role;

use super::StoreError;

/// Content payload of a block, decoupled from its `blocks` header row.
///
/// Only the variants fork currently needs are modelled. Additional variants
/// can be added incrementally as more flows adopt this type.
pub(super) enum BlockContent {
    Text {
        role: Option<Role>,
        content: String,
    },
    Quote {
        role: Option<Role>,
        start_block_id: i64,
        start_pos: i64,
        end_block_id: i64,
        end_pos: i64,
    },
    Code {
        role: Option<Role>,
        language: Option<String>,
        content: String,
    },
}

impl BlockContent {
    /// Read the content row for `block_id` given its `block_type`.
    /// Returns `Unsupported` for block types not yet modelled here.
    pub(super) fn read(
        conn: &Connection,
        block_id: i64,
        block_type: &str,
    ) -> Result<Self, StoreError> {
        match block_type {
            "text" | "streaming" | "system_prompt" => {
                let (role, content): (Option<String>, String) = conn.query_row(
                    "SELECT role, content FROM block_text WHERE block_id = ?1",
                    [block_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                Ok(Self::Text {
                    role: parse_role(role),
                    content,
                })
            }
            "quote" => {
                let (role, sb, sp, eb, ep): (Option<String>, i64, i64, i64, i64) = conn
                    .query_row(
                        "SELECT role, start_block_id, start_pos, end_block_id, end_pos
                         FROM block_quote WHERE block_id = ?1",
                        [block_id],
                        |row| {
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                            ))
                        },
                    )?;
                Ok(Self::Quote {
                    role: parse_role(role),
                    start_block_id: sb,
                    start_pos: sp,
                    end_block_id: eb,
                    end_pos: ep,
                })
            }
            "code" => {
                let (role, language, content): (Option<String>, Option<String>, String) = conn
                    .query_row(
                        "SELECT role, language, content FROM block_code WHERE block_id = ?1",
                        [block_id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )?;
                Ok(Self::Code {
                    role: parse_role(role),
                    language,
                    content,
                })
            }
            other => Err(StoreError::Sqlite(rusqlite::Error::InvalidQuery).into_unsupported(other)),
        }
    }

    /// Insert this content as the payload for `new_block_id`.
    pub(super) fn write(&self, conn: &Connection, new_block_id: i64) -> Result<(), StoreError> {
        match self {
            Self::Text { role, content } => {
                conn.execute(
                    "INSERT INTO block_text (block_id, role, content) VALUES (?1, ?2, ?3)",
                    params![new_block_id, role.map(role_str), content],
                )?;
            }
            Self::Quote {
                role,
                start_block_id,
                start_pos,
                end_block_id,
                end_pos,
            } => {
                conn.execute(
                    "INSERT INTO block_quote
                        (block_id, role, start_block_id, start_pos, end_block_id, end_pos)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        new_block_id,
                        role.map(role_str),
                        start_block_id,
                        start_pos,
                        end_block_id,
                        end_pos,
                    ],
                )?;
            }
            Self::Code {
                role,
                language,
                content,
            } => {
                conn.execute(
                    "INSERT INTO block_code (block_id, role, language, content) VALUES (?1, ?2, ?3, ?4)",
                    params![new_block_id, role.map(role_str), language, content],
                )?;
            }
        }
        Ok(())
    }

    /// Rewrite any internal block-id references through `remap`. Only
    /// `Quote` carries such references; other variants are no-ops.
    pub(super) fn remap(&mut self, remap: &HashMap<i64, i64>) {
        if let Self::Quote {
            start_block_id,
            end_block_id,
            ..
        } = self
        {
            if let Some(&new_sb) = remap.get(start_block_id) {
                *start_block_id = new_sb;
            }
            if let Some(&new_eb) = remap.get(end_block_id) {
                *end_block_id = new_eb;
            }
        }
    }
}

fn parse_role(s: Option<String>) -> Option<Role> {
    match s.as_deref() {
        Some("user") => Some(Role::User),
        Some("assistant") => Some(Role::Assistant),
        Some("system") => Some(Role::System),
        Some("tool") => Some(Role::Tool),
        _ => None,
    }
}

fn role_str(role: Role) -> &'static str {
    role.as_str()
}

// Small shim so `read` can surface an "unsupported block_type" in a uniform
// way without introducing a whole new error variant for a case that only
// matters during block cloning.
trait UnsupportedExt {
    fn into_unsupported(self, block_type: &str) -> StoreError;
}

impl UnsupportedExt for StoreError {
    fn into_unsupported(self, block_type: &str) -> StoreError {
        tracing::warn!(
            block_type,
            "BlockContent::read called on unsupported block type"
        );
        self
    }
}
