use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxProfile {
    pub worktree_path: PathBuf,
    pub allow_network: bool,
    pub extra_ro_binds: Vec<PathBuf>,
    pub extra_rw_binds: Vec<PathBuf>,
    pub env_vars: Vec<(String, String)>,
}

impl SandboxProfile {
    pub fn new(worktree_path: PathBuf) -> Self {
        Self {
            worktree_path,
            allow_network: false,
            extra_ro_binds: Vec::new(),
            extra_rw_binds: Vec::new(),
            env_vars: Vec::new(),
        }
    }

    pub fn to_bwrap_args(&self) -> Vec<String> {
        let mut args = vec![
            "--ro-bind".into(), "/".into(), "/".into(),
            "--dev".into(), "/dev".into(),
            "--proc".into(), "/proc".into(),
            "--tmpfs".into(), "/tmp".into(),
            "--bind".into(),
            self.worktree_path.to_string_lossy().into_owned(),
            self.worktree_path.to_string_lossy().into_owned(),
            "--die-with-parent".into(),
            "--new-session".into(),
        ];

        if !self.allow_network {
            args.push("--unshare-net".into());
        }

        for path in &self.extra_ro_binds {
            args.push("--ro-bind".into());
            args.push(path.to_string_lossy().into_owned());
            args.push(path.to_string_lossy().into_owned());
        }

        for path in &self.extra_rw_binds {
            args.push("--bind".into());
            args.push(path.to_string_lossy().into_owned());
            args.push(path.to_string_lossy().into_owned());
        }

        for (key, value) in &self.env_vars {
            args.push("--setenv".into());
            args.push(key.clone());
            args.push(value.clone());
        }

        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_profile_blocks_network() {
        let profile = SandboxProfile::new(PathBuf::from("/tmp/worktree"));
        let args = profile.to_bwrap_args();
        assert!(args.contains(&"--unshare-net".to_string()));
    }

    #[test]
    fn network_allowed_skips_unshare() {
        let mut profile = SandboxProfile::new(PathBuf::from("/tmp/worktree"));
        profile.allow_network = true;
        let args = profile.to_bwrap_args();
        assert!(!args.contains(&"--unshare-net".to_string()));
    }

    #[test]
    fn worktree_is_rw_bound() {
        let profile = SandboxProfile::new(PathBuf::from("/tmp/worktree"));
        let args = profile.to_bwrap_args();
        let bind_idx = args
            .windows(3)
            .position(|w| w[0] == "--bind" && w[1] == "/tmp/worktree" && w[2] == "/tmp/worktree");
        assert!(bind_idx.is_some());
    }

    #[test]
    fn extra_binds_appended() {
        let mut profile = SandboxProfile::new(PathBuf::from("/tmp/worktree"));
        profile.extra_ro_binds.push(PathBuf::from("/opt/tools"));
        profile.extra_rw_binds.push(PathBuf::from("/tmp/shared"));
        let args = profile.to_bwrap_args();
        assert!(args.contains(&"/opt/tools".to_string()));
        assert!(args.contains(&"/tmp/shared".to_string()));
    }
}
