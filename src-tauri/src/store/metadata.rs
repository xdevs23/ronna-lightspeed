use crate::store::{Store, StoreError};

impl Store {
    /// Insert a metadata row for a conversation.
    pub async fn insert_metadata(
        &self,
        conversation_id: i64,
        meta_type: &str,
        source_block_id: Option<i64>,
        content: Option<&str>,
    ) -> Result<i64, StoreError> {
        let meta_type = meta_type.to_owned();
        let content = content.map(|s| s.to_owned());
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO metadata (conversation_id, meta_type, source_block_id, content)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![conversation_id, meta_type, source_block_id, content],
            )?;
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    /// Check whether a metadata row of the given type exists for a conversation.
    pub async fn has_metadata(
        &self,
        conversation_id: i64,
        meta_type: &str,
    ) -> Result<bool, StoreError> {
        let meta_type = meta_type.to_owned();
        self.run(move |conn| {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM metadata WHERE conversation_id = ?1 AND meta_type = ?2)",
                rusqlite::params![conversation_id, meta_type],
                |row| row.get(0),
            )?;
            Ok(exists)
        })
        .await
    }

    /// Check whether a conversation has any assistant-role blocks (at least one
    /// complete turn has occurred).
    pub async fn has_assistant_blocks(&self, conversation_id: i64) -> Result<bool, StoreError> {
        self.run(move |conn| {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM blocks b
                    JOIN conversation_blocks cb ON cb.block_id = b.id
                    WHERE cb.conversation_id = ?1 AND b.role = 'assistant'
                )",
                [conversation_id],
                |row| row.get(0),
            )?;
            Ok(exists)
        })
        .await
    }
}
