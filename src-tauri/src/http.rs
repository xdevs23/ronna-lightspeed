use std::time::Duration;

const USER_AGENT: &str = "RonnaLightspeed/0.1 (+https://ronna-lightspeed.dev)";

/// Per-read inactivity window for streaming connections. If no bytes arrive
/// within this span the read fails fast instead of hanging on a half-open
/// socket. This is the single source of truth for the stream-idle window:
/// the application-level watchdog (`provider_module::STREAM_IDLE`, the primary
/// typed detector) derives from it, so the transport backstop and the watchdog
/// can never drift apart.
pub const STREAM_READ_TIMEOUT: Duration = Duration::from_secs(90);

/// Connection-establishment timeout. Bounded so a dead host fails promptly
/// rather than waiting on the OS default.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// App-wide HTTP client with Ronna user agent. Used for non-streaming requests
/// (model listing, auth) and as the base for streaming.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .expect("failed to build HTTP client")
}

/// Parse a `Retry-After` header as whole seconds, when present. Shared by the
/// providers' 429 classification so rate-limit backoff honors the server hint.
pub fn retry_after(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
}

/// HTTP client tuned for SSE streaming. Sets a per-read inactivity timeout
/// (NOT an overall request timeout, which would kill legitimately long
/// streams) so a stalled, half-open connection surfaces a transport error
/// rather than hanging indefinitely. Safe to reuse for non-streaming calls on
/// the same provider: `read_timeout` only bounds gaps between bytes, never the
/// total duration.
pub fn streaming_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(STREAM_READ_TIMEOUT)
        .build()
        .expect("failed to build streaming HTTP client")
}
