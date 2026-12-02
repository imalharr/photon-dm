//! Multi-mirror racing, health tracking, and automatic failover pool.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing::{debug, warn};
use url::Url;

/// Number of consecutive transient failures before a mirror is automatically dropped
/// (when at least one other healthy mirror remains).
const MAX_CONSECUTIVE_FAILURES: u32 = 3;

/// EMA smoothing factor for per-mirror throughput estimation.
const MIRROR_SPEED_EMA_ALPHA: f64 = 0.35;

#[derive(Debug, Clone)]
struct MirrorEntry {
    url: Url,
    is_primary: bool,
    in_flight: usize,
    bytes_transferred: u64,
    ema_bps: f64,
    has_speed_sample: bool,
    consecutive_failures: u32,
    dropped: bool,
}

#[derive(Debug)]
struct MirrorPoolInner {
    entries: Vec<MirrorEntry>,
}

/// Thread-safe pool of validated download mirrors that races healthy mirrors across
/// segments and automatically drops failing or stalled mirrors.
#[derive(Clone, Debug)]
pub(crate) struct MirrorPool {
    inner: Arc<Mutex<MirrorPoolInner>>,
}

/// RAII lease on a mirror slot that decrements `in_flight` on drop.
#[derive(Debug)]
pub(crate) struct MirrorLease {
    pool: MirrorPool,
    pub(crate) idx: usize,
    pub(crate) url: Url,
    pub(crate) is_primary: bool,
}

impl Drop for MirrorLease {
    fn drop(&mut self) {
        let mut guard = self.pool.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.entries.get_mut(self.idx) {
            entry.in_flight = entry.in_flight.saturating_sub(1);
        }
    }
}

impl MirrorPool {
    /// Creates a single-URL pool (standard non-mirrored download).
    #[must_use]
    pub(crate) fn single(primary: Url) -> Self {
        Self::new(primary, Vec::new())
    }

    /// Creates a pool with `primary` plus deduplicated `alternates`.
    #[must_use]
    pub(crate) fn new(primary: Url, alternates: Vec<Url>) -> Self {
        let mut entries = Vec::with_capacity(1 + alternates.len());
        entries.push(MirrorEntry {
            url: primary,
            is_primary: true,
            in_flight: 0,
            bytes_transferred: 0,
            ema_bps: 0.0,
            has_speed_sample: false,
            consecutive_failures: 0,
            dropped: false,
        });

        for alt in alternates {
            if !entries.iter().any(|e| e.url.as_str() == alt.as_str()) {
                entries.push(MirrorEntry {
                    url: alt,
                    is_primary: false,
                    in_flight: 0,
                    bytes_transferred: 0,
                    ema_bps: 0.0,
                    has_speed_sample: false,
                    consecutive_failures: 0,
                    dropped: false,
                });
            }
        }

        Self {
            inner: Arc::new(Mutex::new(MirrorPoolInner { entries })),
        }
    }

    /// Total number of mirrors in the pool (including dropped ones).
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .len()
    }

    /// Returns `true` if more than one mirror URL is configured.
    #[must_use]
    pub(crate) fn is_multi(&self) -> bool {
        self.len() > 1
    }

    /// Number of currently healthy (non-dropped) mirrors.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn healthy_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .iter()
            .filter(|e| !e.dropped)
            .count()
    }

    /// Acquires the best healthy mirror for a segment request.
    ///
    /// When `exclude_idx` is `Some(idx)` and another healthy mirror exists, avoids `idx`
    /// so retries and failovers immediately move to a different host.
    pub(crate) fn acquire_mirror(&self, exclude_idx: Option<usize>) -> Option<MirrorLease> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let healthy_indices: Vec<usize> = guard
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (!e.dropped).then_some(i))
            .collect();

        if healthy_indices.is_empty() {
            return None;
        }

        let candidates: Vec<usize> = if let Some(excl) = exclude_idx
            && healthy_indices.len() > 1
        {
            healthy_indices
                .iter()
                .copied()
                .filter(|&i| i != excl)
                .collect()
        } else {
            healthy_indices
        };

        // First, give any unsampled idle mirror a turn so all mirrors enter the race.
        let chosen_idx = if let Some(&idx) = candidates
            .iter()
            .find(|&&i| guard.entries[i].in_flight == 0 && !guard.entries[i].has_speed_sample)
        {
            idx
        } else {
            // Compute baseline speed for unsampled mirrors from sampled peers.
            let sampled_speeds: Vec<f64> = candidates
                .iter()
                .filter_map(|&i| {
                    let e = &guard.entries[i];
                    e.has_speed_sample.then_some(e.ema_bps)
                })
                .collect();
            let baseline_bps = if sampled_speeds.is_empty() {
                100_000.0
            } else {
                sampled_speeds.iter().sum::<f64>() / sampled_speeds.len() as f64
            };

            *candidates
                .iter()
                .max_by(|&&a, &&b| {
                    let ea = &guard.entries[a];
                    let eb = &guard.entries[b];
                    let speed_a = if ea.has_speed_sample {
                        ea.ema_bps.max(1.0)
                    } else {
                        baseline_bps.max(1.0)
                    };
                    let speed_b = if eb.has_speed_sample {
                        eb.ema_bps.max(1.0)
                    } else {
                        baseline_bps.max(1.0)
                    };
                    let score_a = speed_a / (ea.in_flight as f64 + 1.0);
                    let score_b = speed_b / (eb.in_flight as f64 + 1.0);
                    score_a.total_cmp(&score_b)
                })
                .expect("candidates is non-empty")
        };

        let entry = &mut guard.entries[chosen_idx];
        entry.in_flight += 1;
        let url = entry.url.clone();
        let is_primary = entry.is_primary;
        drop(guard);

        Some(MirrorLease {
            pool: self.clone(),
            idx: chosen_idx,
            url,
            is_primary,
        })
    }

    /// Records observed bytes transferred on mirror `idx` over `elapsed` to update its EMA speed.
    pub(crate) fn record_progress(&self, idx: usize, bytes: u64, elapsed: Duration) {
        if bytes == 0 {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.entries.get_mut(idx) {
            entry.bytes_transferred = entry.bytes_transferred.saturating_add(bytes);
            entry.consecutive_failures = 0;
            let dt = elapsed.as_secs_f64();
            if dt >= 0.05 {
                let instant_bps = bytes as f64 / dt;
                if !entry.has_speed_sample {
                    entry.ema_bps = instant_bps;
                    entry.has_speed_sample = true;
                } else {
                    entry.ema_bps = MIRROR_SPEED_EMA_ALPHA * instant_bps
                        + (1.0 - MIRROR_SPEED_EMA_ALPHA) * entry.ema_bps;
                }
            }
        }
    }

    /// Marks a successful transfer step on mirror `idx`, resetting its failure streak.
    pub(crate) fn record_success(&self, idx: usize) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.entries.get_mut(idx) {
            entry.consecutive_failures = 0;
        }
    }

    /// Records a failure on mirror `idx`.
    ///
    /// Returns `true` if another healthy mirror is available to fail over to immediately.
    /// Automatically drops mirror `idx` if `fatal` is true or its consecutive failure count
    /// reaches [`MAX_CONSECUTIVE_FAILURES`] and at least one other healthy mirror remains.
    pub(crate) fn record_failure(&self, idx: usize, fatal: bool, reason: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let healthy_other_exists = guard
            .entries
            .iter()
            .enumerate()
            .any(|(i, e)| i != idx && !e.dropped);

        if let Some(entry) = guard.entries.get_mut(idx) {
            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
            if healthy_other_exists
                && (fatal || entry.consecutive_failures >= MAX_CONSECUTIVE_FAILURES)
                && !entry.dropped
            {
                entry.dropped = true;
                warn!(
                    mirror = %entry.url,
                    failures = entry.consecutive_failures,
                    fatal,
                    reason,
                    "dropping failing mirror from pool"
                );
            } else if healthy_other_exists {
                debug!(
                    mirror = %entry.url,
                    failures = entry.consecutive_failures,
                    reason,
                    "mirror attempt failed; failing over to another healthy mirror"
                );
            }
        }

        healthy_other_exists
    }

    /// Returns whether mirror `idx` has been dropped.
    #[cfg(test)]
    pub(crate) fn is_dropped(&self, idx: usize) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .get(idx)
            .is_some_and(|e| e.dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).expect("valid url")
    }

    #[test]
    fn deduplicates_and_races_faster_mirror() {
        let pool = MirrorPool::new(
            url("https://m1.example/file.iso"),
            vec![
                url("https://m1.example/file.iso"),
                url("https://m2.example/file.iso"),
            ],
        );
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.healthy_count(), 2);

        // Both mirrors get initial turns when unsampled.
        let l1 = pool.acquire_mirror(None).expect("l1");
        let l2 = pool.acquire_mirror(None).expect("l2");
        assert_ne!(l1.idx, l2.idx);

        // Mirror 1 is 10x slower than mirror 2.
        pool.record_progress(0, 10_000, Duration::from_secs(1));
        pool.record_progress(1, 100_000, Duration::from_secs(1));
        drop(l1);
        drop(l2);

        // Next acquisition should prefer the faster mirror (idx 1).
        let fast = pool.acquire_mirror(None).expect("fast");
        assert_eq!(fast.idx, 1);
    }

    #[test]
    fn drops_failing_mirror_while_preserving_last_survivor() {
        let pool = MirrorPool::new(
            url("https://m1.example/file.iso"),
            vec![url("https://m2.example/file.iso")],
        );

        // Fatal error on m2 drops it immediately because m1 is healthy.
        assert!(pool.record_failure(1, true, "HTTP 404"));
        assert!(pool.is_dropped(1));
        assert_eq!(pool.healthy_count(), 1);

        // Failures on the last remaining mirror (m1) do NOT drop it (returns false = no failover).
        assert!(!pool.record_failure(0, true, "HTTP 500"));
        assert!(!pool.is_dropped(0));
        assert_eq!(pool.healthy_count(), 1);
    }

    #[test]
    fn drops_after_three_consecutive_transient_failures() {
        let pool = MirrorPool::new(
            url("https://m1.example/file.iso"),
            vec![url("https://m2.example/file.iso")],
        );

        assert!(pool.record_failure(0, false, "timeout 1"));
        assert!(!pool.is_dropped(0));
        assert!(pool.record_failure(0, false, "timeout 2"));
        assert!(!pool.is_dropped(0));
        assert!(pool.record_failure(0, false, "timeout 3"));
        assert!(pool.is_dropped(0));
        assert_eq!(pool.healthy_count(), 1);

        let lease = pool.acquire_mirror(None).expect("m2");
        assert_eq!(lease.idx, 1);
    }
}
