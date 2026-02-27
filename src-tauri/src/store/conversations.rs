use rusqlite::{OptionalExtension, params};
use tracing::warn;

use crate::chat::{BranchPoint, Conversation, ConversationModel};

use super::{Store, StoreError};

impl Store {
    pub fn create_conversation(
        &self,
        provider_id: &str,
        external_id: &str,
        display_name: &str,
        vendor: &str,
    ) -> Result<i64, StoreError> {
        let model_id = self.resolve_model(provider_id, external_id, display_name, vendor)?;
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO conversations (model_id) VALUES (?1)",
            [model_id],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn find_conversation(&self, id: i64) -> Result<Option<Conversation>, StoreError> {
        let conn = self.conn()?;
        conn.prepare(CONVERSATION_SELECT)?
            .query_row([id], row_to_conversation)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "{CONVERSATION_SELECT_BASE} ORDER BY c.created_at DESC"
        ))?;
        let rows = stmt
            .query_map([], row_to_conversation)?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted conversation")).ok())
            .collect();
        Ok(rows)
    }

    pub fn list_branches(&self, parent_id: i64) -> Result<Vec<Conversation>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "{CONVERSATION_SELECT_BASE} WHERE c.parent_id = ?1 ORDER BY c.created_at"
        ))?;
        let rows = stmt
            .query_map([parent_id], row_to_conversation)?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted conversation")).ok())
            .collect();
        Ok(rows)
    }

    pub fn update_conversation_title(
        &self,
        id: i64,
        title: &str,
        volatile: bool,
    ) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE conversations SET title = ?1, title_volatile = ?2 WHERE id = ?3",
            params![title, volatile, id],
        )?;
        Ok(())
    }

    pub fn delete_conversation(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
        Ok(())
    }

    // ─── Forking ────────────────────────────────────────────────────────

    pub fn fork_conversation(
        &self,
        source_id: i64,
        up_to_message_id: i64,
        override_provider_id: Option<&str>,
        override_external_id: Option<&str>,
        override_display_name: Option<&str>,
        override_vendor: Option<&str>,
    ) -> Result<i64, StoreError> {
        let fork_model_id = match (override_provider_id, override_external_id) {
            (Some(pid), Some(eid)) => {
                let name = override_display_name.unwrap_or(eid);
                let vendor = override_vendor.unwrap_or("");
                self.resolve_model(pid, eid, name, vendor)?
            }
            _ => {
                let conn = self.conn()?;
                conn.query_row(
                    "SELECT model_id FROM conversations WHERE id = ?1",
                    [source_id],
                    |row| row.get(0),
                )?
            }
        };

        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO conversations (parent_id, model_id) VALUES (?1, ?2)",
            (source_id, fork_model_id),
        )?;
        let fork_id = tx.last_insert_rowid();

        let cutoff: i64 = tx.query_row(
            "SELECT id FROM chat_messages WHERE chat_id = ?1 AND message_id = ?2",
            (source_id, up_to_message_id),
            |row| row.get(0),
        )?;

        tx.execute(
            "INSERT INTO chat_messages (chat_id, message_id)
             SELECT ?1, message_id FROM chat_messages
             WHERE chat_id = ?2 AND id <= ?3
             ORDER BY id",
            (fork_id, source_id, cutoff),
        )?;

        tx.commit()?;
        Ok(fork_id)
    }

    pub fn unlink_conversation(&self, id: i64) -> Result<(), StoreError> {
        let conn = self.conn()?;
        conn.execute("UPDATE conversations SET parent_id = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn branch_points(&self, conversation_id: i64) -> Result<Vec<BranchPoint>, StoreError> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT fork_msg.message_id, COUNT(*) as branch_count
             FROM conversations c
             JOIN (
                 SELECT cm.chat_id, MAX(cm.id) as max_junction_id
                 FROM chat_messages cm
                 WHERE cm.chat_id IN (SELECT id FROM conversations WHERE parent_id = ?1)
                 AND cm.message_id IN (SELECT message_id FROM chat_messages WHERE chat_id = ?1)
                 GROUP BY cm.chat_id
             ) last_shared ON last_shared.chat_id = c.id
             JOIN chat_messages fork_msg ON fork_msg.id = last_shared.max_junction_id
             WHERE c.parent_id = ?1
             GROUP BY fork_msg.message_id",
        )?;
        let rows = stmt
            .query_map([conversation_id], |row| {
                Ok(BranchPoint {
                    message_id: row.get(0)?,
                    branch_count: row.get(1)?,
                })
            })?
            .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted branch_point")).ok())
            .collect();
        Ok(rows)
    }
}

// ─── Row mapping ─────────────────────────────────────────────────────────

const CONVERSATION_SELECT_BASE: &str =
    "SELECT c.id, c.parent_id, c.title, c.title_volatile, c.created_at,
            m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
            COALESCE(p.name, m.provider_id)
     FROM conversations c
     JOIN models m ON m.id = c.model_id
     LEFT JOIN provider_instances p ON p.id = m.provider_id";

const CONVERSATION_SELECT: &str =
    "SELECT c.id, c.parent_id, c.title, c.title_volatile, c.created_at,
            m.id, m.external_id, m.display_name, m.vendor, m.provider_id,
            COALESCE(p.name, m.provider_id)
     FROM conversations c
     JOIN models m ON m.id = c.model_id
     LEFT JOIN provider_instances p ON p.id = m.provider_id
     WHERE c.id = ?1";

fn row_to_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        title: row.get(2)?,
        title_volatile: row.get::<_, i64>(3)? != 0,
        created_at: row.get(4)?,
        model: ConversationModel {
            id: row.get(5)?,
            external_id: row.get(6)?,
            display_name: row.get(7)?,
            vendor: row.get(8)?,
            provider_id: row.get(9)?,
            provider_name: row.get(10)?,
        },
    })
}
