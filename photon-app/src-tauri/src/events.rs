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
    /// Smoothed upload speed in bytes per second (populated for BitTorrent).
    #[serde(default)]
    pub upload_speed_bps: f64,
    /// Cumulative uploaded bytes (populated for BitTorrent).
    #[serde(default)]
    pub uploaded_bytes: u64,
}

/// Batched payload emitted to the frontend at most ~10 times per second.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoreEventBatch {
    /// Coalesced latest progress snapshot per download ID.
    pub progress: Vec<ProgressSnapshot>,
    /// Discrete state-change events in arrival order.
    pub events: Vec<CoreEvent>,
    /// Set to `true` when the broadcast receiver lagged and the UI should perform a full refresh.
    #[serde(default)]
    pub resync: bool,
}

/// Buffers `CoreEvent`s between flush ticks, coalescing repeated `DownloadProgress` updates per ID.
#[derive(Debug, Default)]
pub struct EventBatcher {
    progress_by_id: HashMap<String, ProgressSnapshot>,
    discrete: Vec<CoreEvent>,
    resync_required: bool,
}

impl EventBatcher {
    /// Creates an empty batcher.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Flags that the next emitted batch must instruct the frontend to resync full state.
    pub fn mark_resync(&mut self) {
        self.resync_required = true;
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
                upload_speed_bps,
                uploaded_bytes,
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
                        upload_speed_bps,
                        uploaded_bytes,
                    },
                );
            }
            CoreEvent::FocusRequested => {
                // Handled immediately by the window manager loop, not forwarded as a data event.
            }
            CoreEvent::DownloadRemoved { id } => {
                self.progress_by_id.remove(&id);
                self.discrete.push(CoreEvent::DownloadRemoved { id });
            }
            CoreEvent::DownloadUpdated { download } => {
                if !matches!(
                    download.status,
                    DownloadState::Downloading | DownloadState::Probing | DownloadState::Seeding
                ) {
                    self.progress_by_id.remove(&download.id);
                }
                self.discrete.push(CoreEvent::DownloadUpdated { download });
            }
            other => {
                self.discrete.push(other);
            }
        }
    }

    /// Returns `true` if no events or resync flags are buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.progress_by_id.is_empty() && self.discrete.is_empty() && !self.resync_required
    }

    /// Drains the buffered events into a [`CoreEventBatch`], returning `None` if empty.
    pub fn take_batch(&mut self) -> Option<CoreEventBatch> {
        if self.is_empty() {
            return None;
        }
        let progress = self.progress_by_id.drain().map(|(_, v)| v).collect();
        let events = std::mem::take(&mut self.discrete);
        let resync = std::mem::take(&mut self.resync_required);
        Some(CoreEventBatch {
            progress,
            events,
            resync,
        })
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
            upload_speed_bps: 0.0,
            uploaded_bytes: 0,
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
            upload_speed_bps: 256.0,
            uploaded_bytes: 2048,
        });
        batcher.push(CoreEvent::DownloadRemoved { id: "b".to_owned() });
        batcher.push(CoreEvent::FocusRequested);

        let batch = batcher.take_batch().expect("batch should be non-empty");
        assert_eq!(batch.progress.len(), 1);
        assert_eq!(batch.progress[0].id, "a");
        assert_eq!(batch.progress[0].bytes_done, 400);
        assert_eq!(batch.progress[0].segments.len(), 1);
        assert_eq!(batch.progress[0].upload_speed_bps, 256.0);
        assert_eq!(batch.progress[0].uploaded_bytes, 2048);
        assert_eq!(batch.events.len(), 1);
        assert!(!batch.resync);
        assert!(batcher.take_batch().is_none());
    }

    #[test]
    fn batcher_drops_stale_progress_when_download_completes_or_is_removed() {
        use photon_core::{Category, DownloadRecord, SeedRatioPolicy};
        use std::path::PathBuf;

        let mut batcher = EventBatcher::new();
        batcher.push(CoreEvent::DownloadProgress {
            id: "dl-1".to_owned(),
            bytes_done: 900,
            total: Some(1000),
            speed_bps: 5000.0,
            active_connections: 4,
            status: DownloadState::Downloading,
            segments: Vec::new(),
            upload_speed_bps: 0.0,
            uploaded_bytes: 0,
        });
        batcher.push(CoreEvent::DownloadProgress {
            id: "dl-2".to_owned(),
            bytes_done: 500,
            total: Some(1000),
            speed_bps: 2000.0,
            active_connections: 2,
            status: DownloadState::Downloading,
            segments: Vec::new(),
            upload_speed_bps: 0.0,
            uploaded_bytes: 0,
        });

        batcher.push(CoreEvent::DownloadUpdated {
            download: DownloadRecord {
                id: "dl-1".to_owned(),
                url: "https://example.com/a.bin".to_owned(),
                final_url: None,
                filename: Some("a.bin".to_owned()),
                dir: PathBuf::from("/tmp"),
                size: Some(1000),
                bytes_done: 1000,
                status: DownloadState::Completed,
                error: None,
                created_at: 1,
                finished_at: Some(2),
                queue_id: "default".to_owned(),
                category: Category::Other,
                referrer: None,
                cookies_ref: None,
                had_cookies: false,
                headers: Vec::new(),
                user_agent: None,
                checksum_expected: None,
                checksum_actual: None,
                priority: 0,
                position: 0,
                file_missing: false,
                mirror_urls: Vec::new(),
                ytdlp_format: None,
                torrent_only_files: None,
                torrent_upload_limit: None,
                torrent_seed_policy: SeedRatioPolicy::Default,
                uploaded_bytes: 0,
                speed_limit: None,
            },
        });
        batcher.push(CoreEvent::DownloadRemoved {
            id: "dl-2".to_owned(),
        });
        batcher.mark_resync();

        let batch = batcher.take_batch().expect("batch");
        assert!(batch.progress.is_empty());
        assert_eq!(batch.events.len(), 2);
        assert!(batch.resync);
    }

    #[test]
    fn batcher_preserves_seeding_progress_and_forwards_routing_rule_events() {
        use photon_core::{Category, DownloadRecord, RoutingRule, SeedRatioPolicy};
        use std::path::PathBuf;

        let mut batcher = EventBatcher::new();
        batcher.push(CoreEvent::DownloadProgress {
            id: "tor-1".to_owned(),
            bytes_done: 1000,
            total: Some(1000),
            speed_bps: 0.0,
            active_connections: 3,
            status: DownloadState::Seeding,
            segments: Vec::new(),
            upload_speed_bps: 1024.0,
            uploaded_bytes: 5120,
        });
        batcher.push(CoreEvent::DownloadUpdated {
            download: DownloadRecord {
                id: "tor-1".to_owned(),
                url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
                final_url: None,
                filename: Some("ubuntu.iso".to_owned()),
                dir: PathBuf::from("/tmp"),
                size: Some(1000),
                bytes_done: 1000,
                status: DownloadState::Seeding,
                error: None,
                created_at: 1,
                finished_at: Some(2),
                queue_id: "default".to_owned(),
                category: Category::Other,
                referrer: None,
                cookies_ref: None,
                had_cookies: false,
                headers: Vec::new(),
                user_agent: None,
                checksum_expected: None,
                checksum_actual: None,
                priority: 0,
                position: 0,
                file_missing: false,
                mirror_urls: Vec::new(),
                ytdlp_format: None,
                torrent_only_files: None,
                torrent_upload_limit: Some(100_000),
                torrent_seed_policy: SeedRatioPolicy::Ratio { value: 2.0 },
                uploaded_bytes: 5120,
                speed_limit: None,
            },
        });
        batcher.push(CoreEvent::RoutingRuleUpdated {
            rule: RoutingRule {
                id: "rule-1".to_owned(),
                name: "ISOs".to_owned(),
                enabled: true,
                priority: 10,
                domain_pattern: None,
                filename_pattern: Some("*.iso".to_owned()),
                target_dir: Some(PathBuf::from("/tmp/isos")),
                target_queue_id: None,
                speed_limit_bps: None,
                created_at: 100,
            },
        });
        batcher.push(CoreEvent::RoutingRuleRemoved {
            id: "rule-2".to_owned(),
        });

        let batch = batcher.take_batch().expect("batch");
        assert_eq!(batch.progress.len(), 1);
        assert_eq!(batch.progress[0].status, DownloadState::Seeding);
        assert_eq!(batch.progress[0].upload_speed_bps, 1024.0);
        assert_eq!(batch.progress[0].uploaded_bytes, 5120);
        assert_eq!(batch.events.len(), 3);
    }
}
