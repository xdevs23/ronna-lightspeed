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

#[cfg(test)]
mod tests {
    use crate::chat::Role;
    use crate::store::Store;

    /// The full search lifecycle through the real store — activity →
    /// results → complete — read back through `list_blocks` with every FK
    /// resolving. The write path that failed on every stale live database
    /// (v14's rebuild is the schema-side pin; this is the store-side one).
    #[tokio::test]
    async fn search_lifecycle_persists_end_to_end() {
        let s = Store::in_memory().unwrap();
        let conv = s
            .create_conversation("p".into(), "m".into(), "m".into(), "".into())
            .await
            .unwrap();
        let call = s
            .insert_tool_call_block(conv, Role::Assistant, "c1".into(), "execute_code".into(), "{}".into(), false, None)
            .await
            .unwrap();

        let activity = s.insert_search_activity(conv, call, "rust sqlite".into()).await.unwrap();
        let first = s
            .insert_search_result_block(conv, activity, "Docs".into(), "https://a".into(), Some("snippet".into()))
            .await
            .unwrap();
        let second = s
            .insert_search_result_block(conv, activity, "Blog".into(), "https://b".into(), None)
            .await
            .unwrap();
        let complete = s.insert_search_complete_block(conv, activity).await.unwrap();

        let blocks = s.list_blocks(conv).await.unwrap();
        let by_id = |id: i64| blocks.iter().find(|b| b.id == id).expect("block listed");

        let activity_block = by_id(activity);
        assert_eq!(activity_block.block_type, "tool_activity");
        assert_eq!(activity_block.fields["tool_call_block_id"], serde_json::json!(call));
        assert_eq!(activity_block.fields["query"], serde_json::json!("rust sqlite"));

        let first_result = by_id(first);
        assert_eq!(first_result.block_type, "search_result");
        assert_eq!(first_result.fields["activity_block_id"], serde_json::json!(activity));
        assert_eq!(first_result.fields["title"], serde_json::json!("Docs"));
        assert_eq!(first_result.fields["snippet"], serde_json::json!("snippet"));

        let second_result = by_id(second);
        assert_eq!(second_result.fields["url"], serde_json::json!("https://b"));
        assert!(!second_result.fields.contains_key("snippet"));

        let complete_block = by_id(complete);
        assert_eq!(complete_block.block_type, "search_complete");
        assert_eq!(complete_block.fields["activity_block_id"], serde_json::json!(activity));
    }
}
