//! The axum HTTP/WS layer (docs/client-server.md §2): the readiness probe at
//! `/.well-known/ronna/environment`, the token-authenticated WebSocket at
//! `/ws`, optional static SPA serving, and the lockfile lifecycle. Everything
//! behavioral lives below this layer — the router is adapters over
//! [`AppContext`], exactly like the desktop shell's command table.

pub mod auth;
pub mod lockfile;
pub mod rpc;
pub mod ws;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use ronna_contracts::EnvironmentProbe;
use tower_http::services::{ServeDir, ServeFile};

use crate::app_context::AppContext;
use auth::{AuthPolicy, LocalTokenPolicy};

/// Per-server immutable state shared by every route.
pub(crate) struct ServerState {
    pub ctx: AppContext,
    pub policy: Arc<dyn AuthPolicy>,
}

pub struct ServeOptions {
    /// 0 = OS-assigned; the bound port lands in the lockfile either way.
    pub port: u16,
    /// Serve the built SPA from this directory (with an `index.html`
    /// fallback, so client-side routes deep-link). `None` = API-only.
    pub dist: Option<PathBuf>,
    /// Lockfile directory override; defaults to `~/.ronna/server`.
    pub lock_dir: Option<PathBuf>,
    /// Pre-minted token (the future desktop-shell stdin bootstrap hands one
    /// in); `None` mints a fresh per-run random token.
    pub token: Option<String>,
}

/// Run the server in the foreground until SIGINT. Binds loopback only —
/// binding beyond localhost is an explicit future opt-in that arrives with
/// the bearer policy, not before (docs/client-server.md §5).
///
/// Headless supervision (systemd user unit, socket activation) is a recorded
/// TODO by decision — settled question 5; deliberately not built yet.
pub async fn serve(ctx: AppContext, options: ServeOptions) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", options.port)).await?;
    let port = listener.local_addr()?.port();

    let token = options.token.unwrap_or_else(mint_token);
    let lock_dir = match options.lock_dir {
        Some(dir) => dir,
        None => lockfile::default_dir()?,
    };
    // §5 writer's duty: sweep stale locks before adding our own. A failed
    // sweep degrades discovery hygiene, never startup.
    match lockfile::sweep_stale(&lock_dir).await {
        Ok(0) => {}
        Ok(removed) => tracing::info!(removed, "stale lockfiles swept"),
        Err(e) => tracing::warn!(error = %e, "lockfile sweep failed; continuing"),
    }
    let guard = lockfile::write(&lock_dir, port, &token)?;

    let app = router(ctx, Arc::new(LocalTokenPolicy::new(token)), options.dist);

    tracing::info!(port, lockfile = %guard.path().display(), "ronna server listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown signal received");
        })
        .await?;

    drop(guard); // graceful shutdown removes the lockfile
    Ok(())
}

/// Assemble the router. Factored out of [`serve`] so tests drive the exact
/// production routes in-process against their own listener and policy.
pub(crate) fn router(
    ctx: AppContext,
    policy: Arc<dyn AuthPolicy>,
    dist: Option<PathBuf>,
) -> Router {
    let state = Arc::new(ServerState { ctx, policy });

    let mut app = Router::new()
        .route("/.well-known/ronna/environment", get(probe))
        .route("/ws", get(ws::upgrade))
        .with_state(state);

    if let Some(dist) = dist {
        let index = ServeFile::new(dist.join("index.html"));
        app = app.fallback_service(ServeDir::new(dist).fallback(index));
    }

    app
}

/// The readiness probe. `ready` is the server-level readiness gate: false
/// until the deferred init has published every core handle, so a client (or
/// the future desktop shell poll loop) knows when attaching will not hang.
async fn probe(State(state): State<Arc<ServerState>>) -> Json<EnvironmentProbe> {
    Json(EnvironmentProbe {
        app: "ronna".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        ready: state.ctx.ready(),
    })
}

/// Per-run random bearer secret for the lockfile: two v4 UUIDs (244 random
/// bits), hex-compact. Never logged.
fn mint_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
