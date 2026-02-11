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

use llm::providers::{ModelProvider, ProviderStore};
use platform::Platform;
use tauri::Manager;
use tracing_subscriber::{fmt, EnvFilter};

/// Query the Wayland compositor for `zxdg_decoration_manager_v1` support.
///
/// If the compositor advertises this protocol, it supports server-side
/// decorations (SSD) and will manage window chrome itself — our CSD
/// controls are redundant. If the protocol is absent (GNOME/Mutter)
/// or we're not on Wayland at all, we need our own window controls.
#[tauri::command]
fn show_window_controls() -> bool {
    !platform::wayland::compositor_supports_ssd()
}

#[tauri::command]
fn list_providers(store: tauri::State<'_, ProviderStore>) -> Vec<ModelProvider> {
    store.list()
}

#[tauri::command]
fn save_provider(provider: ModelProvider, store: tauri::State<'_, ProviderStore>) {
    store.save(provider);
}

#[tauri::command]
fn delete_provider(provider_id: String, store: tauri::State<'_, ProviderStore>) {
    store.delete(&provider_id);
}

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

            let config_dir = platform::current().config_dir();
            app.manage(ProviderStore::load(&config_dir));

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            show_window_controls,
            list_providers,
            save_provider,
            delete_provider,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Ronna Lightspeed");
}
