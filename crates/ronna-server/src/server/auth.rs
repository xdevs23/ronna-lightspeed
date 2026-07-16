//! The per-connection auth seam (docs/client-server.md §5): auth is a policy
//! object resolved at the WebSocket upgrade. Adding LAN/bearer later means
//! adding a policy implementation — the protocol and the upgrade path do not
//! change (settled question 4).

/// What a connecting client offered as credentials, extracted from the
/// upgrade request before any policy runs. Carries every credential surface
/// the protocol defines so a future policy (bearer) reads from the same
/// offer instead of reshaping the upgrade.
pub struct ConnectionOffer {
    /// The `?token=` query parameter — the lockfile flow (browsers cannot set
    /// WebSocket headers).
    pub token: Option<String>,
    /// An `Authorization: Bearer …` header value, if present. Unused by the
    /// localhost policy; the seam for LAN/remote.
    pub bearer: Option<String>,
}

/// Decides whether an upgrade may proceed. Resolved once per connection.
pub trait AuthPolicy: Send + Sync {
    fn authorize(&self, offer: &ConnectionOffer) -> bool;
}

/// Localhost v1: the per-run random token from the lockfile
/// (`~/.ronna/server/<port>.lock`). Filesystem permissions are the auth —
/// possession of the token proves local user identity.
pub struct LocalTokenPolicy {
    token: String,
}

impl LocalTokenPolicy {
    pub fn new(token: String) -> Self {
        Self { token }
    }
}

impl AuthPolicy for LocalTokenPolicy {
    fn authorize(&self, offer: &ConnectionOffer) -> bool {
        offer
            .token
            .as_deref()
            .is_some_and(|offered| constant_time_eq(offered.as_bytes(), self.token.as_bytes()))
    }
}

/// Length-safe constant-time comparison — no early exit on the first
/// mismatching byte, so response timing leaks nothing about the token.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_policy_accepts_only_the_exact_token() {
        let policy = LocalTokenPolicy::new("secret".into());
        let offer = |token: Option<&str>| ConnectionOffer {
            token: token.map(Into::into),
            bearer: None,
        };
        assert!(policy.authorize(&offer(Some("secret"))));
        assert!(!policy.authorize(&offer(Some("secret2"))));
        assert!(!policy.authorize(&offer(Some(""))));
        assert!(!policy.authorize(&offer(None)));
    }

    #[test]
    fn bearer_alone_does_not_satisfy_the_localhost_policy() {
        let policy = LocalTokenPolicy::new("secret".into());
        let offer = ConnectionOffer {
            token: None,
            bearer: Some("secret".into()),
        };
        assert!(!policy.authorize(&offer));
    }
}
