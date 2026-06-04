use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tracing::info;

const OAUTH_DEVICE_AUTH_URL: &str = "https://auth.kimi.com/api/oauth/device_authorization";
const OAUTH_TOKEN_URL: &str = "https://auth.kimi.com/api/oauth/token";
const OAUTH_CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
const OAUTH_DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const OAUTH_REFRESH_GRANT: &str = "refresh_token";
const REQUEST_TIMEOUT_SECS: u64 = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceAuth {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub token_type: String,
    pub expires_in: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum OAuthError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("oauth error {status}: {message}")]
    Api { status: u16, message: String },

    #[error("device code expired")]
    Expired,

    #[error("authorization denied")]
    Denied,

    #[error("session expired — please sign in again")]
    SessionExpired,

    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),
}

fn client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .build()
        .expect("failed to build oauth client")
}

fn form_body(params: &[(&str, &str)]) -> String {
    params.iter().map(|(k, v)| format!("{}={}", k, v)).collect::<Vec<_>>().join("&")
}

/// Step 1: Start the device flow. Returns the device auth info containing
/// the user_code and verification URI.
pub async fn start_device_auth() -> Result<DeviceAuth, OAuthError> {
    let client = client();
    let body = form_body(&[("client_id", OAUTH_CLIENT_ID)]);

    let response = client
        .post(OAUTH_DEVICE_AUTH_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(body)
        .send()
        .await?;

    let status = response.status();
    let text = response.text().await?;

    if !status.is_success() {
        return Err(OAuthError::Api {
            status: status.as_u16(),
            message: text,
        });
    }

    let auth: DeviceAuth = serde_json::from_str(&text)?;
    info!("device auth started");
    Ok(auth)
}

/// Step 2: Poll the token endpoint until the user approves, the code expires,
/// or an error occurs. Honors `authorization_pending` and `slow_down` per
/// RFC 8628.
pub async fn poll_device_token(device: &DeviceAuth) -> Result<TokenResponse, OAuthError> {
    let client = client();
    let mut interval = std::cmp::max(1, device.interval) * 1000;
    let deadline = std::time::Instant::now() + Duration::from_secs(device.expires_in);

    while std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(interval)).await;

        let body = form_body(&[
            ("client_id", OAUTH_CLIENT_ID),
            ("device_code", &device.device_code),
            ("grant_type", OAUTH_DEVICE_GRANT),
        ]);

        let response = client
            .post(OAUTH_TOKEN_URL)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .body(body)
            .send()
            .await?;

        let status = response.status();
        let text = response.text().await?;

        if status.is_success() {
            let tokens: TokenResponse = serde_json::from_str(&text)?;
            info!("device auth completed");
            return Ok(tokens);
        }

        let error_json: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let error_code = error_json["error"].as_str().unwrap_or("");

        match error_code {
            "authorization_pending" => continue,
            "slow_down" => {
                interval += 5000;
                continue;
            }
            "expired_token" => return Err(OAuthError::Expired),
            "access_denied" => return Err(OAuthError::Denied),
            _ => {
                return Err(OAuthError::Api {
                    status: status.as_u16(),
                    message: error_json["error_description"]
                        .as_str()
                        .unwrap_or(&text)
                        .to_string(),
                });
            }
        }
    }

    Err(OAuthError::Expired)
}

/// Refresh the access token using the refresh token.
pub async fn do_refresh_token(refresh: &str) -> Result<TokenResponse, OAuthError> {
    let client = client();
    let body = form_body(&[
        ("client_id", OAUTH_CLIENT_ID),
        ("refresh_token", refresh),
        ("grant_type", OAUTH_REFRESH_GRANT),
    ]);

    let response = client
        .post(OAUTH_TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(body)
        .send()
        .await?;

    let status = response.status();
    let text = response.text().await?;

    if !status.is_success() {
        // Detect expired/revoked refresh token so callers can prompt re-auth.
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
            if json["error"].as_str() == Some("invalid_grant") {
                return Err(OAuthError::SessionExpired);
            }
        }
        return Err(OAuthError::Api {
            status: status.as_u16(),
            message: text,
        });
    }

    let tokens: TokenResponse = serde_json::from_str(&text)?;
    info!("token refreshed");
    Ok(tokens)
}

/// Check if the token is about to expire (within 60 seconds).
pub fn is_token_expiring(expires_at: Option<i64>) -> bool {
    match expires_at {
        Some(ts) => {
            let now = chrono::Utc::now().timestamp_millis();
            ts - now < 60_000
        }
        None => true,
    }
}

/// Ensure the access token is fresh. If it's expiring or missing, refresh it.
/// Returns the (possibly new) access token and updated config fields.
pub async fn ensure_fresh_token(
    access_token: Option<String>,
    refresh: Option<String>,
    expires_at: Option<i64>,
) -> Result<(String, Option<String>, Option<i64>), OAuthError> {
    if !is_token_expiring(expires_at) {
        if let Some(token) = access_token {
            return Ok((token, refresh, expires_at));
        }
    }

    let refresh_token = refresh.ok_or_else(|| {
        OAuthError::Api {
            status: 401,
            message: "No refresh token available".to_string(),
        }
    })?;

    let tokens = do_refresh_token(&refresh_token).await?;
    let new_expires_at = chrono::Utc::now().timestamp_millis() + (tokens.expires_in as i64 * 1000);

    Ok((tokens.access_token, Some(tokens.refresh_token), Some(new_expires_at)))
}
