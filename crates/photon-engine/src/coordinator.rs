//! Dynamic segment coordinator for work-stealing, slow-connection handling, and adaptive host limits.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, watch};
use tracing::{debug, warn};

use crate::error::DownloadError;
use crate::progress::{ProgressTracker, SegmentState};
use crate::segment::ControlSignal;
use crate::sidecar::SidecarSegment;

/// Default duration a connection must stay far below median speed before it is considered slow.
pub const DEFAULT_SLOW_CONNECTION_THRESHOLD: Duration = Duration::from_secs(10);

/// Speed ratio below which a connection is considered far slower than the median (25%).
const SLOW_MEDIAN_RATIO: f64 = 0.25;

/// Minimum median throughput (bytes/sec) required before flagging slow connections.
const MIN_MEDIAN_FOR_SLOW_DETECTION_BPS: f64 = 1024.0;

/// EMA smoothing factor for per-segment speed sampling.
const SEGMENT_SPEED_EMA_ALPHA: f64 = 0.35;

/// Mutable byte bounds and write progress for a single dynamic segment.
///
/// Uses half-open interval `[start, end_exclusive)` so an empty (taken-over) segment
/// is cleanly represented as `start == end_exclusive` without underflow.
#[derive(Debug, Clone, Copy)]
struct SegmentBounds {
    start: u64,
    end_exclusive: u64,
    /// Exclusive offset of bytes already written or currently reserved for an in-flight `write_at`.
    reserved_up_to: u64,
    /// Exclusive offset of bytes confirmed written by `write_at` (used for crash-safe sidecars).
    written_up_to: u64,
    /// Optional earliest time this segment should be requested (e.g. from a server `Retry-After`).
    not_before: Option<Instant>,
}

/// Shared handle to a single dynamic segment whose upper bound can shrink atomically on steal.
#[derive(Debug)]
pub(crate) struct DynamicSegment {
    pub(crate) id: usize,
    pub(crate) start: u64,
    bounds: Mutex<SegmentBounds>,
    shrink_notify: Notify,
}

impl DynamicSegment {
    fn new(id: usize, start: u64, end_exclusive: u64, written_up_to: u64) -> Self {
        let clamped_written = written_up_to.clamp(start, end_exclusive);
        Self {
            id,
            start,
            bounds: Mutex::new(SegmentBounds {
                start,
                end_exclusive,
                reserved_up_to: clamped_written,
                written_up_to: clamped_written,
                not_before: None,
            }),
            shrink_notify: Notify::new(),
        }
    }

    /// Resolves as soon as this segment's `end_exclusive` has been shrunk to `<= current`.
    pub(crate) async fn wait_exhausted(&self, current: u64) {
        loop {
            let notified = self.shrink_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.current_end_exclusive() <= current {
                return;
            }
            notified.await;
        }
    }

    /// Takes and clears any `not_before` delay set by a previous `Retry-After` response.
    pub(crate) fn take_not_before(&self) -> Option<Instant> {
        self.bounds
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .not_before
            .take()
    }

    fn set_not_before(&self, deadline: Instant) {
        let mut g = self.bounds.lock().unwrap_or_else(|p| p.into_inner());
        g.not_before = Some(match g.not_before {
            Some(existing) => existing.max(deadline),
            None => deadline,
        });
    }

    /// Returns the current exclusive end offset.
    pub(crate) fn current_end_exclusive(&self) -> u64 {
        self.bounds
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .end_exclusive
    }

    /// Returns the current durably written exclusive offset.
    pub(crate) fn written_up_to(&self) -> u64 {
        self.bounds
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .written_up_to
    }

    /// Returns `(start, end_exclusive, written_up_to)`.
    fn snapshot(&self) -> (u64, u64, u64) {
        let g = self.bounds.lock().unwrap_or_else(|p| p.into_inner());
        (g.start, g.end_exclusive, g.written_up_to)
    }

    /// Remaining unwritten and unreserved bytes in this segment.
    fn remaining_unreserved(&self) -> u64 {
        let g = self.bounds.lock().unwrap_or_else(|p| p.into_inner());
        g.end_exclusive.saturating_sub(g.reserved_up_to)
    }

    /// Reserves up to `chunk_len` bytes starting at `current` before calling `write_at`.
    ///
    /// Returns the number of bytes allowed to write (`0` if `current >= end_exclusive`).
    /// Because thieves only steal above `reserved_up_to`, no in-flight write can ever overlap
    /// with a stolen range.
    pub(crate) fn reserve_chunk(&self, current: u64, chunk_len: u64) -> u64 {
        let mut g = self.bounds.lock().unwrap_or_else(|p| p.into_inner());
        if current >= g.end_exclusive || chunk_len == 0 {
            return 0;
        }
        let allowed = (g.end_exclusive - current).min(chunk_len);
        let new_reserved = current.saturating_add(allowed);
        if new_reserved > g.reserved_up_to {
            g.reserved_up_to = new_reserved;
        }
        allowed
    }

    /// Confirms that bytes up to `new_written_up_to` have been written via `write_at`.
    pub(crate) fn commit_written(&self, new_written_up_to: u64) {
        let mut g = self.bounds.lock().unwrap_or_else(|p| p.into_inner());
        let clamped = new_written_up_to.min(g.end_exclusive);
        if clamped > g.written_up_to {
            g.written_up_to = clamped;
        }
        if clamped > g.reserved_up_to {
            g.reserved_up_to = clamped;
        }
    }

    /// Resets `reserved_up_to` back to `written_up_to` (called if a worker retries or retires
    /// after a write error or aborted in-flight operation).
    pub(crate) fn rollback_uncommitted(&self) {
        let mut g = self.bounds.lock().unwrap_or_else(|p| p.into_inner());
        g.reserved_up_to = g.written_up_to;
    }

    /// Attempts to steal the upper half (or entire remaining range when `full_takeover` is allowed
    /// and remaining is small) from this segment atomically.
    ///
    /// Returns `Some((new_start, old_end_exclusive, new_victim_end_inclusive_or_none))` on success.
    fn try_steal(&self, min_remaining_to_split: u64, allow_full_takeover: bool) -> Option<StealOp> {
        let mut g = self.bounds.lock().unwrap_or_else(|p| p.into_inner());
        let remaining = g.end_exclusive.saturating_sub(g.reserved_up_to);
        if remaining == 0 {
            return None;
        }

        let steal_len = if remaining >= min_remaining_to_split {
            remaining / 2
        } else if allow_full_takeover {
            remaining
        } else {
            return None;
        };

        if steal_len == 0 {
            return None;
        }

        let old_end_excl = g.end_exclusive;
        let new_start = old_end_excl - steal_len;
        g.end_exclusive = new_start;

        let new_victim_end = if g.end_exclusive > g.start {
            Some(g.end_exclusive - 1)
        } else {
            None
        };
        drop(g);
        self.shrink_notify.notify_waiters();

        Some(StealOp {
            new_start,
            new_end_exclusive: old_end_excl,
            new_victim_end,
        })
    }
}

struct StealOp {
    new_start: u64,
    new_end_exclusive: u64,
    new_victim_end: Option<u64>,
}

#[derive(Debug, Clone)]
enum WorkStatus {
    Queued,
    Active {
        started_at: Instant,
        start_written: u64,
        last_sample_time: Instant,
        last_sample_bytes: u64,
        speed_ema_bps: f64,
        has_sample: bool,
        slow_since: Option<Instant>,
    },
    Completed,
}

struct CoordinatorInner {
    segments: Vec<Arc<DynamicSegment>>,
    statuses: Vec<WorkStatus>,
    pending: VecDeque<usize>,
    total_size: u64,
    min_segment_size: u64,
    slow_threshold: Duration,
    live_workers: usize,
    current_limit: usize,
    limit_was_reduced: bool,
    last_peer_median_bps: f64,
    completed_speeds: Vec<f64>,
}

fn median_f64(mut vals: Vec<f64>) -> f64 {
    vals.sort_by(f64::total_cmp);
    let mid = vals.len() / 2;
    if vals.len().is_multiple_of(2) {
        (vals[mid - 1] + vals[mid]) / 2.0
    } else {
        vals[mid]
    }
}

impl CoordinatorInner {
    fn all_completed(&self) -> bool {
        self.pending.is_empty()
            && self
                .statuses
                .iter()
                .all(|s| matches!(s, WorkStatus::Completed))
    }

    fn update_slow_detection_locked(&mut self, now: Instant) -> bool {
        // First sample current speeds of all active segments.
        let mut active_speeds: Vec<(usize, f64)> = Vec::new();

        for (id, status) in self.statuses.iter_mut().enumerate() {
            if let WorkStatus::Active {
                last_sample_time,
                last_sample_bytes,
                speed_ema_bps,
                has_sample,
                ..
            } = status
            {
                let dt = now.duration_since(*last_sample_time).as_secs_f64();
                if dt >= 0.4 {
                    let current_written = self.segments[id].written_up_to();
                    let delta = current_written.saturating_sub(*last_sample_bytes);
                    let instant_bps = delta as f64 / dt;
                    if !*has_sample {
                        *speed_ema_bps = instant_bps;
                        *has_sample = true;
                    } else {
                        *speed_ema_bps = SEGMENT_SPEED_EMA_ALPHA * instant_bps
                            + (1.0 - SEGMENT_SPEED_EMA_ALPHA) * *speed_ema_bps;
                    }
                    *last_sample_time = now;
                    *last_sample_bytes = current_written;
                }
                if *has_sample {
                    active_speeds.push((id, *speed_ema_bps));
                }
            }
        }

        // Compute median speed when >= 2 active segments have samples; otherwise fall back to
        // retained peer median or completed peer speeds so a lone slow straggler is still
        // detected even when faster peers finished before the first 400ms sample window.
        let median_bps = if active_speeds.len() >= 2 {
            let med = median_f64(active_speeds.iter().map(|&(_, s)| s).collect());
            if med > self.last_peer_median_bps * 0.5 || self.last_peer_median_bps == 0.0 {
                self.last_peer_median_bps = med;
            }
            med
        } else if self.last_peer_median_bps > 0.0 {
            self.last_peer_median_bps
        } else if !self.completed_speeds.is_empty() {
            let med = median_f64(self.completed_speeds.clone());
            self.last_peer_median_bps = med;
            med
        } else {
            0.0
        };

        if median_bps < MIN_MEDIAN_FOR_SLOW_DETECTION_BPS {
            return false;
        }

        let slow_cutoff = median_bps * SLOW_MEDIAN_RATIO;
        let mut newly_chronically_slow = false;

        for (id, status) in self.statuses.iter_mut().enumerate() {
            if let WorkStatus::Active {
                speed_ema_bps,
                has_sample,
                slow_since,
                ..
            } = status
            {
                if !*has_sample {
                    continue;
                }
                if *speed_ema_bps < slow_cutoff && self.segments[id].remaining_unreserved() > 0 {
                    let was_chronic =
                        slow_since.is_some_and(|t| now.duration_since(t) >= self.slow_threshold);
                    let since = *slow_since.get_or_insert(now);
                    let is_chronic = now.duration_since(since) >= self.slow_threshold;
                    if !was_chronic && is_chronic {
                        newly_chronically_slow = true;
                    }
                } else {
                    *slow_since = None;
                }
            }
        }

        newly_chronically_slow
    }

    fn try_claim_work_locked(&mut self, now: Instant, tracker: &ProgressTracker) -> ClaimResult {
        if self.all_completed() {
            return ClaimResult::AllDone;
        }

        // If concurrency was reduced while this worker was idle, retire it cleanly instead
        // of opening another doomed request against a rate-limited host.
        if self.live_workers > self.current_limit {
            self.live_workers -= 1;
            return ClaimResult::AllDone;
        }

        // 1. Pull from pending queue first.
        while let Some(seg_id) = self.pending.pop_front() {
            let seg = Arc::clone(&self.segments[seg_id]);
            let (_, end_excl, written) = seg.snapshot();
            if written >= end_excl {
                self.statuses[seg_id] = WorkStatus::Completed;
                continue;
            }
            self.statuses[seg_id] = WorkStatus::Active {
                started_at: now,
                start_written: written,
                last_sample_time: now,
                last_sample_bytes: written,
                speed_ema_bps: 0.0,
                has_sample: false,
                slow_since: None,
            };
            return ClaimResult::Work(seg);
        }

        if self.all_completed() {
            return ClaimResult::AllDone;
        }

        // Refresh slow detection before deciding whom to steal from.
        self.update_slow_detection_locked(now);

        // 2. Prioritize chronically slow active segments (slow for >= slow_threshold).
        //    Take over the entire unreserved remainder in one shot so we do not wait another
        //    full slow_threshold per halving; if the taken-over range is large, other idle
        //    workers can immediately split it via standard work-stealing.
        let slow_victim = self
            .statuses
            .iter()
            .enumerate()
            .filter_map(|(id, st)| match st {
                WorkStatus::Active {
                    slow_since: Some(since),
                    ..
                } if now.duration_since(*since) >= self.slow_threshold => {
                    let rem = self.segments[id].remaining_unreserved();
                    (rem > 0).then_some((id, rem))
                }
                _ => None,
            })
            .max_by_key(|&(_, rem)| rem);

        if let Some((victim_id, _)) = slow_victim
            && let Some(op) = self.segments[victim_id].try_steal(u64::MAX, true)
        {
            let new_seg = self.register_stolen_segment(victim_id, op, now, tracker, true);
            return ClaimResult::Work(new_seg);
        }

        // 3. Standard work-stealing: pick the active segment with the most remaining bytes,
        //    only if remainder >= 2 * min_segment_size.
        let min_normal_split = self.min_segment_size.saturating_mul(2);
        let best_victim = self
            .statuses
            .iter()
            .enumerate()
            .filter_map(|(id, st)| match st {
                WorkStatus::Active { .. } => {
                    let rem = self.segments[id].remaining_unreserved();
                    (rem >= min_normal_split).then_some((id, rem))
                }
                _ => None,
            })
            .max_by_key(|&(_, rem)| rem);

        if let Some((victim_id, _)) = best_victim
            && let Some(op) = self.segments[victim_id].try_steal(min_normal_split, false)
        {
            let new_seg = self.register_stolen_segment(victim_id, op, now, tracker, false);
            return ClaimResult::Work(new_seg);
        }

        // 4. Active segments remain, none currently stealable; wait for completion, new pending
        //    work, or a slow connection crossing the slow threshold.
        ClaimResult::Wait
    }

    fn register_stolen_segment(
        &mut self,
        victim_id: usize,
        op: StealOp,
        now: Instant,
        tracker: &ProgressTracker,
        from_slow: bool,
    ) -> Arc<DynamicSegment> {
        let new_id = self.segments.len();
        let new_seg = Arc::new(DynamicSegment::new(
            new_id,
            op.new_start,
            op.new_end_exclusive,
            op.new_start,
        ));
        self.segments.push(Arc::clone(&new_seg));
        self.statuses.push(WorkStatus::Active {
            started_at: now,
            start_written: op.new_start,
            last_sample_time: now,
            last_sample_bytes: op.new_start,
            speed_ema_bps: 0.0,
            has_sample: false,
            slow_since: None,
        });

        // Reset slow_since on the victim so we do not immediately double-takeover on the same tick.
        if let Some(WorkStatus::Active { slow_since, .. }) = self.statuses.get_mut(victim_id) {
            *slow_since = None;
        }

        let new_end_incl = op.new_end_exclusive - 1;
        tracker.record_steal(
            victim_id,
            op.new_victim_end,
            new_id,
            op.new_start,
            new_end_incl,
        );

        debug!(
            victim = victim_id,
            new_segment = new_id,
            new_start = op.new_start,
            new_end = new_end_incl,
            from_slow,
            "stole upper half of segment"
        );

        new_seg
    }
}

enum ClaimResult {
    Work(Arc<DynamicSegment>),
    Wait,
    AllDone,
}

/// Coordinates dynamic segments, work-stealing, slow-connection handling, and adaptive host limits.
#[derive(Clone)]
pub(crate) struct SegmentCoordinator {
    inner: Arc<Mutex<CoordinatorInner>>,
    work_notify: Arc<Notify>,
}

impl SegmentCoordinator {
    /// Creates a new coordinator initialized from `initial_segments`.
    pub(crate) fn new(
        initial_segments: Vec<SidecarSegment>,
        total_size: u64,
        min_segment_size: u64,
        initial_workers: usize,
        slow_threshold: Duration,
    ) -> Result<Self, DownloadError> {
        let mut segments = Vec::with_capacity(initial_segments.len());
        let mut statuses = Vec::with_capacity(initial_segments.len());
        let mut pending = VecDeque::with_capacity(initial_segments.len());

        for seg in initial_segments {
            let Some(end_incl) = seg.end else {
                return Err(DownloadError::Internal(format!(
                    "segmented download missing end offset for segment {}",
                    seg.id
                )));
            };
            let end_excl = end_incl.saturating_add(1);
            let dyn_seg = Arc::new(DynamicSegment::new(
                seg.id,
                seg.start,
                end_excl,
                seg.written_up_to,
            ));
            let is_done = seg.written_up_to >= end_excl;
            segments.push(dyn_seg);
            if is_done {
                statuses.push(WorkStatus::Completed);
            } else {
                statuses.push(WorkStatus::Queued);
                pending.push_back(seg.id);
            }
        }

        let workers = initial_workers.max(1);
        Ok(Self {
            inner: Arc::new(Mutex::new(CoordinatorInner {
                segments,
                statuses,
                pending,
                total_size,
                min_segment_size: min_segment_size.max(1),
                slow_threshold,
                live_workers: workers,
                current_limit: workers,
                limit_was_reduced: false,
                last_peer_median_bps: 0.0,
                completed_speeds: Vec::new(),
            })),
            work_notify: Arc::new(Notify::new()),
        })
    }

    /// Claims the next pending or stolen segment for a worker, or waits until work appears or
    /// all segments are complete.
    pub(crate) async fn next_work(
        &self,
        tracker: &ProgressTracker,
        ctrl_rx: &mut watch::Receiver<ControlSignal>,
    ) -> Result<Option<Arc<DynamicSegment>>, DownloadError> {
        loop {
            if let Some(err) = check_ctrl(ctrl_rx) {
                return Err(err);
            }

            let notified = self.work_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let claim = {
                let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                guard.try_claim_work_locked(Instant::now(), tracker)
            };

            match claim {
                ClaimResult::Work(seg) => return Ok(Some(seg)),
                ClaimResult::AllDone => return Ok(None),
                ClaimResult::Wait => {
                    tokio::select! {
                        () = &mut notified => {}
                        () = tokio::time::sleep(Duration::from_millis(250)) => {}
                        () = wait_ctrl_stop(ctrl_rx) => {
                            return Err(signal_err(*ctrl_rx.borrow()));
                        }
                    }
                }
            }
        }
    }

    /// Marks `seg_id` completed, records its throughput sample for slow-peer detection,
    /// and wakes waiting workers if all segments are now finished.
    pub(crate) fn mark_completed(&self, seg_id: usize) {
        let now = Instant::now();
        let should_notify = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(WorkStatus::Active {
                started_at,
                start_written,
                ..
            }) = guard.statuses.get(seg_id).cloned()
            {
                let written = guard.segments[seg_id].written_up_to();
                let bytes = written.saturating_sub(start_written);
                let dt = now.duration_since(started_at).as_secs_f64();
                if bytes > 0 && dt > 0.0001 {
                    let avg_bps = bytes as f64 / dt;
                    guard.completed_speeds.push(avg_bps);
                    let med = median_f64(guard.completed_speeds.clone());
                    if guard.last_peer_median_bps == 0.0 || med > guard.last_peer_median_bps * 0.5 {
                        guard.last_peer_median_bps = med;
                    }
                }
            }
            if let Some(slot) = guard.statuses.get_mut(seg_id) {
                *slot = WorkStatus::Completed;
            }
            guard.all_completed()
        };
        if should_notify {
            self.work_notify.notify_waiters();
        }
    }

    /// Called when a worker receives a connection-limit signal (HTTP 429/503, connection refused,
    /// or connection reset).
    ///
    /// If `live_workers > 1`, retires this worker (decrementing `live_workers` and lowering
    /// `current_limit`), requeues `seg_id` if incomplete, wakes any idle workers, and returns `true`.
    /// If already down to 1 worker, returns `false` so the worker retries with backoff instead.
    pub(crate) fn try_retire_on_limit(
        &self,
        seg_id: usize,
        retry_after: Option<Duration>,
        tracker: &ProgressTracker,
    ) -> bool {
        let retired = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if guard.live_workers <= 1 {
                false
            } else {
                let active_others = guard
                    .statuses
                    .iter()
                    .enumerate()
                    .filter(|&(id, st)| id != seg_id && matches!(st, WorkStatus::Active { .. }))
                    .count();
                guard.live_workers -= 1;
                let target_limit = if active_others > 0 {
                    guard.live_workers.min(active_others).max(1)
                } else {
                    guard.live_workers.max(1)
                };
                guard.current_limit = guard.current_limit.min(target_limit).max(1);
                guard.limit_was_reduced = true;

                let seg = Arc::clone(&guard.segments[seg_id]);
                seg.rollback_uncommitted();
                if let Some(delay) = retry_after
                    && !delay.is_zero()
                {
                    seg.set_not_before(Instant::now() + delay);
                }
                let (_, end_excl, written) = seg.snapshot();
                if written < end_excl {
                    guard.statuses[seg_id] = WorkStatus::Queued;
                    guard.pending.push_front(seg_id);
                    tracker.set_segment_state(seg_id, SegmentState::Pending);
                } else {
                    guard.statuses[seg_id] = WorkStatus::Completed;
                    tracker.set_segment_state(seg_id, SegmentState::Completed);
                }

                warn!(
                    segment = seg_id,
                    new_limit = guard.current_limit,
                    "host rejected connection; reducing active connections and requeuing segment"
                );
                true
            }
        };

        if retired {
            self.work_notify.notify_waiters();
        }
        retired
    }

    /// Periodic tick (~1s) to sample active segment speeds and detect chronically slow connections.
    pub(crate) fn tick_slow_detection(&self) {
        let newly_slow = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.update_slow_detection_locked(Instant::now())
        };
        if newly_slow {
            self.work_notify.notify_waiters();
        }
    }

    /// Wakes all waiting workers (for example when a sibling fails fatally).
    pub(crate) fn notify_all(&self) {
        self.work_notify.notify_waiters();
    }

    /// Returns the learned host connection limit if concurrency was reduced during this transfer.
    pub(crate) fn learned_limit(&self) -> Option<usize> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.limit_was_reduced.then_some(guard.current_limit)
    }

    /// Produces a consistent, contiguous, sorted `Vec<SidecarSegment>` snapshot for checkpointing.
    ///
    /// Empty taken-over segments (`start == end_exclusive`) are omitted, and remaining segments
    /// are sorted by `start` and re-indexed `0..n` so the sidecar always satisfies schema
    /// contiguity invariants.
    pub(crate) fn snapshot_sidecar_segments(&self) -> Vec<SidecarSegment> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut raw: Vec<(u64, u64, u64)> = guard
            .segments
            .iter()
            .map(|s| s.snapshot())
            .filter(|&(start, end_excl, _)| start < end_excl)
            .collect();
        drop(guard);

        raw.sort_by_key(|&(start, _, _)| start);
        raw.into_iter()
            .enumerate()
            .map(|(idx, (start, end_excl, written))| SidecarSegment {
                id: idx,
                start,
                end: Some(end_excl - 1),
                written_up_to: written.clamp(start, end_excl),
            })
            .collect()
    }

    /// Verifies that every byte in `0..total_size` was written cleanly across all segments.
    pub(crate) fn verify_complete(&self) -> Result<u64, DownloadError> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let total_size = guard.total_size;
        let mut total_written = 0u64;

        for seg in &guard.segments {
            let (start, end_excl, written) = seg.snapshot();
            if written != end_excl {
                return Err(DownloadError::UnexpectedByteCount {
                    segment_id: seg.id,
                    expected: end_excl.saturating_sub(start),
                    actual: written.saturating_sub(start),
                });
            }
            total_written = total_written.saturating_add(written.saturating_sub(start));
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
}

fn check_ctrl(ctrl_rx: &watch::Receiver<ControlSignal>) -> Option<DownloadError> {
    match *ctrl_rx.borrow() {
        ControlSignal::Run => None,
        sig => Some(signal_err(sig)),
    }
}

async fn wait_ctrl_stop(ctrl_rx: &mut watch::Receiver<ControlSignal>) {
    while *ctrl_rx.borrow() == ControlSignal::Run {
        if ctrl_rx.changed().await.is_err() {
            return;
        }
    }
}

fn signal_err(sig: ControlSignal) -> DownloadError {
    match sig {
        ControlSignal::Pause => DownloadError::Paused,
        ControlSignal::Cancel => DownloadError::Cancelled,
        ControlSignal::Abort => {
            DownloadError::Internal("aborted due to sibling failure".to_owned())
        }
        ControlSignal::Run => DownloadError::Internal("unexpected run signal".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_segments(total: u64, count: usize) -> Vec<SidecarSegment> {
        let base = total / count as u64;
        let rem = total % count as u64;
        let mut off = 0;
        (0..count)
            .map(|id| {
                let len = base + u64::from((id as u64) < rem);
                let start = off;
                let end = start + len - 1;
                off = end + 1;
                SidecarSegment {
                    id,
                    start,
                    end: Some(end),
                    written_up_to: start,
                }
            })
            .collect()
    }

    #[tokio::test]
    async fn work_stealing_splits_upper_half_and_preserves_contiguity() {
        let total = 8 * 1024 * 1024;
        let min_seg = 1024 * 1024;
        let coord = SegmentCoordinator::new(
            make_segments(total, 2),
            total,
            min_seg,
            2,
            Duration::from_secs(10),
        )
        .expect("coord");
        let (tracker, _rx) = ProgressTracker::new();
        let (_tx, mut ctrl_rx) = watch::channel(ControlSignal::Run);

        // Claim initial 2 segments: [0..4MiB) and [4MiB..8MiB).
        let s0 = coord
            .next_work(&tracker, &mut ctrl_rx)
            .await
            .expect("s0")
            .expect("some");
        let s1 = coord
            .next_work(&tracker, &mut ctrl_rx)
            .await
            .expect("s1")
            .expect("some");

        // Finish s1 completely.
        let s1_len = s1.current_end_exclusive() - s1.start;
        assert_eq!(s1.reserve_chunk(s1.start, s1_len), s1_len);
        s1.commit_written(s1.start + s1_len);
        coord.mark_completed(s1.id);

        // s0 has 4 MiB remaining (>= 2 * 1 MiB) -> s1's worker steals upper half [2MiB..4MiB).
        let s2 = coord
            .next_work(&tracker, &mut ctrl_rx)
            .await
            .expect("s2")
            .expect("stolen");
        assert_eq!(s2.start, 2 * 1024 * 1024);
        assert_eq!(s2.current_end_exclusive(), 4 * 1024 * 1024);
        assert_eq!(s0.current_end_exclusive(), 2 * 1024 * 1024);

        // Sidecar snapshot must be sorted and cover 0..total with zero gaps or overlaps.
        let snap = coord.snapshot_sidecar_segments();
        assert_eq!(snap.len(), 3);
        let mut expected = 0u64;
        for (idx, seg) in snap.iter().enumerate() {
            assert_eq!(seg.id, idx);
            assert_eq!(seg.start, expected);
            let end = seg.end.expect("end");
            expected = end + 1;
        }
        assert_eq!(expected, total);
    }

    #[tokio::test]
    async fn retire_on_limit_reduces_down_to_one_and_requeues() {
        let total = 4 * 1024 * 1024;
        let coord = SegmentCoordinator::new(
            make_segments(total, 4),
            total,
            1024 * 1024,
            4,
            Duration::from_secs(10),
        )
        .expect("coord");
        let (tracker, _rx) = ProgressTracker::new();
        let (_tx, mut ctrl_rx) = watch::channel(ControlSignal::Run);

        let s0 = coord
            .next_work(&tracker, &mut ctrl_rx)
            .await
            .unwrap()
            .unwrap();
        let s1 = coord
            .next_work(&tracker, &mut ctrl_rx)
            .await
            .unwrap()
            .unwrap();
        let s2 = coord
            .next_work(&tracker, &mut ctrl_rx)
            .await
            .unwrap()
            .unwrap();
        let s3 = coord
            .next_work(&tracker, &mut ctrl_rx)
            .await
            .unwrap()
            .unwrap();

        assert!(coord.try_retire_on_limit(s3.id, None, &tracker));
        assert_eq!(coord.learned_limit(), Some(3));
        assert!(coord.try_retire_on_limit(s2.id, None, &tracker));
        assert_eq!(coord.learned_limit(), Some(2));
        assert!(coord.try_retire_on_limit(s1.id, None, &tracker));
        assert_eq!(coord.learned_limit(), Some(1));
        // Last worker must NOT retire.
        assert!(!coord.try_retire_on_limit(s0.id, None, &tracker));
        assert_eq!(coord.learned_limit(), Some(1));
    }
}
