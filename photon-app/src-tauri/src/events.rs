//! Batched event delivery (~10 Hz max) and desktop notification helper.

use std::collections::HashMap;
use std::process::Command;

use photon_core::{CoreEvent, DownloadState, SegmentSnapshot};
use serde::{Deserialize, Serialize};

/// Coalesced progress snapshot for a single active download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    /// Download ID.
    pub id: String,
    /// Bytes written so far.
    pub bytes_done: u64,
    /// Total bytes, if known.
    pub total: Option<u64>,
    /// Smoothed speed in bytes per second.
    pub speed_bps: f64,
    /// Active connection count.
    pub active_connections: usize,
    /// Lifecycle status.
    pub status: DownloadState,
    /// Per-segment progress snapshots.
    pub segments: Vec<SegmentSnapshot>,
}

/// Batched payload emitted to the frontend at most ~10 times per second.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoreEventBatch {
    /// Coalesced latest progress snapshot per download ID.
    pub progress: Vec<ProgressSnapshot>,
    /// Discrete state-change events in arrival order.
    pub events: Vec<CoreEvent>,
}

/// Buffers `CoreEvent`s between flush ticks, coalescing repeated `DownloadProgress` updates per ID.
#[derive(Debug, Default)]
pub struct EventBatcher {
    progress_by_id: HashMap<String, ProgressSnapshot>,
    discrete: Vec<CoreEvent>,
}

impl EventBatcher {
    /// Creates an empty batcher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a [`CoreEvent`] into the pending batch.
    pub fn push(&mut self, event: CoreEvent) {
        match event {
            CoreEvent::DownloadProgress {
                id,
                bytes_done,
                total,
                speed_bps,
                active_connections,
                status,
                segments,
            } => {
                self.progress_by_id.insert(
                    id.clone(),
                    ProgressSnapshot {
                        id,
                        bytes_done,
                        total,
                        speed_bps,
                        active_connections,
                        status,
                        segments,
                    },
                );
            }
            CoreEvent::FocusRequested => {
                // Handled immediately by the window manager loop, not forwarded as a data event.
            }
            other => {
                self.discrete.push(other);
            }
        }
    }

    /// Returns `true` if no events are buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.progress_by_id.is_empty() && self.discrete.is_empty()
    }

    /// Drains the buffered events into a [`CoreEventBatch`], returning `None` if empty.
    pub fn take_batch(&mut self) -> Option<CoreEventBatch> {
        if self.is_empty() {
            return None;
        }
        let progress = self.progress_by_id.drain().map(|(_, v)| v).collect();
        let events = std::mem::take(&mut self.discrete);
        Some(CoreEventBatch { progress, events })
    }
}

/// Sends a non-blocking desktop notification via `notify-send` on Linux.
pub fn send_desktop_notification(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .arg("--app-name=Photon")
        .arg(title)
        .arg(body)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batcher_coalesces_progress_per_download_and_preserves_discrete_events() {
        let mut batcher = EventBatcher::new();
        assert!(batcher.is_empty());

        batcher.push(CoreEvent::DownloadProgress {
            id: "a".to_owned(),
            bytes_done: 100,
            total: Some(1000),
            speed_bps: 50.0,
            active_connections: 2,
            status: DownloadState::Downloading,
            segments: Vec::new(),
        });
        batcher.push(CoreEvent::DownloadProgress {
            id: "a".to_owned(),
            bytes_done: 400,
            total: Some(1000),
            speed_bps: 120.0,
            active_connections: 4,
            status: DownloadState::Downloading,
            segments: vec![SegmentSnapshot {
                id: 0,
                start: 0,
                end: Some(999),
                bytes_done: 400,
                state: "active".to_owned(),
            }],
        });
        batcher.push(CoreEvent::DownloadRemoved { id: "b".to_owned() });
        batcher.push(CoreEvent::FocusRequested);

        let batch = batcher.take_batch().expect("batch should be non-empty");
        assert_eq!(batch.progress.len(), 1);
        assert_eq!(batch.progress[0].id, "a");
        assert_eq!(batch.progress[0].bytes_done, 400);
        assert_eq!(batch.progress[0].segments.len(), 1);
        assert_eq!(batch.events.len(), 1);
        assert!(batcher.take_batch().is_none());
    }
}
