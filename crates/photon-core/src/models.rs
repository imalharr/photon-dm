//! Domain models, settings, requests, filters, and broadcast events for `photon-core`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::bandwidth_yield::{BandwidthYieldStatus, DEFAULT_BANDWIDTH_YIELD_LIMIT_BPS};
use crate::category::{Category, default_category_dirs};
use crate::error::CoreError;
use crate::rules::RoutingRule;
use crate::schedule::QueueSchedule;

const fn default_bandwidth_yield_limit_bps() -> u64 {
    DEFAULT_BANDWIDTH_YIELD_LIMIT_BPS
}

const fn default_torrent_seed_ratio() -> Option<f64> {
    Some(0.0)
}

/// Identifier of the built-in default queue.
pub const DEFAULT_QUEUE_ID: &str = "default";

/// Persistent lifecycle state of a managed download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    /// Waiting in its queue for an open concurrency slot or schedule window.
    Queued,
    /// Probing remote URL metadata.
    Probing,
    /// Actively transferring bytes.
    Downloading,
    /// Download finished and actively seeding BitTorrent pieces to peers.
    Seeding,
    /// Paused by the user (or on startup when auto-resume is disabled).
    Paused,
    /// Transfer finished (no checksum verification requested).
    Completed,
    /// Transfer finished and checksum matched `checksum_expected`.
    Verified,
    /// Transfer finished but checksum did not match `checksum_expected`.
    ChecksumMismatch,
    /// Cancelled by the user.
    Cancelled,
    /// Failed due to an error.
    Failed,
    /// Cannot resume because in-memory cookies were not persisted across restart.
    AuthRequired,
}

impl DownloadState {
    /// Stable SQLite representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Probing => "probing",
            Self::Downloading => "downloading",
            Self::Seeding => "seeding",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Verified => "verified",
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::AuthRequired => "auth_required",
        }
    }

    /// Returns `true` if the download finished transferring to its final path.
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Verified | Self::ChecksumMismatch
        )
    }

    /// Returns `true` if the download is currently executing in the engine.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Probing | Self::Downloading | Self::Seeding)
    }
}

impl fmt::Display for DownloadState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DownloadState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "queued" => Ok(Self::Queued),
            "probing" => Ok(Self::Probing),
            "downloading" => Ok(Self::Downloading),
            "seeding" => Ok(Self::Seeding),
            "paused" => Ok(Self::Paused),
            "completed" => Ok(Self::Completed),
            "verified" => Ok(Self::Verified),
            "checksum_mismatch" => Ok(Self::ChecksumMismatch),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            "auth_required" => Ok(Self::AuthRequired),
            other => Err(format!("unknown download state '{other}'")),
        }
    }
}

/// Per-torrent seeding ratio policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SeedRatioPolicy {
    /// Follow `Settings::torrent_default_seed_ratio`.
    #[default]
    Default,
    /// Stop seeding immediately upon download completion (ratio 0.0).
    Disabled,
    /// Seed indefinitely until manually paused or stopped.
    Unlimited,
    /// Seed until `uploaded_bytes / downloaded_basis >= value` (`value > 0.0`, finite).
    Ratio {
        /// Target upload-to-download ratio.
        value: f64,
    },
}

impl SeedRatioPolicy {
    /// Validates and normalizes the seeding policy (`Ratio { value: 0.0 }` -> `Disabled`).
    pub fn validate(self) -> Result<Self, CoreError> {
        match self {
            Self::Ratio { value } => {
                if !value.is_finite() || value < 0.0 {
                    return Err(CoreError::InvalidArgument(
                        "seed ratio must be a finite non-negative number".to_owned(),
                    ));
                }
                if value == 0.0 {
                    Ok(Self::Disabled)
                } else {
                    Ok(Self::Ratio { value })
                }
            }
            other => Ok(other),
        }
    }
}

/// Resolves the effective target seeding ratio from a per-torrent policy and global default.
#[must_use]
pub fn resolve_effective_seed_ratio(
    policy: SeedRatioPolicy,
    global_default: Option<f64>,
) -> Option<f64> {
    match policy {
        SeedRatioPolicy::Default => global_default,
        SeedRatioPolicy::Disabled => Some(0.0),
        SeedRatioPolicy::Unlimited => None,
        SeedRatioPolicy::Ratio { value } => Some(value),
    }
}

/// Persistent download row returned by `Manager` APIs.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadRecord {
    /// Unique download ID (UUID v4).
    pub id: String,
    /// Original URL requested by the user or browser extension.
    pub url: String,
    /// Final URL after HTTP redirects, once probed.
    pub final_url: Option<String>,
    /// Resolved output filename, once known.
    pub filename: Option<String>,
    /// Target directory where the file is saved.
    pub dir: PathBuf,
    /// Total file size in bytes, if known.
    pub size: Option<u64>,
    /// Number of bytes written so far.
    pub bytes_done: u64,
    /// Lifecycle status.
    pub status: DownloadState,
    /// Error or diagnostic message, if any.
    pub error: Option<String>,
    /// Unix timestamp (seconds) when the download was added.
    pub created_at: i64,
    /// Unix timestamp (seconds) when the download finished, if completed.
    pub finished_at: Option<i64>,
    /// Owning queue ID.
    pub queue_id: String,
    /// Assigned file category.
    pub category: Category,
    /// Optional HTTP `Referer` URL.
    pub referrer: Option<String>,
    /// Persisted cookie header value (only populated when `keep_cookies_for_resume` is enabled).
    /// Redacted in `Debug` output and never written to logs.
    #[serde(skip_serializing)]
    pub cookies_ref: Option<String>,
    /// Whether this download originally supplied cookies.
    pub had_cookies: bool,
    /// Extra non-cookie HTTP headers `(name, value)`.
    pub headers: Vec<(String, String)>,
    /// Optional `User-Agent` override.
    pub user_agent: Option<String>,
    /// Optional expected checksum (`sha256:<hex>`, `sha1:<hex>`, `md5:<hex>`).
    pub checksum_expected: Option<String>,
    /// Computed checksum after completion, if verified.
    pub checksum_actual: Option<String>,
    /// Priority (higher runs first).
    pub priority: i32,
    /// Manual ordering position within the queue (lower runs first within equal priority).
    pub position: i64,
    /// Flagged `true` on startup if a finished file no longer exists on disk.
    pub file_missing: bool,
    /// Optional alternate mirror URLs for multi-mirror racing and failover.
    #[serde(default)]
    pub mirror_urls: Vec<String>,
    /// Optional `yt-dlp` format selector when downloading via external `yt-dlp`.
    #[serde(default)]
    pub ytdlp_format: Option<String>,
    /// Optional selective file indices for multi-file torrents (`None` = all files).
    #[serde(default)]
    pub torrent_only_files: Option<Vec<usize>>,
    /// Optional per-torrent upload speed cap (`None` = inherit global, `Some(0)` = unlimited).
    #[serde(default)]
    pub torrent_upload_limit: Option<u64>,
    /// Per-torrent seeding ratio policy.
    #[serde(default)]
    pub torrent_seed_policy: SeedRatioPolicy,
    /// Cumulative uploaded bytes persisted across ticks, pauses, and restarts.
    #[serde(default)]
    pub uploaded_bytes: u64,
    /// Optional per-download download speed cap in bytes/sec.
    #[serde(default)]
    pub speed_limit: Option<u64>,
}

impl fmt::Debug for DownloadRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DownloadRecord")
            .field("id", &self.id)
            .field("url", &self.url)
            .field("final_url", &self.final_url)
            .field("filename", &self.filename)
            .field("dir", &self.dir)
            .field("size", &self.size)
            .field("bytes_done", &self.bytes_done)
            .field("status", &self.status)
            .field("error", &self.error)
            .field("created_at", &self.created_at)
            .field("finished_at", &self.finished_at)
            .field("queue_id", &self.queue_id)
            .field("category", &self.category)
            .field("referrer", &self.referrer)
            .field(
                "cookies_ref",
                &self.cookies_ref.as_ref().map(|_| "<redacted>"),
            )
            .field("had_cookies", &self.had_cookies)
            .field("headers", &self.headers)
            .field("user_agent", &self.user_agent)
            .field("checksum_expected", &self.checksum_expected)
            .field("checksum_actual", &self.checksum_actual)
            .field("priority", &self.priority)
            .field("position", &self.position)
            .field("file_missing", &self.file_missing)
            .field("mirror_urls", &self.mirror_urls)
            .field("ytdlp_format", &self.ytdlp_format)
            .field("torrent_only_files", &self.torrent_only_files)
            .field("torrent_upload_limit", &self.torrent_upload_limit)
            .field("torrent_seed_policy", &self.torrent_seed_policy)
            .field("uploaded_bytes", &self.uploaded_bytes)
            .field("speed_limit", &self.speed_limit)
            .finish()
    }
}

/// Request payload for [`crate::Manager::add_download`].
#[derive(Clone, Default)]
pub struct AddDownloadRequest {
    /// HTTP(S) URL to download.
    pub url: String,
    /// Explicit destination directory. When `None`, uses the detected category's default folder.
    pub dir: Option<PathBuf>,
    /// Optional filename hint (for example from the browser extension or CLI).
    pub filename_hint: Option<String>,
    /// Optional known size hint in bytes.
    pub size_hint: Option<u64>,
    /// Target queue ID (or queue name). Defaults to [`DEFAULT_QUEUE_ID`].
    pub queue_id: Option<String>,
    /// Explicit category override. When `None`, auto-detected from filename, URL, and MIME type.
    pub category: Option<Category>,
    /// Optional HTTP `Referer` header.
    pub referrer: Option<String>,
    /// Optional raw `Cookie` header value from the browser. Never logged; persisted only if enabled in settings.
    pub cookies: Option<String>,
    /// Additional HTTP headers `(name, value)`. Any `Cookie` header here is moved into `cookies`.
    pub headers: Vec<(String, String)>,
    /// Optional `User-Agent` override.
    pub user_agent: Option<String>,
    /// Optional expected checksum (`sha256:<hex>`, `sha1:<hex>`, `md5:<hex>`).
    pub checksum_expected: Option<String>,
    /// Queue scheduling priority (higher runs first, default 0).
    pub priority: i32,
    /// Optional MIME type hint for initial categorization.
    pub mime_type: Option<String>,
    /// When `true`, insert the download in `Paused` state instead of `Queued`.
    pub start_paused: bool,
    /// Optional per-download connection limit override (`1..=32`).
    pub max_connections: Option<usize>,
    /// Optional alternate mirror URLs for multi-mirror racing and failover.
    pub mirror_urls: Vec<String>,
    /// Optional `yt-dlp` format selector to download this URL via external `yt-dlp`.
    pub ytdlp_format: Option<String>,
    /// Optional selective file indices for multi-file torrents.
    pub torrent_only_files: Option<Vec<usize>>,
    /// Optional per-torrent upload speed cap (`None` = inherit global, `Some(0)` = unlimited).
    pub torrent_upload_limit: Option<u64>,
    /// Per-torrent seeding ratio policy.
    pub torrent_seed_policy: SeedRatioPolicy,
    /// Optional per-download download speed cap in bytes/sec.
    pub speed_limit: Option<u64>,
}

impl fmt::Debug for AddDownloadRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddDownloadRequest")
            .field("url", &self.url)
            .field("dir", &self.dir)
            .field("filename_hint", &self.filename_hint)
            .field("size_hint", &self.size_hint)
            .field("queue_id", &self.queue_id)
            .field("category", &self.category)
            .field("referrer", &self.referrer)
            .field("cookies", &self.cookies.as_ref().map(|_| "<redacted>"))
            .field("headers", &self.headers)
            .field("user_agent", &self.user_agent)
            .field("checksum_expected", &self.checksum_expected)
            .field("priority", &self.priority)
            .field("mime_type", &self.mime_type)
            .field("start_paused", &self.start_paused)
            .field("max_connections", &self.max_connections)
            .field("mirror_urls", &self.mirror_urls)
            .field("ytdlp_format", &self.ytdlp_format)
            .field("torrent_only_files", &self.torrent_only_files)
            .field("torrent_upload_limit", &self.torrent_upload_limit)
            .field("torrent_seed_policy", &self.torrent_seed_policy)
            .field("speed_limit", &self.speed_limit)
            .finish()
    }
}

/// Metadata returned when probing a remote URL before adding a download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeInfo {
    /// Original requested URL.
    pub url: String,
    /// Final URL after HTTP redirects.
    pub final_url: String,
    /// Resolved filename from `Content-Disposition` or URL path.
    pub filename: String,
    /// Total file size in bytes, if reported.
    pub size: Option<u64>,
    /// Whether the server supports byte-range requests (resumable / multi-connection).
    pub resumable: bool,
    /// Normalized MIME type, if reported.
    pub content_type: Option<String>,
    /// Auto-detected category.
    pub category: Category,
}

/// Snapshot of a single transfer segment for progress visualization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentSnapshot {
    /// Zero-based segment identifier.
    pub id: usize,
    /// Start byte offset (inclusive).
    pub start: u64,
    /// End byte offset (inclusive), or `None` when total length is unknown.
    pub end: Option<u64>,
    /// Bytes written to disk for this segment.
    pub bytes_done: u64,
    /// Segment state (`pending`, `active`, `retrying`, `completed`, `paused`, `cancelled`, `failed`).
    pub state: String,
}

/// Filter options for [`crate::Manager::list`].
#[derive(Debug, Clone, Default)]
pub struct DownloadFilter {
    /// Filter by queue ID.
    pub queue_id: Option<String>,
    /// Filter by lifecycle status.
    pub status: Option<DownloadState>,
    /// Filter by category.
    pub category: Option<Category>,
}

/// Action executed when a queue finishes all queued and active downloads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PostAction {
    /// Do nothing.
    #[default]
    None,
    /// Run a shell command (`sh -c <command>`).
    RunCommand {
        /// Shell command string to execute.
        command: String,
    },
    /// Send a desktop notification (`notify-send`).
    Notify,
    /// Suspend the system via `systemctl suspend` (requires `settings.allow_power_actions = true`).
    Suspend,
    /// Power off the system via `systemctl poweroff` (requires `settings.allow_power_actions = true`).
    PowerOff,
}

/// Queue configuration and optional weekly schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueRecord {
    /// Unique queue ID.
    pub id: String,
    /// Human-readable unique queue name.
    pub name: String,
    /// Maximum concurrent active downloads in this queue (`>= 1`).
    pub max_concurrent: usize,
    /// Per-queue speed cap in bytes per second (`0` = unlimited).
    pub speed_limit: u64,
    /// Action triggered when the queue drains after a completion.
    pub post_action: PostAction,
    /// Whether this is the built-in default queue.
    pub is_default: bool,
    /// Unix timestamp (seconds) when the queue was created.
    pub created_at: i64,
    /// Optional weekly schedule window.
    pub schedule: Option<QueueSchedule>,
}

/// Fields that can be updated on an existing queue.
#[derive(Debug, Clone, Default)]
pub struct QueueUpdate {
    /// Optional new name.
    pub name: Option<String>,
    /// Optional new concurrency limit (`>= 1`).
    pub max_concurrent: Option<usize>,
    /// Optional new speed cap in bytes/sec (`0` = unlimited).
    pub speed_limit: Option<u64>,
    /// Optional new post-completion action.
    pub post_action: Option<PostAction>,
}

/// Target for [`crate::Manager::set_speed_limit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeedLimitTarget {
    /// Global cap shared across all downloads.
    Global,
    /// Per-queue cap shared across downloads in that queue.
    Queue(String),
    /// Per-download cap for a single active download.
    Download(String),
}

/// Persistent application settings stored in SQLite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Global bandwidth cap in bytes per second (`0` = unlimited).
    pub global_speed_limit: u64,
    /// Default maximum concurrent connections per download (`1..=32`).
    pub default_max_connections: usize,
    /// When `true`, downloads that were `Downloading` before shutdown auto-resume on launch;
    /// when `false`, they transition to `Paused`.
    pub auto_resume_on_startup: bool,
    /// When `true`, cookies from browser downloads are persisted in SQLite so resume works
    /// across restarts. When `false` (default), cookies live in memory only.
    pub keep_cookies_for_resume: bool,
    /// Explicit safety confirmation flag for `PostAction::Suspend` and `PostAction::PowerOff`.
    /// Off (`false`) by default.
    pub allow_power_actions: bool,
    /// When `true`, completed archives (`.zip`, `.tar.*`, `.7z`, `.rar`) are automatically
    /// unpacked into a clean subfolder. Off (`false`) by default.
    #[serde(default)]
    pub auto_unpack: bool,
    /// When `true` alongside `auto_unpack`, deletes the original archive file after successful
    /// extraction. Off (`false`) by default.
    #[serde(default)]
    pub delete_archive_after_unpack: bool,
    /// When `true`, automatically drops the global speed cap while a game or voice call is active.
    #[serde(default)]
    pub bandwidth_yield_enabled: bool,
    /// Temporary global speed cap (bytes/sec) enforced while bandwidth yield is active.
    #[serde(default = "default_bandwidth_yield_limit_bps")]
    pub bandwidth_yield_limit_bps: u64,
    /// Optional user-defined process names that also trigger bandwidth yield.
    #[serde(default)]
    pub bandwidth_yield_processes: Vec<String>,
    /// Optional explicit path to an external `yt-dlp` binary (`None` = auto-detect on `PATH`).
    #[serde(default)]
    pub ytdlp_path: Option<String>,
    /// Global BitTorrent upload speed limit in bytes/sec (`0` = unlimited).
    #[serde(default)]
    pub torrent_global_upload_limit: u64,
    /// Default BitTorrent seeding ratio (`Some(0.0)` = stop on completion, `None` = unlimited).
    #[serde(default = "default_torrent_seed_ratio")]
    pub torrent_default_seed_ratio: Option<f64>,
    /// Configurable default output directory per file category.
    pub category_dirs: BTreeMap<Category, PathBuf>,
}

impl Settings {
    /// Creates default settings using `base_downloads_dir` for category folders.
    #[must_use]
    pub fn with_downloads_dir(base_downloads_dir: &std::path::Path) -> Self {
        Self {
            global_speed_limit: 0,
            default_max_connections: photon_engine::DEFAULT_MAX_CONNECTIONS,
            auto_resume_on_startup: false,
            keep_cookies_for_resume: false,
            allow_power_actions: false,
            auto_unpack: false,
            delete_archive_after_unpack: false,
            bandwidth_yield_enabled: false,
            bandwidth_yield_limit_bps: DEFAULT_BANDWIDTH_YIELD_LIMIT_BPS,
            bandwidth_yield_processes: Vec::new(),
            ytdlp_path: None,
            torrent_global_upload_limit: 0,
            torrent_default_seed_ratio: default_torrent_seed_ratio(),
            category_dirs: default_category_dirs(base_downloads_dir),
        }
    }
}

/// Summary of current active/queued downloads and external tool availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreStatusSummary {
    /// Number of active downloads (Probing or Downloading).
    pub active_count: usize,
    /// Number of queued downloads waiting to start.
    pub queued_count: usize,
    /// Number of currently seeding torrents.
    pub seeding_count: usize,
    /// Aggregate current download speed across active tasks in bytes/sec.
    pub total_speed_bps: u64,
    /// Whether an external `yt-dlp` binary is currently available.
    pub ytdlp_available: bool,
}

/// Live events broadcast by [`crate::Manager::subscribe`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CoreEvent {
    /// A new download was added.
    DownloadAdded {
        /// Newly created download record.
        download: DownloadRecord,
    },
    /// A download's metadata or status changed.
    DownloadUpdated {
        /// Updated download record.
        download: DownloadRecord,
    },
    /// Periodic transfer progress snapshot for an active download.
    DownloadProgress {
        /// Download ID.
        id: String,
        /// Bytes written so far.
        bytes_done: u64,
        /// Total bytes, if known.
        total: Option<u64>,
        /// Smoothed transfer speed in bytes/sec.
        speed_bps: f64,
        /// Number of active/retrying connections.
        active_connections: usize,
        /// Current lifecycle state.
        status: DownloadState,
        /// Per-segment progress snapshots for UI visualization.
        #[serde(default)]
        segments: Vec<SegmentSnapshot>,
        /// Smoothed upload speed in bytes/sec (populated for BitTorrent).
        #[serde(default)]
        upload_speed_bps: f64,
        /// Cumulative uploaded bytes (populated for BitTorrent).
        #[serde(default)]
        uploaded_bytes: u64,
    },
    /// A download was removed from the database.
    DownloadRemoved {
        /// Removed download ID.
        id: String,
    },
    /// A queue was created or updated.
    QueueUpdated {
        /// Updated queue record.
        queue: QueueRecord,
    },
    /// A queue was deleted.
    QueueRemoved {
        /// Deleted queue ID.
        id: String,
    },
    /// A queue drained after completing a download and triggered its post-completion action.
    QueueCompleted {
        /// Queue ID.
        queue_id: String,
        /// Action configured on the queue.
        action: PostAction,
    },
    /// Settings were updated.
    SettingsUpdated {
        /// Updated settings snapshot.
        settings: Settings,
    },
    /// Gaming / Call Bandwidth Yield runtime status changed.
    BandwidthYieldChanged {
        /// Current bandwidth yield status snapshot.
        status: BandwidthYieldStatus,
    },
    /// A smart routing rule was created or updated.
    RoutingRuleUpdated {
        /// Updated routing rule record.
        rule: RoutingRule,
    },
    /// A smart routing rule was deleted.
    RoutingRuleRemoved {
        /// Deleted rule ID.
        id: String,
    },
    /// Another instance requested the UI window to focus.
    FocusRequested,
}
