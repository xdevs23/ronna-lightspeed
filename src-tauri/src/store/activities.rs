use rusqlite::params;

use super::messages::insert_block;
use super::{Store, StoreError};

impl Store {
    pub async fn insert_search_activity(
        &self,
        conversation_id: i64,
        tool_call_block_id: i64,
        query: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            super::transact(conn, |tx| {
                let block_id = insert_block(tx, conversation_id, "tool_activity")?;
                tx.execute(
                    "INSERT INTO block_tool_activity (block_id, tool_call_block_id, activity_type, query)
                     VALUES (?1, ?2, 'search', ?3)",
                    params![block_id, tool_call_block_id, query],
                )?;
                Ok(block_id)
            })
        }).await
    }

    pub async fn insert_search_result_block(
        &self,
        conversation_id: i64,
        activity_block_id: i64,
        title: String,
        url: String,
        snippet: Option<String>,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            super::transact(conn, |tx| {
                let block_id = insert_block(tx, conversation_id, "search_result")?;
                tx.execute(
                    "INSERT INTO block_search_result (block_id, activity_block_id, title, url, snippet)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![block_id, activity_block_id, title, url, snippet],
                )?;
                Ok(block_id)
            })
        }).await
    }

    pub async fn insert_search_complete_block(
        &self,
        conversation_id: i64,
        activity_block_id: i64,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            super::transact(conn, |tx| {
                let block_id = insert_block(tx, conversation_id, "search_complete")?;
                tx.execute(
                    "INSERT INTO block_search_complete (block_id, activity_block_id)
                     VALUES (?1, ?2)",
                    params![block_id, activity_block_id],
                )?;
                Ok(block_id)
            })
        }).await
    }
}
