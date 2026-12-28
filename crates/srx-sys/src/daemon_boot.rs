//! Zero-dependency OS daemon bootstrap primitives, stale-socket reap, and `0o600` rotating log.

use crate::{AdvisoryFileLock, FileLock, SysError};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Default maximum size of `srxd.log` before rotation (`4 MiB`).
pub const MAX_DAEMON_LOG_BYTES: u64 = 4 * 1024 * 1024;
/// Number of rotated log backups retained alongside `srxd.log`.
pub const MAX_DAEMON_LOG_ROTATIONS: usize = 3;

/// Options controlling [`ensure_daemon_ready`].
#[derive(Clone, Debug)]
pub struct DaemonBootOptions {
    pub state_dir: PathBuf,
    pub startup_timeout: Duration,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl DaemonBootOptions {
    /// Builds default bootstrap options (`5 s` timeout, `25 ms -> 200 ms` backoff).
    pub fn for_state_dir(state_dir: PathBuf) -> Self {
        Self {
            state_dir,
            startup_timeout: Duration::from_secs(5),
            initial_backoff: Duration::from_millis(25),
            max_backoff: Duration::from_millis(200),
        }
    }
}

/// Outcome returned by [`ensure_daemon_ready`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonBootOutcome {
    AlreadyRunning,
    Started,
    ReapedStaleAndStarted,
}

/// Deterministic Windows Named Pipe parity path matching `srxd::server::NamedPipeSecuritySpec`.
pub fn windows_named_pipe_path_stub(state_dir: &Path, plane: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in state_dir.to_string_lossy().as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let bytes = hash.to_be_bytes();
    format!(
        r"\\.\pipe\srxd-{:02x}{:02x}{:02x}{:02x}-{plane}",
        bytes[0], bytes[1], bytes[2], bytes[3]
    )
}

/// Removes a non-symlink Unix socket file only if connecting returns `ConnectionRefused` or `NotFound`.
///
/// Never removes a live listening socket, regular file, directory, or symlink.
pub fn reap_stale_socket_if_refused(sock_path: &Path) -> Result<bool, SysError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        use std::os::unix::net::UnixStream;
        let meta = match fs::symlink_metadata(sock_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => {
                return Err(SysError::Io(format!(
                    "stat socket {}: {e}",
                    sock_path.display()
                )));
            }
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
            return Err(SysError::Io(format!(
                "refusing to reap non-socket path {}",
                sock_path.display()
            )));
        }
        match UnixStream::connect(sock_path) {
            Ok(_) => Ok(false),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                ) || e.raw_os_error() == Some(61) =>
            {
                match fs::remove_file(sock_path) {
                    Ok(()) => Ok(true),
                    Err(re) if re.kind() == std::io::ErrorKind::NotFound => Ok(false),
                    Err(re) => Err(SysError::Io(format!(
                        "remove stale socket {}: {re}",
                        sock_path.display()
                    ))),
                }
            }
            Err(_) => Ok(false),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = sock_path;
        Ok(false)
    }
}

fn ensure_private_state_dir(dir: &Path) -> Result<(), SysError> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(SysError::PathTraversal(format!(
                "state_dir must be a regular non-symlink directory: {}",
                dir.display()
            )));
        }
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| SysError::Io(format!("create state_dir {}: {e}", dir.display())))?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
            .map_err(|e| SysError::Io(format!("create state_dir {}: {e}", dir.display())))?;
    }
    Ok(())
}

/// Ensures `srxd` is running and ready using an advisory boot lock and stale-socket reaping.
pub fn ensure_daemon_ready<FProbe, FSpawn>(
    opts: &DaemonBootOptions,
    probe_ready: FProbe,
    spawn_daemon: FSpawn,
) -> Result<DaemonBootOutcome, SysError>
where
    FProbe: Fn(&Path) -> bool,
    FSpawn: Fn(&Path) -> Result<(), SysError>,
{
    if probe_ready(&opts.state_dir) {
        return Ok(DaemonBootOutcome::AlreadyRunning);
    }
    ensure_private_state_dir(&opts.state_dir)?;

    let boot_lock_path = opts.state_dir.join("srxd-boot.lock");
    let boot_lock = AdvisoryFileLock::new();
    let deadline = Instant::now() + opts.startup_timeout;
    let mut backoff = opts.initial_backoff.max(Duration::from_millis(5));
    let max_backoff = opts.max_backoff.max(backoff);

    let acquired = loop {
        if probe_ready(&opts.state_dir) {
            return Ok(DaemonBootOutcome::AlreadyRunning);
        }
        match boot_lock.try_lock_exclusive(&boot_lock_path.to_string_lossy()) {
            Ok(true) => break true,
            Ok(false) => {
                if Instant::now() >= deadline {
                    return Err(SysError::Io(
                        "timed out waiting for concurrent srxd bootstrap lock".to_owned(),
                    ));
                }
                std::thread::sleep(backoff);
                backoff = backoff.saturating_mul(2).min(max_backoff);
            }
            Err(e) => return Err(SysError::Io(format!("acquire srxd-boot.lock: {e}"))),
        }
    };
    let _ = acquired;

    // Re-check after acquiring lock in case another process finished starting srxd.
    if probe_ready(&opts.state_dir) {
        return Ok(DaemonBootOutcome::AlreadyRunning);
    }

    // Reap stale sockets only when srxd.lock is not held by a live daemon.
    let daemon_lock_path = opts.state_dir.join("srxd.lock");
    let daemon_lock = AdvisoryFileLock::new();
    let mut reaped = false;
    let daemon_unlocked = daemon_lock
        .try_lock_exclusive(&daemon_lock_path.to_string_lossy())
        .unwrap_or(false);
    if daemon_unlocked {
        drop(daemon_lock);
        for name in ["client.sock", "worker.sock", "admin.sock"] {
            if reap_stale_socket_if_refused(&opts.state_dir.join(name))? {
                reaped = true;
            }
        }
        if let Err(err) = spawn_daemon(&opts.state_dir) {
            // Concurrent launcher races may surface as AlreadyRunning; keep polling probe_ready.
            if !err.to_string().to_ascii_lowercase().contains("already") {
                return Err(err);
            }
        }
    }

    let mut wait = opts.initial_backoff.max(Duration::from_millis(5));
    while Instant::now() < deadline {
        if probe_ready(&opts.state_dir) {
            return Ok(if reaped {
                DaemonBootOutcome::ReapedStaleAndStarted
            } else {
                DaemonBootOutcome::Started
            });
        }
        std::thread::sleep(wait);
        wait = wait.saturating_mul(2).min(max_backoff);
    }
    if probe_ready(&opts.state_dir) {
        return Ok(if reaped {
            DaemonBootOutcome::ReapedStaleAndStarted
        } else {
            DaemonBootOutcome::Started
        });
    }
    Err(SysError::Io(format!(
        "srxd did not become ready in {} within {:?}",
        opts.state_dir.display(),
        opts.startup_timeout
    )))
}

/// Bounded `0o600` rotating private log writer with optional caller-provided scrubber callback.
pub struct RotatingPrivateLog {
    path: PathBuf,
    max_bytes: u64,
    max_rotations: usize,
}

impl RotatingPrivateLog {
    /// Creates a rotating log handle targeting `path`.
    pub fn new(path: PathBuf, max_bytes: u64, max_rotations: usize) -> Self {
        Self {
            path,
            max_bytes: max_bytes.max(1024),
            max_rotations: max_rotations.max(1),
        }
    }

    /// Creates the default `state_dir/srxd.log` writer (`4 MiB`, `3` rotations).
    pub fn for_state_dir(state_dir: &Path) -> Self {
        Self::new(
            state_dir.join("srxd.log"),
            MAX_DAEMON_LOG_BYTES,
            MAX_DAEMON_LOG_ROTATIONS,
        )
    }

    /// Returns the active log file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one line (optionally scrubbed via `scrubber`), rotating when exceeding `max_bytes`.
    pub fn append_line(
        &self,
        line: &str,
        scrubber: Option<&dyn Fn(&str) -> String>,
    ) -> Result<(), SysError> {
        if let Some(parent) = self.path.parent() {
            ensure_private_state_dir(parent)?;
        }
        if let Ok(meta) = fs::symlink_metadata(&self.path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(SysError::Io(format!(
                    "refusing non-regular log path {}",
                    self.path.display()
                )));
            }
            if meta.len() >= self.max_bytes {
                self.rotate()?;
            }
        }
        let cleaned = match scrubber {
            Some(f) => f(line),
            None => line.to_owned(),
        };
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&self.path)
            .map_err(|e| SysError::Io(format!("open log {}: {e}", self.path.display())))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600));
        }
        writeln!(file, "{cleaned}")
            .map_err(|e| SysError::Io(format!("write log {}: {e}", self.path.display())))?;
        Ok(())
    }

    fn rotate(&self) -> Result<(), SysError> {
        for idx in (1..self.max_rotations).rev() {
            let src = rotated_path(&self.path, idx);
            let dst = rotated_path(&self.path, idx + 1);
            if src.exists() {
                let _ = fs::rename(&src, &dst);
            }
        }
        let first = rotated_path(&self.path, 1);
        fs::rename(&self.path, &first)
            .map_err(|e| SysError::Io(format!("rotate log {}: {e}", self.path.display())))?;
        Ok(())
    }
}

fn rotated_path(base: &Path, idx: usize) -> PathBuf {
    let name = base
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "srxd.log".to_owned());
    base.with_file_name(format!("{name}.{idx}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(1);

    fn temp_dir(label: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("srx-sys-db-{label}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[cfg(unix)]
    #[test]
    fn reaps_stale_socket_and_leaves_live_socket_intact() {
        use std::os::unix::net::UnixListener;
        let dir = temp_dir("sock");
        let stale = dir.join("client.sock");
        let listener = UnixListener::bind(&stale);
        assert!(listener.is_ok());
        assert_eq!(reap_stale_socket_if_refused(&stale).ok(), Some(false));
        assert!(stale.exists());
        drop(listener);
        assert_eq!(reap_stale_socket_if_refused(&stale).ok(), Some(true));
        assert!(!stale.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_daemon_ready_converges_after_already_running_race() {
        let dir = temp_dir("race");
        let opts = DaemonBootOptions {
            state_dir: dir.clone(),
            startup_timeout: Duration::from_secs(2),
            initial_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(20),
        };
        let ready = Arc::new(AtomicBool::new(false));
        let ready_p = Arc::clone(&ready);
        let ready_s = Arc::clone(&ready);
        let out = ensure_daemon_ready(
            &opts,
            move |_| ready_p.load(Ordering::Acquire),
            move |_| {
                ready_s.store(true, Ordering::Release);
                Err(SysError::Io("already running".to_owned()))
            },
        );
        assert_eq!(out.ok(), Some(DaemonBootOutcome::Started));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotating_private_log_scrubs_and_rotates_with_0600() {
        let dir = temp_dir("log");
        let log = RotatingPrivateLog::new(dir.join("srxd.log"), 1024, 2);
        let scrub = |s: &str| s.replace("SECRET123", "[REDACTED]");
        for i in 0..40 {
            let line = format!("entry-{i:02} token=SECRET123 {}", "a".repeat(32));
            assert!(log.append_line(&line, Some(&scrub)).is_ok());
        }
        let current = fs::read_to_string(log.path()).unwrap_or_default();
        assert!(!current.contains("SECRET123"));
        assert!(current.contains("[REDACTED]"));
        assert!(rotated_path(log.path(), 1).exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(log.path())
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0);
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
