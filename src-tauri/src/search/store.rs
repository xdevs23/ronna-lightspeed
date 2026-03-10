use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::{StoreError, StoreTx, domain_migrate, domain_run};

const DOMAIN: &str = "search";

const MIGRATIONS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS search_providers (
        id           TEXT PRIMARY KEY,
        provider_type TEXT NOT NULL,
        name         TEXT NOT NULL,
        api_key      TEXT
    );",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchProviderRow {
    pub id: String,
    pub provider_type: String,
    pub name: String,
    pub api_key: Option<String>,
}

#[derive(Clone)]
pub struct SearchStore {
    tx: StoreTx,
}

impl SearchStore {
    pub async fn new(tx: StoreTx) -> Result<Self, StoreError> {
        domain_migrate(&tx, DOMAIN, MIGRATIONS.to_vec()).await?;
        Ok(Self { tx })
    }

    pub async fn list(&self) -> Result<Vec<SearchProviderRow>, StoreError> {
        domain_run(&self.tx, DOMAIN, |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, provider_type, name, api_key
                 FROM search_providers ORDER BY name",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(SearchProviderRow {
                        id: row.get(0)?,
                        provider_type: row.get(1)?,
                        name: row.get(2)?,
                        api_key: row.get(3)?,
                    })
                })?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        })
        .await
    }

    pub async fn get(&self, id: String) -> Result<Option<SearchProviderRow>, StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.prepare(
                "SELECT id, provider_type, name, api_key
                 FROM search_providers WHERE id = ?1",
            )?
            .query_row([&id], |row| {
                Ok(SearchProviderRow {
                    id: row.get(0)?,
                    provider_type: row.get(1)?,
                    name: row.get(2)?,
                    api_key: row.get(3)?,
                })
            })
            .optional()
            .map_err(Into::into)
        })
        .await
    }

    pub async fn save(&self, row: SearchProviderRow) -> Result<(), StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.execute(
                "INSERT INTO search_providers (id, provider_type, name, api_key)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                     provider_type = excluded.provider_type,
                     name = excluded.name,
                     api_key = excluded.api_key",
                params![row.id, row.provider_type, row.name, row.api_key],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn delete(&self, id: String) -> Result<(), StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.execute("DELETE FROM search_providers WHERE id = ?1", [&id])?;
            Ok(())
        })
        .await
    }
}
