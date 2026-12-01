//! Progress events and throttled EMA speed tracking.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::plan::DownloadPlan;
use crate::sidecar::SidecarState;

/// Minimum interval between non-terminal progress emissions (~10 Hz max).
const EMIT_INTERVAL: Duration = Duration::from_millis(100);

/// Exponential moving average smoothing factor for speed calculation.
const EMA_ALPHA: f64 = 0.3;

/// High-level lifecycle status of a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStatus {
    /// Probing the remote URL for size, range support, and filename.
    Probing,
    /// Previous partial download was discarded and restarted from scratch.
    Restarted,
    /// Actively transferring data.
    Downloading,
    /// All bytes verified written and `.part` renamed to final destination.
    Completed,
    /// Paused by the caller; `.part` file preserved.
    Paused,
    /// Cancelled by the caller; `.part` file deleted.
    Cancelled,
    /// Terminated due to an unrecoverable error.
    Failed,
}

/// Execution state of a single download segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentState {
    /// Scheduled but not yet started.
    Pending,
    /// Currently streaming bytes.
    Active,
    /// Waiting to retry after a transient failure.
    Retrying,
    /// All bytes for this segment verified written.
    Completed,
    /// Stopped due to pause.
    Paused,
    /// Stopped due to cancel.
    Cancelled,
    /// Failed permanently.
    Failed,
}

/// Snapshot of one segment's progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentProgress {
    /// Zero-based segment identifier.
    pub id: usize,
    /// Start byte offset (inclusive).
    pub start: u64,
    /// End byte offset (inclusive), or `None` when total length is unknown.
    pub end: Option<u64>,
    /// Number of bytes written to disk for this segment.
    pub bytes_done: u64,
    /// Current state of the segment.
    pub state: SegmentState,
}

/// Snapshot of overall download progress emitted on the progress channel.
#[derive(Debug, Clone)]
pub struct ProgressEvent {
    /// Total bytes written across all segments so far.
    pub bytes_done: u64,
    /// Total file size in bytes, if known.
    pub total: Option<u64>,
    /// Smoothed (EMA) transfer rate in bytes per second.
    pub speed_bps: f64,
    /// Per-segment progress snapshots.
    pub segments: Vec<SegmentProgress>,
    /// Overall download status.
    pub status: DownloadStatus,
    /// Resolved output filename, once probing completes.
    pub filename: Option<String>,
    /// Final URL after HTTP redirects, once probing completes.
    pub final_url: Option<String>,
    /// Normalized `Content-Type` MIME type reported by the server, if any.
    pub content_type: Option<String>,
    /// Reason the download was restarted from scratch, if a resume attempt was discarded.
    pub restarted_reason: Option<String>,
}

impl ProgressEvent {
    /// Creates the initial probing event before metadata is known.
    #[must_use]
    pub fn initial() -> Self {
        Self {
            bytes_done: 0,
            total: None,
            speed_bps: 0.0,
            segments: Vec::new(),
            status: DownloadStatus::Probing,
            filename: None,
            final_url: None,
            content_type: None,
            restarted_reason: None,
        }
    }

    /// Count of segments currently in [`SegmentState::Active`] or [`SegmentState::Retrying`].
    #[must_use]
    pub fn active_connections(&self) -> usize {
        self.segments
            .iter()
            .filter(|s| matches!(s.state, SegmentState::Active | SegmentState::Retrying))
            .count()
    }
}

struct TrackerInner {
    bytes_done: u64,
    total: Option<u64>,
    filename: Option<String>,
    final_url: Option<String>,
    content_type: Option<String>,
    restarted_reason: Option<String>,
    status: DownloadStatus,
    segments: Vec<SegmentProgress>,
    speed_bps: f64,
    last_emit: Instant,
    last_bytes: u64,
}

/// Thread-safe tracker that aggregates per-segment updates and publishes throttled
/// [`ProgressEvent`] snapshots to a [`watch::Sender`].
#[derive(Clone)]
pub struct ProgressTracker {
    inner: Arc<Mutex<TrackerInner>>,
    tx: watch::Sender<ProgressEvent>,
}

impl ProgressTracker {
    /// Creates a new tracker and its initial [`watch::Receiver`].
    #[must_use]
    pub fn new() -> (Self, watch::Receiver<ProgressEvent>) {
        let initial = ProgressEvent::initial();
        let (tx, rx) = watch::channel(initial);
        let inner = TrackerInner {
            bytes_done: 0,
            total: None,
            filename: None,
            final_url: None,
            content_type: None,
            restarted_reason: None,
            status: DownloadStatus::Probing,
            segments: Vec::new(),
            speed_bps: 0.0,
            last_emit: Instant::now(),
            last_bytes: 0,
        };
        (
            Self {
                inner: Arc::new(Mutex::new(inner)),
                tx,
            },
            rx,
        )
    }

    /// Records probe metadata (`final_url` and `content_type`) discovered before transfer starts.
    pub fn set_probe_meta(&self, final_url: String, content_type: Option<String>) {
        let mut guard = self.lock_inner();
        guard.final_url = Some(final_url);
        guard.content_type = content_type;
    }

    /// Initializes the segment table and metadata once probing and planning complete.
    pub fn start_plan(&self, filename: String, plan: &DownloadPlan) {
        let event = {
            let mut guard = self.lock_inner();
            guard.filename = Some(filename);
            guard.status = DownloadStatus::Downloading;
            guard.last_emit = Instant::now();
            guard.last_bytes = 0;
            guard.bytes_done = 0;
            guard.speed_bps = 0.0;

            match plan {
                DownloadPlan::Segmented {
                    total_size,
                    segments,
                } => {
                    guard.total = Some(*total_size);
                    guard.segments = segments
                        .iter()
                        .map(|s| SegmentProgress {
                            id: s.id,
                            start: s.start,
                            end: Some(s.end),
                            bytes_done: 0,
                            state: SegmentState::Pending,
                        })
                        .collect();
                }
                DownloadPlan::Single { total_size, .. } => {
                    guard.total = *total_size;
                    guard.segments = vec![SegmentProgress {
                        id: 0,
                        start: 0,
                        end: total_size.and_then(|n| n.checked_sub(1)),
                        bytes_done: 0,
                        state: SegmentState::Pending,
                    }];
                }
            }
            snapshot(&guard)
        };
        let _ = self.tx.send(event);
    }

    /// Initializes the segment table and already-downloaded byte counts when resuming from a sidecar.
    pub fn start_from_sidecar(&self, filename: String, state: &SidecarState) {
        let event = {
            let mut guard = self.lock_inner();
            let initial_done = state.bytes_done();
            guard.filename = Some(filename);
            guard.status = DownloadStatus::Downloading;
            guard.total = state.total_size;
            guard.bytes_done = initial_done;
            guard.last_bytes = initial_done;
            guard.last_emit = Instant::now();
            guard.speed_bps = 0.0;
            guard.segments = state
                .segments
                .iter()
                .map(|s| SegmentProgress {
                    id: s.id,
                    start: s.start,
                    end: s.end,
                    bytes_done: s.bytes_done(),
                    state: if s.is_complete() {
                        SegmentState::Completed
                    } else {
                        SegmentState::Pending
                    },
                })
                .collect();
            snapshot(&guard)
        };
        let _ = self.tx.send(event);
    }

    /// Emits an immediate [`DownloadStatus::Restarted`] event and retains `reason` on subsequent
    /// snapshots so watch-channel consumers can always observe that a restart happened.
    pub fn emit_restarted(&self, reason: String) {
        let event = {
            let mut guard = self.lock_inner();
            guard.restarted_reason = Some(reason);
            guard.status = DownloadStatus::Restarted;
            guard.bytes_done = 0;
            guard.last_bytes = 0;
            guard.speed_bps = 0.0;
            guard.segments.clear();
            guard.last_emit = Instant::now();
            snapshot(&guard)
        };
        let _ = self.tx.send(event);
    }

    /// Records `delta` bytes written by `segment_id` and emits an event if the throttle interval elapsed.
    pub fn record_bytes(&self, segment_id: usize, delta: u64) {
        if delta == 0 {
            return;
        }
        let maybe_event = {
            let mut guard = self.lock_inner();
            guard.bytes_done = guard.bytes_done.saturating_add(delta);
            if let Some(seg) = guard.segments.get_mut(segment_id) {
                seg.bytes_done = seg.bytes_done.saturating_add(delta);
            }
            maybe_snapshot_throttled(&mut guard)
        };
        if let Some(event) = maybe_event {
            let _ = self.tx.send(event);
        }
    }

    /// Resets a segment's byte count (used when restarting a non-range single-connection stream).
    pub fn reset_segment_bytes(&self, segment_id: usize) {
        let mut guard = self.lock_inner();
        if let Some(seg) = guard.segments.get_mut(segment_id) {
            let prev = seg.bytes_done;
            seg.bytes_done = 0;
            guard.bytes_done = guard.bytes_done.saturating_sub(prev);
            guard.last_bytes = guard.bytes_done;
        }
    }

    /// Updates a segment's state and emits if throttled interval elapsed.
    pub fn set_segment_state(&self, segment_id: usize, state: SegmentState) {
        let maybe_event = {
            let mut guard = self.lock_inner();
            if let Some(seg) = guard.segments.get_mut(segment_id) {
                seg.state = state;
            }
            maybe_snapshot_throttled(&mut guard)
        };
        if let Some(event) = maybe_event {
            let _ = self.tx.send(event);
        }
    }

    /// Updates the victim segment's upper bound and appends a newly stolen segment.
    pub fn record_steal(
        &self,
        victim_id: usize,
        new_victim_end: Option<u64>,
        new_id: usize,
        new_start: u64,
        new_end: u64,
    ) {
        let maybe_event = {
            let mut guard = self.lock_inner();
            if let Some(victim) = guard.segments.get_mut(victim_id) {
                victim.end = new_victim_end;
            }
            if guard.segments.len() == new_id {
                guard.segments.push(SegmentProgress {
                    id: new_id,
                    start: new_start,
                    end: Some(new_end),
                    bytes_done: 0,
                    state: SegmentState::Active,
                });
            }
            maybe_snapshot_throttled(&mut guard)
        };
        if let Some(event) = maybe_event {
            let _ = self.tx.send(event);
        }
    }

    /// Sets the terminal or lifecycle download status and emits immediately.
    pub fn finish_status(&self, status: DownloadStatus) {
        let event = {
            let mut guard = self.lock_inner();
            guard.status = status;
            if status == DownloadStatus::Completed && guard.total.is_none() {
                guard.total = Some(guard.bytes_done);
            }
            update_speed(&mut guard, Instant::now());
            snapshot(&guard)
        };
        let _ = self.tx.send(event);
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, TrackerInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn maybe_snapshot_throttled(guard: &mut TrackerInner) -> Option<ProgressEvent> {
    let now = Instant::now();
    if now.duration_since(guard.last_emit) < EMIT_INTERVAL {
        return None;
    }
    update_speed(guard, now);
    Some(snapshot(guard))
}

fn update_speed(guard: &mut TrackerInner, now: Instant) {
    let dt = now.duration_since(guard.last_emit).as_secs_f64();
    if dt > 0.0 {
        let delta_bytes = guard.bytes_done.saturating_sub(guard.last_bytes);
        let instant_bps = delta_bytes as f64 / dt;
        if guard.speed_bps <= 0.0 {
            guard.speed_bps = instant_bps;
        } else {
            guard.speed_bps = EMA_ALPHA * instant_bps + (1.0 - EMA_ALPHA) * guard.speed_bps;
        }
        guard.last_emit = now;
        guard.last_bytes = guard.bytes_done;
    }
}

fn snapshot(guard: &TrackerInner) -> ProgressEvent {
    ProgressEvent {
        bytes_done: guard.bytes_done,
        total: guard.total,
        speed_bps: guard.speed_bps,
        segments: guard.segments.clone(),
        status: guard.status,
        filename: guard.filename.clone(),
        final_url: guard.final_url.clone(),
        content_type: guard.content_type.clone(),
        restarted_reason: guard.restarted_reason.clone(),
    }
}
