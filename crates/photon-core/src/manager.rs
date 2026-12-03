//! Download manager coordinating SQLite state, queues, scheduler, checksums, and `photon-engine`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use photon_engine::{
    DownloadConfig, DownloadController, DownloadError, DownloadOptions, DownloadStatus, Downloader,
    SegmentState, SpeedLimiter, sanitize_filename, sidecar_path,
};
use tokio::sync::{Notify, broadcast, watch};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::bandwidth_yield::{
    ActivityDetector, BandwidthYieldStatus, SystemActivityDetector, YieldTrigger,
};
use crate::category::{Category, classify};
use crate::checksum::{ChecksumResult, ExpectedChecksum, verify_file_checksum};
use crate::db::{Database, unix_now_secs};
use crate::error::CoreError;
use crate::models::{
    AddDownloadRequest, CoreEvent, CoreStatusSummary, DEFAULT_QUEUE_ID, DownloadFilter,
    DownloadRecord, DownloadState, PostAction, ProbeInfo, QueueRecord, QueueUpdate,
    SeedRatioPolicy, SegmentSnapshot, Settings, SpeedLimitTarget, resolve_effective_seed_ratio,
};
use crate::post_action::{PostActionExecutor, SystemPostActionExecutor};
use crate::rules::{self, RoutingRule, RoutingRuleInput};
use crate::schedule::{Clock, QueueSchedule, SystemClock};
use crate::torrent::{
    self, TorrentDetails, TorrentEngine, TorrentFileProgress, TorrentMetadataPreview,
    TorrentStreamInfo,
};
use crate::unpack;
use crate::ytdlp::{self, MediaProbeInfo, YtdlpStatus};

const EVENT_CHANNEL_CAPACITY: usize = 512;
const DEFAULT_SCHEDULE_TICK: Duration = Duration::from_secs(1);
const BANDWIDTH_YIELD_POLL_INTERVAL: Duration = Duration::from_secs(3);

/// Configuration for creating a [`Manager`].
#[derive(Debug, Clone)]
pub struct CoreConfig {
    /// Path to the SQLite database file (`photon.db`).
    pub db_path: PathBuf,
    /// Base downloads directory used for default per-category folders.
    pub downloads_dir: PathBuf,
    /// Optional override for `photon-engine`'s `host_limits.json` path.
    pub host_limits_path: Option<PathBuf>,
    /// Minimum segment size passed to `photon-engine` (default: 1 MiB).
    pub min_segment_size: u64,
    /// HTTP connect/read timeout passed to `photon-engine`.
    pub timeout: Duration,
    /// How frequently the scheduler re-evaluates queue schedule windows.
    pub schedule_tick: Duration,
    /// Whether to start the background queue scheduler loop (default: `true`).
    /// Set to `false` for short-lived embedded CLI commands that only mutate or inspect state.
    pub start_scheduler: bool,
}

impl CoreConfig {
    /// Creates a config rooted inside `data_dir` and `downloads_dir` (handy for tests and embedded mode).
    #[must_use]
    pub fn in_dirs(data_dir: impl AsRef<Path>, downloads_dir: impl AsRef<Path>) -> Self {
        let data_dir = data_dir.as_ref();
        Self {
            db_path: data_dir.join("photon.db"),
            downloads_dir: downloads_dir.as_ref().to_path_buf(),
            host_limits_path: Some(data_dir.join("host_limits.json")),
            min_segment_size: photon_engine::DEFAULT_MIN_SEGMENT_SIZE,
            timeout: photon_engine::DEFAULT_TIMEOUT,
            schedule_tick: DEFAULT_SCHEDULE_TICK,
            start_scheduler: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopReason {
    UserPause,
    SchedulePause,
    UserCancel,
    Shutdown,
    CompleteSeeding,
}

#[derive(Clone)]
enum TaskControl {
    Http(DownloadController),
    Torrent(Arc<Notify>),
    Ytdlp(Arc<Notify>),
}

impl TaskControl {
    fn pause(&self) {
        match self {
            Self::Http(c) => c.pause(),
            Self::Torrent(n) | Self::Ytdlp(n) => n.notify_waiters(),
        }
    }

    fn cancel(&self) {
        match self {
            Self::Http(c) => c.cancel(),
            Self::Torrent(n) | Self::Ytdlp(n) => n.notify_waiters(),
        }
    }
}

struct ActiveTask {
    queue_id: String,
    controller: TaskControl,
    stop_reason: Option<StopReason>,
    is_seeding: bool,
    speed_bps: u64,
}

struct ManagerRuntime {
    active: HashMap<String, ActiveTask>,
    queue_limiters: HashMap<String, SpeedLimiter>,
    /// Ephemeral in-memory cookies keyed by download ID (never logged or written to disk).
    memory_cookies: HashMap<String, String>,
    /// Optional per-download max connections overrides keyed by download ID.
    per_download_connections: HashMap<String, usize>,
    settings: Settings,
    /// Ephemeral runtime state for Gaming / Call Bandwidth Yield (never mutates saved speed cap).
    yield_active: bool,
    yield_trigger: Option<YieldTrigger>,
}

impl ManagerRuntime {
    fn active_count_in_queue(&self, queue_id: &str) -> usize {
        self.active
            .values()
            .filter(|task| task.queue_id == queue_id && !task.is_seeding)
            .count()
    }

    fn effective_global_speed_limit(&self) -> u64 {
        let saved = self.settings.global_speed_limit;
        if self.yield_active && self.settings.bandwidth_yield_enabled {
            let yield_cap = self.settings.bandwidth_yield_limit_bps;
            if yield_cap == 0 {
                return saved;
            }
            if saved == 0 {
                yield_cap
            } else {
                saved.min(yield_cap)
            }
        } else {
            saved
        }
    }

    fn bandwidth_yield_status(&self) -> BandwidthYieldStatus {
        BandwidthYieldStatus {
            active: self.yield_active && self.settings.bandwidth_yield_enabled,
            enabled: self.settings.bandwidth_yield_enabled,
            trigger: if self.yield_active && self.settings.bandwidth_yield_enabled {
                self.yield_trigger.clone()
            } else {
                None
            },
            effective_limit_bps: self.effective_global_speed_limit(),
            saved_limit_bps: self.settings.global_speed_limit,
        }
    }
}

/// Core download manager shared by the desktop UI, CLI, and IPC server.
#[derive(Clone)]
pub struct Manager {
    inner: Arc<ManagerInner>,
}

struct ManagerInner {
    db: Database,
    downloader: Downloader,
    torrent_engine: Arc<TorrentEngine>,
    clock: Arc<dyn Clock>,
    post_actions: Arc<dyn PostActionExecutor>,
    activity_detector: Arc<dyn ActivityDetector>,
    event_tx: broadcast::Sender<CoreEvent>,
    runtime: Mutex<ManagerRuntime>,
    wake_notify: Notify,
    shutdown_tx: watch::Sender<bool>,
}

impl std::fmt::Debug for Manager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Manager").finish_non_exhaustive()
    }
}

impl Manager {
    /// Opens SQLite, runs migrations and startup recovery, and starts the background queue scheduler.
    pub fn new(config: CoreConfig) -> Result<Self, CoreError> {
        Self::with_all_dependencies(
            config,
            Arc::new(SystemClock),
            Arc::new(SystemPostActionExecutor),
            Arc::new(SystemActivityDetector),
        )
    }

    /// Creates a [`Manager`] with custom [`Clock`] and [`PostActionExecutor`] implementations (for tests).
    pub fn with_dependencies(
        config: CoreConfig,
        clock: Arc<dyn Clock>,
        post_actions: Arc<dyn PostActionExecutor>,
    ) -> Result<Self, CoreError> {
        Self::with_all_dependencies(
            config,
            clock,
            post_actions,
            Arc::new(SystemActivityDetector),
        )
    }

    /// Creates a [`Manager`] with custom [`Clock`], [`PostActionExecutor`], and [`ActivityDetector`].
    pub fn with_all_dependencies(
        config: CoreConfig,
        clock: Arc<dyn Clock>,
        post_actions: Arc<dyn PostActionExecutor>,
        activity_detector: Arc<dyn ActivityDetector>,
    ) -> Result<Self, CoreError> {
        let db = Database::open(&config.db_path)?;
        let default_settings = Settings::with_downloads_dir(&config.downloads_dir);
        let settings = db.load_settings(&default_settings)?;

        let engine_config = DownloadConfig {
            max_connections: settings
                .default_max_connections
                .clamp(1, photon_engine::MAX_CONNECTIONS_LIMIT),
            min_segment_size: config.min_segment_size,
            timeout: config.timeout,
            output_dir: config.downloads_dir.clone(),
            global_speed_limit: settings.global_speed_limit,
            host_limits_path: config.host_limits_path.clone(),
            ..DownloadConfig::default()
        };
        let downloader = Downloader::new(engine_config)?;

        let mut queue_limiters = HashMap::new();
        for q in db.list_queues()? {
            queue_limiters.insert(q.id.clone(), SpeedLimiter::new(q.speed_limit));
        }

        let (event_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let inner = Arc::new(ManagerInner {
            db,
            downloader,
            torrent_engine: Arc::new(TorrentEngine::with_limits(
                config.downloads_dir.join("Torrents"),
                settings.global_speed_limit,
                settings.torrent_global_upload_limit,
            )),
            clock,
            post_actions,
            activity_detector,
            event_tx,
            runtime: Mutex::new(ManagerRuntime {
                active: HashMap::new(),
                queue_limiters,
                memory_cookies: HashMap::new(),
                per_download_connections: HashMap::new(),
                settings,
                yield_active: false,
                yield_trigger: None,
            }),
            wake_notify: Notify::new(),
            shutdown_tx,
        });

        let manager = Self { inner };
        if config.start_scheduler {
            manager.run_startup_recovery()?;
            manager.spawn_scheduler_loop(config.schedule_tick, shutdown_rx);
            manager.wake_scheduler();
        }

        Ok(manager)
    }

    /// Returns a reference to the backing SQLite [`Database`].
    #[must_use]
    pub fn db(&self) -> &Database {
        &self.inner.db
    }

    /// Subscribes to live [`CoreEvent`] notifications via a Tokio broadcast channel.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.inner.event_tx.subscribe()
    }

    /// Broadcasts a [`CoreEvent::FocusRequested`] event (triggered by single-instance IPC).
    pub fn emit_focus_requested(&self) {
        let _ = self.inner.event_tx.send(CoreEvent::FocusRequested);
    }

    /// Manually wakes the queue scheduler (useful in tests after advancing a [`crate::FakeClock`]).
    pub fn wake_scheduler(&self) {
        self.inner.wake_notify.notify_one();
    }

    /// Adds a new download to SQLite, classifies its category and destination folder, and queues it.
    pub fn add_download(&self, req: AddDownloadRequest) -> Result<DownloadRecord, CoreError> {
        let url_trimmed = req.url.trim();
        let is_torrent = torrent::is_torrent_source(url_trimmed)
            || torrent::is_torrent_metadata(req.filename_hint.as_deref(), req.mime_type.as_deref());
        if !is_torrent {
            let parsed = url::Url::parse(url_trimmed).map_err(|err| {
                CoreError::InvalidArgument(format!("invalid URL '{url_trimmed}': {err}"))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(CoreError::InvalidArgument(format!(
                    "unsupported URL scheme '{}'",
                    parsed.scheme()
                )));
            }
        }

        let checksum_expected = match req.checksum_expected.as_deref() {
            Some(raw) if !raw.trim().is_empty() => Some(ExpectedChecksum::parse(raw)?.canonical()),
            _ => None,
        };

        let torrent_seed_policy = req.torrent_seed_policy.validate()?;
        let torrent_only_files = match req.torrent_only_files {
            Some(mut ids) => {
                ids.sort_unstable();
                ids.dedup();
                if ids.is_empty() {
                    return Err(CoreError::InvalidArgument(
                        "at least one torrent file must be selected".to_owned(),
                    ));
                }
                Some(ids)
            }
            None => None,
        };

        // Separate any Cookie header out of headers so cookies never enter headers_json.
        let mut clean_headers = Vec::with_capacity(req.headers.len());
        let mut extracted_cookies: Vec<String> = Vec::new();
        if let Some(c) = req.cookies.as_deref()
            && !c.trim().is_empty()
        {
            extracted_cookies.push(c.trim().to_owned());
        }
        for (name, value) in req.headers {
            if name.trim().eq_ignore_ascii_case("cookie") {
                if !value.trim().is_empty() {
                    extracted_cookies.push(value.trim().to_owned());
                }
            } else {
                clean_headers.push((name, value));
            }
        }
        let cookie_value = if extracted_cookies.is_empty() {
            None
        } else {
            Some(extracted_cookies.join("; "))
        };
        let had_cookies = cookie_value.is_some();

        let explicit_filename_hint = req
            .filename_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(sanitize_filename);

        let sanitized_filename = explicit_filename_hint.clone().or_else(|| {
            if is_torrent {
                torrent::torrent_display_name(url_trimmed).map(|n| sanitize_filename(&n))
            } else {
                None
            }
        });

        // Evaluate smart routing rules before resolving final queue, dir, and speed cap.
        let explicit_queue_ref = req
            .queue_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let explicit_dir = req.dir.filter(|p| !p.as_os_str().is_empty());
        let explicit_speed_limit = req.speed_limit.filter(|&v| v > 0);

        let routing_rules = self.inner.db.list_routing_rules()?;
        let routing_decision = rules::evaluate_routing_rules(
            &routing_rules,
            url_trimmed,
            explicit_filename_hint.as_deref(),
        );

        let queue = if let Some(qref) = explicit_queue_ref {
            self.inner
                .db
                .get_queue(qref)?
                .ok_or_else(|| CoreError::NotFound {
                    kind: "queue",
                    id: qref.to_owned(),
                })?
        } else if let Some(ref rule_qid) = routing_decision.target_queue_id {
            match self.inner.db.get_queue(rule_qid)? {
                Some(q) => q,
                None => self.inner.db.get_queue(DEFAULT_QUEUE_ID)?.ok_or_else(|| {
                    CoreError::NotFound {
                        kind: "queue",
                        id: DEFAULT_QUEUE_ID.to_owned(),
                    }
                })?,
            }
        } else {
            self.inner
                .db
                .get_queue(DEFAULT_QUEUE_ID)?
                .ok_or_else(|| CoreError::NotFound {
                    kind: "queue",
                    id: DEFAULT_QUEUE_ID.to_owned(),
                })?
        };

        // Validate and deduplicate optional alternate mirror URLs.
        let mut clean_mirrors: Vec<String> = Vec::new();
        for raw_mirror in &req.mirror_urls {
            let trimmed = raw_mirror.trim();
            if trimmed.is_empty() || trimmed == url_trimmed {
                continue;
            }
            let parsed = url::Url::parse(trimmed).map_err(|err| {
                CoreError::InvalidArgument(format!("invalid mirror URL '{trimmed}': {err}"))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(CoreError::InvalidArgument(format!(
                    "unsupported mirror URL scheme '{}'",
                    parsed.scheme()
                )));
            }
            let normalized = parsed.to_string();
            if !clean_mirrors.contains(&normalized) {
                clean_mirrors.push(normalized);
            }
        }

        let ytdlp_format = req
            .ytdlp_format
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let category = req.category.unwrap_or_else(|| {
            if let Some(ref fmt) = ytdlp_format {
                let lc = fmt.to_ascii_lowercase();
                if lc.contains("bestaudio") && !lc.contains("bestvideo") && !lc.contains('+') {
                    Category::Audio
                } else {
                    Category::Video
                }
            } else {
                classify(
                    sanitized_filename.as_deref(),
                    Some(url_trimmed),
                    req.mime_type.as_deref(),
                )
            }
        });

        let (dir, keep_cookies) = {
            let rt = self.lock_runtime();
            let dir = explicit_dir
                .or(routing_decision.target_dir)
                .unwrap_or_else(|| {
                    if is_torrent {
                        self.inner.torrent_engine.default_dir().to_path_buf()
                    } else {
                        rt.settings
                            .category_dirs
                            .get(&category)
                            .cloned()
                            .unwrap_or_else(|| PathBuf::from("."))
                    }
                });
            (dir, rt.settings.keep_cookies_for_resume)
        };

        let speed_limit = explicit_speed_limit.or(routing_decision.speed_limit_bps);

        let id = Uuid::new_v4().to_string();
        let position = self.inner.db.next_position_in_queue(&queue.id)?;

        let cookies_ref = if keep_cookies {
            cookie_value.clone()
        } else {
            None
        };

        let initial_status = if req.start_paused {
            DownloadState::Paused
        } else {
            DownloadState::Queued
        };

        let record = DownloadRecord {
            id: id.clone(),
            url: url_trimmed.to_owned(),
            final_url: None,
            filename: sanitized_filename,
            dir,
            size: req.size_hint,
            bytes_done: 0,
            status: initial_status,
            error: None,
            created_at: unix_now_secs(),
            finished_at: None,
            queue_id: queue.id,
            category,
            referrer: req.referrer.filter(|s| !s.trim().is_empty()),
            cookies_ref,
            had_cookies,
            headers: clean_headers,
            user_agent: req.user_agent.filter(|s| !s.trim().is_empty()),
            checksum_expected,
            checksum_actual: None,
            priority: req.priority,
            position,
            file_missing: false,
            mirror_urls: clean_mirrors,
            ytdlp_format,
            torrent_only_files,
            torrent_upload_limit: req.torrent_upload_limit,
            torrent_seed_policy,
            uploaded_bytes: 0,
            speed_limit,
        };

        self.inner.db.insert_download(&record)?;

        {
            let mut rt = self.lock_runtime();
            if let Some(cookies) = cookie_value {
                rt.memory_cookies.insert(id.clone(), cookies);
            }
            if let Some(conns) = req.max_connections {
                rt.per_download_connections
                    .insert(id, conns.clamp(1, photon_engine::MAX_CONNECTIONS_LIMIT));
            }
        }

        let _ = self.inner.event_tx.send(CoreEvent::DownloadAdded {
            download: record.clone(),
        });
        if !req.start_paused {
            self.wake_scheduler();
        }
        Ok(record)
    }

    /// Pauses an active or queued download.
    pub fn pause(&self, id: &str) -> Result<(), CoreError> {
        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        let maybe_ctrl = {
            let mut rt = self.lock_runtime();
            if let Some(task) = rt.active.get_mut(id) {
                task.stop_reason = Some(StopReason::UserPause);
                Some(task.controller.clone())
            } else {
                None
            }
        };

        if let Some(ctrl) = maybe_ctrl {
            ctrl.pause();
            return Ok(());
        }

        if matches!(dl.status, DownloadState::Queued | DownloadState::Seeding) {
            self.inner
                .db
                .update_download_status(id, DownloadState::Paused, None)?;
            self.emit_download_updated(id);
            return Ok(());
        }

        if dl.status == DownloadState::Paused {
            return Ok(());
        }

        Err(CoreError::InvalidState(format!(
            "cannot pause download in state '{}'",
            dl.status
        )))
    }

    /// Resumes a paused download by placing it back into its queue.
    ///
    /// Returns [`CoreError::AuthRequired`] if the download originally used in-memory cookies
    /// that were not persisted across a restart.
    pub fn resume(&self, id: &str) -> Result<(), CoreError> {
        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        if !matches!(
            dl.status,
            DownloadState::Paused | DownloadState::AuthRequired | DownloadState::Failed
        ) {
            return Err(CoreError::InvalidState(format!(
                "cannot resume download in state '{}'",
                dl.status
            )));
        }

        if dl.had_cookies && !self.has_cookies_for(&dl) {
            let reason = "cookies were kept in memory only and are unavailable after restart; supply fresh cookies to resume";
            self.inner
                .db
                .update_download_status(id, DownloadState::AuthRequired, Some(reason))?;
            self.emit_download_updated(id);
            return Err(CoreError::AuthRequired {
                id: id.to_owned(),
                reason: reason.to_owned(),
            });
        }

        self.inner
            .db
            .update_download_status(id, DownloadState::Queued, None)?;
        self.emit_download_updated(id);
        self.wake_scheduler();
        Ok(())
    }

    /// Supplies fresh cookies for a download (for example after `AuthRequired`) and optionally persists them
    /// according to `settings.keep_cookies_for_resume`.
    pub fn supply_cookies(&self, id: &str, cookies: String) -> Result<(), CoreError> {
        let _dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;
        let trimmed = cookies.trim().to_owned();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidArgument(
                "cookies cannot be empty".to_owned(),
            ));
        }

        let keep = {
            let mut rt = self.lock_runtime();
            rt.memory_cookies.insert(id.to_owned(), trimmed.clone());
            rt.settings.keep_cookies_for_resume
        };
        let persisted = if keep { Some(trimmed.as_str()) } else { None };
        self.inner.db.update_download_cookies(id, persisted, true)?;
        Ok(())
    }

    /// Cancels an active, queued, or paused download and removes any `.part` / `.part.photon` files.
    pub fn cancel(&self, id: &str) -> Result<(), CoreError> {
        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        let maybe_ctrl = {
            let mut rt = self.lock_runtime();
            rt.memory_cookies.remove(id);
            rt.per_download_connections.remove(id);
            if let Some(task) = rt.active.get_mut(id) {
                task.stop_reason = Some(StopReason::UserCancel);
                Some(task.controller.clone())
            } else {
                None
            }
        };

        if let Some(ctrl) = maybe_ctrl {
            ctrl.cancel();
            return Ok(());
        }

        if self.inner.torrent_engine.has_handle(id) {
            let engine = Arc::clone(&self.inner.torrent_engine);
            let dl_id = id.to_owned();
            tokio::spawn(async move {
                engine.delete_by_id(&dl_id, false).await;
            });
        }

        if let Some(name) = &dl.filename {
            remove_partial_files(&dl.dir, name);
        }

        self.inner
            .db
            .update_download_status(id, DownloadState::Cancelled, None)?;
        self.emit_download_updated(id);
        Ok(())
    }

    /// Removes a download from SQLite, cancelling it if active and optionally deleting files on disk.
    pub fn remove(&self, id: &str, delete_file: bool) -> Result<(), CoreError> {
        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        let maybe_ctrl = {
            let mut rt = self.lock_runtime();
            rt.memory_cookies.remove(id);
            rt.per_download_connections.remove(id);
            if let Some(task) = rt.active.get_mut(id) {
                task.stop_reason = Some(StopReason::UserCancel);
                Some(task.controller.clone())
            } else {
                None
            }
        };
        if let Some(ctrl) = maybe_ctrl {
            ctrl.cancel();
        } else if self.inner.torrent_engine.has_handle(id) {
            let engine = Arc::clone(&self.inner.torrent_engine);
            let dl_id = id.to_owned();
            tokio::spawn(async move {
                engine.delete_by_id(&dl_id, delete_file).await;
            });
        }

        if delete_file && let Some(name) = &dl.filename {
            let safe_name = sanitize_filename(name);
            let final_path = dl.dir.join(&safe_name);
            let _ = std::fs::remove_file(&final_path);
            remove_partial_files(&dl.dir, &safe_name);
        }

        self.inner.db.delete_download(id)?;
        let _ = self
            .inner
            .event_tx
            .send(CoreEvent::DownloadRemoved { id: id.to_owned() });
        Ok(())
    }

    /// Retries a failed, cancelled, paused, or checksum-mismatched download.
    pub fn retry(&self, id: &str) -> Result<(), CoreError> {
        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        if dl.status.is_active() {
            return Err(CoreError::InvalidState(
                "cannot retry an active download".to_owned(),
            ));
        }

        if dl.had_cookies && !self.has_cookies_for(&dl) {
            let reason = "cookies were kept in memory only and are unavailable after restart; supply fresh cookies to retry";
            self.inner
                .db
                .update_download_status(id, DownloadState::AuthRequired, Some(reason))?;
            self.emit_download_updated(id);
            return Err(CoreError::AuthRequired {
                id: id.to_owned(),
                reason: reason.to_owned(),
            });
        }

        let reset_bytes = matches!(
            dl.status,
            DownloadState::ChecksumMismatch
                | DownloadState::Cancelled
                | DownloadState::Completed
                | DownloadState::Verified
        );
        if dl.status == DownloadState::ChecksumMismatch
            && let Some(name) = &dl.filename
        {
            let safe_name = sanitize_filename(name);
            let _ = std::fs::remove_file(dl.dir.join(&safe_name));
            remove_partial_files(&dl.dir, &safe_name);
        }

        self.inner.db.reset_for_retry(id, reset_bytes)?;
        self.emit_download_updated(id);
        self.wake_scheduler();
        Ok(())
    }

    /// Fetches a single download by ID.
    pub fn get_download(&self, id: &str) -> Result<Option<DownloadRecord>, CoreError> {
        self.inner.db.get_download(id)
    }

    /// Lists downloads matching `filter`.
    pub fn list(&self, filter: DownloadFilter) -> Result<Vec<DownloadRecord>, CoreError> {
        self.inner.db.list_downloads(&filter)
    }

    /// Updates a global, per-queue, or per-download speed cap (`0` = unlimited).
    pub fn set_speed_limit(
        &self,
        target: SpeedLimitTarget,
        bytes_per_sec: u64,
    ) -> Result<(), CoreError> {
        match target {
            SpeedLimitTarget::Global => {
                let (updated, effective, yield_status_changed) = {
                    let mut rt = self.lock_runtime();
                    let prev_status = rt.bandwidth_yield_status();
                    rt.settings.global_speed_limit = bytes_per_sec;
                    let effective = rt.effective_global_speed_limit();
                    let next_status = rt.bandwidth_yield_status();
                    (
                        rt.settings.clone(),
                        effective,
                        (prev_status != next_status).then_some(next_status),
                    )
                };
                self.inner.downloader.set_global_speed_limit(effective);
                self.inner.torrent_engine.set_global_speed_limit(effective);
                self.inner.db.save_settings(&updated)?;
                let _ = self
                    .inner
                    .event_tx
                    .send(CoreEvent::SettingsUpdated { settings: updated });
                if let Some(status) = yield_status_changed {
                    let _ = self
                        .inner
                        .event_tx
                        .send(CoreEvent::BandwidthYieldChanged { status });
                }
            }
            SpeedLimitTarget::Queue(queue_ref) => {
                let queue = self.inner.db.update_queue(
                    &queue_ref,
                    &QueueUpdate {
                        speed_limit: Some(bytes_per_sec),
                        ..QueueUpdate::default()
                    },
                )?;
                {
                    let mut rt = self.lock_runtime();
                    rt.queue_limiters
                        .entry(queue.id.clone())
                        .or_insert_with(|| SpeedLimiter::new(bytes_per_sec))
                        .set_rate(bytes_per_sec);
                }
                let _ = self.inner.event_tx.send(CoreEvent::QueueUpdated { queue });
            }
            SpeedLimitTarget::Download(id) => {
                let dl = self
                    .inner
                    .db
                    .get_download(&id)?
                    .ok_or_else(|| CoreError::NotFound {
                        kind: "download",
                        id: id.clone(),
                    })?;
                let cap_opt = (bytes_per_sec > 0).then_some(bytes_per_sec);
                self.inner.db.update_download_speed_limit(&id, cap_opt)?;

                let active_ctrl = {
                    let rt = self.lock_runtime();
                    rt.active.get(&id).map(|t| t.controller.clone())
                };

                if let Some(ctrl) = active_ctrl {
                    match ctrl {
                        TaskControl::Http(c) => c.set_speed_limit(bytes_per_sec),
                        TaskControl::Torrent(_) => {
                            let engine = Arc::clone(&self.inner.torrent_engine);
                            let dl_id = id.clone();
                            let upload_limit = dl.torrent_upload_limit;
                            tokio::spawn(async move {
                                if let Err(err) = engine
                                    .reconfigure_limits(&dl_id, cap_opt, upload_limit)
                                    .await
                                {
                                    warn!(
                                        id = %dl_id,
                                        error = %err,
                                        "failed to reconfigure torrent download speed limit"
                                    );
                                }
                            });
                        }
                        TaskControl::Ytdlp(_) => {
                            // yt-dlp takes `--limit-rate` at spawn time; persisted DB cap applies on next start/resume.
                        }
                    }
                }
                self.emit_download_updated(&id);
            }
        }
        Ok(())
    }

    /// Moves a download into a different queue (resolved by queue ID or name).
    pub fn move_to_queue(&self, download_id: &str, queue_ref: &str) -> Result<(), CoreError> {
        let queue = self
            .inner
            .db
            .get_queue(queue_ref)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "queue",
                id: queue_ref.to_owned(),
            })?;
        self.inner
            .db
            .move_download_to_queue(download_id, &queue.id)?;
        {
            let mut rt = self.lock_runtime();
            if let Some(task) = rt.active.get_mut(download_id) {
                task.queue_id = queue.id.clone();
            }
        }
        self.emit_download_updated(download_id);
        self.wake_scheduler();
        Ok(())
    }

    /// Sets manual ordering positions for downloads inside `queue_ref`.
    pub fn reorder(&self, queue_ref: &str, ordered_ids: &[String]) -> Result<(), CoreError> {
        let queue = self
            .inner
            .db
            .get_queue(queue_ref)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "queue",
                id: queue_ref.to_owned(),
            })?;
        self.inner.db.reorder_queue(&queue.id, ordered_ids)?;
        self.wake_scheduler();
        Ok(())
    }

    /// Updates a download's scheduling priority (higher runs first).
    pub fn set_priority(&self, download_id: &str, priority: i32) -> Result<(), CoreError> {
        self.inner.db.set_download_priority(download_id, priority)?;
        self.emit_download_updated(download_id);
        self.wake_scheduler();
        Ok(())
    }

    // ---- Queue & Schedule APIs ----

    /// Creates a new download queue.
    pub fn create_queue(
        &self,
        name: impl Into<String>,
        max_concurrent: usize,
        speed_limit: u64,
        post_action: PostAction,
    ) -> Result<QueueRecord, CoreError> {
        let name = name.into();
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidArgument(
                "queue name cannot be empty".to_owned(),
            ));
        }
        if max_concurrent == 0 {
            return Err(CoreError::InvalidArgument(
                "max_concurrent must be at least 1".to_owned(),
            ));
        }
        let record = QueueRecord {
            id: Uuid::new_v4().to_string(),
            name: trimmed.to_owned(),
            max_concurrent,
            speed_limit,
            post_action,
            is_default: false,
            created_at: unix_now_secs(),
            schedule: None,
        };
        self.inner.db.insert_queue(&record)?;
        {
            let mut rt = self.lock_runtime();
            rt.queue_limiters
                .insert(record.id.clone(), SpeedLimiter::new(speed_limit));
        }
        let _ = self.inner.event_tx.send(CoreEvent::QueueUpdated {
            queue: record.clone(),
        });
        Ok(record)
    }

    /// Updates an existing queue's settings.
    pub fn update_queue(
        &self,
        id_or_name: &str,
        update: QueueUpdate,
    ) -> Result<QueueRecord, CoreError> {
        let queue = self.inner.db.update_queue(id_or_name, &update)?;
        {
            let mut rt = self.lock_runtime();
            rt.queue_limiters
                .entry(queue.id.clone())
                .or_insert_with(|| SpeedLimiter::new(queue.speed_limit))
                .set_rate(queue.speed_limit);
        }
        let _ = self.inner.event_tx.send(CoreEvent::QueueUpdated {
            queue: queue.clone(),
        });
        self.wake_scheduler();
        Ok(queue)
    }

    /// Deletes a non-default queue and moves its downloads to the default queue.
    pub fn delete_queue(&self, id_or_name: &str) -> Result<(), CoreError> {
        let queue = self
            .inner
            .db
            .get_queue(id_or_name)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "queue",
                id: id_or_name.to_owned(),
            })?;
        self.inner.db.delete_queue(&queue.id)?;
        {
            let mut rt = self.lock_runtime();
            rt.queue_limiters.remove(&queue.id);
            for task in rt.active.values_mut() {
                if task.queue_id == queue.id {
                    task.queue_id = DEFAULT_QUEUE_ID.to_owned();
                }
            }
        }
        let _ = self
            .inner
            .event_tx
            .send(CoreEvent::QueueRemoved { id: queue.id });
        self.wake_scheduler();
        Ok(())
    }

    /// Lists all queues with their schedules.
    pub fn list_queues(&self) -> Result<Vec<QueueRecord>, CoreError> {
        self.inner.db.list_queues()
    }

    /// Fetches a single queue by ID or name.
    pub fn get_queue(&self, id_or_name: &str) -> Result<Option<QueueRecord>, CoreError> {
        self.inner.db.get_queue(id_or_name)
    }

    /// Sets or updates the weekly schedule for a queue.
    pub fn set_queue_schedule(
        &self,
        queue_ref: &str,
        enabled: bool,
        days_mask: u8,
        start_minute: u16,
        stop_minute: u16,
    ) -> Result<QueueRecord, CoreError> {
        let queue = self
            .inner
            .db
            .get_queue(queue_ref)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "queue",
                id: queue_ref.to_owned(),
            })?;

        let sched = QueueSchedule {
            id: queue
                .schedule
                .as_ref()
                .map_or_else(|| Uuid::new_v4().to_string(), |s| s.id.clone()),
            queue_id: queue.id.clone(),
            enabled,
            days_mask,
            start_minute,
            stop_minute,
        };
        self.inner.db.upsert_schedule(&sched)?;

        let updated = self
            .inner
            .db
            .get_queue(&queue.id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "queue",
                id: queue.id,
            })?;
        let _ = self.inner.event_tx.send(CoreEvent::QueueUpdated {
            queue: updated.clone(),
        });
        self.wake_scheduler();
        Ok(updated)
    }

    /// Removes the schedule from a queue.
    pub fn clear_queue_schedule(&self, queue_ref: &str) -> Result<QueueRecord, CoreError> {
        let queue = self
            .inner
            .db
            .get_queue(queue_ref)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "queue",
                id: queue_ref.to_owned(),
            })?;
        self.inner.db.delete_schedule(&queue.id)?;
        let updated = self
            .inner
            .db
            .get_queue(&queue.id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "queue",
                id: queue.id,
            })?;
        let _ = self.inner.event_tx.send(CoreEvent::QueueUpdated {
            queue: updated.clone(),
        });
        self.wake_scheduler();
        Ok(updated)
    }

    // ---- Settings ----

    /// Returns a snapshot of the current settings.
    #[must_use]
    pub fn settings(&self) -> Settings {
        self.lock_runtime().settings.clone()
    }

    /// Persists and applies updated settings.
    pub fn update_settings(&self, mut settings: Settings) -> Result<Settings, CoreError> {
        if let Some(ratio) = settings.torrent_default_seed_ratio
            && (!ratio.is_finite() || ratio < 0.0)
        {
            return Err(CoreError::InvalidArgument(
                "torrent_default_seed_ratio must be a finite non-negative number".to_owned(),
            ));
        }
        settings.default_max_connections = settings
            .default_max_connections
            .clamp(1, photon_engine::MAX_CONNECTIONS_LIMIT);
        settings.ytdlp_path = settings
            .ytdlp_path
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        settings.bandwidth_yield_processes = settings
            .bandwidth_yield_processes
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();

        self.inner.db.save_settings(&settings)?;
        let (effective, yield_status_changed) = {
            let mut rt = self.lock_runtime();
            let prev_status = rt.bandwidth_yield_status();
            rt.settings = settings.clone();
            if !rt.settings.bandwidth_yield_enabled {
                rt.yield_active = false;
                rt.yield_trigger = None;
            }
            let effective = rt.effective_global_speed_limit();
            let next_status = rt.bandwidth_yield_status();
            (
                effective,
                (prev_status != next_status).then_some(next_status),
            )
        };
        self.inner.downloader.set_global_speed_limit(effective);
        self.inner.torrent_engine.set_global_speed_limit(effective);
        self.inner
            .torrent_engine
            .set_global_upload_limit(settings.torrent_global_upload_limit);
        let _ = self.inner.event_tx.send(CoreEvent::SettingsUpdated {
            settings: settings.clone(),
        });
        if let Some(status) = yield_status_changed {
            let _ = self
                .inner
                .event_tx
                .send(CoreEvent::BandwidthYieldChanged { status });
        }
        Ok(settings)
    }

    /// Returns the current runtime status of Gaming / Call Bandwidth Yield.
    #[must_use]
    pub fn bandwidth_yield_status(&self) -> BandwidthYieldStatus {
        self.lock_runtime().bandwidth_yield_status()
    }

    /// Re-evaluates foreground activity against the configured [`ActivityDetector`],
    /// applies or restores the ephemeral global speed cap override, and broadcasts
    /// [`CoreEvent::BandwidthYieldChanged`] whenever status changes.
    pub fn evaluate_bandwidth_yield(&self) -> BandwidthYieldStatus {
        let (enabled, custom_processes) = {
            let rt = self.lock_runtime();
            (
                rt.settings.bandwidth_yield_enabled,
                rt.settings.bandwidth_yield_processes.clone(),
            )
        };

        let detected = if enabled {
            self.inner.activity_detector.detect(&custom_processes)
        } else {
            None
        };

        let (status, effective, changed) = {
            let mut rt = self.lock_runtime();
            let prev = rt.bandwidth_yield_status();
            let active_now = rt.settings.bandwidth_yield_enabled && detected.is_some();
            rt.yield_active = active_now;
            rt.yield_trigger = if active_now { detected } else { None };
            let next = rt.bandwidth_yield_status();
            let effective = rt.effective_global_speed_limit();
            let changed = prev != next;
            (next, effective, changed)
        };

        if changed {
            self.inner.downloader.set_global_speed_limit(effective);
            self.inner.torrent_engine.set_global_speed_limit(effective);
            info!(
                active = status.active,
                effective_limit_bps = effective,
                saved_limit_bps = status.saved_limit_bps,
                trigger = ?status.trigger,
                "bandwidth yield state updated"
            );
            let _ = self.inner.event_tx.send(CoreEvent::BandwidthYieldChanged {
                status: status.clone(),
            });
        }

        status
    }

    /// Detects whether an external `yt-dlp` binary is available (configured path or `PATH`).
    pub async fn detect_ytdlp(&self) -> YtdlpStatus {
        let configured = self.lock_runtime().settings.ytdlp_path.clone();
        ytdlp::detect_ytdlp(configured.as_deref()).await
    }

    /// Probes a media URL via the external `yt-dlp` binary for title and available formats.
    pub async fn probe_media(&self, url: &str) -> Result<MediaProbeInfo, CoreError> {
        let configured = self.lock_runtime().settings.ytdlp_path.clone();
        ytdlp::probe_media(configured.as_deref(), url).await
    }

    /// Probes a remote URL for filename, size, resumability, and auto-detected category.
    pub async fn probe_url(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> Result<ProbeInfo, CoreError> {
        let trimmed = url.trim();
        if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("magnet:") {
            let filename = torrent::extract_magnet_display_name(trimmed)
                .unwrap_or_else(|| "magnet-download".to_owned());
            let category = classify(
                Some(&filename),
                Some(trimmed),
                Some("application/x-bittorrent"),
            );
            return Ok(ProbeInfo {
                url: trimmed.to_owned(),
                final_url: trimmed.to_owned(),
                filename,
                size: None,
                resumable: true,
                content_type: Some("application/x-bittorrent".to_owned()),
                category,
            });
        }
        if let Some(local_path) = torrent::extract_local_torrent_path(trimmed) {
            let filename = local_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("torrent-download")
                .to_owned();
            let category = classify(
                Some(&filename),
                Some(trimmed),
                Some("application/x-bittorrent"),
            );
            return Ok(ProbeInfo {
                url: trimmed.to_owned(),
                final_url: trimmed.to_owned(),
                filename,
                size: None,
                resumable: true,
                content_type: Some("application/x-bittorrent".to_owned()),
                category,
            });
        }
        let probe = self.inner.downloader.probe(url, headers).await?;
        let final_url = probe.final_url.to_string();
        let category = classify(
            Some(&probe.filename),
            Some(&final_url),
            probe.content_type.as_deref(),
        );
        Ok(ProbeInfo {
            url: url.trim().to_owned(),
            final_url,
            filename: probe.filename,
            size: probe.content_length,
            resumable: probe.accept_ranges,
            content_type: probe.content_type,
            category,
        })
    }

    /// Clears all learned per-host connection limits persisted by the engine.
    pub fn clear_host_limits(&self) -> Result<(), CoreError> {
        self.inner.downloader.clear_all_host_limits()?;
        Ok(())
    }

    /// Returns a loopback HTTP stream URL for playing a video file inside an active torrent.
    pub async fn torrent_stream_info(&self, id: &str) -> Result<TorrentStreamInfo, CoreError> {
        self.inner
            .torrent_engine
            .stream_info(id)
            .await
            .map_err(CoreError::InvalidState)
    }

    /// Previews metadata and files for a `.torrent` file, URL, or `magnet:` URI without starting it.
    pub async fn probe_torrent(&self, source: &str) -> Result<TorrentMetadataPreview, CoreError> {
        self.inner
            .torrent_engine
            .preview(source)
            .await
            .map_err(CoreError::InvalidState)
    }

    /// Updates selective file picking (`torrent_only_files`) for a torrent download.
    pub async fn set_torrent_files(
        &self,
        id: &str,
        mut only_files: Vec<usize>,
    ) -> Result<DownloadRecord, CoreError> {
        only_files.sort_unstable();
        only_files.dedup();
        if only_files.is_empty() {
            return Err(CoreError::InvalidArgument(
                "at least one torrent file must be selected".to_owned(),
            ));
        }

        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        if !torrent::is_torrent_source(&dl.url)
            && !torrent::is_torrent_metadata(dl.filename.as_deref(), None)
        {
            return Err(CoreError::InvalidArgument(format!(
                "download '{id}' is not a BitTorrent download"
            )));
        }

        if self.inner.torrent_engine.has_handle(id) {
            self.inner
                .torrent_engine
                .update_only_files(id, &only_files)
                .await
                .map_err(|err| {
                    if err.contains("out of range") {
                        CoreError::InvalidArgument(err)
                    } else {
                        CoreError::InvalidState(err)
                    }
                })?;
        } else if torrent::extract_local_torrent_path(&dl.url).is_some_and(|p| p.exists()) {
            let preview = self
                .inner
                .torrent_engine
                .preview(&dl.url)
                .await
                .map_err(CoreError::InvalidState)?;
            let file_count = preview.files.len();
            for &fid in &only_files {
                if fid >= file_count {
                    return Err(CoreError::InvalidArgument(format!(
                        "torrent file_id {fid} is out of range (torrent has {file_count} files)"
                    )));
                }
            }
        }

        self.inner
            .db
            .update_download_torrent_only_files(id, Some(&only_files))?;
        self.emit_download_updated(id);
        self.inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })
    }

    /// Updates per-torrent upload speed limit and seeding ratio policy.
    pub async fn set_torrent_options(
        &self,
        id: &str,
        upload_limit: Option<u64>,
        seed_policy: SeedRatioPolicy,
    ) -> Result<DownloadRecord, CoreError> {
        let seed_policy = seed_policy.validate()?;
        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        if !torrent::is_torrent_source(&dl.url)
            && !torrent::is_torrent_metadata(dl.filename.as_deref(), None)
        {
            return Err(CoreError::InvalidArgument(format!(
                "download '{id}' is not a BitTorrent download"
            )));
        }

        self.inner
            .db
            .update_download_torrent_options(id, upload_limit, seed_policy)?;

        if self.inner.torrent_engine.has_handle(id) {
            self.inner
                .torrent_engine
                .reconfigure_limits(id, dl.speed_limit, upload_limit)
                .await
                .map_err(CoreError::InvalidState)?;
        }

        self.emit_download_updated(id);
        self.inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })
    }

    /// Returns file-level progress, upload stats, and seeding configuration for a torrent download.
    /// Falls back cleanly to offline `.torrent` preview / DB stats when not currently active in `TorrentEngine`.
    pub async fn get_torrent_details(&self, id: &str) -> Result<TorrentDetails, CoreError> {
        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        if !torrent::is_torrent_source(&dl.url)
            && !torrent::is_torrent_metadata(dl.filename.as_deref(), None)
        {
            return Err(CoreError::InvalidArgument(format!(
                "download '{id}' is not a BitTorrent download"
            )));
        }

        let global_default = self.lock_runtime().settings.torrent_default_seed_ratio;
        let effective_seed_ratio =
            resolve_effective_seed_ratio(dl.torrent_seed_policy, global_default);

        if let Some((info_hash, files, uploaded_bytes, upload_speed_bps)) = self
            .inner
            .torrent_engine
            .live_file_details(id, dl.torrent_only_files.as_deref())
        {
            let selected_size: u64 = files
                .iter()
                .filter(|f| f.selected)
                .map(|f| f.size)
                .fold(0u64, u64::saturating_add);
            let basis = selected_size.max(dl.size.unwrap_or(0)).max(dl.bytes_done);
            let seed_ratio = if basis == 0 {
                0.0
            } else {
                uploaded_bytes as f64 / basis as f64
            };
            return Ok(TorrentDetails {
                id: dl.id,
                info_hash,
                files,
                uploaded_bytes,
                upload_speed_bps,
                seed_ratio,
                upload_limit_bps: dl.torrent_upload_limit,
                seed_policy: dl.torrent_seed_policy,
                effective_seed_ratio,
                seeding: dl.status == DownloadState::Seeding,
            });
        }

        let (info_hash, files) =
            if torrent::extract_local_torrent_path(&dl.url).is_some_and(|p| p.exists()) {
                match self.inner.torrent_engine.preview(&dl.url).await {
                    Ok(preview) => {
                        let mapped = preview
                            .files
                            .into_iter()
                            .map(|f| TorrentFileProgress {
                                file_id: f.file_id,
                                path: f.path,
                                size: f.size,
                                bytes_done: 0,
                                selected: dl
                                    .torrent_only_files
                                    .as_ref()
                                    .is_none_or(|sel| sel.contains(&f.file_id)),
                            })
                            .collect();
                        (Some(preview.info_hash), mapped)
                    }
                    Err(_) => (None, Vec::new()),
                }
            } else {
                (None, Vec::new())
            };

        let basis = dl.size.unwrap_or(0).max(dl.bytes_done);
        let seed_ratio = if basis == 0 {
            0.0
        } else {
            dl.uploaded_bytes as f64 / basis as f64
        };

        Ok(TorrentDetails {
            id: dl.id,
            info_hash,
            files,
            uploaded_bytes: dl.uploaded_bytes,
            upload_speed_bps: 0,
            seed_ratio,
            upload_limit_bps: dl.torrent_upload_limit,
            seed_policy: dl.torrent_seed_policy,
            effective_seed_ratio,
            seeding: dl.status == DownloadState::Seeding,
        })
    }

    /// Stops an actively seeding torrent and transitions it to `DownloadState::Completed`.
    pub fn stop_seeding(&self, id: &str) -> Result<(), CoreError> {
        let dl = self
            .inner
            .db
            .get_download(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "download",
                id: id.to_owned(),
            })?;

        if dl.status != DownloadState::Seeding {
            return Err(CoreError::InvalidState(format!(
                "cannot stop seeding download in state '{}'",
                dl.status
            )));
        }

        let maybe_ctrl = {
            let mut rt = self.lock_runtime();
            if let Some(task) = rt.active.get_mut(id) {
                task.stop_reason = Some(StopReason::CompleteSeeding);
                Some(task.controller.clone())
            } else {
                None
            }
        };

        if let Some(ctrl) = maybe_ctrl {
            ctrl.pause();
            return Ok(());
        }

        self.inner
            .db
            .update_download_status(id, DownloadState::Completed, None)?;
        self.emit_download_updated(id);
        self.wake_scheduler();
        Ok(())
    }

    // ---- Smart Routing Rules ----

    /// Lists all persisted smart routing rules ordered by priority descending.
    pub fn list_routing_rules(&self) -> Result<Vec<RoutingRule>, CoreError> {
        self.inner.db.list_routing_rules()
    }

    /// Creates a new smart routing rule.
    pub fn create_routing_rule(&self, input: RoutingRuleInput) -> Result<RoutingRule, CoreError> {
        let valid = input.validate()?;
        let target_queue_id = match valid.target_queue_id {
            Some(ref qref) => {
                let queue = self
                    .inner
                    .db
                    .get_queue(qref)?
                    .ok_or_else(|| CoreError::NotFound {
                        kind: "queue",
                        id: qref.clone(),
                    })?;
                Some(queue.id)
            }
            None => None,
        };

        let rule = RoutingRule {
            id: Uuid::new_v4().to_string(),
            name: valid.name,
            enabled: valid.enabled,
            priority: valid.priority,
            domain_pattern: valid.domain_pattern,
            filename_pattern: valid.filename_pattern,
            target_dir: valid.target_dir,
            target_queue_id,
            speed_limit_bps: valid.speed_limit_bps,
            created_at: unix_now_secs(),
        };

        self.inner.db.insert_routing_rule(&rule)?;
        let _ = self
            .inner
            .event_tx
            .send(CoreEvent::RoutingRuleUpdated { rule: rule.clone() });
        Ok(rule)
    }

    /// Updates an existing smart routing rule.
    pub fn update_routing_rule(
        &self,
        id: &str,
        input: RoutingRuleInput,
    ) -> Result<RoutingRule, CoreError> {
        let existing = self
            .inner
            .db
            .get_routing_rule(id)?
            .ok_or_else(|| CoreError::NotFound {
                kind: "routing_rule",
                id: id.to_owned(),
            })?;

        let valid = input.validate()?;
        let target_queue_id = match valid.target_queue_id {
            Some(ref qref) => {
                let queue = self
                    .inner
                    .db
                    .get_queue(qref)?
                    .ok_or_else(|| CoreError::NotFound {
                        kind: "queue",
                        id: qref.clone(),
                    })?;
                Some(queue.id)
            }
            None => None,
        };

        let updated = RoutingRule {
            id: existing.id,
            name: valid.name,
            enabled: valid.enabled,
            priority: valid.priority,
            domain_pattern: valid.domain_pattern,
            filename_pattern: valid.filename_pattern,
            target_dir: valid.target_dir,
            target_queue_id,
            speed_limit_bps: valid.speed_limit_bps,
            created_at: existing.created_at,
        };

        self.inner.db.update_routing_rule(&updated)?;
        let _ = self.inner.event_tx.send(CoreEvent::RoutingRuleUpdated {
            rule: updated.clone(),
        });
        Ok(updated)
    }

    /// Deletes a smart routing rule by ID.
    pub fn delete_routing_rule(&self, id: &str) -> Result<(), CoreError> {
        let deleted = self.inner.db.delete_routing_rule(id)?;
        if !deleted {
            return Err(CoreError::NotFound {
                kind: "routing_rule",
                id: id.to_owned(),
            });
        }
        let _ = self
            .inner
            .event_tx
            .send(CoreEvent::RoutingRuleRemoved { id: id.to_owned() });
        Ok(())
    }

    /// Returns a live summary of active/queued/seeding counts and `yt-dlp` availability.
    #[must_use]
    pub fn status_summary(&self) -> CoreStatusSummary {
        let (active_count, seeding_count, total_speed_bps, ytdlp_path) = {
            let rt = self.lock_runtime();
            let mut active = 0usize;
            let mut seeding = 0usize;
            let mut total_speed = 0u64;
            for task in rt.active.values() {
                if task.is_seeding {
                    seeding += 1;
                } else {
                    active += 1;
                    total_speed = total_speed.saturating_add(task.speed_bps);
                }
            }
            (active, seeding, total_speed, rt.settings.ytdlp_path.clone())
        };

        let queued_count = self
            .inner
            .db
            .list_downloads(&DownloadFilter {
                status: Some(DownloadState::Queued),
                ..DownloadFilter::default()
            })
            .map_or(0, |rows| rows.len());

        let ytdlp_available = ytdlp::resolve_ytdlp_binary(ytdlp_path.as_deref()).is_some();

        CoreStatusSummary {
            active_count,
            queued_count,
            seeding_count,
            total_speed_bps,
            ytdlp_available,
        }
    }

    /// Returns all currently learned per-host connection limits `(host, max_connections)`.
    #[must_use]
    pub fn list_host_limits(&self) -> Vec<(String, usize)> {
        self.inner
            .downloader
            .host_limits()
            .all()
            .into_iter()
            .collect()
    }

    /// Pauses all active and queued downloads. Returns how many downloads were paused.
    pub fn pause_all(&self) -> Result<usize, CoreError> {
        let all = self.inner.db.list_downloads(&DownloadFilter::default())?;
        let mut count = 0usize;
        for dl in all {
            if matches!(
                dl.status,
                DownloadState::Queued
                    | DownloadState::Probing
                    | DownloadState::Downloading
                    | DownloadState::Seeding
            ) && self.pause(&dl.id).is_ok()
            {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Resumes all paused downloads. Returns how many downloads were re-queued.
    pub fn resume_all(&self) -> Result<usize, CoreError> {
        let all = self.inner.db.list_downloads(&DownloadFilter {
            status: Some(DownloadState::Paused),
            ..DownloadFilter::default()
        })?;
        let mut count = 0usize;
        for dl in all {
            if self.resume(&dl.id).is_ok() {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Stops the background scheduler and pauses all active downloads cleanly.
    pub fn shutdown(&self) {
        let _ = self.inner.shutdown_tx.send(true);
        self.inner.wake_notify.notify_waiters();

        let controllers: Vec<TaskControl> = {
            let mut rt = self.lock_runtime();
            rt.active
                .values_mut()
                .map(|task| {
                    task.stop_reason = Some(StopReason::Shutdown);
                    task.controller.clone()
                })
                .collect()
        };
        for ctrl in controllers {
            ctrl.pause();
        }
    }

    // ---- Internal lifecycle & scheduling ----

    fn run_startup_recovery(&self) -> Result<(), CoreError> {
        let auto_resume = self.lock_runtime().settings.auto_resume_on_startup;
        let all = self.inner.db.list_downloads(&DownloadFilter::default())?;

        for dl in all {
            if dl.status.is_active() {
                if auto_resume {
                    if dl.had_cookies && dl.cookies_ref.is_none() {
                        self.inner.db.update_download_status(
                            &dl.id,
                            DownloadState::AuthRequired,
                            Some("cookies were not persisted; supply fresh cookies to resume"),
                        )?;
                    } else {
                        self.inner.db.update_download_status(
                            &dl.id,
                            DownloadState::Queued,
                            None,
                        )?;
                    }
                } else {
                    self.inner
                        .db
                        .update_download_status(&dl.id, DownloadState::Paused, None)?;
                }
            } else if dl.status.is_finished()
                && let Some(name) = &dl.filename
            {
                let exists = dl.dir.join(name).exists();
                let missing = !exists;
                if dl.file_missing != missing {
                    self.inner.db.set_file_missing(&dl.id, missing)?;
                }
            }
        }
        Ok(())
    }

    fn spawn_scheduler_loop(&self, tick: Duration, mut shutdown_rx: watch::Receiver<bool>) {
        let manager = self.clone();
        tokio::spawn(async move {
            let mut last_yield_check = std::time::Instant::now()
                .checked_sub(BANDWIDTH_YIELD_POLL_INTERVAL)
                .unwrap_or_else(std::time::Instant::now);
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                if let Err(err) = manager.scheduler_tick() {
                    warn!(%err, "scheduler tick error");
                }
                if last_yield_check.elapsed() >= BANDWIDTH_YIELD_POLL_INTERVAL {
                    let yield_enabled = manager.lock_runtime().settings.bandwidth_yield_enabled;
                    if yield_enabled {
                        let m = manager.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            m.evaluate_bandwidth_yield();
                        })
                        .await;
                    }
                    last_yield_check = std::time::Instant::now();
                }

                tokio::select! {
                    () = manager.inner.wake_notify.notified() => {}
                    () = tokio::time::sleep(tick) => {}
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
            debug!("queue scheduler loop exited");
        });
    }

    fn scheduler_tick(&self) -> Result<(), CoreError> {
        let now = self.inner.clock.now();
        let queues = self.inner.db.list_queues()?;

        for queue in queues {
            let window_open = queue
                .schedule
                .as_ref()
                .is_none_or(|sched| sched.is_active_at(now));

            if !window_open {
                // Pause any active downloads in this queue so they resume when the window re-opens.
                let to_pause: Vec<TaskControl> = {
                    let mut rt = self.lock_runtime();
                    rt.active
                        .values_mut()
                        .filter(|task| task.queue_id == queue.id && task.stop_reason.is_none())
                        .map(|task| {
                            task.stop_reason = Some(StopReason::SchedulePause);
                            task.controller.clone()
                        })
                        .collect()
                };
                for ctrl in to_pause {
                    ctrl.pause();
                }
                continue;
            }

            let active_count = self.lock_runtime().active_count_in_queue(&queue.id);
            let available = queue.max_concurrent.saturating_sub(active_count);
            if available == 0 {
                continue;
            }

            let candidates = self.inner.db.next_queued_in_queue(&queue.id, available)?;
            for dl in candidates {
                self.start_queued_download(dl, &queue)?;
            }
        }

        Ok(())
    }

    fn start_torrent_download(
        &self,
        dl: DownloadRecord,
        queue: &QueueRecord,
    ) -> Result<(), CoreError> {
        let initially_completed = dl.finished_at.is_some() || dl.status == DownloadState::Seeding;
        let initial_state = if initially_completed {
            DownloadState::Seeding
        } else {
            DownloadState::Probing
        };
        self.inner
            .db
            .update_download_status(&dl.id, initial_state, None)?;

        let stop_notify = Arc::new(Notify::new());
        {
            let mut rt = self.lock_runtime();
            rt.active.insert(
                dl.id.clone(),
                ActiveTask {
                    queue_id: queue.id.clone(),
                    controller: TaskControl::Torrent(Arc::clone(&stop_notify)),
                    stop_reason: None,
                    is_seeding: initially_completed,
                    speed_bps: 0,
                },
            );
        }
        self.emit_download_updated(&dl.id);

        let manager = self.clone();
        let dl_id = dl.id.clone();
        let dl_url = dl.url.clone();
        let dl_dir = dl.dir.clone();
        let initial_category = dl.category;
        let queue_id = queue.id.clone();
        let only_files = dl.torrent_only_files.clone();
        let download_bps = dl.speed_limit;
        let upload_bps = dl.torrent_upload_limit;
        let initial_uploaded_base = dl.uploaded_bytes;

        info!(id = %dl_id, url = %dl_url, queue = %queue.name, "starting BitTorrent download");

        tokio::spawn(async move {
            let started = tokio::select! {
                res = manager.inner.torrent_engine.start_with_options(
                    &dl_id,
                    &dl_url,
                    &dl_dir,
                    only_files,
                    download_bps,
                    upload_bps,
                    initial_uploaded_base,
                ) => Some(res),
                () = stop_notify.notified() => None,
            };

            let (_torrent_id, handle) = match started {
                Some(Ok(pair)) => pair,
                Some(Err(err_msg)) => {
                    {
                        let mut rt = manager.lock_runtime();
                        rt.active.remove(&dl_id);
                    }
                    let _ = manager.inner.db.update_download_status(
                        &dl_id,
                        DownloadState::Failed,
                        Some(&err_msg),
                    );
                    manager.emit_download_updated(&dl_id);
                    manager.wake_scheduler();
                    return;
                }
                None => {
                    let stop_reason = {
                        let mut rt = manager.lock_runtime();
                        rt.active.remove(&dl_id).and_then(|t| t.stop_reason)
                    };
                    let next_state = match stop_reason {
                        Some(StopReason::UserCancel) => DownloadState::Cancelled,
                        Some(StopReason::CompleteSeeding) => DownloadState::Completed,
                        Some(StopReason::SchedulePause) => {
                            if initially_completed {
                                DownloadState::Seeding
                            } else {
                                DownloadState::Queued
                            }
                        }
                        Some(StopReason::Shutdown) => {
                            if initially_completed {
                                DownloadState::Seeding
                            } else {
                                DownloadState::Downloading
                            }
                        }
                        _ => DownloadState::Paused,
                    };
                    let _ = manager
                        .inner
                        .db
                        .update_download_status(&dl_id, next_state, None);
                    manager.emit_download_updated(&dl_id);
                    manager.wake_scheduler();
                    return;
                }
            };

            let mut ticker = tokio::time::interval(Duration::from_millis(250));
            let mut last_name: Option<String> = dl.filename.clone();
            let mut completed_once = initially_completed;
            let mut emitted_seeding = initially_completed;
            let mut last_persisted_uploaded = initial_uploaded_base;
            let mut last_uploaded_persist_at = std::time::Instant::now();

            let actual_dir = handle.output_folder();
            if actual_dir != dl_dir.as_path()
                && manager
                    .inner
                    .db
                    .update_download_dir(&dl_id, actual_dir)
                    .is_ok()
            {
                manager.emit_download_updated(&dl_id);
            }

            loop {
                tokio::select! {
                    _ = ticker.tick() => {}
                    () = stop_notify.notified() => {}
                }

                let stop_reason = {
                    let rt = manager.lock_runtime();
                    rt.active.get(&dl_id).and_then(|t| t.stop_reason)
                };

                if let Some(reason) = stop_reason {
                    if reason == StopReason::UserCancel {
                        manager
                            .inner
                            .torrent_engine
                            .delete_by_id(&dl_id, false)
                            .await;
                    } else {
                        if let Some(snap) = manager.inner.torrent_engine.snapshot(&dl_id) {
                            let _ = manager
                                .inner
                                .db
                                .update_download_uploaded_bytes(&dl_id, snap.uploaded_bytes);
                        }
                        manager.inner.torrent_engine.pause_by_id(&dl_id).await;
                    }
                    {
                        let mut rt = manager.lock_runtime();
                        rt.active.remove(&dl_id);
                    }
                    let next_state = match reason {
                        StopReason::UserCancel => DownloadState::Cancelled,
                        StopReason::CompleteSeeding => DownloadState::Completed,
                        StopReason::SchedulePause => DownloadState::Queued,
                        StopReason::Shutdown => {
                            if completed_once {
                                DownloadState::Seeding
                            } else {
                                DownloadState::Downloading
                            }
                        }
                        StopReason::UserPause => DownloadState::Paused,
                    };
                    let _ = manager
                        .inner
                        .db
                        .update_download_status(&dl_id, next_state, None);
                    manager.emit_download_updated(&dl_id);
                    manager.wake_scheduler();
                    return;
                }

                let Some(snap) = manager.inner.torrent_engine.snapshot(&dl_id) else {
                    continue;
                };

                if let Some(err_msg) = snap.error {
                    let _ = manager
                        .inner
                        .db
                        .update_download_uploaded_bytes(&dl_id, snap.uploaded_bytes);
                    {
                        let mut rt = manager.lock_runtime();
                        rt.active.remove(&dl_id);
                    }
                    let _ = manager.inner.db.update_download_status(
                        &dl_id,
                        DownloadState::Failed,
                        Some(&err_msg),
                    );
                    manager.emit_download_updated(&dl_id);
                    manager.wake_scheduler();
                    return;
                }

                if snap.name.is_some() {
                    last_name.clone_from(&snap.name);
                }
                let total = (snap.total_bytes > 0).then_some(snap.total_bytes);
                let total_uploaded = snap.uploaded_bytes;

                // Re-hashing guard: keep state as `Seeding` while librqbit initializes/re-hashes after resume or hot-restart.
                if snap.is_initializing && completed_once {
                    let _ = manager.inner.event_tx.send(CoreEvent::DownloadProgress {
                        id: dl_id.clone(),
                        bytes_done: snap.progress_bytes,
                        total,
                        speed_bps: 0.0,
                        active_connections: snap.live_peers,
                        status: DownloadState::Seeding,
                        segments: build_torrent_segments(total, snap.progress_bytes),
                        upload_speed_bps: snap.upload_speed_bps as f64,
                        uploaded_bytes: total_uploaded,
                    });
                    continue;
                }

                if snap.finished {
                    let (cur_policy, global_default) = {
                        let policy = manager
                            .inner
                            .db
                            .get_download(&dl_id)
                            .ok()
                            .flatten()
                            .map_or(dl.torrent_seed_policy, |d| d.torrent_seed_policy);
                        let global_def = manager.lock_runtime().settings.torrent_default_seed_ratio;
                        (policy, global_def)
                    };
                    let target_ratio = resolve_effective_seed_ratio(cur_policy, global_default);
                    let downloaded_basis = snap.total_bytes.max(snap.progress_bytes).max(1);
                    let current_ratio = total_uploaded as f64 / downloaded_basis as f64;
                    let ratio_met = target_ratio.is_some_and(|t| current_ratio >= t);

                    if !completed_once {
                        completed_once = true;
                        let final_state = if ratio_met {
                            DownloadState::Completed
                        } else {
                            DownloadState::Seeding
                        };

                        let _ = manager
                            .inner
                            .db
                            .update_download_uploaded_bytes(&dl_id, total_uploaded);
                        let _ = manager.inner.db.mark_download_finished(
                            &dl_id,
                            final_state,
                            unix_now_secs(),
                            None,
                            last_name.as_deref(),
                            total,
                            snap.progress_bytes,
                            None,
                            None,
                        );
                        last_persisted_uploaded = total_uploaded;
                        last_uploaded_persist_at = std::time::Instant::now();

                        let final_queue_id = if ratio_met {
                            manager.inner.torrent_engine.pause_by_id(&dl_id).await;
                            let mut rt = manager.lock_runtime();
                            rt.active
                                .remove(&dl_id)
                                .map_or_else(|| queue_id.clone(), |t| t.queue_id)
                        } else {
                            let mut rt = manager.lock_runtime();
                            if let Some(task) = rt.active.get_mut(&dl_id) {
                                task.is_seeding = true;
                                task.speed_bps = 0;
                                task.queue_id.clone()
                            } else {
                                queue_id.clone()
                            }
                        };

                        manager.emit_download_updated(&dl_id);
                        if let Some(ref name) = last_name {
                            let (auto_unpack, delete_after) = {
                                let rt = manager.lock_runtime();
                                (
                                    rt.settings.auto_unpack,
                                    rt.settings.delete_archive_after_unpack,
                                )
                            };
                            if auto_unpack {
                                let unpack_path = dl_dir.join(name);
                                if unpack_path.is_file() {
                                    tokio::spawn(async move {
                                        if let Err(err) =
                                            unpack::unpack_archive(&unpack_path, delete_after).await
                                        {
                                            warn!(
                                                path = %unpack_path.display(),
                                                error = %err,
                                                "auto-unpack failed"
                                            );
                                        }
                                    });
                                }
                            }
                        }
                        manager.check_queue_completed(&final_queue_id);
                        manager.wake_scheduler();

                        if ratio_met {
                            return;
                        }
                        emitted_seeding = true;
                    } else if ratio_met {
                        let _ = manager
                            .inner
                            .db
                            .update_download_uploaded_bytes(&dl_id, total_uploaded);
                        manager.inner.torrent_engine.pause_by_id(&dl_id).await;
                        {
                            let mut rt = manager.lock_runtime();
                            rt.active.remove(&dl_id);
                        }
                        let _ = manager.inner.db.update_download_status(
                            &dl_id,
                            DownloadState::Completed,
                            None,
                        );
                        manager.emit_download_updated(&dl_id);
                        manager.wake_scheduler();
                        return;
                    } else {
                        {
                            let mut rt = manager.lock_runtime();
                            if let Some(task) = rt.active.get_mut(&dl_id) {
                                task.is_seeding = true;
                                task.speed_bps = 0;
                            }
                        }
                        if !emitted_seeding {
                            let _ = manager.inner.db.update_download_status(
                                &dl_id,
                                DownloadState::Seeding,
                                None,
                            );
                            manager.emit_download_updated(&dl_id);
                            manager.wake_scheduler();
                            emitted_seeding = true;
                        }
                    }

                    if total_uploaded.saturating_sub(last_persisted_uploaded) >= 64 * 1024
                        || (total_uploaded != last_persisted_uploaded
                            && last_uploaded_persist_at.elapsed() >= Duration::from_secs(2))
                    {
                        let _ = manager
                            .inner
                            .db
                            .update_download_uploaded_bytes(&dl_id, total_uploaded);
                        last_persisted_uploaded = total_uploaded;
                        last_uploaded_persist_at = std::time::Instant::now();
                    }

                    let _ = manager.inner.event_tx.send(CoreEvent::DownloadProgress {
                        id: dl_id.clone(),
                        bytes_done: snap.progress_bytes,
                        total,
                        speed_bps: 0.0,
                        active_connections: snap.live_peers,
                        status: DownloadState::Seeding,
                        segments: build_torrent_segments(total, snap.progress_bytes),
                        upload_speed_bps: snap.upload_speed_bps as f64,
                        uploaded_bytes: total_uploaded,
                    });
                    continue;
                }

                emitted_seeding = false;
                {
                    let mut rt = manager.lock_runtime();
                    if let Some(task) = rt.active.get_mut(&dl_id) {
                        task.is_seeding = false;
                        task.speed_bps = snap.download_speed_bps;
                    }
                }

                let state = if total.is_some() {
                    DownloadState::Downloading
                } else {
                    DownloadState::Probing
                };

                let detected_cat = if initial_category == Category::Other && last_name.is_some() {
                    Some(classify(last_name.as_deref(), Some(&dl_url), None))
                } else {
                    None
                };

                let _ = manager.inner.db.update_download_progress(
                    &dl_id,
                    None,
                    last_name.as_deref(),
                    total,
                    snap.progress_bytes,
                    state,
                    detected_cat,
                );

                if total_uploaded.saturating_sub(last_persisted_uploaded) >= 64 * 1024
                    || (total_uploaded != last_persisted_uploaded
                        && last_uploaded_persist_at.elapsed() >= Duration::from_secs(2))
                {
                    let _ = manager
                        .inner
                        .db
                        .update_download_uploaded_bytes(&dl_id, total_uploaded);
                    last_persisted_uploaded = total_uploaded;
                    last_uploaded_persist_at = std::time::Instant::now();
                }

                let _ = manager.inner.event_tx.send(CoreEvent::DownloadProgress {
                    id: dl_id.clone(),
                    bytes_done: snap.progress_bytes,
                    total,
                    speed_bps: snap.download_speed_bps as f64,
                    active_connections: snap.live_peers,
                    status: state,
                    segments: build_torrent_segments(total, snap.progress_bytes),
                    upload_speed_bps: snap.upload_speed_bps as f64,
                    uploaded_bytes: total_uploaded,
                });
            }
        });

        Ok(())
    }

    fn start_ytdlp_download(
        &self,
        dl: DownloadRecord,
        queue: &QueueRecord,
    ) -> Result<(), CoreError> {
        let (configured_path, effective_global_cap) = {
            let rt = self.lock_runtime();
            (
                rt.settings.ytdlp_path.clone(),
                rt.effective_global_speed_limit(),
            )
        };

        let Some(bin_path) = ytdlp::resolve_ytdlp_binary(configured_path.as_deref()) else {
            let msg = "yt-dlp binary not found on PATH or in Settings";
            self.inner
                .db
                .update_download_status(&dl.id, DownloadState::Failed, Some(msg))?;
            self.emit_download_updated(&dl.id);
            return Ok(());
        };

        self.inner
            .db
            .update_download_status(&dl.id, DownloadState::Probing, None)?;

        let stop_notify = Arc::new(Notify::new());
        {
            let mut rt = self.lock_runtime();
            rt.active.insert(
                dl.id.clone(),
                ActiveTask {
                    queue_id: queue.id.clone(),
                    controller: TaskControl::Ytdlp(Arc::clone(&stop_notify)),
                    stop_reason: None,
                    is_seeding: false,
                    speed_bps: 0,
                },
            );
        }
        self.emit_download_updated(&dl.id);

        let manager = self.clone();
        let dl_id = dl.id.clone();
        let dl_url = dl.url.clone();
        let dl_dir = dl.dir.clone();
        let dl_filename = dl.filename.clone();
        let format_selector = dl
            .ytdlp_format
            .clone()
            .unwrap_or_else(|| ytdlp::DEFAULT_YTDLP_FORMAT.to_owned());
        let queue_id = queue.id.clone();
        let queue_cap = queue.speed_limit;

        // Compute effective rate cap for yt-dlp (--limit-rate takes bytes/sec).
        let rate_cap =
            min_nonzero_caps(&[effective_global_cap, queue_cap, dl.speed_limit.unwrap_or(0)]);

        info!(
            id = %dl_id,
            url = %dl_url,
            format = %format_selector,
            bin = %bin_path.display(),
            "starting external yt-dlp download"
        );

        tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, BufReader};
            use tokio::process::Command;

            if let Err(err) = tokio::fs::create_dir_all(&dl_dir).await {
                let mut rt = manager.lock_runtime();
                rt.active.remove(&dl_id);
                drop(rt);
                let _ = manager.inner.db.update_download_status(
                    &dl_id,
                    DownloadState::Failed,
                    Some(&format!("failed to create output directory: {err}")),
                );
                manager.emit_download_updated(&dl_id);
                manager.wake_scheduler();
                return;
            }

            let output_template = match dl_filename.as_deref() {
                Some(name) if !name.trim().is_empty() => {
                    let safe = sanitize_filename(name);
                    if safe.contains('.') {
                        dl_dir.join(safe)
                    } else {
                        dl_dir.join(format!("{safe}.%(ext)s"))
                    }
                }
                _ => dl_dir.join("%(title).200B.%(ext)s"),
            };

            let mut cmd = Command::new(&bin_path);
            cmd.args([
                "--newline",
                "--no-playlist",
                "--no-warnings",
                "--continue",
                "--progress-template",
                "download:PHOTON_PROGRESS %(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.status)s",
                "--print",
                "after_move:PHOTON_FILE %(filepath)s",
                "-f",
                &format_selector,
                "-o",
            ])
            .arg(&output_template);

            if rate_cap > 0 {
                cmd.args(["--limit-rate", &rate_cap.to_string()]);
            }

            cmd.arg("--")
                .arg(&dl_url)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(err) => {
                    {
                        let mut rt = manager.lock_runtime();
                        rt.active.remove(&dl_id);
                    }
                    let _ = manager.inner.db.update_download_status(
                        &dl_id,
                        DownloadState::Failed,
                        Some(&format!("failed to launch yt-dlp: {err}")),
                    );
                    manager.emit_download_updated(&dl_id);
                    manager.wake_scheduler();
                    return;
                }
            };

            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let stderr_task = tokio::spawn(async move {
                let mut err_lines = Vec::new();
                if let Some(se) = stderr {
                    let mut reader = BufReader::new(se).lines();
                    while let Ok(Some(line)) = reader.next_line().await {
                        if !line.trim().is_empty() {
                            err_lines.push(line);
                        }
                    }
                }
                err_lines.join(" | ")
            });

            let mut final_filepath: Option<PathBuf> = None;
            let mut last_bytes_done: u64 = 0;
            let mut last_total: Option<u64> = None;
            let mut was_stopped = false;

            if let Some(so) = stdout {
                let mut lines = BufReader::new(so).lines();
                loop {
                    tokio::select! {
                        () = stop_notify.notified() => {
                            was_stopped = true;
                            let _ = child.kill().await;
                            break;
                        }
                        line_res = lines.next_line() => {
                            match line_res {
                                Ok(Some(line)) => {
                                    if let Some(path) = ytdlp::parse_filepath_line(&line) {
                                        final_filepath = Some(path);
                                    } else if let Some(prog) = ytdlp::parse_progress_line(&line) {
                                        last_bytes_done = prog.downloaded_bytes;
                                        if prog.total_bytes.is_some() {
                                            last_total = prog.total_bytes;
                                        }
                                        let _ = manager.inner.db.update_download_progress(
                                            &dl_id,
                                            None,
                                            None,
                                            last_total,
                                            last_bytes_done,
                                            DownloadState::Downloading,
                                            None,
                                        );
                                        {
                                            let mut rt = manager.lock_runtime();
                                            if let Some(task) = rt.active.get_mut(&dl_id) {
                                                task.speed_bps =
                                                    prog.speed_bps.max(0.0) as u64;
                                            }
                                        }
                                        let _ = manager.inner.event_tx.send(
                                            CoreEvent::DownloadProgress {
                                                id: dl_id.clone(),
                                                bytes_done: last_bytes_done,
                                                total: last_total,
                                                speed_bps: prog.speed_bps,
                                                active_connections: 1,
                                                status: DownloadState::Downloading,
                                                segments: Vec::new(),
                                                upload_speed_bps: 0.0,
                                                uploaded_bytes: 0,
                                            },
                                        );
                                    }
                                }
                                Ok(None) | Err(_) => break,
                            }
                        }
                    }
                }
            }

            let exit_status = child.wait().await;
            let stderr_text = stderr_task.await.unwrap_or_default();

            let (final_queue_id, stop_reason) = {
                let mut rt = manager.lock_runtime();
                match rt.active.remove(&dl_id) {
                    Some(task) => (task.queue_id, task.stop_reason),
                    None => (queue_id, None),
                }
            };

            if was_stopped || stop_reason.is_some() {
                let next_state = match stop_reason {
                    Some(StopReason::UserCancel) => DownloadState::Cancelled,
                    Some(StopReason::SchedulePause) => DownloadState::Queued,
                    Some(StopReason::Shutdown) => DownloadState::Downloading,
                    _ => DownloadState::Paused,
                };
                let _ = manager
                    .inner
                    .db
                    .update_download_status(&dl_id, next_state, None);
                manager.emit_download_updated(&dl_id);
                manager.wake_scheduler();
                return;
            }

            match exit_status {
                Ok(status) if status.success() => {
                    let final_name = final_filepath
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .or(dl_filename);
                    let file_size = match &final_filepath {
                        Some(p) => tokio::fs::metadata(p).await.ok().map(|m| m.len()),
                        None => None,
                    }
                    .or(last_total);
                    let bytes_done = file_size.unwrap_or(last_bytes_done);

                    let _ = manager.inner.db.mark_download_finished(
                        &dl_id,
                        DownloadState::Completed,
                        unix_now_secs(),
                        None,
                        final_name.as_deref(),
                        file_size,
                        bytes_done,
                        None,
                        None,
                    );
                    manager.emit_download_updated(&dl_id);
                    manager.check_queue_completed(&final_queue_id);
                }
                Ok(status) => {
                    let msg = if stderr_text.is_empty() {
                        format!("yt-dlp exited with status {status}")
                    } else {
                        format!("yt-dlp failed: {stderr_text}")
                    };
                    let _ = manager.inner.db.update_download_status(
                        &dl_id,
                        DownloadState::Failed,
                        Some(&msg),
                    );
                    manager.emit_download_updated(&dl_id);
                }
                Err(err) => {
                    let _ = manager.inner.db.update_download_status(
                        &dl_id,
                        DownloadState::Failed,
                        Some(&format!("yt-dlp process error: {err}")),
                    );
                    manager.emit_download_updated(&dl_id);
                }
            }

            manager.wake_scheduler();
        });

        Ok(())
    }

    fn start_queued_download(
        &self,
        dl: DownloadRecord,
        queue: &QueueRecord,
    ) -> Result<(), CoreError> {
        if dl.ytdlp_format.is_some() {
            return self.start_ytdlp_download(dl, queue);
        }
        if torrent::is_torrent_source(&dl.url)
            || torrent::is_torrent_metadata(dl.filename.as_deref(), None)
        {
            return self.start_torrent_download(dl, queue);
        }

        // Resolve cookies (in-memory first, then persisted DB cookies_ref if enabled).
        let cookies = self.resolve_cookies(&dl);
        if dl.had_cookies && cookies.is_none() {
            let reason = "cookies were kept in memory only and lost after restart; supply fresh cookies to resume";
            self.inner.db.update_download_status(
                &dl.id,
                DownloadState::AuthRequired,
                Some(reason),
            )?;
            self.emit_download_updated(&dl.id);
            return Ok(());
        }

        let (queue_limiter, max_connections) = {
            let mut rt = self.lock_runtime();
            let ql = rt
                .queue_limiters
                .entry(queue.id.clone())
                .or_insert_with(|| SpeedLimiter::new(queue.speed_limit))
                .clone();
            let conns = rt
                .per_download_connections
                .get(&dl.id)
                .copied()
                .unwrap_or(rt.settings.default_max_connections);
            (ql, conns)
        };

        let mut extra_headers = dl.headers.clone();
        if let Some(ref referrer) = dl.referrer {
            let has_ref = extra_headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("referer"));
            if !has_ref {
                extra_headers.push(("Referer".to_owned(), referrer.clone()));
            }
        }

        let mut ephemeral_headers = Vec::new();
        if let Some(cookie_val) = cookies {
            ephemeral_headers.push(("Cookie".to_owned(), cookie_val));
        }

        let opts = DownloadOptions {
            output_dir: Some(dl.dir.clone()),
            filename_override: dl.filename.clone(),
            extra_headers,
            ephemeral_headers,
            user_agent: dl.user_agent.clone(),
            speed_limit: dl.speed_limit,
            queue_limiter: Some(queue_limiter),
            max_connections: Some(max_connections),
            mirror_urls: dl.mirror_urls.clone(),
        };

        let maybe_part = dl
            .filename
            .as_deref()
            .map(|name| dl.dir.join(format!("{name}.part")))
            .filter(|part| part.exists() && sidecar_path(part).exists());

        self.inner
            .db
            .update_download_status(&dl.id, DownloadState::Probing, None)?;

        let handle = if let Some(part_path) = maybe_part {
            info!(id = %dl.id, part = %part_path.display(), "resuming download from .part sidecar");
            self.inner.downloader.resume_with_options(part_path, opts)
        } else {
            info!(id = %dl.id, url = %dl.url, queue = %queue.name, "starting queued download");
            self.inner
                .downloader
                .start_with_options(dl.url.clone(), opts)
        };

        let controller = TaskControl::Http(handle.controller());
        let mut progress_rx = handle.progress();

        {
            let mut rt = self.lock_runtime();
            rt.active.insert(
                dl.id.clone(),
                ActiveTask {
                    queue_id: queue.id.clone(),
                    controller,
                    stop_reason: None,
                    is_seeding: false,
                    speed_bps: 0,
                },
            );
        }
        self.emit_download_updated(&dl.id);

        let manager = self.clone();
        let dl_id = dl.id.clone();
        let dl_url = dl.url.clone();
        let initial_category = dl.category;
        let queue_id = queue.id.clone();
        let checksum_expected = dl.checksum_expected.clone();

        tokio::spawn(async move {
            let progress_manager = manager.clone();
            let progress_id = dl_id.clone();
            let progress_url = dl_url.clone();
            let progress_task = tokio::spawn(async move {
                while progress_rx.changed().await.is_ok() {
                    let ev = progress_rx.borrow_and_update().clone();
                    let state = match ev.status {
                        DownloadStatus::Probing => DownloadState::Probing,
                        DownloadStatus::Downloading | DownloadStatus::Restarted => {
                            DownloadState::Downloading
                        }
                        DownloadStatus::Completed => DownloadState::Completed,
                        DownloadStatus::Paused => DownloadState::Paused,
                        DownloadStatus::Cancelled => DownloadState::Cancelled,
                        DownloadStatus::Failed => DownloadState::Failed,
                    };

                    if state.is_active() {
                        let detected_cat = if initial_category == Category::Other
                            && (ev.filename.is_some() || ev.content_type.is_some())
                        {
                            Some(classify(
                                ev.filename.as_deref(),
                                Some(&progress_url),
                                ev.content_type.as_deref(),
                            ))
                        } else {
                            None
                        };
                        let _ = progress_manager.inner.db.update_download_progress(
                            &progress_id,
                            ev.final_url.as_deref(),
                            ev.filename.as_deref(),
                            ev.total,
                            ev.bytes_done,
                            state,
                            detected_cat,
                        );
                    }

                    let segments = ev
                        .segments
                        .iter()
                        .map(|seg| SegmentSnapshot {
                            id: seg.id,
                            start: seg.start,
                            end: seg.end,
                            bytes_done: seg.bytes_done,
                            state: segment_state_str(seg.state).to_owned(),
                        })
                        .collect();

                    {
                        let mut rt = progress_manager.lock_runtime();
                        if let Some(task) = rt.active.get_mut(&progress_id) {
                            task.speed_bps = ev.speed_bps.max(0.0) as u64;
                        }
                    }

                    let _ = progress_manager
                        .inner
                        .event_tx
                        .send(CoreEvent::DownloadProgress {
                            id: progress_id.clone(),
                            bytes_done: ev.bytes_done,
                            total: ev.total,
                            speed_bps: ev.speed_bps,
                            active_connections: ev.active_connections(),
                            status: state,
                            segments,
                            upload_speed_bps: 0.0,
                            uploaded_bytes: 0,
                        });
                }
            });

            let result = handle.await_finish().await;
            progress_task.abort();

            let (final_queue_id, stop_reason) = {
                let mut rt = manager.lock_runtime();
                match rt.active.remove(&dl_id) {
                    Some(task) => (task.queue_id, task.stop_reason),
                    None => (queue_id, None),
                }
            };

            match result {
                Ok(final_path) => {
                    let final_name = final_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned());
                    let file_size = tokio::fs::metadata(&final_path).await.ok().map(|m| m.len());

                    let (final_state, checksum_actual, error_msg) =
                        if let Some(expected) = checksum_expected.as_deref() {
                            match verify_file_checksum(&final_path, expected).await {
                                Ok(ChecksumResult::Matched { actual }) => {
                                    (DownloadState::Verified, Some(actual), None)
                                }
                                Ok(ChecksumResult::Mismatch { expected, actual }) => (
                                    DownloadState::ChecksumMismatch,
                                    Some(actual.clone()),
                                    Some(format!(
                                        "checksum mismatch: expected {expected}, got {actual}"
                                    )),
                                ),
                                Err(err) => (
                                    DownloadState::Failed,
                                    None,
                                    Some(format!("checksum verification failed: {err}")),
                                ),
                            }
                        } else {
                            (DownloadState::Completed, None, None)
                        };

                    let bytes_done = file_size.unwrap_or(0);
                    let _ = manager.inner.db.mark_download_finished(
                        &dl_id,
                        final_state,
                        unix_now_secs(),
                        None,
                        final_name.as_deref(),
                        file_size,
                        bytes_done,
                        checksum_actual.as_deref(),
                        error_msg.as_deref(),
                    );
                    {
                        let mut rt = manager.lock_runtime();
                        rt.memory_cookies.remove(&dl_id);
                    }
                    manager.emit_download_updated(&dl_id);
                    if matches!(
                        final_state,
                        DownloadState::Completed | DownloadState::Verified
                    ) {
                        let (auto_unpack, delete_after) = {
                            let rt = manager.lock_runtime();
                            (
                                rt.settings.auto_unpack,
                                rt.settings.delete_archive_after_unpack,
                            )
                        };
                        if auto_unpack {
                            let unpack_path = final_path.clone();
                            tokio::spawn(async move {
                                if let Err(err) =
                                    unpack::unpack_archive(&unpack_path, delete_after).await
                                {
                                    warn!(
                                        path = %unpack_path.display(),
                                        error = %err,
                                        "auto-unpack failed"
                                    );
                                }
                            });
                        }
                    }
                    manager.check_queue_completed(&final_queue_id);
                }
                Err(DownloadError::Paused) => {
                    let next_state = match stop_reason {
                        Some(StopReason::SchedulePause) => DownloadState::Queued,
                        Some(StopReason::Shutdown) => DownloadState::Downloading,
                        _ => DownloadState::Paused,
                    };
                    let _ = manager
                        .inner
                        .db
                        .update_download_status(&dl_id, next_state, None);
                    manager.emit_download_updated(&dl_id);
                }
                Err(DownloadError::Cancelled) => {
                    let _ = manager.inner.db.update_download_status(
                        &dl_id,
                        DownloadState::Cancelled,
                        None,
                    );
                    {
                        let mut rt = manager.lock_runtime();
                        rt.memory_cookies.remove(&dl_id);
                    }
                    manager.emit_download_updated(&dl_id);
                }
                Err(err) => {
                    let msg = err.to_string();
                    warn!(id = %dl_id, error = %msg, "download failed");
                    let _ = manager.inner.db.update_download_status(
                        &dl_id,
                        DownloadState::Failed,
                        Some(&msg),
                    );
                    manager.emit_download_updated(&dl_id);
                }
            }

            manager.wake_scheduler();
        });

        Ok(())
    }

    fn check_queue_completed(&self, queue_id: &str) {
        let active_left = self.lock_runtime().active_count_in_queue(queue_id);
        if active_left > 0 {
            return;
        }
        let queued_left = self.inner.db.count_queued_in_queue(queue_id).unwrap_or(1);
        if queued_left > 0 {
            return;
        }
        let Ok(Some(queue)) = self.inner.db.get_queue(queue_id) else {
            return;
        };
        let settings = self.settings();
        let _ = self.inner.event_tx.send(CoreEvent::QueueCompleted {
            queue_id: queue.id.clone(),
            action: queue.post_action.clone(),
        });
        self.inner
            .post_actions
            .execute(&queue.name, &queue.post_action, &settings);
    }

    fn resolve_cookies(&self, dl: &DownloadRecord) -> Option<String> {
        let rt = self.lock_runtime();
        rt.memory_cookies
            .get(&dl.id)
            .cloned()
            .or_else(|| dl.cookies_ref.clone())
    }

    fn has_cookies_for(&self, dl: &DownloadRecord) -> bool {
        self.resolve_cookies(dl).is_some()
    }

    fn emit_download_updated(&self, id: &str) {
        if let Ok(Some(download)) = self.inner.db.get_download(id) {
            let _ = self
                .inner
                .event_tx
                .send(CoreEvent::DownloadUpdated { download });
        }
    }

    fn lock_runtime(&self) -> std::sync::MutexGuard<'_, ManagerRuntime> {
        self.inner.runtime.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn segment_state_str(state: SegmentState) -> &'static str {
    match state {
        SegmentState::Pending => "pending",
        SegmentState::Active => "active",
        SegmentState::Retrying => "retrying",
        SegmentState::Completed => "completed",
        SegmentState::Paused => "paused",
        SegmentState::Cancelled => "cancelled",
        SegmentState::Failed => "failed",
    }
}

fn remove_partial_files(dir: &Path, filename: &str) {
    let safe_name = sanitize_filename(filename);
    let part = dir.join(format!("{safe_name}.part"));
    let sidecar = sidecar_path(&part);
    let _ = std::fs::remove_file(&part);
    let _ = std::fs::remove_file(&sidecar);
}

fn min_nonzero_caps(caps: &[u64]) -> u64 {
    caps.iter().copied().filter(|&c| c > 0).min().unwrap_or(0)
}

fn build_torrent_segments(total: Option<u64>, progress_bytes: u64) -> Vec<SegmentSnapshot> {
    let Some(total_b) = total else {
        return Vec::new();
    };
    let seg_count: u64 = 12;
    let chunk = (total_b / seg_count).max(1);
    (0..seg_count)
        .map(|i| {
            let start = i * chunk;
            let end = if i + 1 == seg_count {
                total_b
            } else {
                ((i + 1) * chunk).min(total_b)
            };
            let seg_len = end.saturating_sub(start);
            let done = progress_bytes.saturating_sub(start).min(seg_len);
            let seg_state = if done >= seg_len && seg_len > 0 {
                "completed"
            } else if done > 0 {
                "active"
            } else {
                "pending"
            };
            SegmentSnapshot {
                id: i as usize,
                start,
                end: Some(end),
                bytes_done: done,
                state: seg_state.to_owned(),
            }
        })
        .collect()
}
