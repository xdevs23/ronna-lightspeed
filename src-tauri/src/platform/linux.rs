use std::env;
use std::path::PathBuf;

use super::Platform;

pub struct LinuxPlatform;

impl LinuxPlatform {
    fn home() -> PathBuf {
        env::var("HOME")
            .map(PathBuf::from)
            .expect("HOME environment variable not set")
    }
}

impl Platform for LinuxPlatform {
    fn config_dir(&self) -> PathBuf {
        env::var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Self::home().join(".config"))
            .join("ronna")
    }

    fn data_dir(&self) -> PathBuf {
        env::var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Self::home().join(".local/share"))
            .join("ronna")
    }

    fn state_dir(&self) -> PathBuf {
        env::var("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Self::home().join(".local/state"))
            .join("ronna")
    }

    fn cache_dir(&self) -> PathBuf {
        env::var("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| Self::home().join(".cache"))
            .join("ronna")
    }

    fn runtime_dir(&self) -> PathBuf {
        env::var("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp"))
            .join("ronna")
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
