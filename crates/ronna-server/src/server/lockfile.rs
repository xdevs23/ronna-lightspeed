//! Localhost discovery + auth artifact (docs/client-server.md §5):
//! `~/.ronna/server/<port>.lock`, mode 0600 inside a 0700 dir, holding the
//! port, the per-run random token, and the server's PID. Created on bind,
//! removed on graceful shutdown (the guard's `Drop`).
//!
//! Ungraceful death (SIGKILL, OOM, power loss) skips `Drop` and leaves the
//! file behind. §5's staleness rules keep the directory truthful: writers
//! sweep on startup ([`sweep_stale`]) and readers treat a lockfile as a lead,
//! not a fact. Deletion requires positive evidence — an unparseable file, a
//! dead PID, or a live PID (PID reuse) whose port refuses the connection or
//! answers the environment probe as something other than a Ronna server. An
//! ambiguous probe (timeout under load) keeps the lock.
//!
//! Sweeping connection-refused locks is race-free because [`serve`] binds its
//! listener *before* writing the lock: a lockfile on disk implies its port
//! was already accepting connections.
//!
//! [`serve`]: super::serve

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ronna_contracts::{EnvironmentProbe, Lockfile};

/// The spec'd lockfile directory: `~/.ronna/server`.
pub fn default_dir() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .ok_or_else(|| io::Error::other("HOME is not set; cannot place the server lockfile"))?;
    Ok(PathBuf::from(home).join(".ronna/server"))
}

/// Removes the lockfile when dropped — graceful shutdown, or any unwind that
/// still runs destructors.
pub struct LockfileGuard {
    path: PathBuf,
}

impl LockfileGuard {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for LockfileGuard {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_file(&self.path) {
            tracing::warn!(path = %self.path.display(), error = %e, "failed to remove lockfile");
        }
    }
}

/// Write `<dir>/<port>.lock` with the token and this process's PID, enforcing
/// 0700 on the directory and 0600 on the file even when they already existed
/// with looser modes.
pub fn write(dir: &Path, port: u16, token: &str) -> io::Result<LockfileGuard> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).or_else(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) }
    })?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;

    let path = dir.join(format!("{port}.lock"));
    let contents = serde_json::to_string_pretty(&Lockfile {
        port,
        token: token.to_owned(),
        pid: std::process::id(),
    })
    .expect("lockfile serialization is infallible");

    use std::io::Write as _;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)?;
    // Re-assert on the file too: OpenOptions::mode only applies at creation.
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(contents.as_bytes())?;

    tracing::info!(path = %path.display(), "lockfile written");
    Ok(LockfileGuard { path })
}

/// How long the sweep's probe waits before calling a lock ambiguous.
/// Ambiguity keeps the lock — deletion requires positive evidence.
const SWEEP_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

/// The verdict [`sweep_stale`] reaches for one lockfile.
enum Liveness {
    Live,
    Stale(&'static str),
    Ambiguous,
}

/// Startup sweep (docs/client-server.md §5): delete every stale `*.lock` in
/// `dir`, returning how many were removed. Runs before this server writes its
/// own lock. A missing directory is an empty sweep, not an error.
pub async fn sweep_stale(dir: &Path) -> io::Result<usize> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };

    let mut removed = 0;
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let verdict = match fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Lockfile>(&s).ok())
        {
            None => Liveness::Stale("unparseable"),
            Some(lock) => assess(&lock).await,
        };
        match verdict {
            Liveness::Live => {}
            Liveness::Ambiguous => {
                tracing::debug!(path = %path.display(), "lock probe ambiguous; keeping");
            }
            Liveness::Stale(reason) => {
                fs::remove_file(&path)?;
                tracing::info!(path = %path.display(), reason, "stale lockfile removed");
                removed += 1;
            }
        }
    }
    Ok(removed)
}

/// §5 liveness: dead PID ⇒ stale; live PID (possibly reused) ⇒ the recorded
/// port must answer the environment probe as a Ronna server. Connection
/// refused is positive evidence (bind-before-write invariant); a timeout or
/// other transport ambiguity is not.
async fn assess(lock: &Lockfile) -> Liveness {
    if !Path::new(&format!("/proc/{}", lock.pid)).exists() {
        return Liveness::Stale("process is dead");
    }

    let client = match reqwest::Client::builder().timeout(SWEEP_PROBE_TIMEOUT).build() {
        Ok(client) => client,
        Err(_) => return Liveness::Ambiguous,
    };
    let url = format!("http://127.0.0.1:{}/.well-known/ronna/environment", lock.port);
    match client.get(url).send().await {
        Ok(response) => match response.json::<EnvironmentProbe>().await {
            Ok(probe) if probe.app == "ronna" => Liveness::Live,
            _ => Liveness::Stale("port answers as something other than a ronna server"),
        },
        Err(e) if e.is_connect() => Liveness::Stale("port refuses connections"),
        Err(_) => Liveness::Ambiguous,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Above Linux's maximum PID (`pid_max` caps at 4194304), so `/proc/<pid>`
    /// can never exist.
    const DEAD_PID: u32 = 4_000_000_000;

    fn plant(dir: &Path, name: &str, contents: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, contents).unwrap();
        path
    }

    fn plant_lock(dir: &Path, port: u16, pid: u32) -> PathBuf {
        let contents =
            serde_json::to_string(&Lockfile { port, token: "t".into(), pid }).unwrap();
        plant(dir, &format!("{port}.lock"), &contents)
    }

    /// A bound-then-dropped listener yields a port that refuses connections.
    fn refused_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    #[test]
    fn lockfile_has_the_specced_permissions_contents_and_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("server");

        let guard = write(&dir, 4321, "tok-abc").unwrap();
        let path = guard.path().to_path_buf();
        assert_eq!(path, dir.join("4321.lock"));

        let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "lockfile dir must be 0700");
        let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600, "lockfile must be 0600");

        let parsed: Lockfile =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed.port, 4321);
        assert_eq!(parsed.token, "tok-abc");
        assert_eq!(parsed.pid, std::process::id());

        drop(guard);
        assert!(!path.exists(), "graceful shutdown removes the lockfile");
    }

    #[test]
    fn write_tightens_a_preexisting_loose_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("server");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();

        let _guard = write(&dir, 1, "t").unwrap();
        let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
    }

    #[tokio::test]
    async fn sweep_deletes_unparseable_dead_pid_and_refused_locks() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("server");

        let corrupt = plant(&dir, "9999.lock", "not json");
        let dead = plant_lock(&dir, 9998, DEAD_PID);
        let refused = plant_lock(&dir, refused_port(), std::process::id());
        let not_a_lock = plant(&dir, "README", "kept: sweep only touches *.lock");

        assert_eq!(sweep_stale(&dir).await.unwrap(), 3);
        assert!(!corrupt.exists());
        assert!(!dead.exists());
        assert!(!refused.exists());
        assert!(not_a_lock.exists());
    }

    #[tokio::test]
    async fn sweep_keeps_a_live_ronna_and_deletes_a_squatter() {
        use axum::{Json, Router, routing::get};

        async fn spawn(router: Router) -> u16 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });
            port
        }

        let ronna_port = spawn(Router::new().route(
            "/.well-known/ronna/environment",
            get(|| async {
                Json(EnvironmentProbe {
                    app: "ronna".into(),
                    version: "test".into(),
                    ready: true,
                })
            }),
        ))
        .await;
        let squatter_port = spawn(Router::new().route(
            "/.well-known/ronna/environment",
            get(|| async { Json(serde_json::json!({ "app": "definitely-not-ronna" })) }),
        ))
        .await;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("server");
        let live = plant_lock(&dir, ronna_port, std::process::id());
        let squatted = plant_lock(&dir, squatter_port, std::process::id());

        assert_eq!(sweep_stale(&dir).await.unwrap(), 1);
        assert!(live.exists(), "a responding ronna keeps its lock");
        assert!(!squatted.exists(), "a non-ronna answer is positive staleness evidence");
    }

    #[tokio::test]
    async fn sweep_keeps_an_ambiguous_lock_that_only_times_out() {
        // Accepts the TCP connection but never speaks HTTP: the probe times
        // out, which is ambiguity, not evidence.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                if let Ok((socket, _)) = listener.accept().await {
                    held.push(socket);
                }
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("server");
        let hung = plant_lock(&dir, port, std::process::id());

        assert_eq!(sweep_stale(&dir).await.unwrap(), 0);
        assert!(hung.exists(), "a timeout keeps the lock");
    }

    #[tokio::test]
    async fn sweep_of_a_missing_directory_is_an_empty_sweep() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(sweep_stale(&tmp.path().join("absent")).await.unwrap(), 0);
    }
}
