//! Async token-bucket speed limiter shared across segments and downloads.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, watch};

use crate::error::DownloadError;
use crate::segment::ControlSignal;

/// Minimum burst capacity in bytes when a positive rate limit is active.
const MIN_BURST_BYTES: f64 = 4096.0;

/// Maximum burst capacity in bytes (keeps short downloads accurate to the configured cap).
const MAX_BURST_BYTES: f64 = 65_536.0;

/// Burst window as a fraction of one second of throughput (50 ms).
const BURST_WINDOW_SECS: f64 = 0.05;

/// Maximum single sleep slice when waiting for another task's debt to clear.
const MAX_POLL_WAIT: Duration = Duration::from_millis(100);

struct BucketState {
    rate_bps: u64,
    burst: f64,
    tokens: f64,
    last_refill: Instant,
}

impl BucketState {
    fn new(rate_bps: u64) -> Self {
        Self {
            rate_bps,
            burst: compute_burst(rate_bps),
            tokens: 0.0,
            last_refill: Instant::now(),
        }
    }

    fn refill(&mut self, now: Instant) {
        if self.rate_bps == 0 {
            self.tokens = 0.0;
            self.last_refill = now;
            return;
        }
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * self.rate_bps as f64).min(self.burst);
            self.last_refill = now;
        }
    }
}

fn compute_burst(rate_bps: u64) -> f64 {
    if rate_bps == 0 {
        0.0
    } else {
        (rate_bps as f64 * BURST_WINDOW_SECS).clamp(MIN_BURST_BYTES, MAX_BURST_BYTES)
    }
}

struct SpeedLimiterInner {
    state: Mutex<BucketState>,
    notify: Notify,
}

/// Thread-safe async token-bucket rate limiter.
///
/// A rate of `0` bytes/sec means unlimited. The rate can be updated while downloads
/// are in progress via [`SpeedLimiter::set_rate`].
#[derive(Clone, Debug)]
pub struct SpeedLimiter {
    inner: Arc<SpeedLimiterInner>,
}

impl std::fmt::Debug for SpeedLimiterInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let rate = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rate_bps;
        f.debug_struct("SpeedLimiterInner")
            .field("rate_bps", &rate)
            .finish()
    }
}

impl SpeedLimiter {
    /// Creates a new limiter with the given cap in bytes per second (`0` = unlimited).
    #[must_use]
    pub fn new(rate_bps: u64) -> Self {
        Self {
            inner: Arc::new(SpeedLimiterInner {
                state: Mutex::new(BucketState::new(rate_bps)),
                notify: Notify::new(),
            }),
        }
    }

    /// Returns the currently configured speed cap in bytes per second (`0` = unlimited).
    #[must_use]
    pub fn rate(&self) -> u64 {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .rate_bps
    }

    /// Updates the speed cap in bytes per second (`0` = unlimited) and wakes any waiting tasks.
    pub fn set_rate(&self, rate_bps: u64) {
        {
            let mut guard = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            let now = Instant::now();
            guard.refill(now);
            guard.rate_bps = rate_bps;
            guard.burst = compute_burst(rate_bps);
            if rate_bps == 0 {
                guard.tokens = 0.0;
            } else {
                guard.tokens = guard.tokens.min(guard.burst);
            }
        }
        self.inner.notify.notify_waiters();
    }

    /// Waits until `bytes` of bandwidth budget are available, or until `ctrl_rx` signals stop.
    pub(crate) async fn acquire(
        &self,
        bytes: u64,
        ctrl_rx: &mut watch::Receiver<ControlSignal>,
    ) -> Result<(), DownloadError> {
        if bytes == 0 {
            return Ok(());
        }

        loop {
            if let Some(err) = check_ctrl(ctrl_rx) {
                return Err(err);
            }

            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let action = {
                let mut guard = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
                if guard.rate_bps == 0 {
                    AcquireAction::Ready
                } else {
                    let now = Instant::now();
                    guard.refill(now);
                    if guard.tokens >= 0.0 {
                        guard.tokens -= bytes as f64;
                        if guard.tokens >= 0.0 {
                            AcquireAction::Ready
                        } else {
                            let wait_secs = (-guard.tokens) / guard.rate_bps as f64;
                            AcquireAction::SleepReserved {
                                debt: -guard.tokens,
                                rate_bps: guard.rate_bps,
                                wait: Duration::from_secs_f64(wait_secs),
                            }
                        }
                    } else {
                        let wait_secs = (-guard.tokens) / guard.rate_bps as f64;
                        AcquireAction::WaitRetry(
                            Duration::from_secs_f64(wait_secs).min(MAX_POLL_WAIT),
                        )
                    }
                }
            };

            match action {
                AcquireAction::Ready => return Ok(()),
                AcquireAction::WaitRetry(delay) => {
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        () = &mut notified => {}
                        () = wait_ctrl_stop(ctrl_rx) => {
                            return Err(signal_err(*ctrl_rx.borrow()));
                        }
                    }
                }
                AcquireAction::SleepReserved {
                    mut debt,
                    mut rate_bps,
                    mut wait,
                } => {
                    let mut started = Instant::now();
                    let mut first = true;
                    loop {
                        let next_notified = self.inner.notify.notified();
                        tokio::pin!(next_notified);
                        if !first {
                            next_notified.as_mut().enable();
                            let current_rate = self.rate();
                            if current_rate == 0 {
                                return Ok(());
                            }
                            if current_rate != rate_bps {
                                let elapsed = started.elapsed().as_secs_f64();
                                debt = (debt - elapsed * rate_bps as f64).max(0.0);
                                if debt <= 0.0 {
                                    return Ok(());
                                }
                                rate_bps = current_rate;
                                started = Instant::now();
                                wait = Duration::from_secs_f64(debt / rate_bps as f64);
                            }
                        }
                        let woke_by_rate = if first {
                            first = false;
                            tokio::select! {
                                () = tokio::time::sleep(wait) => return Ok(()),
                                () = &mut notified => true,
                                () = wait_ctrl_stop(ctrl_rx) => {
                                    return Err(signal_err(*ctrl_rx.borrow()));
                                }
                            }
                        } else {
                            tokio::select! {
                                () = tokio::time::sleep(wait) => return Ok(()),
                                () = &mut next_notified => true,
                                () = wait_ctrl_stop(ctrl_rx) => {
                                    return Err(signal_err(*ctrl_rx.borrow()));
                                }
                            }
                        };
                        if woke_by_rate {
                            let new_rate = self.rate();
                            if new_rate == 0 {
                                return Ok(());
                            }
                            let elapsed = started.elapsed().as_secs_f64();
                            debt = (debt - elapsed * rate_bps as f64).max(0.0);
                            if debt <= 0.0 {
                                return Ok(());
                            }
                            rate_bps = new_rate;
                            started = Instant::now();
                            wait = Duration::from_secs_f64(debt / rate_bps as f64);
                        }
                    }
                }
            }
        }
    }
}

enum AcquireAction {
    Ready,
    WaitRetry(Duration),
    SleepReserved {
        debt: f64,
        rate_bps: u64,
        wait: Duration,
    },
}

/// Pairs a per-download limiter with an optional per-queue limiter and a shared global limiter.
#[derive(Clone, Debug)]
pub(crate) struct CompositeLimiter {
    download: SpeedLimiter,
    queue: Option<SpeedLimiter>,
    global: SpeedLimiter,
}

impl CompositeLimiter {
    #[must_use]
    pub(crate) fn with_queue(
        download: SpeedLimiter,
        queue: Option<SpeedLimiter>,
        global: SpeedLimiter,
    ) -> Self {
        Self {
            download,
            queue,
            global,
        }
    }

    pub(crate) async fn acquire(
        &self,
        bytes: u64,
        ctrl_rx: &mut watch::Receiver<ControlSignal>,
    ) -> Result<(), DownloadError> {
        self.download.acquire(bytes, ctrl_rx).await?;
        if let Some(queue) = &self.queue {
            queue.acquire(bytes, ctrl_rx).await?;
        }
        self.global.acquire(bytes, ctrl_rx).await?;
        Ok(())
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

    #[tokio::test]
    async fn unlimited_returns_immediately() {
        let limiter = SpeedLimiter::new(0);
        let (_tx, mut rx) = watch::channel(ControlSignal::Run);
        let start = Instant::now();
        limiter.acquire(10_000_000, &mut rx).await.expect("acquire");
        assert!(start.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn fixed_rate_paces_throughput() {
        let rate = 500_000u64; // 500 KB/s
        let limiter = SpeedLimiter::new(rate);
        let (_tx, mut rx) = watch::channel(ControlSignal::Run);
        let total = 250_000u64; // ~0.5s
        let chunk = 10_000u64;

        let start = Instant::now();
        let mut acquired = 0u64;
        while acquired < total {
            limiter.acquire(chunk, &mut rx).await.expect("acquire");
            acquired += chunk;
        }
        let elapsed = start.elapsed().as_secs_f64();
        let measured = total as f64 / elapsed;
        assert!(
            (rate as f64 * 0.80..=rate as f64 * 1.20).contains(&measured),
            "measured {measured:.0} B/s outside 20% of {rate} B/s (elapsed {elapsed:.3}s)"
        );
    }

    #[tokio::test]
    async fn set_rate_unlimited_wakes_sleeper_immediately() {
        let limiter = SpeedLimiter::new(100); // 100 B/s -> 1000 bytes would take 10s
        let (_tx, mut rx) = watch::channel(ControlSignal::Run);

        let l2 = limiter.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            l2.set_rate(0);
        });

        let start = Instant::now();
        limiter.acquire(1000, &mut rx).await.expect("acquire");
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "expected immediate wake on set_rate(0), took {:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn cancel_interrupts_sleeping_acquire() {
        let limiter = SpeedLimiter::new(100);
        let (tx, mut rx) = watch::channel(ControlSignal::Run);

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = tx.send(ControlSignal::Cancel);
        });

        let err = limiter.acquire(10_000, &mut rx).await.unwrap_err();
        assert!(matches!(err, DownloadError::Cancelled));
    }
}
