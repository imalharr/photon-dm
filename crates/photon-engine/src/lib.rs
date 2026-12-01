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
pub mod writer;

use std::path::PathBuf;
use std::time::Duration;

use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tracing::{debug, error, info};
use url::Url;

pub use crate::error::DownloadError;
pub use crate::plan::{DownloadPlan, SegmentSpec};
pub use crate::probe::ProbeResult;
pub use crate::progress::{DownloadStatus, ProgressEvent, SegmentProgress, SegmentState};

use crate::plan::build_plan;
use crate::probe::{part_path, probe_url, resolve_unique_path};
use crate::progress::ProgressTracker;
use crate::segment::{ControlSignal, run_segment, run_single};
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
    #[must_use]
    pub fn start(&self, url: impl Into<String>) -> DownloadHandle {
        let raw_url = url.into();
        let (tracker, progress_rx) = ProgressTracker::new();
        let (ctrl_tx, ctrl_rx) = watch::channel(ControlSignal::Run);

        let client = self.client.clone();
        let config = self.config.clone();
        let task_ctrl_tx = ctrl_tx.clone();

        let join_handle = tokio::spawn(async move {
            run_download(client, config, raw_url, tracker, task_ctrl_tx, ctrl_rx).await
        });

        DownloadHandle {
            progress_rx,
            controller: DownloadController { ctrl_tx },
            join_handle,
        }
    }
}

/// Cloneable control handle for pausing or cancelling an in-flight download
/// even after [`DownloadHandle::await_finish`] has been invoked.
#[derive(Clone, Debug)]
pub struct DownloadController {
    ctrl_tx: watch::Sender<ControlSignal>,
}

impl DownloadController {
    /// Signals the download to stop cleanly while preserving the `.part` file.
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

    /// Signals the download to stop cleanly and delete the `.part` file.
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

    /// Signals the download to stop cleanly while preserving the `.part` file.
    pub fn pause(&self) {
        self.controller.pause();
    }

    /// Signals the download to stop cleanly and delete the `.part` file.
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

async fn run_download(
    client: Client,
    config: DownloadConfig,
    raw_url: String,
    tracker: ProgressTracker,
    ctrl_tx: watch::Sender<ControlSignal>,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<PathBuf, DownloadError> {
    let parsed_url = match Url::parse(&raw_url) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url,
        Ok(url) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(DownloadError::InvalidUrl {
                url: raw_url,
                reason: format!("unsupported scheme '{}'", url.scheme()),
            });
        }
        Err(err) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(DownloadError::InvalidUrl {
                url: raw_url,
                reason: err.to_string(),
            });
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

    let plan = build_plan(&probe, config.max_connections, config.min_segment_size);
    tokio::fs::create_dir_all(&config.output_dir)
        .await
        .map_err(|err| {
            tracker.finish_status(DownloadStatus::Failed);
            DownloadError::Io(err)
        })?;

    let final_path = resolve_unique_path(&config.output_dir, &probe.filename);
    let temp_path = part_path(&final_path);
    let resolved_name = final_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| probe.filename.clone());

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

    let writer = match PartWriter::create(temp_path, preallocate).await {
        Ok(writer) => writer,
        Err(err) => {
            tracker.finish_status(DownloadStatus::Failed);
            return Err(err);
        }
    };

    let transfer_result = match plan {
        DownloadPlan::Segmented {
            total_size,
            segments,
        } => {
            execute_segmented(
                client,
                probe.final_url,
                total_size,
                segments,
                writer.clone(),
                tracker.clone(),
                ctrl_tx,
                ctrl_rx.clone(),
            )
            .await
        }
        DownloadPlan::Single {
            total_size,
            accept_ranges,
        } => {
            run_single(
                client,
                probe.final_url,
                total_size,
                accept_ranges,
                writer.clone(),
                tracker.clone(),
                ctrl_rx.clone(),
            )
            .await
        }
    };

    // Re-check user control signal in case cancel/pause arrived right as the transfer ended.
    let final_result = match transfer_result {
        Ok(_) => match *ctrl_rx.borrow() {
            ControlSignal::Cancel => Err(DownloadError::Cancelled),
            ControlSignal::Pause => Err(DownloadError::Paused),
            ControlSignal::Abort => Err(DownloadError::Internal("download aborted".to_owned())),
            ControlSignal::Run => Ok(()),
        },
        Err(err) => {
            if *ctrl_rx.borrow() == ControlSignal::Cancel {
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
            tracker.finish_status(DownloadStatus::Completed);
            info!(dest = %final_path.display(), "download completed");
            Ok(final_path)
        }
        Err(DownloadError::Cancelled) => {
            if let Err(io_err) = writer.discard().await {
                error!(error = %io_err, "failed to remove .part file after cancel");
            }
            tracker.finish_status(DownloadStatus::Cancelled);
            debug!("download cancelled and .part file removed");
            Err(DownloadError::Cancelled)
        }
        Err(DownloadError::Paused) => {
            let _ = writer.keep_part().await;
            tracker.finish_status(DownloadStatus::Paused);
            debug!(part = %part_path(&final_path).display(), "download paused; .part file kept");
            Err(DownloadError::Paused)
        }
        Err(err) => {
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
    segments: Vec<SegmentSpec>,
    writer: PartWriter,
    tracker: ProgressTracker,
    ctrl_tx: watch::Sender<ControlSignal>,
    ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<u64, DownloadError> {
    let mut join_set = JoinSet::new();

    for spec in segments {
        let seg_client = client.clone();
        let seg_url = url.clone();
        let seg_writer = writer.clone();
        let seg_tracker = tracker.clone();
        let seg_ctrl = ctrl_rx.clone();

        join_set.spawn(async move {
            run_segment(
                seg_client,
                seg_url,
                spec,
                total_size,
                seg_writer,
                seg_tracker,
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
                if first_error.is_none() || matches!(err, DownloadError::Cancelled) {
                    first_error = Some(err);
                }
                if !is_user_stop {
                    // Stop all sibling segment tasks cleanly so none are orphaned.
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
