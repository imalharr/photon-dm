//! Application state and persisted desktop UI preferences for `photon-app`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use photon_core::{
    Category, DEFAULT_BANDWIDTH_YIELD_LIMIT_BPS, IpcServerHandle, Manager, Settings,
};
use serde::{Deserialize, Serialize};
use tracing::warn;

const fn default_yield_limit_bps() -> u64 {
    DEFAULT_BANDWIDTH_YIELD_LIMIT_BPS
}

const fn default_seed_ratio() -> Option<f64> {
    Some(0.0)
}

/// UI color theme preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Moody warm dark theme.
    Dark,
    /// Light anodized stone theme.
    Light,
    /// Follow system `prefers-color-scheme` (default).
    #[default]
    System,
}

/// Desktop-specific UI and tray preferences stored separately from `photon-core` SQLite state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// Default destination folder used when adding downloads without an explicit folder override.
    pub default_download_dir: PathBuf,
    /// Start hidden in the system tray instead of showing the main window.
    pub start_minimized_to_tray: bool,
    /// Clicking the window close button hides to the system tray instead of quitting.
    pub close_to_tray: bool,
    /// Show desktop notifications on download completion and failure.
    pub notifications_enabled: bool,
    /// UI color theme.
    pub theme: ThemeMode,
    /// Watch the clipboard for HTTP(S) URLs and open the Add Download dialog (off by default).
    pub clipboard_watcher: bool,
    /// UI language (fixed to English in v1).
    pub language: String,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self::with_downloads_dir(&photon_core::default_downloads_dir())
    }
}

impl UiSettings {
    /// Creates default UI settings anchored at `downloads_dir`.
    #[must_use]
    pub fn with_downloads_dir(downloads_dir: &Path) -> Self {
        Self {
            default_download_dir: downloads_dir.to_path_buf(),
            start_minimized_to_tray: false,
            close_to_tray: true,
            notifications_enabled: true,
            theme: ThemeMode::System,
            clipboard_watcher: false,
            language: "en".to_owned(),
        }
    }
}

/// Thread-safe JSON store for [`UiSettings`].
#[derive(Clone, Debug)]
pub struct UiSettingsStore {
    path: PathBuf,
    inner: Arc<Mutex<UiSettings>>,
}

impl UiSettingsStore {
    /// Loads UI settings from `path`, falling back to defaults rooted at `downloads_dir`.
    #[must_use]
    pub fn load(path: PathBuf, downloads_dir: &Path) -> Self {
        let defaults = UiSettings::with_downloads_dir(downloads_dir);
        let loaded = match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<UiSettings>(&raw) {
                Ok(mut parsed) => {
                    parsed.language = "en".to_owned();
                    if parsed.default_download_dir.as_os_str().is_empty() {
                        parsed.default_download_dir = defaults.default_download_dir;
                    }
                    parsed
                }
                Err(err) => {
                    warn!(path = %path.display(), %err, "failed to parse ui_settings.json; using defaults");
                    defaults
                }
            },
            Err(_) => defaults,
        };
        Self {
            path,
            inner: Arc::new(Mutex::new(loaded)),
        }
    }

    /// Returns a snapshot of the current UI settings.
    #[must_use]
    pub fn get(&self) -> UiSettings {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Saves updated UI settings atomically to disk.
    pub fn save(&self, mut next: UiSettings) -> Result<UiSettings, String> {
        next.language = "en".to_owned();
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("create settings dir: {e}"))?;
        }
        let encoded =
            serde_json::to_string_pretty(&next).map_err(|e| format!("encode settings: {e}"))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, encoded).map_err(|e| format!("write settings tmp: {e}"))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| format!("commit settings: {e}"))?;
        *self.inner.lock().unwrap_or_else(|p| p.into_inner()) = next.clone();
        Ok(next)
    }
}

/// Unified settings payload exchanged between the Tauri backend and React UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Default download folder.
    pub default_download_dir: String,
    /// Global bandwidth cap in bytes per second (`0` = unlimited).
    pub global_speed_limit: u64,
    /// Default connections per download (`1..=32`).
    pub default_max_connections: usize,
    /// Auto-resume previously active downloads on launch.
    pub auto_resume_on_startup: bool,
    /// Persist browser cookies in SQLite for resume across restarts.
    pub keep_cookies_for_resume: bool,
    /// Allow suspend/poweroff queue post-completion actions.
    pub allow_power_actions: bool,
    /// Automatically extract completed archives into a clean subfolder (off by default).
    #[serde(default)]
    pub auto_unpack: bool,
    /// Delete the original archive after successful auto-unpack (off by default).
    #[serde(default)]
    pub delete_archive_after_unpack: bool,
    /// Automatically drop the global speed cap while a game or voice call is active.
    #[serde(default)]
    pub bandwidth_yield_enabled: bool,
    /// Ephemeral global speed cap (bytes/sec) applied while bandwidth yield is active.
    #[serde(default = "default_yield_limit_bps")]
    pub bandwidth_yield_limit_bps: u64,
    /// Optional custom process names that also trigger bandwidth yield.
    #[serde(default)]
    pub bandwidth_yield_processes: Vec<String>,
    /// Optional explicit path to an external `yt-dlp` binary (`None` = auto-detect on `PATH`).
    #[serde(default)]
    pub ytdlp_path: Option<String>,
    /// Global BitTorrent upload speed cap in bytes/sec (`0` = unlimited).
    #[serde(default)]
    pub torrent_global_upload_limit: u64,
    /// Default BitTorrent seeding ratio (`Some(0.0)` = stop on completion, `None` = unlimited).
    #[serde(default = "default_seed_ratio")]
    pub torrent_default_seed_ratio: Option<f64>,
    /// Per-category destination folders keyed by category string (`video`, `audio`, ...).
    pub category_dirs: BTreeMap<Category, String>,
    /// Start minimized to the system tray.
    pub start_minimized_to_tray: bool,
    /// Hide to system tray when the window close button is clicked.
    pub close_to_tray: bool,
    /// Show desktop notifications on completion and failure.
    pub notifications_enabled: bool,
    /// UI theme (`dark`, `light`, `system`).
    pub theme: ThemeMode,
    /// Optional clipboard URL watcher (off by default).
    pub clipboard_watcher: bool,
    /// Fixed UI language (`en`).
    pub language: String,
}

impl AppSettings {
    /// Combines `photon-core` settings and desktop UI settings into one payload.
    #[must_use]
    pub fn from_parts(core: &Settings, ui: &UiSettings) -> Self {
        let category_dirs = core
            .category_dirs
            .iter()
            .map(|(cat, path)| (*cat, path.to_string_lossy().into_owned()))
            .collect();
        Self {
            default_download_dir: ui.default_download_dir.to_string_lossy().into_owned(),
            global_speed_limit: core.global_speed_limit,
            default_max_connections: core.default_max_connections,
            auto_resume_on_startup: core.auto_resume_on_startup,
            keep_cookies_for_resume: core.keep_cookies_for_resume,
            allow_power_actions: core.allow_power_actions,
            auto_unpack: core.auto_unpack,
            delete_archive_after_unpack: core.delete_archive_after_unpack,
            bandwidth_yield_enabled: core.bandwidth_yield_enabled,
            bandwidth_yield_limit_bps: core.bandwidth_yield_limit_bps,
            bandwidth_yield_processes: core.bandwidth_yield_processes.clone(),
            ytdlp_path: core.ytdlp_path.clone(),
            torrent_global_upload_limit: core.torrent_global_upload_limit,
            torrent_default_seed_ratio: core.torrent_default_seed_ratio,
            category_dirs,
            start_minimized_to_tray: ui.start_minimized_to_tray,
            close_to_tray: ui.close_to_tray,
            notifications_enabled: ui.notifications_enabled,
            theme: ui.theme,
            clipboard_watcher: ui.clipboard_watcher,
            language: "en".to_owned(),
        }
    }

    /// Splits the unified payload back into `photon-core` [`Settings`] and [`UiSettings`].
    #[must_use]
    pub fn into_parts(self) -> (Settings, UiSettings) {
        let default_dir_trimmed = self.default_download_dir.trim();
        let default_download_dir = if default_dir_trimmed.is_empty() {
            photon_core::default_downloads_dir()
        } else {
            PathBuf::from(default_dir_trimmed)
        };
        let category_dirs = self
            .category_dirs
            .into_iter()
            .map(|(cat, path)| {
                let trimmed = path.trim();
                let resolved = if trimmed.is_empty() {
                    default_download_dir.clone()
                } else {
                    PathBuf::from(trimmed)
                };
                (cat, resolved)
            })
            .collect();
        let core = Settings {
            global_speed_limit: self.global_speed_limit,
            default_max_connections: self.default_max_connections.clamp(1, 32),
            auto_resume_on_startup: self.auto_resume_on_startup,
            keep_cookies_for_resume: self.keep_cookies_for_resume,
            allow_power_actions: self.allow_power_actions,
            auto_unpack: self.auto_unpack,
            delete_archive_after_unpack: self.delete_archive_after_unpack,
            bandwidth_yield_enabled: self.bandwidth_yield_enabled,
            bandwidth_yield_limit_bps: self.bandwidth_yield_limit_bps,
            bandwidth_yield_processes: self.bandwidth_yield_processes,
            ytdlp_path: self.ytdlp_path,
            torrent_global_upload_limit: self.torrent_global_upload_limit,
            torrent_default_seed_ratio: self.torrent_default_seed_ratio,
            category_dirs,
        };
        let ui = UiSettings {
            default_download_dir,
            start_minimized_to_tray: self.start_minimized_to_tray,
            close_to_tray: self.close_to_tray,
            notifications_enabled: self.notifications_enabled,
            theme: self.theme,
            clipboard_watcher: self.clipboard_watcher,
            language: "en".to_owned(),
        };
        (core, ui)
    }
}

/// Shared Tauri managed state.
pub struct AppState {
    /// Core download manager.
    pub manager: Manager,
    /// Persisted UI preferences.
    pub ui_settings: UiSettingsStore,
    /// Running Unix-socket IPC server handle, kept alive until app exit.
    pub ipc_handle: Mutex<Option<IpcServerHandle>>,
    /// Whether the system tray icon initialized successfully.
    tray_available: AtomicBool,
}

impl AppState {
    /// Creates a new [`AppState`] around an initialized [`Manager`] and [`UiSettingsStore`].
    #[must_use]
    pub fn new(manager: Manager, ui_settings: UiSettingsStore) -> Self {
        Self {
            manager,
            ui_settings,
            ipc_handle: Mutex::new(None),
            tray_available: AtomicBool::new(false),
        }
    }

    /// Records whether the system tray initialized successfully.
    pub fn set_tray_available(&self, available: bool) {
        self.tray_available.store(available, Ordering::Relaxed);
    }

    /// Returns `true` if the system tray is active and can restore a hidden window.
    #[must_use]
    pub fn is_tray_available(&self) -> bool {
        self.tray_available.load(Ordering::Relaxed)
    }

    /// Stores the active IPC server handle.
    pub fn set_ipc_handle(&self, handle: IpcServerHandle) {
        *self.ipc_handle.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle);
    }

    /// Shuts down the core manager and removes the IPC socket cleanly.
    pub fn shutdown_sync(&self) {
        self.manager.shutdown();
        let handle = self
            .ipc_handle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(ipc) = handle {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move {
                    ipc.shutdown().await;
                });
            } else {
                let _ = std::fs::remove_file(ipc.socket_path());
            }
        }
    }
}
