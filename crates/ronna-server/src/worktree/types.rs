use std::fmt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct WorktreeInfo {
    pub name: String,
    pub path: PathBuf,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProjectHash(String);

impl ProjectHash {
    pub fn from_repo_path(repo_path: &Path) -> Self {
        let canonical = repo_path
            .canonicalize()
            .unwrap_or_else(|_| repo_path.to_path_buf());
        let mut hasher = Sha256::new();
        hasher.update(canonical.to_string_lossy().as_bytes());
        let result = hasher.finalize();
        Self(hex::encode(&result[..8]))
    }
}

impl fmt::Display for ProjectHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ProjectHash {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_hash_deterministic() {
        let path = Path::new("/tmp/test-repo");
        let h1 = ProjectHash::from_repo_path(path);
        let h2 = ProjectHash::from_repo_path(path);
        assert_eq!(h1, h2);
    }

    #[test]
    fn project_hash_is_hex_16_chars() {
        let path = Path::new("/tmp/test-repo");
        let hash = ProjectHash::from_repo_path(path);
        assert_eq!(hash.0.len(), 16);
        assert!(hash.0.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
