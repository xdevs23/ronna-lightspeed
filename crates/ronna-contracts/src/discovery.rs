//! Discovery and attach contracts (docs/client-server.md §5): the readiness
//! probe every client polls before attaching, and the lockfile through which
//! localhost clients discover and authenticate to a running server.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The `GET /.well-known/ronna/environment` probe body.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct EnvironmentProbe {
    /// Always `"ronna"` — lets a client distinguish a Ronna server from
    /// whatever else answers on the port.
    pub app: String,
    pub version: String,
    /// True once the server's deferred init (provider registry, session
    /// manager, search registry, file store) has published — the server-level
    /// readiness gate. Clients poll until ready before attaching.
    pub ready: bool,
}

/// Contents of `~/.ronna/server/<port>.lock` (mode 0600 in a 0700 dir):
/// the port, the per-run random token, and the writing server's PID.
/// Filesystem permissions are the auth — possession of the token is proof
/// of local user identity. The PID feeds the staleness rules (§5): a reader
/// treats the file as a lead, not a fact, and writers sweep locks whose
/// process is dead or whose port no longer answers as a Ronna server.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct Lockfile {
    pub port: u16,
    pub token: String,
    pub pid: u32,
}
