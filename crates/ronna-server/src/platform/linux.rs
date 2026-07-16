use std::env;
use std::path::PathBuf;

use super::Platform;

const APP_DIR: &str = "ronna";

pub struct LinuxPlatform;

impl LinuxPlatform {
    fn home() -> PathBuf {
        env::var("HOME")
            .map(PathBuf::from)
            .expect("HOME must be set on Linux per POSIX")
    }

    fn xdg_or(var: &str, fallback: &str) -> PathBuf {
        env::var(var)
            .map(PathBuf::from)
            .unwrap_or_else(|_| Self::home().join(fallback))
            .join(APP_DIR)
    }
}

impl Platform for LinuxPlatform {
    fn config_dir(&self) -> PathBuf {
        Self::xdg_or("XDG_CONFIG_HOME", ".config")
    }

    fn data_dir(&self) -> PathBuf {
        Self::xdg_or("XDG_DATA_HOME", ".local/share")
    }

    fn state_dir(&self) -> PathBuf {
        Self::xdg_or("XDG_STATE_HOME", ".local/state")
    }

    fn cache_dir(&self) -> PathBuf {
        Self::xdg_or("XDG_CACHE_HOME", ".cache")
    }

    fn runtime_dir(&self) -> PathBuf {
        env::var("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp"))
            .join(APP_DIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories_end_with_ronna() {
        let p = LinuxPlatform;
        for dir in p.all_dirs() {
            assert_eq!(dir.file_name().unwrap(), "ronna");
        }
    }

    #[test]
    fn xdg_override_works() {
        unsafe { env::set_var("XDG_CONFIG_HOME", "/tmp/test-xdg-config") };
        let p = LinuxPlatform;
        assert_eq!(p.config_dir(), PathBuf::from("/tmp/test-xdg-config/ronna"));
        unsafe { env::remove_var("XDG_CONFIG_HOME") };
    }
}
