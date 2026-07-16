use rusqlite::OptionalExtension;

use crate::store::{StoreError, StoreTx, domain_migrate, domain_run};

use super::provider_module::mask_secret;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct KimiConfig {
    pub base_url: Option<String>,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_at: Option<i64>,
}

#[derive(Clone)]
pub struct KimiStore {
    tx: StoreTx,
}

impl KimiStore {
    pub async fn new(tx: StoreTx) -> Result<Self, StoreError> {
        let sqls = vec![
            "CREATE TABLE IF NOT EXISTS provider_kimi_oauth (
                provider_id   TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
                base_url      TEXT,
                access_token  TEXT,
                refresh_token TEXT,
                expires_at    INTEGER
            );",
            // Drop the old API-key table so we don't leave stale data around
            "DROP TABLE IF EXISTS provider_kimi;",
        ];
        domain_migrate(&tx, "kimi-oauth", sqls).await?;
        Ok(Self { tx })
    }

    pub async fn get_config(&self, provider_id: String) -> Result<Option<KimiConfig>, StoreError> {
        domain_run(&self.tx, "kimi-oauth", move |conn| {
            conn.prepare(
                "SELECT base_url, access_token, refresh_token, expires_at
                 FROM provider_kimi_oauth WHERE provider_id = ?1"
            )?
            .query_row([&provider_id], |row| {
                Ok(KimiConfig {
                    base_url: row.get(0)?,
                    access_token: row.get(1)?,
                    refresh_token: row.get(2)?,
                    expires_at: row.get(3)?,
                })
            })
            .optional()
            .map_err(Into::into)
        })
        .await
    }

    pub async fn save_config(&self, provider_id: String, config: KimiConfig) -> Result<(), StoreError> {
        domain_run(&self.tx, "kimi-oauth", move |conn| {
            conn.execute(
                "INSERT INTO provider_kimi_oauth
                 (provider_id, base_url, access_token, refresh_token, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(provider_id) DO UPDATE SET
                     base_url = excluded.base_url,
                     access_token = excluded.access_token,
                     refresh_token = excluded.refresh_token,
                     expires_at = excluded.expires_at",
                (
                    &provider_id,
                    &config.base_url,
                    &config.access_token,
                    &config.refresh_token,
                    &config.expires_at,
                ),
            )?;
            Ok(())
        })
        .await
    }

    pub async fn delete_config(&self, provider_id: String) -> Result<(), StoreError> {
        domain_run(&self.tx, "kimi-oauth", move |conn| {
            conn.execute(
                "DELETE FROM provider_kimi_oauth WHERE provider_id = ?1",
                [&provider_id],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn summary(&self, provider_id: String) -> Result<Option<String>, StoreError> {
        let config = match self.get_config(provider_id).await? {
            Some(c) => c,
            None => return Ok(None),
        };

        if config.access_token.as_ref().map(|t| !t.is_empty()).unwrap_or(false) {
            Ok(Some(mask_secret(config.access_token.as_ref().unwrap())))
        } else {
            Ok(Some("Not authenticated".to_string()))
        }
    }
}
