//! Locating `photon-app`, launching it on demand, and waiting for the core IPC socket.

use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use photon_core::ipc::{default_socket_path, is_instance_running};
use tracing::{debug, info, warn};

/// Default time to wait for `photon-app` to start and bind its IPC socket.
pub const DEFAULT_LAUNCH_TIMEOUT: Duration = Duration::from_secs(5);

/// Poll interval while waiting for the IPC socket to appear.
const SOCKET_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Resolves the core IPC socket path, honoring `PHOTON_SOCKET_PATH` if set.
#[must_use]
pub fn resolve_socket_path() -> PathBuf {
    if let Ok(path) = std::env::var("PHOTON_SOCKET_PATH")
        && !path.trim().is_empty()
    {
        return PathBuf::from(path);
    }
    default_socket_path()
}

/// Resolves the app-launch wait timeout, honoring `PHOTON_LAUNCH_TIMEOUT_MS` if set.
#[must_use]
pub fn resolve_launch_timeout() -> Duration {
    if let Ok(raw) = std::env::var("PHOTON_LAUNCH_TIMEOUT_MS")
        && let Ok(ms) = raw.trim().parse::<u64>()
        && ms > 0
    {
        return Duration::from_millis(ms);
    }
    DEFAULT_LAUNCH_TIMEOUT
}

/// Locates the `photon-app` executable in `PHOTON_APP_BIN`, alongside `photon-host`,
/// in `PATH`, or in standard Linux install locations.
#[must_use]
pub fn find_app_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("PHOTON_APP_BIN")
        && !explicit.trim().is_empty()
    {
        return Some(PathBuf::from(explicit));
    }

    let bin_name = if cfg!(windows) {
        "photon-app.exe"
    } else {
        "photon-app"
    };

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }

    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            let candidate = dir.join(bin_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        let local_bin = PathBuf::from(home).join(".local/bin/photon-app");
        if is_executable_file(&local_bin) {
            return Some(local_bin);
        }
    }

    for system_path in ["/usr/local/bin/photon-app", "/usr/bin/photon-app"] {
        let candidate = PathBuf::from(system_path);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    None
}

struct LaunchLockGuard {
    path: PathBuf,
    _file: File,
}

impl Drop for LaunchLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn launch_lock_path(socket_path: &Path) -> PathBuf {
    let mut os = socket_path.as_os_str().to_os_string();
    os.push(".launch.lock");
    PathBuf::from(os)
}

fn try_acquire_launch_lock(lock_path: &Path, stale_after: Duration) -> Option<LaunchLockGuard> {
    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    for attempt in 0..2 {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock_path)
        {
            Ok(file) => {
                return Some(LaunchLockGuard {
                    path: lock_path.to_path_buf(),
                    _file: file,
                });
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists && attempt == 0 => {
                if let Ok(meta) = std::fs::metadata(lock_path)
                    && let Ok(modified) = meta.modified()
                    && let Ok(age) = SystemTime::now().duration_since(modified)
                    && age >= stale_after
                {
                    let _ = std::fs::remove_file(lock_path);
                    continue;
                }
                return None;
            }
            Err(_) => return None,
        }
    }

    None
}

/// Spawns `photon-app` with null stdio and its own process group (so it cannot inherit
/// native messaging pipes or be terminated with the host process group) and waits up
/// to `timeout` for the core IPC socket to answer `Ping`.
///
/// Uses a lock file alongside the socket so concurrent `photon-host` processes avoid
/// spawning duplicate `photon-app` instances during a cold start.
pub async fn launch_app_and_wait(socket_path: &Path, timeout: Duration) -> Result<(), String> {
    if is_instance_running(socket_path).await {
        return Ok(());
    }

    let deadline = Instant::now() + timeout;
    let lock_path = launch_lock_path(socket_path);
    let stale_after = timeout + Duration::from_secs(5);
    let mut lock_guard = try_acquire_launch_lock(&lock_path, stale_after);
    let mut launched_bin: Option<PathBuf> = None;

    if lock_guard.is_none() {
        debug!(
            lock = %lock_path.display(),
            "another photon-host process is launching photon-app; waiting for socket"
        );
    }

    loop {
        if is_instance_running(socket_path).await {
            info!(socket = %socket_path.display(), "photon-app IPC socket is ready");
            return Ok(());
        }

        if lock_guard.is_none() && !lock_path.exists() {
            lock_guard = try_acquire_launch_lock(&lock_path, stale_after);
        }

        if lock_guard.is_some() && launched_bin.is_none() {
            let bin = find_app_binary().ok_or_else(|| {
                "photon-app executable not found in PATH or standard install locations".to_owned()
            })?;

            info!(binary = %bin.display(), "launching photon-app");

            let mut cmd = Command::new(&bin);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(unix)]
            cmd.process_group(0);
            #[cfg(windows)]
            cmd.creation_flags(0x0000_0200 | 0x0000_0008);
            cmd.spawn()
                .map_err(|err| format!("failed to launch '{}': {err}", bin.display()))?;

            launched_bin = Some(bin);
            continue;
        }

        if Instant::now() >= deadline {
            warn!(
                socket = %socket_path.display(),
                timeout_ms = timeout.as_millis(),
                "timed out waiting for photon-app IPC socket"
            );
            return Err(match launched_bin {
                Some(bin) => format!(
                    "launched '{}' but IPC socket '{}' did not become ready within {} ms",
                    bin.display(),
                    socket_path.display(),
                    timeout.as_millis()
                ),
                None => format!(
                    "timed out waiting {} ms for IPC socket '{}' while another launch was in progress",
                    timeout.as_millis(),
                    socket_path.display()
                ),
            });
        }

        tokio::time::sleep(SOCKET_POLL_INTERVAL).await;
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}
