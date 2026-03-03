use rusqlite::{OptionalExtension, params};

use crate::store::{StoreError, StoreTx, domain_migrate, domain_run};

use super::AuthStatus;

const DOMAIN: &str = "claude_code";

const MIGRATIONS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS provider_claude_code (
        provider_id      TEXT PRIMARY KEY REFERENCES provider_instances(id) ON DELETE CASCADE,
        source           TEXT NOT NULL DEFAULT 'auto_detect',
        flake_url        TEXT,
        binary_path      TEXT,
        use_subscription INTEGER NOT NULL DEFAULT 1,
        api_key          TEXT
    );

    CREATE TABLE IF NOT EXISTS provider_claude_code_sessions (
        conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
        session_id      TEXT NOT NULL,
        created_at      TEXT NOT NULL DEFAULT (datetime('now'))
    );",
    "ALTER TABLE provider_claude_code_sessions ADD COLUMN sent_block_id INTEGER NOT NULL DEFAULT 0;",
];

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClaudeCodeConfig {
    pub source: String,
    pub flake_url: Option<String>,
    pub binary_path: Option<String>,
    pub use_subscription: bool,
    pub api_key: Option<String>,
}

#[derive(Clone)]
pub struct ClaudeCodeStore {
    tx: StoreTx,
}

impl ClaudeCodeStore {
    pub async fn new(tx: StoreTx) -> Result<Self, StoreError> {
        domain_migrate(&tx, DOMAIN, MIGRATIONS.to_vec()).await?;
        Ok(Self { tx })
    }

    pub async fn get_config(&self, provider_id: String) -> Result<Option<ClaudeCodeConfig>, StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.prepare(
                "SELECT source, flake_url, binary_path, use_subscription, api_key
                 FROM provider_claude_code WHERE provider_id = ?1",
            )?
            .query_row([&provider_id], |row| {
                Ok(ClaudeCodeConfig {
                    source: row.get(0)?,
                    flake_url: row.get(1)?,
                    binary_path: row.get(2)?,
                    use_subscription: row.get::<_, i64>(3)? != 0,
                    api_key: row.get(4)?,
                })
            })
            .optional()
            .map_err(Into::into)
        }).await
    }

    pub async fn save_config(&self, provider_id: String, config: ClaudeCodeConfig) -> Result<(), StoreError> {
        let use_sub: i32 = if config.use_subscription { 1 } else { 0 };
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.execute(
                "INSERT INTO provider_claude_code
                    (provider_id, source, flake_url, binary_path, use_subscription, api_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(provider_id) DO UPDATE SET
                     source = excluded.source,
                     flake_url = excluded.flake_url,
                     binary_path = excluded.binary_path,
                     use_subscription = excluded.use_subscription,
                     api_key = excluded.api_key",
                params![
                    provider_id,
                    config.source,
                    config.flake_url,
                    config.binary_path,
                    use_sub,
                    config.api_key,
                ],
            )?;
            Ok(())
        }).await
    }

    pub async fn delete_config(&self, provider_id: String) -> Result<(), StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.execute(
                "DELETE FROM provider_claude_code WHERE provider_id = ?1",
                [&provider_id],
            )?;
            Ok(())
        }).await
    }

    pub async fn get_session(&self, conversation_id: i64) -> Result<Option<String>, StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.prepare(
                "SELECT session_id FROM provider_claude_code_sessions WHERE conversation_id = ?1",
            )?
            .query_row([conversation_id], |row| row.get(0))
            .optional()
            .map_err(Into::into)
        }).await
    }

    pub async fn save_session(
        &self,
        conversation_id: i64,
        session_id: String,
    ) -> Result<(), StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.execute(
                "INSERT INTO provider_claude_code_sessions (conversation_id, session_id)
                 VALUES (?1, ?2)
                 ON CONFLICT(conversation_id) DO UPDATE SET session_id = excluded.session_id",
                params![conversation_id, session_id],
            )?;
            Ok(())
        }).await
    }

    pub async fn load_sent_block_id(&self, conversation_id: i64) -> Result<i64, StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.prepare(
                "SELECT sent_block_id FROM provider_claude_code_sessions WHERE conversation_id = ?1",
            )?
            .query_row([conversation_id], |row| row.get(0))
            .optional()
            .map(|opt| opt.unwrap_or(0))
            .map_err(Into::into)
        }).await
    }

    pub async fn update_sent_block_id(&self, conversation_id: i64, block_id: i64) -> Result<(), StoreError> {
        domain_run(&self.tx, DOMAIN, move |conn| {
            conn.execute(
                "UPDATE provider_claude_code_sessions SET sent_block_id = ?1 WHERE conversation_id = ?2",
                params![block_id, conversation_id],
            )?;
            Ok(())
        }).await
    }

    pub async fn summary(&self, provider_id: String) -> Result<Option<String>, StoreError> {
        let config = match self.get_config(provider_id).await? {
            Some(c) => c,
            None => return Ok(None),
        };

        let mut parts = Vec::new();
        if let Some(ref path) = config.binary_path {
            if let Some(version) = super::cli_version(path) {
                parts.push(version);
            }
        }
        match super::check_auth(config.binary_path.as_deref()) {
            AuthStatus::Authenticated => parts.push("Authenticated".into()),
            AuthStatus::NotAuthenticated => parts.push("Not authenticated".into()),
            AuthStatus::CliNotFound => parts.push("CLI not found".into()),
        }
        Ok(if parts.is_empty() { None } else { Some(parts.join(" · ")) })
    }
}
