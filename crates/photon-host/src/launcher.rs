//! Locating `photon-app`, launching it on demand, and waiting for the core IPC socket.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use photon_core::ipc::{default_socket_path, is_instance_running};
use tracing::{info, warn};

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

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("photon-app");
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }

    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            let candidate = dir.join("photon-app");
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

/// Spawns `photon-app` with null stdio (so it cannot inherit the native messaging pipes)
/// and waits up to `timeout` for the core IPC socket to answer `Ping`.
pub async fn launch_app_and_wait(socket_path: &Path, timeout: Duration) -> Result<(), String> {
    let bin = find_app_binary().ok_or_else(|| {
        "photon-app executable not found in PATH or standard install locations".to_owned()
    })?;

    info!(binary = %bin.display(), "launching photon-app");

    Command::new(&bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("failed to launch '{}': {err}", bin.display()))?;

    let deadline = Instant::now() + timeout;
    loop {
        if is_instance_running(socket_path).await {
            info!(socket = %socket_path.display(), "photon-app IPC socket is ready");
            return Ok(());
        }
        if Instant::now() >= deadline {
            warn!(
                socket = %socket_path.display(),
                timeout_ms = timeout.as_millis(),
                "timed out waiting for photon-app IPC socket"
            );
            return Err(format!(
                "launched '{}' but IPC socket '{}' did not become ready within {} ms",
                bin.display(),
                socket_path.display(),
                timeout.as_millis()
            ));
        }
        tokio::time::sleep(SOCKET_POLL_INTERVAL).await;
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}
