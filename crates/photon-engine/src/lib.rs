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

pub mod error;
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

pub use crate::error::DownloadError;
pub use crate::plan::{DownloadPlan, SegmentSpec};
pub use crate::probe::ProbeResult;
pub use crate::progress::{DownloadStatus, ProgressEvent, SegmentProgress, SegmentState};
pub use crate::sidecar::{
    CHECKPOINT_INTERVAL, ResumeInfo, SIDECAR_VERSION, SidecarConfig, SidecarSegment, SidecarState,
    final_path_from_part, inspect_part, sidecar_path,
};

use crate::plan::build_plan;
use crate::probe::{part_path, probe_url, resolve_unique_path, sanitize_filename};
use crate::progress::ProgressTracker;
use crate::segment::{ControlSignal, ResumeValidators, run_segment, run_single};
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
        }
    }
}

/// Reusable HTTP(S) download engine configured with a shared connection pool.
#[derive(Clone, Debug)]
pub struct Downloader {
    client: Client,
    config: DownloadConfig,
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

        let mut default_headers = HeaderMap::new();
        for (name, value) in &config.extra_headers {
            let header_name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|err| {
                DownloadError::InvalidHeader {
                    name: name.clone(),
                    reason: err.to_string(),
                }
            })?;
            let header_value = HeaderValue::from_str(value.trim()).map_err(|err| {
                DownloadError::InvalidHeader {
                    name: name.clone(),
                    reason: err.to_string(),
                }
            })?;
            default_headers.append(header_name, header_value);
        }

        let client = Client::builder()
            .user_agent(&config.user_agent)
            .default_headers(default_headers)
            .connect_timeout(config.timeout)
            .read_timeout(config.timeout)
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()?;

        Ok(Self { client, config })
    }

    /// Starts downloading `url` on the active Tokio runtime and returns a [`DownloadHandle`].
    ///
    /// If a matching `.part` + `.part.photon` sidecar already exists in `output_dir`,
    /// automatically resumes from the last safely checkpointed offsets.
    #[must_use]
    pub fn start(&self, url: impl Into<String>) -> DownloadHandle {
        let raw_url = url.into();
        let (tracker, progress_rx) = ProgressTracker::new();
        let (ctrl_tx, ctrl_rx) = watch::channel(ControlSignal::Run);

        let client = self.client.clone();
        let config = self.config.clone();

        let join_handle =
            tokio::spawn(
                async move { run_download(client, config, raw_url, tracker, ctrl_rx).await },
            );

        DownloadHandle {
            progress_rx,
            controller: DownloadController { ctrl_tx },
            join_handle,
        }
    }

    /// Resumes an interrupted download from its `.part` file and `.part.photon` sidecar.
    #[must_use]
    pub fn resume(&self, part_file: impl AsRef<Path>) -> DownloadHandle {
        let part_file = part_file.as_ref().to_path_buf();
        let (tracker, progress_rx) = ProgressTracker::new();
        let (ctrl_tx, ctrl_rx) = watch::channel(ControlSignal::Run);

        let client = self.client.clone();
        let config = self.config.clone();

        let join_handle =
            tokio::spawn(
                async move { run_resume(client, config, part_file, tracker, ctrl_rx).await },
            );

        DownloadHandle {
            progress_rx,
            controller: DownloadController { ctrl_tx },
            join_handle,
        }
    }

    /// Inspects a `.part` file and its `.part.photon` sidecar without performing network I/O.
    #[must_use]
    pub fn inspect(&self, part_file: impl AsRef<Path>) -> ResumeInfo {
        inspect_part(part_file)
    }
}

/// Cloneable control handle for pausing or cancelling an in-flight download
/// even after [`DownloadHandle::await_finish`] has been invoked.
#[derive(Clone, Debug)]
pub struct DownloadController {
    ctrl_tx: watch::Sender<ControlSignal>,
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

    /// Returns a cloneable [`DownloadController`] for pausing or cancelling from another task.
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

async fn run_download(
    client: Client,
    config: DownloadConfig,
    raw_url: String,
    tracker: ProgressTracker,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<PathBuf, DownloadError> {
    let parsed_url = match parse_http_url(&raw_url) {
        Ok(url) => url,
        Err(err) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(err);
        }
    };

    let probe = match probe_url(&client, &parsed_url, &mut ctrl_rx).await {
        Ok(probe) => probe,
        Err(err) => {
            finish_tracker_for_error(&tracker, &err);
            return Err(err);
        }
    };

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
                    base_final,
                    base_part,
                    base_sidecar,
                    sidecar,
                    probe,
                    tracker,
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
                return run_fresh_at(client, config, raw_url, probe, base_final, tracker, ctrl_rx)
                    .await;
            }
        }
    }

    let final_path = resolve_unique_path(&config.output_dir, &probe.filename);
    run_fresh_at(client, config, raw_url, probe, final_path, tracker, ctrl_rx).await
}

async fn run_resume(
    client: Client,
    config: DownloadConfig,
    temp_path: PathBuf,
    tracker: ProgressTracker,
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

    let probe = match probe_url(&client, &parsed_url, &mut ctrl_rx).await {
        Ok(probe) => probe,
        Err(err) => {
            finish_tracker_for_error(&tracker, &err);
            return Err(err);
        }
    };

    if let Some(err) = check_control_error(&ctrl_rx) {
        finish_tracker_for_error(&tracker, &err);
        return Err(err);
    }

    resume_or_restart_at(
        client,
        config,
        parsed_url,
        raw_url,
        final_path,
        temp_path,
        sidecar_file,
        sidecar,
        probe,
        tracker,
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
    final_path: PathBuf,
    temp_path: PathBuf,
    sidecar_file: PathBuf,
    mut sidecar: SidecarState,
    probe: ProbeResult,
    tracker: ProgressTracker,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<PathBuf, DownloadError> {
    let actual_len = match tokio::fs::metadata(&temp_path).await {
        Ok(meta) => meta.len(),
        Err(err) => {
            let reason = format!("part file unreadable: {err}");
            discard_part_and_sidecar(&temp_path, &sidecar_file).await;
            tracker.emit_restarted(reason);
            return run_fresh_at(client, config, raw_url, probe, final_path, tracker, ctrl_rx)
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
        return run_fresh_at(client, config, raw_url, probe, final_path, tracker, ctrl_rx).await;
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
        return run_fresh_at(client, config, raw_url, probe, final_path, tracker, ctrl_rx).await;
    }

    // Update final_url in case of redirect changes that still serve the identical resource.
    sidecar.final_url = probe.final_url.to_string();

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

    match execute_transfer(
        client.clone(),
        probe.final_url,
        final_path.clone(),
        sidecar_file.clone(),
        sidecar,
        true,
        writer,
        tracker.clone(),
        ctrl_rx.clone(),
    )
    .await?
    {
        TransferOutcome::Finished(path) => Ok(path),
        TransferOutcome::RestartRequired { reason } => {
            warn!(%reason, "resume rejected by server; restarting cleanly from scratch");
            discard_part_and_sidecar(&temp_path, &sidecar_file).await;
            tracker.emit_restarted(reason);

            let fresh_probe = match probe_url(&client, &parsed_url, &mut ctrl_rx).await {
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
                fresh_probe,
                final_path,
                tracker,
                ctrl_rx,
            )
            .await
        }
    }
}

async fn run_fresh_at(
    client: Client,
    config: DownloadConfig,
    raw_url: String,
    probe: ProbeResult,
    final_path: PathBuf,
    tracker: ProgressTracker,
    ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<PathBuf, DownloadError> {
    let plan = build_plan(&probe, config.max_connections, config.min_segment_size);
    let temp_path = part_path(&final_path);
    let sidecar_file = sidecar_path(&temp_path);
    let resolved_name = display_filename(&final_path, &probe.filename);

    info!(
        url = %probe.final_url,
        dest = %final_path.display(),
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

    let sidecar_state = SidecarState::new(raw_url, &probe, &plan, &config);

    match execute_transfer(
        client,
        probe.final_url,
        final_path,
        sidecar_file,
        sidecar_state,
        false,
        writer,
        tracker.clone(),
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

#[allow(clippy::too_many_arguments)]
async fn execute_transfer(
    client: Client,
    url: Url,
    final_path: PathBuf,
    sidecar_file: PathBuf,
    sidecar_state: SidecarState,
    is_resuming: bool,
    writer: PartWriter,
    tracker: ProgressTracker,
    user_ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<TransferOutcome, DownloadError> {
    let checkpoint = CheckpointTracker::new(sidecar_file, sidecar_state.clone());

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
                    }
                }
            }
        }
    });

    // Periodic crash-safe checkpointer (~1 second cadence, never per chunk).
    let (ckpt_stop_tx, mut ckpt_stop_rx) = oneshot::channel::<()>();
    let ckpt_tracker = checkpoint.clone();
    let ckpt_writer = writer.clone();
    let ckpt_handle = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(CHECKPOINT_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await; // consume immediate tick
        loop {
            tokio::select! {
                _ = &mut ckpt_stop_rx => break,
                _ = ticker.tick() => {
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

    let transfer_result = if sidecar_state.segments.len() > 1 {
        let total_size = sidecar_state.total_size.unwrap_or(0);
        execute_segmented(
            client,
            url,
            total_size,
            sidecar_state.segments,
            validators,
            writer.clone(),
            tracker.clone(),
            checkpoint.clone(),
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
            url,
            sidecar_state.total_size,
            sidecar_state.accept_ranges,
            initial_written,
            validators,
            writer.clone(),
            tracker.clone(),
            checkpoint.clone(),
            attempt_ctrl_rx.clone(),
        )
        .await
    };

    // Stop and join background tasks before finalizing, pausing, or discarding files.
    let _ = ckpt_stop_tx.send(());
    let _ = ckpt_handle.await;
    let _ = bridge_stop_tx.send(());
    let _ = bridge_handle.await;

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
    url: Url,
    total_size: u64,
    segments: Vec<SidecarSegment>,
    validators: ResumeValidators,
    writer: PartWriter,
    tracker: ProgressTracker,
    checkpoint: CheckpointTracker,
    ctrl_tx: watch::Sender<ControlSignal>,
    ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<u64, DownloadError> {
    let mut join_set = JoinSet::new();

    for seg in segments {
        let Some(end) = seg.end else {
            return Err(DownloadError::Internal(format!(
                "segmented download missing end offset for segment {}",
                seg.id
            )));
        };
        let spec = SegmentSpec {
            id: seg.id,
            start: seg.start,
            end,
        };
        let initial_written = seg.written_up_to;

        let seg_client = client.clone();
        let seg_url = url.clone();
        let seg_validators = validators.clone();
        let seg_writer = writer.clone();
        let seg_tracker = tracker.clone();
        let seg_ckpt = checkpoint.clone();
        let seg_ctrl = ctrl_rx.clone();

        join_set.spawn(async move {
            run_segment(
                seg_client,
                seg_url,
                spec,
                initial_written,
                total_size,
                seg_validators,
                seg_writer,
                seg_tracker,
                seg_ckpt,
                seg_ctrl,
            )
            .await
        });
    }

    let mut total_written: u64 = 0;
    let mut first_error: Option<DownloadError> = None;

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok(written)) => {
                total_written = total_written.saturating_add(written);
            }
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
            }
        }
    }

    if let Some(err) = first_error {
        return Err(err);
    }

    if total_written != total_size {
        return Err(DownloadError::UnexpectedByteCount {
            segment_id: 0,
            expected: total_size,
            actual: total_written,
        });
    }

    Ok(total_written)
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
