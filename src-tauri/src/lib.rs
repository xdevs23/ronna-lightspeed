pub mod actions;
pub mod agent;
pub mod context;
pub mod lattice;
pub mod llm;
pub mod project;
pub mod sandbox;
pub mod session;
pub mod skills;
pub mod worktree;
mod platform;

use tracing_subscriber::{fmt, EnvFilter};

pub fn run() {
    fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .json()
        .init();

    let mut builder = tauri::Builder::default();

    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|_app, _args, _cwd| {}));
    }

    builder
        .setup(|app| {
            platform::ensure_directories(app)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to run Ronna Lightspeed");
}
