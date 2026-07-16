//! `ronna` — the canonical server/CLI binary (docs/client-server.md §2:
//! fully usable standalone; the desktop shell is packaging around it).
//!
//! `ronna serve` runs the headless server in the foreground: same core,
//! same database, same push bus as the desktop app — plus the HTTP/WS layer.
//! Supervision (systemd user unit) is a recorded TODO by decision (settled
//! question 5); intentionally not built yet.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use ronna_server::platform::{self, Platform};
use ronna_server::{bootstrap, server, HarnessLocator};
use tracing_subscriber::{fmt, EnvFilter};

#[derive(Parser)]
#[command(name = "ronna", about = "Ronna Lightspeed server")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the headless server in the foreground.
    Serve {
        /// Port to bind on 127.0.0.1 (0 = OS-assigned; the lockfile carries
        /// the bound port either way).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Serve the built SPA from this directory.
        #[arg(long)]
        dist: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("info,lopdf=warn,reqwest=warn,hyper=warn,hyper_util=warn")
    });
    fmt().with_env_filter(filter).json().init();

    let Cli { command } = Cli::parse();
    match command {
        Command::Serve { port, dist } => {
            platform::ensure_directories().map_err(|e| std::io::Error::other(e.to_string()))?;
            let config_dir = platform::current().config_dir();
            let db_path = platform::current().data_dir().join("ronna.db");

            // Headless: no shell resource dir — FHS + dev harness tiers only.
            let core = bootstrap::open(&db_path, &config_dir, HarnessLocator::new())
                .map_err(std::io::Error::other)?;
            let ctx = core.ctx.clone();

            // The deferred init runs alongside the listener: the probe
            // reports ready=false until it publishes (the readiness gate).
            tokio::spawn(bootstrap::start(core));

            server::serve(
                ctx,
                server::ServeOptions {
                    port,
                    dist,
                    lock_dir: None,
                    token: None,
                },
            )
            .await
        }
    }
}
