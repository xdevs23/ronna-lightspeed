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
                let block_id = insert_block(tx, conversation_id, "search_activity")?;
                tx.execute(
                    "INSERT INTO block_search_activity (block_id, tool_call_block_id, query)
                     VALUES (?1, ?2, ?3)",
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

    pub async fn insert_fetch_activity(
        &self,
        conversation_id: i64,
        tool_call_block_id: i64,
        url: String,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            super::transact(conn, |tx| {
                let block_id = insert_block(tx, conversation_id, "fetch_activity")?;
                tx.execute(
                    "INSERT INTO block_fetch_activity (block_id, tool_call_block_id, url)
                     VALUES (?1, ?2, ?3)",
                    params![block_id, tool_call_block_id, url],
                )?;
                Ok(block_id)
            })
        }).await
    }

    pub async fn insert_fetch_complete_block(
        &self,
        conversation_id: i64,
        activity_block_id: i64,
        mime: String,
        filename: String,
        total_bytes: i64,
    ) -> Result<i64, StoreError> {
        self.run(move |conn| {
            super::transact(conn, |tx| {
                let block_id = insert_block(tx, conversation_id, "fetch_complete")?;
                tx.execute(
                    "INSERT INTO block_fetch_complete (block_id, activity_block_id, mime, filename, total_bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![block_id, activity_block_id, mime, filename, total_bytes],
                )?;
                Ok(block_id)
            })
        }).await
    }
}
