//! `photon-engine` is the core multi-connection HTTP(S) download library for Photon.
//!
//! It is intentionally UI-agnostic and exposes an async API built on Tokio and `reqwest`
//! (with `rustls`).
//!
//! # Example
//!
//! ```no_run
//! use photon_engine::{DownloadConfig, Downloader};
//!
//! # async fn run() -> Result<(), photon_engine::DownloadError> {
//! let downloader = Downloader::new(DownloadConfig::default())?;
//! let handle = downloader.start("https://example.com/archive.tar.xz");
//! let path = handle.await_finish().await?;
//! println!("Saved to {}", path.display());
//! # Ok(())
//! # }
//! ```

pub(crate) mod coordinator;
pub mod error;
pub mod host_limits;
pub mod limiter;
pub(crate) mod mirrors;
pub mod plan;
pub mod probe;
pub mod progress;
pub mod segment;
pub mod sidecar;
pub mod writer;

use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use tokio::sync::{oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{debug, error, info, warn};
use url::Url;

pub use crate::coordinator::DEFAULT_SLOW_CONNECTION_THRESHOLD;
pub use crate::error::DownloadError;
pub use crate::host_limits::{
    HOST_LIMITS_VERSION, HostLimitEntry, HostLimitStore, default_host_limits_path,
    host_key_from_url,
};
pub use crate::limiter::SpeedLimiter;
pub use crate::plan::{DownloadPlan, SegmentSpec};
pub use crate::probe::{ProbeResult, sanitize_filename};
pub use crate::progress::{DownloadStatus, ProgressEvent, SegmentProgress, SegmentState};
pub use crate::sidecar::{
    CHECKPOINT_INTERVAL, ResumeInfo, SIDECAR_VERSION, SidecarConfig, SidecarSegment, SidecarState,
    final_path_from_part, inspect_part, sidecar_path,
};

use crate::coordinator::SegmentCoordinator;
use crate::limiter::CompositeLimiter;
use crate::mirrors::MirrorPool;
use crate::plan::build_plan;
use crate::probe::{part_path, probe_url, resolve_unique_path};
use crate::progress::ProgressTracker;
use crate::segment::{
    ControlSignal, ResumeValidators, SegmentRunOutcome, run_dynamic_segment, run_single,
};
use crate::sidecar::{
    CheckpointTracker, clamp_segments_to_file_len, load_sidecar, remove_sidecar_files,
};
use crate::writer::PartWriter;

/// Default maximum number of concurrent connections per download.
pub const DEFAULT_MAX_CONNECTIONS: usize = 8;

/// Hard upper bound on concurrent connections per download.
pub const MAX_CONNECTIONS_LIMIT: usize = 32;

/// Default minimum byte size of a single segment (1 MiB).
pub const DEFAULT_MIN_SEGMENT_SIZE: u64 = 1024 * 1024;

/// Default HTTP connect/read timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Default `User-Agent` header sent by `photon-engine`.
pub const DEFAULT_USER_AGENT: &str = concat!("photon-dm/", env!("CARGO_PKG_VERSION"));

/// Configuration for [`Downloader`].
#[derive(Debug, Clone)]
pub struct DownloadConfig {
    /// Maximum concurrent connections per download (default: 8, max: 32).
    pub max_connections: usize,
    /// Minimum size of each segment in bytes (default: 1 MiB).
    pub min_segment_size: u64,
    /// `User-Agent` header sent on all HTTP requests.
    pub user_agent: String,
    /// Extra HTTP headers `(name, value)` attached to every request.
    pub extra_headers: Vec<(String, String)>,
    /// Connect and per-read network timeout.
    pub timeout: Duration,
    /// Directory where downloaded files and temporary `.part` files are stored.
    pub output_dir: PathBuf,
    /// Default per-download speed cap in bytes per second (`0` means unlimited).
    pub speed_limit: u64,
    /// Global speed cap in bytes per second shared by all downloads on a [`Downloader`] (`0` means unlimited).
    pub global_speed_limit: u64,
    /// Optional path override for the learned per-host connection limits JSON file.
    /// When `None`, uses `$XDG_DATA_HOME/photon/host_limits.json` or `~/.local/share/photon/host_limits.json`.
    pub host_limits_path: Option<PathBuf>,
    /// Duration a connection must remain far below median speed before work-stealing treats it
    /// as slow (default: 10 seconds).
    pub slow_connection_threshold: Duration,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        Self {
            max_connections: DEFAULT_MAX_CONNECTIONS,
            min_segment_size: DEFAULT_MIN_SEGMENT_SIZE,
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            extra_headers: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
            output_dir: PathBuf::from("."),
            speed_limit: 0,
            global_speed_limit: 0,
            host_limits_path: None,
            slow_connection_threshold: DEFAULT_SLOW_CONNECTION_THRESHOLD,
        }
    }
}

/// Optional per-download overrides passed to [`Downloader::start_with_options`] or
/// [`Downloader::resume_with_options`].
#[derive(Debug, Clone, Default)]
pub struct DownloadOptions {
    /// Override output directory for this download.
    pub output_dir: Option<PathBuf>,
    /// Optional filename override (sanitized before use).
    pub filename_override: Option<String>,
    /// Additional HTTP headers persisted in `.part.photon` sidecars.
    pub extra_headers: Vec<(String, String)>,
    /// Request-only HTTP headers (such as `Cookie`) that are never written to `.part.photon`
    /// sidecars and never logged.
    pub ephemeral_headers: Vec<(String, String)>,
    /// Override `User-Agent` header for this download.
    pub user_agent: Option<String>,
    /// Override per-download speed limit in bytes per second (`0` = unlimited).
    pub speed_limit: Option<u64>,
    /// Optional shared per-queue [`SpeedLimiter`].
    pub queue_limiter: Option<SpeedLimiter>,
    /// Override max concurrent connections for this download (clamped to `1..=32`).
    pub max_connections: Option<usize>,
    /// Optional alternate mirror URLs serving the same file for multi-mirror racing and failover.
    pub mirror_urls: Vec<String>,
}

fn build_http_client(
    user_agent: &str,
    timeout: Duration,
    extra_headers: &[(String, String)],
    ephemeral_headers: &[(String, String)],
) -> Result<Client, DownloadError> {
    let mut default_headers = HeaderMap::new();
    for (name, value) in extra_headers.iter().chain(ephemeral_headers.iter()) {
        let header_name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|err| {
            DownloadError::InvalidHeader {
                name: name.clone(),
                reason: err.to_string(),
            }
        })?;
        let header_value =
            HeaderValue::from_str(value.trim()).map_err(|err| DownloadError::InvalidHeader {
                name: name.clone(),
                reason: err.to_string(),
            })?;
        default_headers.append(header_name, header_value);
    }

    Client::builder()
        .user_agent(user_agent)
        .default_headers(default_headers)
        .connect_timeout(timeout)
        .read_timeout(timeout)
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(DownloadError::from)
}

/// Reusable HTTP(S) download engine configured with a shared connection pool,
/// global speed limiter, and persistent per-host connection limit store.
#[derive(Clone, Debug)]
pub struct Downloader {
    client: Client,
    config: DownloadConfig,
    global_limiter: SpeedLimiter,
    host_limits: HostLimitStore,
}

impl Downloader {
    /// Constructs a new [`Downloader`] after validating `config` and building the HTTP client.
    pub fn new(config: DownloadConfig) -> Result<Self, DownloadError> {
        if config.max_connections == 0 || config.max_connections > MAX_CONNECTIONS_LIMIT {
            return Err(DownloadError::InvalidConfig(format!(
                "max_connections must be between 1 and {MAX_CONNECTIONS_LIMIT}, got {}",
                config.max_connections
            )));
        }
        if config.min_segment_size == 0 {
            return Err(DownloadError::InvalidConfig(
                "min_segment_size must be at least 1 byte".to_owned(),
            ));
        }
        if config.timeout.is_zero() {
            return Err(DownloadError::InvalidConfig(
                "timeout must be greater than zero".to_owned(),
            ));
        }
        if config.slow_connection_threshold.is_zero() {
            return Err(DownloadError::InvalidConfig(
                "slow_connection_threshold must be greater than zero".to_owned(),
            ));
        }

        let client = build_http_client(
            &config.user_agent,
            config.timeout,
            &config.extra_headers,
            &[],
        )?;

        let global_limiter = SpeedLimiter::new(config.global_speed_limit);
        let host_limits = HostLimitStore::open(config.host_limits_path.clone());

        Ok(Self {
            client,
            config,
            global_limiter,
            host_limits,
        })
    }

    /// Updates the global speed cap shared across all downloads started by this [`Downloader`]
    /// (`0` means unlimited).
    pub fn set_global_speed_limit(&self, bytes_per_sec: u64) {
        self.global_limiter.set_rate(bytes_per_sec);
    }

    /// Returns the current global speed cap in bytes per second (`0` means unlimited).
    #[must_use]
    pub fn global_speed_limit(&self) -> u64 {
        self.global_limiter.rate()
    }

    /// Returns the learned concurrent connection limit for `host`, if recorded.
    #[must_use]
    pub fn host_limit(&self, host: &str) -> Option<usize> {
        self.host_limits.get(host)
    }

    /// Returns a reference to the backing [`HostLimitStore`].
    #[must_use]
    pub fn host_limits(&self) -> &HostLimitStore {
        &self.host_limits
    }

    /// Clears the learned connection limit for `host`. Returns `true` if an entry existed.
    pub fn clear_host_limit(&self, host: &str) -> Result<bool, DownloadError> {
        self.host_limits.clear_host(host)
    }

    /// Clears all learned per-host connection limits.
    pub fn clear_all_host_limits(&self) -> Result<(), DownloadError> {
        self.host_limits.clear_all()
    }

    /// Probes `url` for filename, size, MIME type, and byte-range resumability without downloading.
    pub async fn probe(
        &self,
        url: &str,
        extra_headers: &[(String, String)],
    ) -> Result<ProbeResult, DownloadError> {
        let parsed = Url::parse(url.trim()).map_err(|err| DownloadError::InvalidUrl {
            url: url.to_owned(),
            reason: err.to_string(),
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(DownloadError::InvalidUrl {
                url: url.to_owned(),
                reason: format!("unsupported scheme '{}'", parsed.scheme()),
            });
        }
        let client = if extra_headers.is_empty() {
            self.client.clone()
        } else {
            let mut merged = self.config.extra_headers.clone();
            merged.extend_from_slice(extra_headers);
            build_http_client(&self.config.user_agent, self.config.timeout, &merged, &[])?
        };
        let (_ctrl_tx, mut ctrl_rx) = watch::channel(ControlSignal::Run);
        probe_url(&client, &parsed, &mut ctrl_rx).await
    }

    /// Starts downloading `url` on the active Tokio runtime and returns a [`DownloadHandle`].
    ///
    /// If a matching `.part` + `.part.photon` sidecar already exists in `output_dir`,
    /// automatically resumes from the last safely checkpointed offsets.
    #[must_use]
    pub fn start(&self, url: impl Into<String>) -> DownloadHandle {
        self.start_with_options(url, DownloadOptions::default())
    }

    /// Starts downloading `url` with per-download overrides (output dir, filename override,
    /// request headers, ephemeral cookie headers, and per-queue speed limiter).
    #[must_use]
    pub fn start_with_options(
        &self,
        url: impl Into<String>,
        options: DownloadOptions,
    ) -> DownloadHandle {
        let raw_url = url.into();
        let (tracker, progress_rx) = ProgressTracker::new();
        let (ctrl_tx, ctrl_rx) = watch::channel(ControlSignal::Run);

        let mut config = self.config.clone();
        if let Some(dir) = options.output_dir {
            config.output_dir = dir;
        }
        if let Some(ua) = options.user_agent
            && !ua.trim().is_empty()
        {
            config.user_agent = ua;
        }
        if !options.extra_headers.is_empty() {
            config.extra_headers.extend(options.extra_headers);
        }
        if let Some(limit) = options.speed_limit {
            config.speed_limit = limit;
        }
        if let Some(conns) = options.max_connections {
            config.max_connections = conns.clamp(1, MAX_CONNECTIONS_LIMIT);
        }

        let download_limiter = SpeedLimiter::new(config.speed_limit);
        let limiter = CompositeLimiter::with_queue(
            download_limiter.clone(),
            options.queue_limiter,
            self.global_limiter.clone(),
        );

        let needs_custom_client = config.user_agent != self.config.user_agent
            || config.extra_headers.len() != self.config.extra_headers.len()
            || !options.ephemeral_headers.is_empty();
        let client_res = if needs_custom_client {
            build_http_client(
                &config.user_agent,
                config.timeout,
                &config.extra_headers,
                &options.ephemeral_headers,
            )
        } else {
            Ok(self.client.clone())
        };

        let host_limits = self.host_limits.clone();
        let filename_override = options.filename_override;
        let mirror_urls = options.mirror_urls;

        let join_handle = tokio::spawn(async move {
            let client = match client_res {
                Ok(c) => c,
                Err(err) => {
                    tracker.finish_status(DownloadStatus::Failed);
                    return Err(err);
                }
            };
            run_download(
                client,
                config,
                raw_url,
                mirror_urls,
                filename_override,
                tracker,
                host_limits,
                limiter,
                ctrl_rx,
            )
            .await
        });

        DownloadHandle {
            progress_rx,
            controller: DownloadController {
                ctrl_tx,
                speed_limiter: download_limiter,
            },
            join_handle,
        }
    }

    /// Resumes an interrupted download from its `.part` file and `.part.photon` sidecar.
    #[must_use]
    pub fn resume(&self, part_file: impl AsRef<Path>) -> DownloadHandle {
        self.resume_with_options(part_file, DownloadOptions::default())
    }

    /// Resumes an interrupted download from its `.part` file with per-download overrides
    /// (headers, ephemeral cookie headers, and per-queue speed limiter).
    #[must_use]
    pub fn resume_with_options(
        &self,
        part_file: impl AsRef<Path>,
        options: DownloadOptions,
    ) -> DownloadHandle {
        let part_file = part_file.as_ref().to_path_buf();
        let (tracker, progress_rx) = ProgressTracker::new();
        let (ctrl_tx, ctrl_rx) = watch::channel(ControlSignal::Run);

        let mut config = self.config.clone();
        if let Some(dir) = options.output_dir {
            config.output_dir = dir;
        }
        if let Some(ua) = options.user_agent
            && !ua.trim().is_empty()
        {
            config.user_agent = ua;
        }
        if !options.extra_headers.is_empty() {
            config.extra_headers.extend(options.extra_headers);
        }
        if let Some(limit) = options.speed_limit {
            config.speed_limit = limit;
        }
        if let Some(conns) = options.max_connections {
            config.max_connections = conns.clamp(1, MAX_CONNECTIONS_LIMIT);
        }

        let download_limiter = SpeedLimiter::new(config.speed_limit);
        let limiter = CompositeLimiter::with_queue(
            download_limiter.clone(),
            options.queue_limiter,
            self.global_limiter.clone(),
        );

        let needs_custom_client = config.user_agent != self.config.user_agent
            || config.extra_headers.len() != self.config.extra_headers.len()
            || !options.ephemeral_headers.is_empty();
        let client_res = if needs_custom_client {
            build_http_client(
                &config.user_agent,
                config.timeout,
                &config.extra_headers,
                &options.ephemeral_headers,
            )
        } else {
            Ok(self.client.clone())
        };

        let host_limits = self.host_limits.clone();
        let mirror_urls = options.mirror_urls;

        let join_handle = tokio::spawn(async move {
            let client = match client_res {
                Ok(c) => c,
                Err(err) => {
                    tracker.finish_status(DownloadStatus::Failed);
                    return Err(err);
                }
            };
            run_resume(
                client,
                config,
                part_file,
                mirror_urls,
                tracker,
                host_limits,
                limiter,
                ctrl_rx,
            )
            .await
        });

        DownloadHandle {
            progress_rx,
            controller: DownloadController {
                ctrl_tx,
                speed_limiter: download_limiter,
            },
            join_handle,
        }
    }

    /// Inspects a `.part` file and its `.part.photon` sidecar without performing network I/O.
    #[must_use]
    pub fn inspect(&self, part_file: impl AsRef<Path>) -> ResumeInfo {
        inspect_part(part_file)
    }
}

/// Cloneable control handle for pausing, cancelling, or adjusting the speed limit of an
/// in-flight download even after [`DownloadHandle::await_finish`] has been invoked.
#[derive(Clone, Debug)]
pub struct DownloadController {
    ctrl_tx: watch::Sender<ControlSignal>,
    speed_limiter: SpeedLimiter,
}

impl DownloadController {
    /// Signals the download to stop cleanly while preserving the `.part` and `.part.photon` files.
    pub fn pause(&self) {
        self.ctrl_tx.send_if_modified(|current| {
            if *current == ControlSignal::Run {
                *current = ControlSignal::Pause;
                true
            } else {
                false
            }
        });
    }

    /// Signals the download to stop cleanly and delete the `.part` and `.part.photon` files.
    pub fn cancel(&self) {
        self.ctrl_tx.send_if_modified(|current| {
            if *current != ControlSignal::Cancel {
                *current = ControlSignal::Cancel;
                true
            } else {
                false
            }
        });
    }

    /// Updates the per-download speed cap in bytes per second (`0` means unlimited) while running.
    pub fn set_speed_limit(&self, bytes_per_sec: u64) {
        self.speed_limiter.set_rate(bytes_per_sec);
    }

    /// Returns the current per-download speed cap in bytes per second (`0` means unlimited).
    #[must_use]
    pub fn speed_limit(&self) -> u64 {
        self.speed_limiter.rate()
    }
}

/// Handle to an in-flight download, providing progress observation and lifecycle control.
pub struct DownloadHandle {
    progress_rx: watch::Receiver<ProgressEvent>,
    controller: DownloadController,
    join_handle: JoinHandle<Result<PathBuf, DownloadError>>,
}

impl DownloadHandle {
    /// Returns a cloned [`watch::Receiver`] that yields throttled [`ProgressEvent`] updates.
    #[must_use]
    pub fn progress(&self) -> watch::Receiver<ProgressEvent> {
        self.progress_rx.clone()
    }

    /// Returns a cloneable [`DownloadController`] for pausing, cancelling, or changing speed limits.
    #[must_use]
    pub fn controller(&self) -> DownloadController {
        self.controller.clone()
    }

    /// Signals the download to stop cleanly while preserving the `.part` and `.part.photon` files.
    pub fn pause(&self) {
        self.controller.pause();
    }

    /// Signals the download to stop cleanly and delete the `.part` and `.part.photon` files.
    pub fn cancel(&self) {
        self.controller.cancel();
    }

    /// Updates the per-download speed cap in bytes per second (`0` means unlimited) while running.
    pub fn set_speed_limit(&self, bytes_per_sec: u64) {
        self.controller.set_speed_limit(bytes_per_sec);
    }

    /// Returns the current per-download speed cap in bytes per second (`0` means unlimited).
    #[must_use]
    pub fn speed_limit(&self) -> u64 {
        self.controller.speed_limit()
    }

    /// Waits for all download tasks to finish and returns the final output file path.
    pub async fn await_finish(self) -> Result<PathBuf, DownloadError> {
        self.join_handle
            .await
            .map_err(|err| DownloadError::Internal(format!("download task panicked: {err}")))?
    }
}

enum TransferOutcome {
    Finished(PathBuf),
    RestartRequired { reason: String },
}

async fn probe_with_mirrors(
    client: &Client,
    primary_url: &Url,
    raw_mirrors: &[String],
    ctrl_rx: &mut watch::Receiver<ControlSignal>,
) -> Result<(ProbeResult, MirrorPool, Vec<String>), DownloadError> {
    let mut parsed_mirrors: Vec<Url> = Vec::new();
    for raw in raw_mirrors {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse_http_url(trimmed) {
            Ok(u) if u.as_str() != primary_url.as_str() => {
                if !parsed_mirrors.iter().any(|m| m.as_str() == u.as_str()) {
                    parsed_mirrors.push(u);
                }
            }
            Ok(_) => {}
            Err(err) => {
                warn!(mirror = %trimmed, error = %err, "ignoring invalid mirror URL");
            }
        }
    }

    // Probe primary first; if it fails and mirrors exist, fail over to the first working mirror.
    let (primary_probe, remaining_mirrors) = match probe_url(client, primary_url, ctrl_rx).await {
        Ok(probe) => (probe, parsed_mirrors),
        Err(primary_err) => {
            if parsed_mirrors.is_empty()
                || matches!(
                    primary_err,
                    DownloadError::Paused | DownloadError::Cancelled
                )
            {
                return Err(primary_err);
            }
            warn!(
                url = %primary_url,
                error = %primary_err,
                mirrors = parsed_mirrors.len(),
                "primary URL probe failed; failing over to alternate mirrors"
            );
            let mut chosen: Option<(ProbeResult, usize)> = None;
            for (idx, candidate) in parsed_mirrors.iter().enumerate() {
                match probe_url(client, candidate, ctrl_rx).await {
                    Ok(probe) => {
                        chosen = Some((probe, idx));
                        break;
                    }
                    Err(err) if matches!(err, DownloadError::Paused | DownloadError::Cancelled) => {
                        return Err(err);
                    }
                    Err(err) => {
                        warn!(mirror = %candidate, error = %err, "alternate mirror probe failed");
                    }
                }
            }
            let Some((probe, chosen_idx)) = chosen else {
                return Err(primary_err);
            };
            let rest = parsed_mirrors
                .into_iter()
                .enumerate()
                .filter_map(|(i, u)| (i != chosen_idx).then_some(u))
                .collect();
            (probe, rest)
        }
    };

    if remaining_mirrors.is_empty() {
        let pool = MirrorPool::single(primary_probe.final_url.clone());
        return Ok((primary_probe, pool, Vec::new()));
    }

    // Probe alternate mirrors concurrently and keep only compatible mirrors.
    let futs = remaining_mirrors.into_iter().map(|mirror_url| {
        let c = client.clone();
        let mut rx = ctrl_rx.clone();
        async move {
            let res = probe_url(&c, &mirror_url, &mut rx).await;
            (mirror_url, res)
        }
    });
    let results = futures_util::future::join_all(futs).await;

    let mut validated_urls: Vec<Url> = Vec::new();
    for (mirror_url, res) in results {
        match res {
            Ok(mp) => {
                if let (Some(expected_len), Some(mirror_len)) =
                    (primary_probe.content_length, mp.content_length)
                    && expected_len != mirror_len
                {
                    warn!(
                        mirror = %mirror_url,
                        expected_len,
                        mirror_len,
                        "dropping mirror with mismatched Content-Length"
                    );
                    continue;
                }
                if primary_probe.accept_ranges && !mp.accept_ranges {
                    warn!(
                        mirror = %mirror_url,
                        "dropping mirror without byte-range support for segmented download"
                    );
                    continue;
                }
                if mp.final_url.as_str() != primary_probe.final_url.as_str()
                    && !validated_urls
                        .iter()
                        .any(|u| u.as_str() == mp.final_url.as_str())
                {
                    validated_urls.push(mp.final_url);
                }
            }
            Err(err) => {
                warn!(mirror = %mirror_url, error = %err, "dropping unreachable mirror");
            }
        }
    }

    let persisted_mirrors: Vec<String> = validated_urls.iter().map(ToString::to_string).collect();
    let pool = MirrorPool::new(primary_probe.final_url.clone(), validated_urls);
    Ok((primary_probe, pool, persisted_mirrors))
}

#[allow(clippy::too_many_arguments)]
async fn run_download(
    client: Client,
    config: DownloadConfig,
    raw_url: String,
    raw_mirrors: Vec<String>,
    filename_override: Option<String>,
    tracker: ProgressTracker,
    host_limits: HostLimitStore,
    limiter: CompositeLimiter,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<PathBuf, DownloadError> {
    let parsed_url = match parse_http_url(&raw_url) {
        Ok(url) => url,
        Err(err) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(err);
        }
    };

    let (mut probe, mirrors, persisted_mirrors) =
        match probe_with_mirrors(&client, &parsed_url, &raw_mirrors, &mut ctrl_rx).await {
            Ok(res) => res,
            Err(err) => {
                finish_tracker_for_error(&tracker, &err);
                return Err(err);
            }
        };

    if let Some(override_name) = filename_override
        && !override_name.trim().is_empty()
    {
        probe.filename = sanitize_filename(&override_name);
    }

    tracker.set_probe_meta(probe.final_url.to_string(), probe.content_type.clone());

    if let Some(err) = check_control_error(&ctrl_rx) {
        finish_tracker_for_error(&tracker, &err);
        return Err(err);
    }

    tokio::fs::create_dir_all(&config.output_dir)
        .await
        .map_err(|err| {
            tracker.finish_status(DownloadStatus::Failed);
            DownloadError::Io(err)
        })?;

    // Check if a matching .part file already exists for auto-resume.
    let base_final = config.output_dir.join(sanitize_filename(&probe.filename));
    let base_part = part_path(&base_final);
    let base_sidecar = sidecar_path(&base_part);

    if !base_final.exists() && base_part.exists() {
        match load_sidecar(&base_sidecar) {
            Ok(sidecar)
                if sidecar.url == raw_url || sidecar.final_url == probe.final_url.as_str() =>
            {
                return resume_or_restart_at(
                    client,
                    config,
                    parsed_url,
                    raw_url,
                    persisted_mirrors,
                    mirrors,
                    base_final,
                    base_part,
                    base_sidecar,
                    sidecar,
                    probe,
                    tracker,
                    host_limits,
                    limiter,
                    ctrl_rx,
                )
                .await;
            }
            Ok(_) => {
                // Existing .part belongs to a different URL; choose a unique filename instead.
                debug!(
                    part = %base_part.display(),
                    "existing .part belongs to another URL; allocating unique filename"
                );
            }
            Err(corrupt_reason) => {
                warn!(
                    part = %base_part.display(),
                    reason = %corrupt_reason,
                    "sidecar missing or corrupt; discarding partial file and restarting"
                );
                discard_part_and_sidecar(&base_part, &base_sidecar).await;
                tracker.emit_restarted(corrupt_reason);
                return run_fresh_at(
                    client,
                    config,
                    raw_url,
                    persisted_mirrors,
                    mirrors,
                    probe,
                    base_final,
                    tracker,
                    host_limits,
                    limiter,
                    ctrl_rx,
                )
                .await;
            }
        }
    }

    let final_path = resolve_unique_path(&config.output_dir, &probe.filename);
    run_fresh_at(
        client,
        config,
        raw_url,
        persisted_mirrors,
        mirrors,
        probe,
        final_path,
        tracker,
        host_limits,
        limiter,
        ctrl_rx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_resume(
    client: Client,
    config: DownloadConfig,
    temp_path: PathBuf,
    raw_mirrors: Vec<String>,
    tracker: ProgressTracker,
    host_limits: HostLimitStore,
    limiter: CompositeLimiter,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<PathBuf, DownloadError> {
    let Some(final_path) = final_path_from_part(&temp_path) else {
        tracker.finish_status(DownloadStatus::Failed);
        return Err(DownloadError::NotResumable {
            reason: format!("path '{}' does not end with '.part'", temp_path.display()),
        });
    };

    let sidecar_file = sidecar_path(&temp_path);

    let part_meta = match tokio::fs::metadata(&temp_path).await {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(DownloadError::NotResumable {
                reason: "part path is not a regular file".to_owned(),
            });
        }
        Err(err) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(DownloadError::NotResumable {
                reason: format!("part file unavailable: {err}"),
            });
        }
    };
    let _ = part_meta;

    let sidecar = match load_sidecar(&sidecar_file) {
        Ok(state) => state,
        Err(reason) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(DownloadError::NotResumable { reason });
        }
    };

    let raw_url = sidecar.url.clone();
    let parsed_url = match parse_http_url(&raw_url) {
        Ok(url) => url,
        Err(err) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(err);
        }
    };

    let mut merged_mirrors = sidecar.mirror_urls.clone();
    for m in raw_mirrors {
        if !merged_mirrors.contains(&m) {
            merged_mirrors.push(m);
        }
    }

    let (probe, mirrors, persisted_mirrors) =
        match probe_with_mirrors(&client, &parsed_url, &merged_mirrors, &mut ctrl_rx).await {
            Ok(res) => res,
            Err(err) => {
                finish_tracker_for_error(&tracker, &err);
                return Err(err);
            }
        };

    tracker.set_probe_meta(probe.final_url.to_string(), probe.content_type.clone());

    if let Some(err) = check_control_error(&ctrl_rx) {
        finish_tracker_for_error(&tracker, &err);
        return Err(err);
    }

    resume_or_restart_at(
        client,
        config,
        parsed_url,
        raw_url,
        persisted_mirrors,
        mirrors,
        final_path,
        temp_path,
        sidecar_file,
        sidecar,
        probe,
        tracker,
        host_limits,
        limiter,
        ctrl_rx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn resume_or_restart_at(
    client: Client,
    config: DownloadConfig,
    parsed_url: Url,
    raw_url: String,
    persisted_mirrors: Vec<String>,
    mirrors: MirrorPool,
    final_path: PathBuf,
    temp_path: PathBuf,
    sidecar_file: PathBuf,
    mut sidecar: SidecarState,
    probe: ProbeResult,
    tracker: ProgressTracker,
    host_limits: HostLimitStore,
    limiter: CompositeLimiter,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<PathBuf, DownloadError> {
    let actual_len = match tokio::fs::metadata(&temp_path).await {
        Ok(meta) => meta.len(),
        Err(err) => {
            let reason = format!("part file unreadable: {err}");
            discard_part_and_sidecar(&temp_path, &sidecar_file).await;
            tracker.emit_restarted(reason);
            return run_fresh_at(
                client,
                config,
                raw_url,
                persisted_mirrors,
                mirrors,
                probe,
                final_path,
                tracker,
                host_limits,
                limiter,
                ctrl_rx,
            )
            .await;
        }
    };

    if let Some(total) = sidecar.total_size
        && actual_len > total
    {
        let reason =
            format!("part file length ({actual_len}) exceeds expected total size ({total})");
        warn!(%reason, "discarding oversized part file and restarting");
        discard_part_and_sidecar(&temp_path, &sidecar_file).await;
        tracker.emit_restarted(reason);
        return run_fresh_at(
            client,
            config,
            raw_url,
            persisted_mirrors,
            mirrors,
            probe,
            final_path,
            tracker,
            host_limits,
            limiter,
            ctrl_rx,
        )
        .await;
    }

    if clamp_segments_to_file_len(&mut sidecar.segments, actual_len) {
        warn!(
            part = %temp_path.display(),
            actual_len,
            "part file shorter than sidecar claimed; clamped segment progress"
        );
    }

    if let Err(reason) = validate_resume_against_probe(&sidecar, &probe) {
        warn!(%reason, "remote resource changed; discarding partial download and restarting");
        discard_part_and_sidecar(&temp_path, &sidecar_file).await;
        tracker.emit_restarted(reason);
        return run_fresh_at(
            client,
            config,
            raw_url,
            persisted_mirrors,
            mirrors,
            probe,
            final_path,
            tracker,
            host_limits,
            limiter,
            ctrl_rx,
        )
        .await;
    }

    // Update final_url and mirrors in case of redirect changes that still serve the identical resource.
    sidecar.final_url = probe.final_url.to_string();
    if !persisted_mirrors.is_empty() {
        sidecar.mirror_urls = persisted_mirrors.clone();
    }

    let resolved_name = display_filename(&final_path, &probe.filename);
    info!(
        url = %probe.final_url,
        dest = %final_path.display(),
        bytes_done = sidecar.bytes_done(),
        total = ?sidecar.total_size,
        segments = sidecar.segments.len(),
        "resuming download"
    );

    tracker.start_from_sidecar(resolved_name, &sidecar);

    let writer = match PartWriter::open_existing(temp_path.clone(), sidecar.total_size).await {
        Ok(writer) => writer,
        Err(err) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(err);
        }
    };

    let effective_max_conns = effective_max_connections(&config, &host_limits, &probe.final_url);

    match execute_transfer(
        client.clone(),
        probe.final_url,
        mirrors,
        final_path.clone(),
        sidecar_file.clone(),
        sidecar,
        true,
        effective_max_conns,
        config.min_segment_size,
        config.slow_connection_threshold,
        writer,
        tracker.clone(),
        host_limits.clone(),
        limiter.clone(),
        ctrl_rx.clone(),
    )
    .await?
    {
        TransferOutcome::Finished(path) => Ok(path),
        TransferOutcome::RestartRequired { reason } => {
            warn!(%reason, "resume rejected by server; restarting cleanly from scratch");
            discard_part_and_sidecar(&temp_path, &sidecar_file).await;
            tracker.emit_restarted(reason);

            let (fresh_probe, fresh_mirrors, fresh_persisted) =
                match probe_with_mirrors(&client, &parsed_url, &persisted_mirrors, &mut ctrl_rx)
                    .await
                {
                    Ok(p) => p,
                    Err(err) => {
                        finish_tracker_for_error(&tracker, &err);
                        return Err(err);
                    }
                };

            if let Some(err) = check_control_error(&ctrl_rx) {
                finish_tracker_for_error(&tracker, &err);
                return Err(err);
            }

            run_fresh_at(
                client,
                config,
                raw_url,
                fresh_persisted,
                fresh_mirrors,
                fresh_probe,
                final_path,
                tracker,
                host_limits,
                limiter,
                ctrl_rx,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_fresh_at(
    client: Client,
    config: DownloadConfig,
    raw_url: String,
    persisted_mirrors: Vec<String>,
    mirrors: MirrorPool,
    probe: ProbeResult,
    final_path: PathBuf,
    tracker: ProgressTracker,
    host_limits: HostLimitStore,
    limiter: CompositeLimiter,
    ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<PathBuf, DownloadError> {
    let effective_max_conns = effective_max_connections(&config, &host_limits, &probe.final_url);
    let plan = build_plan(&probe, effective_max_conns, config.min_segment_size);
    let temp_path = part_path(&final_path);
    let sidecar_file = sidecar_path(&temp_path);
    let resolved_name = display_filename(&final_path, &probe.filename);

    info!(
        url = %probe.final_url,
        dest = %final_path.display(),
        effective_max_conns,
        mirrors = mirrors.len(),
        ?plan,
        "starting download"
    );

    tracker.start_plan(resolved_name, &plan);

    let preallocate = match &plan {
        DownloadPlan::Segmented { total_size, .. } => Some(*total_size),
        DownloadPlan::Single { total_size, .. } => *total_size,
    };

    let writer = match PartWriter::create(temp_path.clone(), preallocate).await {
        Ok(writer) => writer,
        Err(err) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(err);
        }
    };

    let mut sidecar_state = SidecarState::new(raw_url, &probe, &plan, &config);
    sidecar_state.mirror_urls = persisted_mirrors;

    match execute_transfer(
        client,
        probe.final_url,
        mirrors,
        final_path,
        sidecar_file,
        sidecar_state,
        false,
        effective_max_conns,
        config.min_segment_size,
        config.slow_connection_threshold,
        writer,
        tracker.clone(),
        host_limits,
        limiter,
        ctrl_rx,
    )
    .await?
    {
        TransferOutcome::Finished(path) => Ok(path),
        TransferOutcome::RestartRequired { reason } => {
            tracker.finish_status(DownloadStatus::Failed);
            Err(DownloadError::RemoteFileChanged { reason })
        }
    }
}

fn effective_max_connections(
    config: &DownloadConfig,
    host_limits: &HostLimitStore,
    url: &Url,
) -> usize {
    match host_limits.get_for_url(url) {
        Some(learned) => config.max_connections.min(learned).max(1),
        None => config.max_connections.max(1),
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_transfer(
    client: Client,
    url: Url,
    mirrors: MirrorPool,
    final_path: PathBuf,
    sidecar_file: PathBuf,
    sidecar_state: SidecarState,
    is_resuming: bool,
    effective_max_conns: usize,
    min_segment_size: u64,
    slow_threshold: Duration,
    writer: PartWriter,
    tracker: ProgressTracker,
    host_limits: HostLimitStore,
    limiter: CompositeLimiter,
    user_ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<TransferOutcome, DownloadError> {
    let is_segmented = sidecar_state.segments.len() > 1;
    let total_size = sidecar_state.total_size.unwrap_or(0);

    let (coordinator, worker_count) = if is_segmented {
        let incomplete_count = sidecar_state
            .segments
            .iter()
            .filter(|s| !s.is_complete())
            .count();
        let workers = if incomplete_count == 0 {
            0
        } else {
            effective_max_conns.max(1)
        };
        let coord = SegmentCoordinator::new(
            sidecar_state.segments.clone(),
            total_size,
            min_segment_size,
            workers.max(1),
            slow_threshold,
        )?;
        (Some(coord), workers)
    } else {
        (None, 1)
    };

    let checkpoint = CheckpointTracker::with_coordinator(
        sidecar_file,
        sidecar_state.clone(),
        coordinator.clone(),
    );

    // Persist the initial sidecar (or updated clamped state) immediately before starting workers.
    if let Err(err) = checkpoint.checkpoint(&writer, true).await {
        tracker.finish_status(DownloadStatus::Failed);
        return Err(err);
    }

    // Bridge user Pause/Cancel signals into a per-attempt control channel so sibling Abort
    // does not poison the user control channel if a resume triggers a clean restart.
    let (attempt_ctrl_tx, attempt_ctrl_rx) = watch::channel(*user_ctrl_rx.borrow());
    let (bridge_stop_tx, mut bridge_stop_rx) = oneshot::channel::<()>();
    let bridge_tx = attempt_ctrl_tx.clone();
    let mut bridge_user_rx = user_ctrl_rx.clone();
    let bridge_coord = coordinator.clone();
    let bridge_handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut bridge_stop_rx => break,
                changed = bridge_user_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let sig = *bridge_user_rx.borrow();
                    if matches!(sig, ControlSignal::Pause | ControlSignal::Cancel) {
                        let _ = bridge_tx.send(sig);
                        if let Some(c) = &bridge_coord {
                            c.notify_all();
                        }
                    }
                }
            }
        }
    });

    // Periodic crash-safe checkpointer + slow-connection detector (~1 second cadence, never per chunk).
    let (ckpt_stop_tx, mut ckpt_stop_rx) = oneshot::channel::<()>();
    let ckpt_tracker = checkpoint.clone();
    let ckpt_writer = writer.clone();
    let ckpt_coord = coordinator.clone();
    let ckpt_handle = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(CHECKPOINT_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await; // consume immediate tick
        loop {
            tokio::select! {
                _ = &mut ckpt_stop_rx => break,
                _ = ticker.tick() => {
                    if let Some(coord) = &ckpt_coord {
                        coord.tick_slow_detection();
                    }
                    if let Err(err) = ckpt_tracker.checkpoint(&ckpt_writer, false).await {
                        warn!(error = %err, "periodic checkpoint failed");
                    }
                }
            }
        }
    });

    let validators = ResumeValidators {
        if_range: if is_resuming {
            sidecar_state.if_range_validator().map(str::to_owned)
        } else {
            None
        },
        expected_etag: sidecar_state.etag.clone(),
        expected_last_modified: sidecar_state.last_modified.clone(),
        is_resuming,
    };

    let transfer_result = if let Some(coord) = coordinator.clone() {
        execute_segmented(
            client,
            mirrors,
            total_size,
            worker_count,
            coord,
            validators,
            writer.clone(),
            tracker.clone(),
            limiter,
            attempt_ctrl_tx,
            attempt_ctrl_rx.clone(),
        )
        .await
    } else {
        let initial_written = sidecar_state
            .segments
            .first()
            .map_or(0, |s| s.written_up_to);
        run_single(
            client,
            mirrors,
            sidecar_state.total_size,
            sidecar_state.accept_ranges,
            initial_written,
            validators,
            writer.clone(),
            tracker.clone(),
            checkpoint.clone(),
            limiter,
            attempt_ctrl_rx.clone(),
        )
        .await
    };

    // Stop and join background tasks before finalizing, pausing, or discarding files.
    let _ = ckpt_stop_tx.send(());
    let _ = ckpt_handle.await;
    let _ = bridge_stop_tx.send(());
    let _ = bridge_handle.await;

    // Persist any learned per-host connection limit discovered during this transfer.
    if let Some(coord) = &coordinator
        && let Some(learned) = coord.learned_limit()
    {
        let store = host_limits.clone();
        let record_url = url.clone();
        match tokio::task::spawn_blocking(move || store.record_for_url(&record_url, learned)).await
        {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                warn!(error = %err, learned, "failed to persist learned host connection limit");
            }
            Err(join_err) => {
                warn!(error = %join_err, learned, "host limit persistence task panicked");
            }
        }
    }

    // Re-check user control signal in case cancel/pause arrived right as the transfer ended.
    let final_result = match transfer_result {
        Ok(_) => match *user_ctrl_rx.borrow() {
            ControlSignal::Cancel => Err(DownloadError::Cancelled),
            ControlSignal::Pause => Err(DownloadError::Paused),
            ControlSignal::Abort => Err(DownloadError::Internal("download aborted".to_owned())),
            ControlSignal::Run => Ok(()),
        },
        Err(err) => {
            if *user_ctrl_rx.borrow() == ControlSignal::Cancel {
                Err(DownloadError::Cancelled)
            } else {
                Err(err)
            }
        }
    };

    match final_result {
        Ok(()) => {
            writer.finalize(&final_path).await.inspect_err(|_| {
                tracker.finish_status(DownloadStatus::Failed);
            })?;
            if let Err(io_err) = checkpoint.remove_sidecar().await {
                warn!(error = %io_err, "failed to remove sidecar file after completion");
            }
            tracker.finish_status(DownloadStatus::Completed);
            info!(dest = %final_path.display(), "download completed");
            Ok(TransferOutcome::Finished(final_path))
        }
        Err(DownloadError::RemoteFileChanged { reason }) if is_resuming => {
            let _ = writer.discard().await;
            let _ = checkpoint.remove_sidecar().await;
            Ok(TransferOutcome::RestartRequired { reason })
        }
        Err(DownloadError::RemoteFileChanged { reason }) => {
            let _ = writer.discard().await;
            let _ = checkpoint.remove_sidecar().await;
            tracker.finish_status(DownloadStatus::Failed);
            error!(%reason, "remote file changed mid-download; discarded partial file");
            Err(DownloadError::RemoteFileChanged { reason })
        }
        Err(DownloadError::Cancelled) => {
            if let Err(io_err) = writer.discard().await {
                error!(error = %io_err, "failed to remove .part file after cancel");
            }
            if let Err(io_err) = checkpoint.remove_sidecar().await {
                error!(error = %io_err, "failed to remove sidecar file after cancel");
            }
            tracker.finish_status(DownloadStatus::Cancelled);
            debug!("download cancelled and .part + sidecar removed");
            Err(DownloadError::Cancelled)
        }
        Err(DownloadError::Paused) => {
            if let Err(io_err) = checkpoint.checkpoint(&writer, true).await {
                warn!(error = %io_err, "failed to write final checkpoint on pause");
            }
            let _ = writer.keep_part().await;
            tracker.finish_status(DownloadStatus::Paused);
            debug!(part = %part_path(&final_path).display(), "download paused; .part + sidecar kept");
            Err(DownloadError::Paused)
        }
        Err(err) => {
            if let Err(io_err) = checkpoint.checkpoint(&writer, true).await {
                warn!(error = %io_err, "failed to write checkpoint on error");
            }
            let _ = writer.keep_part().await;
            tracker.finish_status(DownloadStatus::Failed);
            error!(error = %err, "download failed");
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_segmented(
    client: Client,
    mirrors: MirrorPool,
    total_size: u64,
    worker_count: usize,
    coordinator: SegmentCoordinator,
    validators: ResumeValidators,
    writer: PartWriter,
    tracker: ProgressTracker,
    limiter: CompositeLimiter,
    ctrl_tx: watch::Sender<ControlSignal>,
    ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<u64, DownloadError> {
    let mut join_set = JoinSet::new();

    for _ in 0..worker_count {
        let seg_client = client.clone();
        let seg_mirrors = mirrors.clone();
        let seg_coord = coordinator.clone();
        let seg_validators = validators.clone();
        let seg_writer = writer.clone();
        let seg_tracker = tracker.clone();
        let seg_limiter = limiter.clone();
        let mut seg_ctrl = ctrl_rx.clone();

        join_set.spawn(async move {
            loop {
                let Some(seg) = seg_coord.next_work(&seg_tracker, &mut seg_ctrl).await? else {
                    return Ok(());
                };
                match run_dynamic_segment(
                    seg_client.clone(),
                    seg_mirrors.clone(),
                    seg.clone(),
                    total_size,
                    seg_validators.clone(),
                    seg_writer.clone(),
                    seg_tracker.clone(),
                    seg_coord.clone(),
                    seg_limiter.clone(),
                    seg_ctrl.clone(),
                )
                .await?
                {
                    SegmentRunOutcome::Completed => {
                        seg_coord.mark_completed(seg.id);
                    }
                    SegmentRunOutcome::RetiredForLimit => {
                        return Ok(());
                    }
                }
            }
        });
    }

    let mut first_error: Option<DownloadError> = None;

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let is_user_stop = matches!(err, DownloadError::Paused | DownloadError::Cancelled);
                // Prioritize Cancelled > RemoteFileChanged > first error.
                let replace = first_error.is_none()
                    || matches!(err, DownloadError::Cancelled)
                    || (matches!(err, DownloadError::RemoteFileChanged { .. })
                        && !matches!(first_error, Some(DownloadError::Cancelled)));
                if replace {
                    first_error = Some(err);
                }
                if !is_user_stop {
                    ctrl_tx.send_if_modified(|sig| {
                        if *sig == ControlSignal::Run {
                            *sig = ControlSignal::Abort;
                            true
                        } else {
                            false
                        }
                    });
                    coordinator.notify_all();
                }
            }
            Err(join_err) => {
                if first_error.is_none() {
                    first_error = Some(DownloadError::Internal(format!(
                        "segment task failed: {join_err}"
                    )));
                }
                ctrl_tx.send_if_modified(|sig| {
                    if *sig == ControlSignal::Run {
                        *sig = ControlSignal::Abort;
                        true
                    } else {
                        false
                    }
                });
                coordinator.notify_all();
            }
        }
    }

    if let Some(err) = first_error {
        return Err(err);
    }

    coordinator.verify_complete()
}

fn validate_resume_against_probe(
    sidecar: &SidecarState,
    probe: &ProbeResult,
) -> Result<(), String> {
    if sidecar.total_size != probe.content_length {
        return Err(format!(
            "remote file size changed from {:?} to {:?}",
            sidecar.total_size, probe.content_length
        ));
    }

    if let Some(old_etag) = &sidecar.etag
        && probe.etag.as_deref() != Some(old_etag.as_str())
    {
        return Err(format!("ETag changed from {old_etag} to {:?}", probe.etag));
    }

    if let Some(old_lm) = &sidecar.last_modified
        && probe.last_modified.as_deref() != Some(old_lm.as_str())
    {
        return Err(format!(
            "Last-Modified changed from {old_lm} to {:?}",
            probe.last_modified
        ));
    }

    if !probe.accept_ranges && sidecar.bytes_done() > 0 {
        return Err("server no longer supports byte ranges".to_owned());
    }

    Ok(())
}

async fn discard_part_and_sidecar(part_file: &Path, sidecar_file: &Path) {
    if let Err(err) = tokio::fs::remove_file(part_file).await
        && err.kind() != std::io::ErrorKind::NotFound
    {
        warn!(path = %part_file.display(), error = %err, "failed to remove .part file");
    }
    if let Err(err) = remove_sidecar_files(sidecar_file).await {
        warn!(path = %sidecar_file.display(), error = %err, "failed to remove sidecar file");
    }
}

fn parse_http_url(raw_url: &str) -> Result<Url, DownloadError> {
    match Url::parse(raw_url) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(url),
        Ok(url) => Err(DownloadError::InvalidUrl {
            url: raw_url.to_owned(),
            reason: format!("unsupported scheme '{}'", url.scheme()),
        }),
        Err(err) => Err(DownloadError::InvalidUrl {
            url: raw_url.to_owned(),
            reason: err.to_string(),
        }),
    }
}

fn display_filename(final_path: &Path, fallback: &str) -> String {
    final_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| fallback.to_owned())
}

fn check_control_error(ctrl_rx: &watch::Receiver<ControlSignal>) -> Option<DownloadError> {
    match *ctrl_rx.borrow() {
        ControlSignal::Run => None,
        ControlSignal::Pause => Some(DownloadError::Paused),
        ControlSignal::Cancel => Some(DownloadError::Cancelled),
        ControlSignal::Abort => Some(DownloadError::Internal("download aborted".to_owned())),
    }
}

fn finish_tracker_for_error(tracker: &ProgressTracker, err: &DownloadError) {
    match err {
        DownloadError::Paused => tracker.finish_status(DownloadStatus::Paused),
        DownloadError::Cancelled => tracker.finish_status(DownloadStatus::Cancelled),
        _ => tracker.finish_status(DownloadStatus::Failed),
    }
}
