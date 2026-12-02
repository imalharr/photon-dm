//! Crash-safe sidecar state persistence, inspection, and periodic checkpointing.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::task::spawn_blocking;
use url::Url;

use crate::DownloadConfig;
use crate::coordinator::SegmentCoordinator;
use crate::error::DownloadError;
use crate::plan::DownloadPlan;
use crate::probe::ProbeResult;
use crate::writer::PartWriter;

/// Current on-disk sidecar schema version.
pub const SIDECAR_VERSION: u32 = 1;

/// Interval between periodic crash-safe checkpoints during active downloads.
pub const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);

/// Serializable snapshot of the download configuration recorded in the sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarConfig {
    /// Maximum concurrent connections configured for the download.
    pub max_connections: usize,
    /// Minimum byte size per segment configured for the download.
    pub min_segment_size: u64,
    /// User-Agent header sent for requests.
    pub user_agent: String,
    /// Extra HTTP headers `(name, value)` configured for requests.
    pub extra_headers: Vec<(String, String)>,
    /// Connect/read timeout in milliseconds.
    pub timeout_ms: u64,
}

impl From<&DownloadConfig> for SidecarConfig {
    fn from(config: &DownloadConfig) -> Self {
        Self {
            max_connections: config.max_connections,
            min_segment_size: config.min_segment_size,
            user_agent: config.user_agent.clone(),
            extra_headers: config.extra_headers.clone(),
            timeout_ms: config.timeout.as_millis().min(u128::from(u64::MAX)) as u64,
        }
    }
}

/// Persisted progress for a single download segment.
///
/// `written_up_to` is the exclusive byte offset up to which data has been written and
/// synced (`sync_data`) to the `.part` file. When no bytes have been written for this
/// segment yet, `written_up_to == start`. When a bounded segment `[start, end]` is
/// finished, `written_up_to == end + 1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarSegment {
    /// Zero-based segment identifier.
    pub id: usize,
    /// First byte offset (inclusive).
    pub start: u64,
    /// Last byte offset (inclusive), or `None` when total length is unknown.
    pub end: Option<u64>,
    /// Exclusive byte offset durably written to disk.
    pub written_up_to: u64,
}

impl SidecarSegment {
    /// Number of bytes durably written for this segment.
    #[must_use]
    pub fn bytes_done(&self) -> u64 {
        self.written_up_to.saturating_sub(self.start)
    }

    /// Total byte length of this segment, if bounded.
    #[must_use]
    pub fn len(&self) -> Option<u64> {
        self.end
            .map(|end| end.saturating_sub(self.start).saturating_add(1))
    }

    /// Returns `true` if this segment has a known length of zero.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }

    /// Returns `true` if all bytes in this bounded segment have been durably written.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.end.is_some_and(|end| self.written_up_to > end)
    }
}

/// Versioned JSON sidecar state stored at `<filename>.part.photon`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarState {
    /// Schema version (must equal [`SIDECAR_VERSION`]).
    pub version: u32,
    /// Original URL requested by the caller.
    pub url: String,
    /// Final URL after following HTTP redirects.
    pub final_url: String,
    /// Optional alternate mirror URLs configured for multi-mirror racing.
    #[serde(default)]
    pub mirror_urls: Vec<String>,
    /// Total file size in bytes, if known.
    pub total_size: Option<u64>,
    /// `ETag` validator reported by the server, if any.
    pub etag: Option<String>,
    /// `Last-Modified` validator reported by the server, if any.
    pub last_modified: Option<String>,
    /// Whether the server confirmed byte-range support.
    pub accept_ranges: bool,
    /// Per-segment durable progress.
    pub segments: Vec<SidecarSegment>,
    /// Configuration snapshot used when the download started.
    pub config: SidecarConfig,
    /// Creation timestamp in Unix epoch seconds.
    pub created_at: u64,
    /// Last checkpoint timestamp in Unix epoch seconds.
    pub updated_at: u64,
}

impl SidecarState {
    /// Creates an initial sidecar state for a newly planned download.
    #[must_use]
    pub fn new(
        url: String,
        probe: &ProbeResult,
        plan: &DownloadPlan,
        config: &DownloadConfig,
    ) -> Self {
        let now = unix_timestamp_secs();
        let (total_size, accept_ranges, segments) = match plan {
            DownloadPlan::Segmented {
                total_size,
                segments,
            } => (
                Some(*total_size),
                true,
                segments
                    .iter()
                    .map(|s| SidecarSegment {
                        id: s.id,
                        start: s.start,
                        end: Some(s.end),
                        written_up_to: s.start,
                    })
                    .collect(),
            ),
            DownloadPlan::Single {
                total_size,
                accept_ranges,
            } => (
                *total_size,
                *accept_ranges,
                vec![SidecarSegment {
                    id: 0,
                    start: 0,
                    end: total_size.and_then(|n| n.checked_sub(1)),
                    written_up_to: 0,
                }],
            ),
        };

        Self {
            version: SIDECAR_VERSION,
            url,
            final_url: probe.final_url.to_string(),
            mirror_urls: Vec::new(),
            total_size,
            etag: probe.etag.clone(),
            last_modified: probe.last_modified.clone(),
            accept_ranges,
            segments,
            config: SidecarConfig::from(config),
            created_at: now,
            updated_at: now,
        }
    }

    /// Total bytes durably written across all segments.
    #[must_use]
    pub fn bytes_done(&self) -> u64 {
        self.segments
            .iter()
            .fold(0u64, |acc, seg| acc.saturating_add(seg.bytes_done()))
    }

    /// Returns the `If-Range` validator value to send on resume requests.
    ///
    /// Prefers a strong `ETag` (not starting with `W/`), falling back to `Last-Modified`.
    #[must_use]
    pub fn if_range_validator(&self) -> Option<&str> {
        if let Some(etag) = self.etag.as_deref()
            && !etag.is_empty()
            && !etag.starts_with("W/")
        {
            return Some(etag);
        }
        self.last_modified.as_deref().filter(|lm| !lm.is_empty())
    }
}

/// Summary returned by [`crate::Downloader::inspect`] and [`inspect_part`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeInfo {
    /// Path to the `.part` file that was inspected.
    pub part_path: PathBuf,
    /// Expected path to the `.part.photon` sidecar file.
    pub sidecar_path: PathBuf,
    /// Whether the download can be resumed from the existing `.part` + sidecar.
    pub resumable: bool,
    /// Explanation when `resumable` is `false` (or informational note).
    pub reason: Option<String>,
    /// Original URL from the sidecar, if readable.
    pub url: Option<String>,
    /// Final URL from the sidecar, if readable.
    pub final_url: Option<String>,
    /// Total expected file size in bytes, if known.
    pub total_size: Option<u64>,
    /// Total bytes safely present on disk (clamped to the real `.part` file length).
    pub bytes_done: u64,
    /// `ETag` recorded in the sidecar, if any.
    pub etag: Option<String>,
    /// `Last-Modified` recorded in the sidecar, if any.
    pub last_modified: Option<String>,
    /// Per-segment progress (clamped to the real `.part` file length).
    pub segments: Vec<SidecarSegment>,
    /// Configuration snapshot recorded in the sidecar, if readable.
    pub config: Option<SidecarConfig>,
    /// `true` if the `.part` file on disk was shorter than the sidecar claimed.
    pub clamped_to_part_len: bool,
}

impl ResumeInfo {
    fn not_resumable(part_path: PathBuf, sidecar_path: PathBuf, reason: impl Into<String>) -> Self {
        Self {
            part_path,
            sidecar_path,
            resumable: false,
            reason: Some(reason.into()),
            url: None,
            final_url: None,
            total_size: None,
            bytes_done: 0,
            etag: None,
            last_modified: None,
            segments: Vec::new(),
            config: None,
            clamped_to_part_len: false,
        }
    }
}

/// Returns the sidecar path `<part_path>.photon` corresponding to a `.part` file.
#[must_use]
pub fn sidecar_path(part_path: &Path) -> PathBuf {
    let mut os = OsString::from(part_path.as_os_str());
    os.push(".photon");
    PathBuf::from(os)
}

/// Returns the final destination path by stripping the trailing `.part` suffix.
///
/// Returns `None` if `part_path` does not end with `.part` or has no filename.
#[must_use]
pub fn final_path_from_part(part_path: &Path) -> Option<PathBuf> {
    let file_name = part_path.file_name()?.to_str()?;
    let stripped = file_name.strip_suffix(".part")?;
    if stripped.is_empty() {
        return None;
    }
    Some(match part_path.parent() {
        Some(parent) => parent.join(stripped),
        None => PathBuf::from(stripped),
    })
}

/// Inspects a `.part` file and its `.part.photon` sidecar without modifying disk or making
/// network requests. Never panics on missing, corrupt, or unknown-version sidecars.
#[must_use]
pub fn inspect_part(part_path: impl AsRef<Path>) -> ResumeInfo {
    let part = part_path.as_ref().to_path_buf();
    let sc_path = sidecar_path(&part);

    let part_meta = match std::fs::metadata(&part) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => {
            return ResumeInfo::not_resumable(part, sc_path, "part path is not a regular file");
        }
        Err(err) => {
            return ResumeInfo::not_resumable(
                part,
                sc_path,
                format!("part file unavailable: {err}"),
            );
        }
    };

    let mut state = match load_sidecar(&sc_path) {
        Ok(state) => state,
        Err(reason) => return ResumeInfo::not_resumable(part, sc_path, reason),
    };

    let actual_len = part_meta.len();
    if let Some(total) = state.total_size
        && actual_len > total
    {
        return ResumeInfo {
            part_path: part,
            sidecar_path: sc_path,
            resumable: false,
            reason: Some(format!(
                "part file length ({actual_len}) exceeds expected total size ({total})"
            )),
            url: Some(state.url),
            final_url: Some(state.final_url),
            total_size: state.total_size,
            bytes_done: 0,
            etag: state.etag,
            last_modified: state.last_modified,
            segments: Vec::new(),
            config: Some(state.config),
            clamped_to_part_len: false,
        };
    }

    let clamped = clamp_segments_to_file_len(&mut state.segments, actual_len);
    let bytes_done = state.bytes_done();

    if !state.accept_ranges && bytes_done > 0 {
        return ResumeInfo {
            part_path: part,
            sidecar_path: sc_path,
            resumable: false,
            reason: Some("server does not support byte ranges".to_owned()),
            url: Some(state.url),
            final_url: Some(state.final_url),
            total_size: state.total_size,
            bytes_done,
            etag: state.etag,
            last_modified: state.last_modified,
            segments: state.segments,
            config: Some(state.config),
            clamped_to_part_len: clamped,
        };
    }

    ResumeInfo {
        part_path: part,
        sidecar_path: sc_path,
        resumable: true,
        reason: None,
        url: Some(state.url),
        final_url: Some(state.final_url),
        total_size: state.total_size,
        bytes_done,
        etag: state.etag,
        last_modified: state.last_modified,
        segments: state.segments,
        config: Some(state.config),
        clamped_to_part_len: clamped,
    }
}

/// Loads and validates a sidecar JSON file from disk.
pub(crate) fn load_sidecar(path: &Path) -> Result<SidecarState, String> {
    let raw = std::fs::read(path).map_err(|err| format!("sidecar unreadable: {err}"))?;

    let value: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|err| format!("corrupt sidecar JSON: {err}"))?;

    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "sidecar missing valid version field".to_owned())?;

    if version != u64::from(SIDECAR_VERSION) {
        return Err(format!(
            "unsupported sidecar version {version} (expected {SIDECAR_VERSION})"
        ));
    }

    let state: SidecarState =
        serde_json::from_value(value).map_err(|err| format!("invalid sidecar schema: {err}"))?;

    validate_sidecar_state(&state)?;
    Ok(state)
}

fn validate_sidecar_state(state: &SidecarState) -> Result<(), String> {
    if state.version != SIDECAR_VERSION {
        return Err(format!(
            "unsupported sidecar version {} (expected {SIDECAR_VERSION})",
            state.version
        ));
    }

    let parsed_url = Url::parse(&state.url).map_err(|err| format!("invalid sidecar URL: {err}"))?;
    if !matches!(parsed_url.scheme(), "http" | "https") {
        return Err(format!("unsupported URL scheme '{}'", parsed_url.scheme()));
    }

    let parsed_final =
        Url::parse(&state.final_url).map_err(|err| format!("invalid sidecar final_url: {err}"))?;
    if !matches!(parsed_final.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported final_url scheme '{}'",
            parsed_final.scheme()
        ));
    }

    if state.segments.is_empty() {
        return Err("sidecar has no segments".to_owned());
    }

    match state.total_size {
        Some(0) => {
            if state.segments.len() != 1
                || state.segments[0].start != 0
                || state.segments[0].written_up_to != 0
            {
                return Err("inconsistent segments for zero-byte file".to_owned());
            }
        }
        Some(total) => {
            let mut expected_start = 0u64;
            for (idx, seg) in state.segments.iter().enumerate() {
                if seg.id != idx {
                    return Err(format!(
                        "segment index mismatch: expected {idx}, got {}",
                        seg.id
                    ));
                }
                let Some(end) = seg.end else {
                    return Err(format!("segment {idx} missing end offset"));
                };
                if seg.start != expected_start || seg.start > end || end >= total {
                    return Err(format!(
                        "invalid segment {idx} bounds: {}..={end} (total {total})",
                        seg.start
                    ));
                }
                if seg.written_up_to < seg.start || seg.written_up_to > end + 1 {
                    return Err(format!(
                        "invalid segment {idx} written_up_to: {} outside {}..={}",
                        seg.written_up_to,
                        seg.start,
                        end + 1
                    ));
                }
                expected_start = end + 1;
            }
            if expected_start != total {
                return Err(format!(
                    "segments cover {expected_start} bytes, expected {total}"
                ));
            }
        }
        None => {
            if state.segments.len() != 1 {
                return Err("unknown-size download must have exactly one segment".to_owned());
            }
            let seg = &state.segments[0];
            if seg.id != 0 || seg.start != 0 || seg.end.is_some() {
                return Err("invalid segment bounds for unknown-size download".to_owned());
            }
        }
    }

    Ok(())
}

/// Clamps each segment's `written_up_to` so it never exceeds the actual `.part` file length
/// on disk (or its own segment bounds). Returns `true` if any segment was clamped.
pub(crate) fn clamp_segments_to_file_len(
    segments: &mut [SidecarSegment],
    actual_file_len: u64,
) -> bool {
    let mut clamped = false;
    for seg in segments {
        let max_by_bounds = seg.end.map_or(u64::MAX, |end| end.saturating_add(1));
        let mut target = seg.written_up_to.clamp(seg.start, max_by_bounds);
        if target > actual_file_len {
            target = actual_file_len.max(seg.start);
            clamped = true;
        }
        if target != seg.written_up_to {
            seg.written_up_to = target;
            clamped = true;
        }
    }
    clamped
}

/// Atomically writes `state` to `path`: write temp file -> fsync temp -> rename -> fsync dir.
pub(crate) fn write_sidecar_atomic_sync(
    path: &Path,
    state: &SidecarState,
) -> Result<(), DownloadError> {
    let encoded = serde_json::to_vec_pretty(state)
        .map_err(|err| DownloadError::Internal(format!("failed to serialize sidecar: {err}")))?;

    let mut tmp_os = OsString::from(path.as_os_str());
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    {
        let mut tmp_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)?;
        tmp_file.write_all(&encoded)?;
        tmp_file.sync_data()?;
    }

    std::fs::rename(&tmp_path, path)?;

    if let Some(parent) = path.parent() {
        let dir_path = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let dir = File::open(dir_path)?;
        dir.sync_all()?;
    }

    Ok(())
}

/// Removes the sidecar file and any leftover `.tmp` file, ignoring `NotFound`.
pub(crate) async fn remove_sidecar_files(path: &Path) -> Result<(), DownloadError> {
    let mut tmp_os = OsString::from(path.as_os_str());
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    for p in [path, tmp_path.as_path()] {
        match tokio::fs::remove_file(p).await {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(DownloadError::Io(err)),
        }
    }
    Ok(())
}

/// Thread-safe coordinator for recording segment write offsets and executing crash-safe
/// checkpoints (`.part` `sync_data` followed by atomic sidecar replacement).
#[derive(Clone)]
pub(crate) struct CheckpointTracker {
    sidecar_path: PathBuf,
    state: Arc<Mutex<SidecarState>>,
    written: Arc<Vec<AtomicU64>>,
    coordinator: Option<SegmentCoordinator>,
    last_persisted: Arc<Mutex<Vec<SidecarSegment>>>,
    checkpoint_lock: Arc<tokio::sync::Mutex<()>>,
}

impl CheckpointTracker {
    /// Creates a new tracker optionally backed by a dynamic [`SegmentCoordinator`].
    pub(crate) fn with_coordinator(
        sidecar_path: PathBuf,
        state: SidecarState,
        coordinator: Option<SegmentCoordinator>,
    ) -> Self {
        let initial_segments = state.segments.clone();
        let written: Vec<AtomicU64> = state
            .segments
            .iter()
            .map(|s| AtomicU64::new(s.written_up_to))
            .collect();
        Self {
            sidecar_path,
            state: Arc::new(Mutex::new(state)),
            written: Arc::new(written),
            coordinator,
            last_persisted: Arc::new(Mutex::new(initial_segments)),
            checkpoint_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Records the new exclusive written offset for `segment_id` after `write_at` completes.
    pub(crate) fn record_written_up_to(&self, segment_id: usize, offset: u64) {
        if let Some(slot) = self.written.get(segment_id) {
            slot.store(offset, Ordering::Release);
        }
    }

    fn snapshot_segments(&self) -> Vec<SidecarSegment> {
        if let Some(coord) = &self.coordinator {
            return coord.snapshot_sidecar_segments();
        }
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .segments
            .iter()
            .enumerate()
            .map(|(idx, seg)| {
                let mut cloned = seg.clone();
                if let Some(slot) = self.written.get(idx) {
                    cloned.written_up_to = slot.load(Ordering::Acquire);
                }
                cloned
            })
            .collect()
    }

    /// Persists a crash-safe checkpoint:
    /// 1. Acquire the checkpoint serialization lock.
    /// 2. Snapshot current segment bounds and `written_up_to` offsets.
    /// 3. If `!force` and no segment changed since the last checkpoint, do nothing.
    /// 4. Call `writer.sync_data().await` so every byte up to the snapshot is on disk.
    /// 5. Atomically write the updated sidecar JSON and fsync the directory.
    pub(crate) async fn checkpoint(
        &self,
        writer: &PartWriter,
        force: bool,
    ) -> Result<bool, DownloadError> {
        let _guard = self.checkpoint_lock.lock().await;

        let snapshot = self.snapshot_segments();

        if !force {
            let last = self
                .last_persisted
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if *last == snapshot {
                return Ok(false);
            }
        }

        // Durability invariant: sync .part data BEFORE advancing written_up_to in sidecar.
        writer.sync_data().await?;

        let updated_state = {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            guard.segments = snapshot.clone();
            guard.updated_at = unix_timestamp_secs();
            guard.clone()
        };

        let path = self.sidecar_path.clone();
        spawn_blocking(move || write_sidecar_atomic_sync(&path, &updated_state))
            .await
            .map_err(|err| {
                DownloadError::Internal(format!("sidecar write task failed: {err}"))
            })??;

        {
            let mut last = self
                .last_persisted
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            *last = snapshot;
        }

        Ok(true)
    }

    /// Deletes the sidecar and any temp file.
    pub(crate) async fn remove_sidecar(&self) -> Result<(), DownloadError> {
        remove_sidecar_files(&self.sidecar_path).await
    }
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn sample_state() -> SidecarState {
        SidecarState {
            version: SIDECAR_VERSION,
            url: "https://example.com/archive.bin".to_owned(),
            final_url: "https://cdn.example.com/archive.bin".to_owned(),
            mirror_urls: Vec::new(),
            total_size: Some(4000),
            etag: Some("\"abc123\"".to_owned()),
            last_modified: Some("Wed, 21 Oct 2015 07:28:00 GMT".to_owned()),
            accept_ranges: true,
            segments: vec![
                SidecarSegment {
                    id: 0,
                    start: 0,
                    end: Some(1999),
                    written_up_to: 1500,
                },
                SidecarSegment {
                    id: 1,
                    start: 2000,
                    end: Some(3999),
                    written_up_to: 3500,
                },
            ],
            config: SidecarConfig::from(&DownloadConfig::default()),
            created_at: 1_700_000_000,
            updated_at: 1_700_000_010,
        }
    }

    #[test]
    fn atomic_write_and_load_roundtrip() {
        let tmp = TempDir::new().expect("tempdir");
        let part = tmp.path().join("archive.bin.part");
        std::fs::write(&part, vec![0u8; 4000]).expect("write part");
        let sc = sidecar_path(&part);

        let state = sample_state();
        write_sidecar_atomic_sync(&sc, &state).expect("atomic write");
        let loaded = load_sidecar(&sc).expect("load sidecar");
        assert_eq!(loaded, state);

        let info = inspect_part(&part);
        assert!(info.resumable);
        assert_eq!(info.bytes_done, 3000);
        assert!(!info.clamped_to_part_len);
    }

    #[test]
    fn clamps_truncated_part_file_across_segments() {
        let tmp = TempDir::new().expect("tempdir");
        let part = tmp.path().join("archive.bin.part");
        // Actual file length is 1000, while sidecar claims seg0=1500 and seg1=3500.
        std::fs::write(&part, vec![0u8; 1000]).expect("write truncated part");
        let sc = sidecar_path(&part);

        write_sidecar_atomic_sync(&sc, &sample_state()).expect("write sidecar");

        let info = inspect_part(&part);
        assert!(info.resumable);
        assert!(info.clamped_to_part_len);
        assert_eq!(info.segments[0].written_up_to, 1000);
        assert_eq!(info.segments[1].written_up_to, 2000); // clamped back to segment start
        assert_eq!(info.bytes_done, 1000);
    }

    #[test]
    fn corrupt_or_unknown_version_sidecar_is_not_resumable() {
        let tmp = TempDir::new().expect("tempdir");
        let part = tmp.path().join("broken.bin.part");
        std::fs::write(&part, vec![0u8; 100]).expect("write part");
        let sc = sidecar_path(&part);

        // Garbage JSON
        std::fs::write(&sc, b"{not valid json").expect("write garbage");
        let info = inspect_part(&part);
        assert!(!info.resumable);
        assert!(info.reason.is_some());

        // Unknown version
        let mut future = sample_state();
        future.version = 999;
        std::fs::write(&sc, serde_json::to_vec(&future).expect("serialize"))
            .expect("write future version");
        let info = inspect_part(&part);
        assert!(!info.resumable);
        assert!(
            info.reason
                .as_deref()
                .is_some_and(|r| r.contains("unsupported sidecar version"))
        );
    }

    #[test]
    fn if_range_prefers_strong_etag_then_last_modified() {
        let mut state = sample_state();
        assert_eq!(state.if_range_validator(), Some("\"abc123\""));

        state.etag = Some("W/\"weak\"".to_owned());
        assert_eq!(
            state.if_range_validator(),
            Some("Wed, 21 Oct 2015 07:28:00 GMT")
        );

        state.last_modified = None;
        assert_eq!(state.if_range_validator(), None);
    }

    #[test]
    fn final_path_strips_part_suffix() {
        assert_eq!(
            final_path_from_part(Path::new("/tmp/foo.tar.gz.part")),
            Some(PathBuf::from("/tmp/foo.tar.gz"))
        );
        assert_eq!(final_path_from_part(Path::new("/tmp/foo.tar.gz")), None);
        assert_eq!(final_path_from_part(Path::new(".part")), None);
    }
}
