mod linux;
pub mod wayland;

use std::path::PathBuf;

pub trait Platform {
    fn config_dir(&self) -> PathBuf;
    fn data_dir(&self) -> PathBuf;
    fn state_dir(&self) -> PathBuf;
    fn cache_dir(&self) -> PathBuf;
    fn runtime_dir(&self) -> PathBuf;

    fn ensure_all(&self) -> std::io::Result<()> {
        for dir in self.all_dirs() {
            std::fs::create_dir_all(&dir)?;
            tracing::debug!("ensured directory: {}", dir.display());
        }
        Ok(())
    }

    fn all_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.config_dir(),
            self.data_dir(),
            self.state_dir(),
            self.cache_dir(),
            self.runtime_dir(),
        ]
    }
}

pub fn current() -> impl Platform {
    linux::LinuxPlatform
}

pub fn ensure_directories(_app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let platform = current();
    platform.ensure_all()?;
    tracing::info!("platform directories initialized");
    Ok(())
}
