//! Persistent per-host adaptive connection limit store.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

use serde::{Deserialize, Serialize};
use tracing::warn;
use url::Url;

use crate::error::DownloadError;

/// Current schema version for `host_limits.json`.
pub const HOST_LIMITS_VERSION: u32 = 1;

/// Persisted connection limit entry for a single host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostLimitEntry {
    /// Learned maximum concurrent connections for this host.
    pub max_connections: usize,
    /// Unix timestamp (seconds) when this limit was last updated.
    pub updated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct HostLimitsFile {
    version: u32,
    hosts: BTreeMap<String, HostLimitEntry>,
}

impl Default for HostLimitsFile {
    fn default() -> Self {
        Self {
            version: HOST_LIMITS_VERSION,
            hosts: BTreeMap::new(),
        }
    }
}

/// Returns the default XDG data path for `host_limits.json`:
/// `$XDG_DATA_HOME/photon/host_limits.json`, or `$HOME/.local/share/photon/host_limits.json`.
#[must_use]
pub fn default_host_limits_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(
                PathBuf::from(trimmed)
                    .join("photon")
                    .join("host_limits.json"),
            );
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return Some(
                PathBuf::from(trimmed)
                    .join(".local")
                    .join("share")
                    .join("photon")
                    .join("host_limits.json"),
            );
        }
    }
    None
}

/// Extracts the normalized host key from `url`.
///
/// Uses lowercase host for default ports (`http:80`, `https:443`) and `host:port`
/// for non-default ports so distinct local services do not collide.
#[must_use]
pub fn host_key_from_url(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    match url.port() {
        Some(port) => Some(format!("{host}:{port}")),
        None => Some(host),
    }
}

fn normalize_host_key(host: &str) -> String {
    host.trim().to_ascii_lowercase()
}

/// Thread-safe store of learned per-host connection limits, backed by a JSON file.
#[derive(Clone, Debug)]
pub struct HostLimitStore {
    path: Option<PathBuf>,
    hosts: Arc<Mutex<BTreeMap<String, HostLimitEntry>>>,
    persist_lock: Arc<Mutex<()>>,
}

impl HostLimitStore {
    /// Opens or initializes a host limit store at `path`.
    ///
    /// When `path` is `None`, uses [`default_host_limits_path`]. Missing or corrupt files
    /// are treated as an empty store without panicking.
    #[must_use]
    pub fn open(path: Option<PathBuf>) -> Self {
        let resolved = path.or_else(default_host_limits_path);
        let loaded = resolved
            .as_deref()
            .map(load_host_limits_file)
            .unwrap_or_default();
        Self {
            path: resolved,
            hosts: Arc::new(Mutex::new(loaded)),
            persist_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Returns the backing JSON file path, if known.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the learned connection limit for `host`, if any.
    #[must_use]
    pub fn get(&self, host: &str) -> Option<usize> {
        let key = normalize_host_key(host);
        let guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
        guard.get(&key).map(|e| e.max_connections)
    }

    /// Returns the learned connection limit for the host of `url`, if any.
    #[must_use]
    pub fn get_for_url(&self, url: &Url) -> Option<usize> {
        let key = host_key_from_url(url)?;
        self.get(&key)
    }

    /// Records a learned connection limit for `host` and persists the store to disk.
    pub fn record(&self, host: &str, max_connections: usize) -> Result<(), DownloadError> {
        let key = normalize_host_key(host);
        if key.is_empty() {
            return Ok(());
        }
        let clamped = max_connections.max(1);
        let _persist_guard = self.persist_lock.lock().unwrap_or_else(|p| p.into_inner());
        let snapshot = {
            let mut guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
            guard.insert(
                key,
                HostLimitEntry {
                    max_connections: clamped,
                    updated_at: unix_timestamp_secs(),
                },
            );
            guard.clone()
        };
        self.persist(&snapshot)
    }

    /// Records a learned connection limit for the host of `url` and persists the store to disk.
    pub fn record_for_url(&self, url: &Url, max_connections: usize) -> Result<(), DownloadError> {
        let Some(key) = host_key_from_url(url) else {
            return Ok(());
        };
        self.record(&key, max_connections)
    }

    /// Removes the learned limit for `host` and persists the updated file.
    ///
    /// Returns `true` if an entry existed for `host`.
    pub fn clear_host(&self, host: &str) -> Result<bool, DownloadError> {
        let key = normalize_host_key(host);
        let _persist_guard = self.persist_lock.lock().unwrap_or_else(|p| p.into_inner());
        let (removed, snapshot) = {
            let mut guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
            let removed = guard.remove(&key).is_some();
            (removed, guard.clone())
        };
        if removed {
            self.persist(&snapshot)?;
        }
        Ok(removed)
    }

    /// Removes all learned host limits and persists an empty store to disk.
    pub fn clear_all(&self) -> Result<(), DownloadError> {
        let _persist_guard = self.persist_lock.lock().unwrap_or_else(|p| p.into_inner());
        let snapshot = {
            let mut guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
            guard.clear();
            guard.clone()
        };
        self.persist(&snapshot)
    }

    /// Returns a snapshot of all learned host limits (`host -> max_connections`).
    #[must_use]
    pub fn all(&self) -> BTreeMap<String, usize> {
        let guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .iter()
            .map(|(k, v)| (k.clone(), v.max_connections))
            .collect()
    }

    fn persist(&self, hosts: &BTreeMap<String, HostLimitEntry>) -> Result<(), DownloadError> {
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let file_data = HostLimitsFile {
            version: HOST_LIMITS_VERSION,
            hosts: hosts.clone(),
        };
        write_host_limits_atomic(path, &file_data)
    }
}

fn load_host_limits_file(path: &Path) -> BTreeMap<String, HostLimitEntry> {
    let raw = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
        Err(err) => {
            warn!(path = %path.display(), error = %err, "failed to read host_limits.json; starting empty");
            return BTreeMap::new();
        }
    };

    let parsed: HostLimitsFile = match serde_json::from_slice::<HostLimitsFile>(&raw) {
        Ok(file) if file.version == HOST_LIMITS_VERSION => file,
        Ok(file) => {
            warn!(
                path = %path.display(),
                version = file.version,
                "unsupported host_limits.json version; starting empty"
            );
            return BTreeMap::new();
        }
        Err(err) => {
            warn!(path = %path.display(), error = %err, "corrupt host_limits.json; starting empty");
            return BTreeMap::new();
        }
    };

    parsed
        .hosts
        .into_iter()
        .filter(|(k, v)| !k.trim().is_empty() && v.max_connections >= 1)
        .map(|(k, v)| (normalize_host_key(&k), v))
        .collect()
}

fn write_host_limits_atomic(path: &Path, data: &HostLimitsFile) -> Result<(), DownloadError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let encoded = serde_json::to_vec_pretty(data).map_err(|err| {
        DownloadError::Internal(format!("failed to serialize host_limits.json: {err}"))
    })?;

    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = OsString::from(path.as_os_str());
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp_path = PathBuf::from(tmp_os);

    {
        let mut tmp_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)?;
        tmp_file.write_all(&encoded)?;
        tmp_file.sync_data()?;
    }

    std::fs::rename(&tmp_path, path)?;

    if let Some(parent) = path.parent() {
        let dir_path = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(dir) = File::open(dir_path) {
            let _ = dir.sync_all();
        }
    }

    Ok(())
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn host_key_normalizes_case_and_default_ports() {
        let u1 = Url::parse("https://CDN.Example.COM/file.bin").expect("url");
        let u2 = Url::parse("https://cdn.example.com:443/file.bin").expect("url");
        let u3 = Url::parse("http://127.0.0.1:8080/file.bin").expect("url");
        let u4 = Url::parse("http://127.0.0.1:80/file.bin").expect("url");

        assert_eq!(host_key_from_url(&u1).as_deref(), Some("cdn.example.com"));
        assert_eq!(host_key_from_url(&u2).as_deref(), Some("cdn.example.com"));
        assert_eq!(host_key_from_url(&u3).as_deref(), Some("127.0.0.1:8080"));
        assert_eq!(host_key_from_url(&u4).as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn persist_reload_and_clear_roundtrip() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("nested").join("host_limits.json");

        let store = HostLimitStore::open(Some(path.clone()));
        assert_eq!(store.get("example.com"), None);

        store.record("Example.COM", 4).expect("record");
        store.record("127.0.0.1:9999", 2).expect("record");
        assert_eq!(store.get("example.com"), Some(4));
        assert_eq!(store.get("127.0.0.1:9999"), Some(2));

        // Reload from disk in a fresh store instance.
        let reloaded = HostLimitStore::open(Some(path.clone()));
        assert_eq!(reloaded.get("example.com"), Some(4));
        assert_eq!(reloaded.get("127.0.0.1:9999"), Some(2));

        // Clear a single host.
        assert!(reloaded.clear_host("example.com").expect("clear host"));
        assert!(!reloaded.clear_host("example.com").expect("clear again"));

        let reloaded2 = HostLimitStore::open(Some(path.clone()));
        assert_eq!(reloaded2.get("example.com"), None);
        assert_eq!(reloaded2.get("127.0.0.1:9999"), Some(2));

        // Clear all hosts.
        reloaded2.clear_all().expect("clear all");
        let reloaded3 = HostLimitStore::open(Some(path));
        assert!(reloaded3.all().is_empty());
    }

    #[test]
    fn corrupt_file_loads_empty_without_panic() {
        let tmp = TempDir::new().expect("tempdir");
        let path = tmp.path().join("host_limits.json");
        std::fs::write(&path, b"{not valid json").expect("write");

        let store = HostLimitStore::open(Some(path));
        assert!(store.all().is_empty());
    }
}
