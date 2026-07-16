use rusqlite::OptionalExtension;
use tracing::warn;

use super::{ProviderInstance, Store, StoreError};

impl Store {
    pub async fn list_provider_instances(&self) -> Result<Vec<ProviderInstance>, StoreError> {
        self.run(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, type, name FROM provider_instances ORDER BY name",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(ProviderInstance {
                        id: row.get(0)?,
                        provider_type: row.get(1)?,
                        name: row.get(2)?,
                    })
                })?
                .filter_map(|r| r.map_err(|e| warn!(error = %e, "skipping corrupted provider row")).ok())
                .collect();
            Ok(rows)
        }).await
    }

    pub async fn find_provider_instance(&self, id: String) -> Result<Option<ProviderInstance>, StoreError> {
        self.run(move |conn| {
            conn.prepare("SELECT id, type, name FROM provider_instances WHERE id = ?1")?
                .query_row([&id], |row| {
                    Ok(ProviderInstance {
                        id: row.get(0)?,
                        provider_type: row.get(1)?,
                        name: row.get(2)?,
                    })
                })
                .optional()
                .map_err(Into::into)
        }).await
    }

    pub async fn save_provider_instance(&self, instance: ProviderInstance) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute(
                "INSERT INTO provider_instances (id, type, name)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET type = excluded.type, name = excluded.name",
                (&instance.id, &instance.provider_type, &instance.name),
            )?;
            Ok(())
        }).await
    }

    pub async fn delete_provider_instance(&self, id: String) -> Result<(), StoreError> {
        self.run(move |conn| {
            conn.execute("DELETE FROM provider_instances WHERE id = ?1", [&id])?;
            Ok(())
        }).await
    }

}
