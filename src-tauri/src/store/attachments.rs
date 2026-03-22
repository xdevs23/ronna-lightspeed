use std::ops::Range;

use rusqlite::params;

use super::{Store, StoreError};

/// Metadata for a persisted attachment.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Attachment {
    pub id: String,
    pub url: Option<String>,
    pub filename: String,
    pub mime: String,
    pub total_size: i64,
    pub created_at: String,
}

/// A contiguous byte range that has been downloaded.
#[derive(Debug, Clone)]
pub struct ByteRange {
    pub start: i64,
    pub end: i64,
}

impl Store {
    /// Create an attachment record. Does NOT write any file bytes —
    /// the caller creates the sparse file and downloads ranges separately.
    pub async fn create_attachment(
        &self,
        id: String,
        url: Option<String>,
        filename: String,
        mime: String,
        total_size: i64,
        headers: Vec<(String, String)>,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO attachments (id, url, filename, mime, total_size)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, url, filename, mime, total_size],
            )?;
            for (name, value) in &headers {
                tx.execute(
                    "INSERT INTO attachment_headers (attachment_id, name, value)
                     VALUES (?1, ?2, ?3)",
                    params![id, name, value],
                )?;
            }
            tx.commit()?;
            Ok(())
        }).await
    }

    /// Look up an attachment by ID.
    pub async fn find_attachment(&self, id: String) -> Result<Option<Attachment>, StoreError> {
        self.run(move |conn| {
            conn.prepare(
                "SELECT id, url, filename, mime, total_size, created_at
                 FROM attachments WHERE id = ?1",
            )?
            .query_row(params![id], |row| {
                Ok(Attachment {
                    id: row.get(0)?,
                    url: row.get(1)?,
                    filename: row.get(2)?,
                    mime: row.get(3)?,
                    total_size: row.get(4)?,
                    created_at: row.get(5)?,
                })
            })
            .optional()
            .map_err(Into::into)
        }).await
    }

    /// Get a response header value for an attachment.
    pub async fn get_attachment_header(
        &self,
        attachment_id: String,
        name: String,
    ) -> Result<Option<String>, StoreError> {
        self.run(move |conn| {
            conn.prepare(
                "SELECT value FROM attachment_headers
                 WHERE attachment_id = ?1 AND name = ?2",
            )?
            .query_row(params![attachment_id, name], |row| row.get(0))
            .optional()
            .map_err(Into::into)
        }).await
    }

    /// Get all downloaded byte ranges for an attachment, sorted by start.
    pub async fn get_attachment_ranges(
        &self,
        attachment_id: String,
    ) -> Result<Vec<ByteRange>, StoreError> {
        self.run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT start, end FROM attachment_ranges
                 WHERE attachment_id = ?1 ORDER BY start",
            )?;
            let rows = stmt.query_map(params![attachment_id], |row| {
                Ok(ByteRange {
                    start: row.get(0)?,
                    end: row.get(1)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        }).await
    }

    /// Record a downloaded byte range. Merges with adjacent/overlapping ranges
    /// in a single transaction.
    pub async fn add_attachment_range(
        &self,
        attachment_id: String,
        start: i64,
        end: i64,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            let tx = conn.transaction()?;

            // Find all ranges that overlap or are adjacent to [start, end].
            // Adjacent means the gap is 0 (e.g. [0,100] and [101,200] merge).
            let overlapping: Vec<(i64, i64)> = {
                let mut stmt = tx.prepare(
                    "SELECT start, end FROM attachment_ranges
                     WHERE attachment_id = ?1
                       AND start <= ?3 + 1
                       AND end >= ?2 - 1
                     ORDER BY start",
                )?;
                stmt.query_map(params![attachment_id, start, end], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
                })?
                .filter_map(|r| r.ok())
                .collect()
            };

            if overlapping.is_empty() {
                tx.execute(
                    "INSERT INTO attachment_ranges (attachment_id, start, end)
                     VALUES (?1, ?2, ?3)",
                    params![attachment_id, start, end],
                )?;
            } else {
                let merged_start = overlapping.iter().map(|r| r.0).min().unwrap().min(start);
                let merged_end = overlapping.iter().map(|r| r.1).max().unwrap().max(end);

                // Delete all overlapping ranges
                tx.execute(
                    "DELETE FROM attachment_ranges
                     WHERE attachment_id = ?1
                       AND start <= ?3 + 1
                       AND end >= ?2 - 1",
                    params![attachment_id, start, end],
                )?;

                // Insert the merged range
                tx.execute(
                    "INSERT INTO attachment_ranges (attachment_id, start, end)
                     VALUES (?1, ?2, ?3)",
                    params![attachment_id, merged_start, merged_end],
                )?;
            }

            tx.commit()?;
            Ok(())
        }).await
    }

    /// Check if a byte range is fully covered by downloaded ranges.
    pub async fn has_attachment_range(
        &self,
        attachment_id: String,
        start: i64,
        end: i64,
    ) -> Result<bool, StoreError> {
        self.run(move |conn| {
            // A range [start, end] is covered if there exists a single
            // downloaded range that contains it entirely.
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM attachment_ranges
                 WHERE attachment_id = ?1
                   AND start <= ?2
                   AND end >= ?3",
                params![attachment_id, start, end],
                |row| row.get(0),
            )?;
            Ok(count > 0)
        }).await
    }

    /// Find which sub-ranges within [start, end] are missing (not yet downloaded).
    pub async fn missing_ranges(
        &self,
        attachment_id: String,
        start: i64,
        end: i64,
    ) -> Result<Vec<Range<i64>>, StoreError> {
        let downloaded = self.get_attachment_ranges(attachment_id).await?;
        let mut missing = Vec::new();
        let mut cursor = start;

        for range in &downloaded {
            if range.start > cursor && cursor < end {
                missing.push(cursor..range.start.min(end));
            }
            cursor = cursor.max(range.end + 1);
        }
        if cursor < end {
            missing.push(cursor..end);
        }

        Ok(missing)
    }

    /// Update the mime type for an attachment. Called when the real GET
    /// response disagrees with what HEAD reported.
    pub async fn update_attachment_mime(
        &self,
        id: String,
        mime: String,
    ) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "UPDATE attachments SET mime = ?2 WHERE id = ?1",
                params![id, mime],
            )?;
            Ok(())
        }).await
    }

    /// Delete an attachment record and its ranges/headers.
    /// The caller is responsible for removing the file from disk.
    pub async fn delete_attachment(&self, id: String) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute("DELETE FROM attachments WHERE id = ?1", params![id])?;
            Ok(())
        }).await
    }
}

use rusqlite::OptionalExtension;
