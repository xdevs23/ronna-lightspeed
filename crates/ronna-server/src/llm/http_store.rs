use rusqlite::OptionalExtension;

use crate::store::{StoreError, StoreTx, domain_migrate, domain_run};

use super::provider_module::mask_secret;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HttpProviderConfig {
    pub api_key: String,
    pub base_url: Option<String>,
}

/// Reusable domain store for HTTP-based providers that share a common
/// `(provider_id, api_key, base_url)` schema. Used by Anthropic, OpenAI,
/// and OpenRouter.
#[derive(Clone)]
pub struct HttpProviderStore {
    tx: StoreTx,
    domain: &'static str,
    table: &'static str,
}

impl HttpProviderStore {
    pub async fn new(
        tx: StoreTx,
        domain: &'static str,
        table: &'static str,
    ) -> Result<Self, StoreError> {
        let create_sql = format!(
            "CREATE TABLE IF NOT EXISTS {table} (
                provider_id TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
                api_key     TEXT NOT NULL,
                base_url    TEXT
            )"
        );
        let leaked: &'static str = Box::leak(create_sql.into_boxed_str());
        domain_migrate(&tx, domain, vec![leaked]).await?;
        Ok(Self { tx, domain, table })
    }

    pub async fn get_config(&self, provider_id: String) -> Result<Option<HttpProviderConfig>, StoreError> {
        let table = self.table;
        domain_run(&self.tx, self.domain, move |conn| {
            conn.prepare(&format!(
                "SELECT api_key, base_url FROM {table} WHERE provider_id = ?1"
            ))?
            .query_row([&provider_id], |row| {
                Ok(HttpProviderConfig {
                    api_key: row.get(0)?,
                    base_url: row.get(1)?,
                })
            })
            .optional()
            .map_err(Into::into)
        })
        .await
    }

    pub async fn save_config(&self, provider_id: String, config: HttpProviderConfig) -> Result<(), StoreError> {
        let table = self.table;
        domain_run(&self.tx, self.domain, move |conn| {
            conn.execute(
                &format!(
                    "INSERT INTO {table} (provider_id, api_key, base_url)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(provider_id) DO UPDATE SET
                         api_key = excluded.api_key,
                         base_url = excluded.base_url"
                ),
                (&provider_id, &config.api_key, &config.base_url),
            )?;
            Ok(())
        })
        .await
    }

    pub async fn delete_config(&self, provider_id: String) -> Result<(), StoreError> {
        let table = self.table;
        domain_run(&self.tx, self.domain, move |conn| {
            conn.execute(
                &format!("DELETE FROM {table} WHERE provider_id = ?1"),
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

        let mut parts = Vec::new();
        if !config.api_key.is_empty() {
            parts.push(mask_secret(&config.api_key));
        }
        if let Some(ref url) = config.base_url {
            parts.push(url.clone());
        }
        Ok(if parts.is_empty() {
            None
        } else {
            Some(parts.join(" · "))
        })
    }
}
