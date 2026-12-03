//! BitTorrent (`.torrent` file and `magnet:` URI) support powered by `librqbit`,
//! including loopback HTTP Range streaming for native video players (`mpv`, `vlc`).

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use librqbit::api::TorrentIdOrHash;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ListenerOptions, ManagedTorrent, Session,
    SessionOptions, TorrentStatsState,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::OnceCell;
use tracing::{info, warn};

use crate::models::SeedRatioPolicy;

/// Local HTTP stream details for playing a video inside a torrent in `mpv` / `vlc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentStreamInfo {
    /// Loopback HTTP URL (`http://127.0.0.1:<port>/stream/<id>/<file_id>`).
    pub url: String,
    /// Relative filename of the chosen video file inside the torrent.
    pub filename: String,
    /// File length in bytes.
    pub size: u64,
}

/// Single file entry reported by [`TorrentEngine::preview`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentFileEntry {
    /// Zero-based file index within the torrent.
    pub file_id: usize,
    /// Relative file path inside the torrent.
    pub path: String,
    /// File length in bytes.
    pub size: u64,
}

/// Metadata preview for a `.torrent` file or `magnet:` URI before downloading starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentMetadataPreview {
    /// Trimmed source URI or path.
    pub source: String,
    /// Hex-encoded BitTorrent v1 info-hash.
    pub info_hash: String,
    /// Torrent display name.
    pub name: String,
    /// Total byte size across all files in the torrent.
    pub total_size: u64,
    /// List of files inside the torrent.
    pub files: Vec<TorrentFileEntry>,
}

/// Per-file download progress and selection status inside a managed torrent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentFileProgress {
    /// Zero-based file index.
    pub file_id: usize,
    /// Relative file path inside the torrent.
    pub path: String,
    /// File length in bytes.
    pub size: u64,
    /// Bytes downloaded so far for this file.
    pub bytes_done: u64,
    /// Whether this file is selected for download.
    pub selected: bool,
}

/// Combined file progress, upload stats, and seeding configuration for a torrent download.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TorrentDetails {
    /// Photon download ID.
    pub id: String,
    /// Hex-encoded info-hash, when resolved.
    pub info_hash: Option<String>,
    /// Per-file progress and selection state.
    pub files: Vec<TorrentFileProgress>,
    /// Cumulative uploaded bytes across active and paused sessions.
    pub uploaded_bytes: u64,
    /// Current upload speed in bytes/sec.
    pub upload_speed_bps: u64,
    /// Current upload-to-download ratio.
    pub seed_ratio: f64,
    /// Per-torrent upload limit (`None` = follow global, `Some(0)` = unlimited, `Some(bps)` = cap).
    pub upload_limit_bps: Option<u64>,
    /// Configured per-torrent seeding policy.
    pub seed_policy: SeedRatioPolicy,
    /// Effective target seeding ratio (`None` = unlimited, `Some(0.0)` = disabled).
    pub effective_seed_ratio: Option<f64>,
    /// Whether the download is currently in the `Seeding` state.
    pub seeding: bool,
}

/// Runtime snapshot of an active torrent handle managed by [`TorrentEngine`].
#[derive(Debug, Clone)]
pub struct TorrentRuntimeSnapshot {
    /// `librqbit` session-local torrent ID.
    pub torrent_id: usize,
    /// Resolved output folder on disk.
    pub output_folder: PathBuf,
    /// Resolved torrent name.
    pub name: Option<String>,
    /// Hex-encoded info-hash.
    pub info_hash: String,
    /// Total selected bytes to download.
    pub total_bytes: u64,
    /// Downloaded bytes so far.
    pub progress_bytes: u64,
    /// Cumulative uploaded bytes (persisted base + hot-restart accumulated + current live).
    pub uploaded_bytes: u64,
    /// Instantaneous download speed in bytes/sec.
    pub download_speed_bps: u64,
    /// Instantaneous upload speed in bytes/sec.
    pub upload_speed_bps: u64,
    /// Number of live connected peers.
    pub live_peers: usize,
    /// Whether all selected pieces have finished downloading.
    pub finished: bool,
    /// Whether `librqbit` is currently checking/initializing files on disk.
    pub is_initializing: bool,
    /// Fatal error string reported by `librqbit`, if any.
    pub error: Option<String>,
}

const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "webm", "avi", "mov", "m4v", "ts", "flv", "wmv", "ogv",
];

const PREVIEW_TIMEOUT: Duration = Duration::from_secs(30);

/// Returns `true` if `source` is a `magnet:` URI, a local `.torrent` path,
/// a `file://` `.torrent` URI, or an HTTP(S) URL whose path ends with `.torrent`.
#[must_use]
pub fn is_torrent_source(source: &str) -> bool {
    let s = source.trim();
    if s.len() >= 7 && s[..7].eq_ignore_ascii_case("magnet:") {
        return true;
    }
    if extract_local_torrent_path(s).is_some() {
        return true;
    }
    if let Ok(parsed) = url::Url::parse(s)
        && matches!(parsed.scheme(), "http" | "https")
        && parsed.path().to_ascii_lowercase().ends_with(".torrent")
    {
        return true;
    }
    false
}

/// Returns `true` if a filename or MIME type indicates a `.torrent` file.
#[must_use]
pub fn is_torrent_metadata(filename: Option<&str>, mime_type: Option<&str>) -> bool {
    if let Some(name) = filename
        && name.trim().to_ascii_lowercase().ends_with(".torrent")
    {
        return true;
    }
    if let Some(mime) = mime_type
        && mime
            .split(';')
            .next()
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/x-bittorrent"))
    {
        return true;
    }
    false
}

/// Extracts a local `.torrent` filesystem path from either a raw path or `file://` URI.
#[must_use]
pub fn extract_local_torrent_path(source: &str) -> Option<PathBuf> {
    let s = source.trim();
    if s.starts_with("file://")
        && let Ok(parsed) = url::Url::parse(s)
        && let Ok(path) = parsed.to_file_path()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
    {
        return Some(path);
    }
    let path = Path::new(s);
    if !s.contains("://")
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
    {
        return Some(path.to_path_buf());
    }
    None
}

/// Extracts the `dn=` display name from a `magnet:` URI, if present.
#[must_use]
pub fn extract_magnet_display_name(magnet: &str) -> Option<String> {
    let parsed = url::Url::parse(magnet.trim()).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case("magnet") {
        return None;
    }
    for (k, v) in parsed.query_pairs() {
        if k.eq_ignore_ascii_case("dn") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    for (k, v) in parsed.query_pairs() {
        if k.eq_ignore_ascii_case("xt") {
            let trimmed = v.trim();
            if let Some(hash) = trimmed.rsplit(':').next()
                && !hash.is_empty()
            {
                return Some(format!("magnet-{hash}"));
            }
        }
    }
    Some("magnet-download".to_owned())
}

/// Derives a clean display name from a `magnet:` URI or `.torrent` path/URL.
#[must_use]
pub fn torrent_display_name(source: &str) -> Option<String> {
    let s = source.trim();
    if s.len() >= 7 && s[..7].eq_ignore_ascii_case("magnet:") {
        return extract_magnet_display_name(s);
    }
    if let Some(path) = extract_local_torrent_path(s) {
        return path
            .file_stem()
            .and_then(|st| st.to_str())
            .map(ToOwned::to_owned);
    }
    if let Ok(parsed) = url::Url::parse(s)
        && let Some(seg) = parsed.path_segments().and_then(|mut it| it.next_back())
        && !seg.is_empty()
    {
        return Some(seg.trim_end_matches(".torrent").to_owned());
    }
    None
}

/// Minimum non-zero BitTorrent download cap in bytes/sec (16 KiB/s) so `governor`'s
/// per-second burst capacity can always satisfy standard 16 KiB BitTorrent piece blocks.
const MIN_TORRENT_DOWNLOAD_BPS: u64 = 16_384;

/// Minimum non-zero BitTorrent upload cap in bytes/sec (16 KiB/s) for `governor` compatibility.
const MIN_TORRENT_UPLOAD_BPS: u64 = 16_384;

fn to_torrent_download_bps(bytes_per_sec: u64) -> Option<NonZeroU32> {
    if bytes_per_sec == 0 {
        return None;
    }
    let clamped = bytes_per_sec.clamp(MIN_TORRENT_DOWNLOAD_BPS, u64::from(u32::MAX));
    NonZeroU32::new(clamped as u32)
}

fn to_torrent_upload_bps(bytes_per_sec: u64) -> Option<NonZeroU32> {
    if bytes_per_sec == 0 {
        return None;
    }
    let clamped = bytes_per_sec.clamp(MIN_TORRENT_UPLOAD_BPS, u64::from(u32::MAX));
    NonZeroU32::new(clamped as u32)
}

#[derive(Clone)]
struct ActiveTorrentEntry {
    torrent_id: usize,
    handle: Arc<ManagedTorrent>,
    source: String,
    output_dir: PathBuf,
    download_bps: Option<u64>,
    upload_bps: Option<u64>,
    base_uploaded_bytes: u64,
    accumulated_uploaded_bytes: u64,
}

type HandleMap = Arc<Mutex<HashMap<String, ActiveTorrentEntry>>>;

/// Lazily initialized shared `librqbit` session and loopback HTTP Range stream server.
pub struct TorrentEngine {
    default_dir: PathBuf,
    global_download_bps: AtomicU64,
    global_upload_bps: AtomicU64,
    session: OnceCell<Arc<Session>>,
    stream_addr: OnceCell<SocketAddr>,
    handles: HandleMap,
}

impl TorrentEngine {
    /// Creates a lazy torrent engine (no network sockets opened until a torrent starts).
    #[must_use]
    pub fn new(default_dir: PathBuf, initial_speed_limit: u64) -> Self {
        Self::with_limits(default_dir, initial_speed_limit, 0)
    }

    /// Creates a lazy torrent engine with both initial download and upload global limits.
    #[must_use]
    pub fn with_limits(
        default_dir: PathBuf,
        initial_download_bps: u64,
        initial_upload_bps: u64,
    ) -> Self {
        Self {
            default_dir,
            global_download_bps: AtomicU64::new(initial_download_bps),
            global_upload_bps: AtomicU64::new(initial_upload_bps),
            session: OnceCell::new(),
            stream_addr: OnceCell::new(),
            handles: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns the default base directory used for BitTorrent downloads (`<downloads_dir>/Torrents`).
    #[must_use]
    pub fn default_dir(&self) -> &Path {
        &self.default_dir
    }

    /// Updates the global BitTorrent download speed cap (`0` = unlimited).
    /// Takes effect immediately on an active session and is persisted for lazy startup.
    pub fn set_global_speed_limit(&self, bytes_per_sec: u64) {
        self.global_download_bps
            .store(bytes_per_sec, Ordering::Relaxed);
        if let Some(session) = self.session.get() {
            session
                .ratelimits
                .set_download_bps(to_torrent_download_bps(bytes_per_sec));
        }
    }

    /// Returns the currently configured BitTorrent global download speed cap in bytes/sec (`0` = unlimited).
    #[must_use]
    pub fn global_speed_limit(&self) -> u64 {
        self.global_download_bps.load(Ordering::Relaxed)
    }

    /// Updates the global BitTorrent upload speed cap (`0` = unlimited).
    /// Takes effect immediately on an active session and is persisted for lazy startup.
    pub fn set_global_upload_limit(&self, bytes_per_sec: u64) {
        self.global_upload_bps
            .store(bytes_per_sec, Ordering::Relaxed);
        if let Some(session) = self.session.get() {
            session
                .ratelimits
                .set_upload_bps(to_torrent_upload_bps(bytes_per_sec));
        }
    }

    /// Returns the currently configured BitTorrent global upload speed cap in bytes/sec (`0` = unlimited).
    #[must_use]
    pub fn global_upload_limit(&self) -> u64 {
        self.global_upload_bps.load(Ordering::Relaxed)
    }

    /// Returns the BitTorrent peer listener address once the session has initialized.
    #[must_use]
    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.session.get().and_then(|s| s.listen_addr())
    }

    async fn session(&self) -> Result<Arc<Session>, String> {
        let dir = self.default_dir.clone();
        let initial_dl = self.global_download_bps.load(Ordering::Relaxed);
        let initial_ul = self.global_upload_bps.load(Ordering::Relaxed);
        let session = self
            .session
            .get_or_try_init(|| async move {
                let _ = std::fs::create_dir_all(&dir);
                let opts = SessionOptions {
                    fastresume: true,
                    persistence: None,
                    listen: Some(ListenerOptions::default()),
                    ratelimits: LimitsConfig {
                        download_bps: to_torrent_download_bps(initial_dl),
                        upload_bps: to_torrent_upload_bps(initial_ul),
                    },
                    ..Default::default()
                };
                info!(
                    dir = %dir.display(),
                    download_bps = initial_dl,
                    upload_bps = initial_ul,
                    "initializing librqbit BitTorrent session"
                );
                match Session::new_with_opts(dir.clone(), opts).await {
                    Ok(s) => Ok(s),
                    Err(_) => {
                        let fallback_opts = SessionOptions {
                            fastresume: true,
                            persistence: None,
                            listen: Some(ListenerOptions {
                                listen_addr: SocketAddr::from(([0, 0, 0, 0], 0)),
                                ipv4_only: true,
                                ..Default::default()
                            }),
                            ratelimits: LimitsConfig {
                                download_bps: to_torrent_download_bps(initial_dl),
                                upload_bps: to_torrent_upload_bps(initial_ul),
                            },
                            ..Default::default()
                        };
                        Session::new_with_opts(dir, fallback_opts)
                            .await
                            .map_err(|err| {
                                format!("failed to initialize BitTorrent session: {err}")
                            })
                    }
                }
            })
            .await
            .cloned()?;
        // Sync in case the user changed limits while the session was initializing.
        let latest_dl = self.global_download_bps.load(Ordering::Relaxed);
        let latest_ul = self.global_upload_bps.load(Ordering::Relaxed);
        session
            .ratelimits
            .set_download_bps(to_torrent_download_bps(latest_dl));
        session
            .ratelimits
            .set_upload_bps(to_torrent_upload_bps(latest_ul));
        Ok(session)
    }

    async fn ensure_stream_server(&self) -> Result<SocketAddr, String> {
        let handles = Arc::clone(&self.handles);
        self.stream_addr
            .get_or_try_init(|| async move {
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(|err| format!("failed to bind local stream server: {err}"))?;
                let addr = listener
                    .local_addr()
                    .map_err(|err| format!("failed to inspect stream server address: {err}"))?;
                info!(addr = %addr, "started loopback HTTP Range torrent stream server");
                tokio::spawn(async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        let handles_ref = Arc::clone(&handles);
                        tokio::spawn(async move {
                            let _ = serve_stream_connection(stream, handles_ref).await;
                        });
                    }
                });
                Ok(addr)
            })
            .await
            .copied()
    }

    /// Previews metadata and file list for a `.torrent` file, URL, or `magnet:` URI without adding it to the session.
    pub async fn preview(&self, source: &str) -> Result<TorrentMetadataPreview, String> {
        self.preview_with_peers(source, None).await
    }

    /// Previews torrent metadata with optional explicit initial peers (useful for deterministic local magnet tests).
    pub async fn preview_with_peers(
        &self,
        source: &str,
        initial_peers: Option<Vec<SocketAddr>>,
    ) -> Result<TorrentMetadataPreview, String> {
        let trimmed = source.trim();
        if !is_torrent_source(trimmed) {
            return Err(format!("not a valid torrent or magnet source: '{trimmed}'"));
        }

        let add = build_add_torrent(trimmed)?;
        let session = self.session().await?;
        let opts = AddTorrentOptions {
            list_only: true,
            initial_peers,
            ..Default::default()
        };

        let resp = tokio::time::timeout(PREVIEW_TIMEOUT, session.add_torrent(add, Some(opts)))
            .await
            .map_err(|_| "timed out resolving torrent metadata after 30s".to_owned())?
            .map_err(|err| format!("failed to preview torrent: {err}"))?;

        match resp {
            AddTorrentResponse::ListOnly(list_only) => {
                let mut files = Vec::new();
                let mut total_size = 0u64;
                for (idx, fd) in list_only.info.iter_file_details_ext().enumerate() {
                    let path = fd
                        .details
                        .filename
                        .to_pathbuf()
                        .to_string_lossy()
                        .into_owned();
                    let size = fd.details.len;
                    total_size = total_size.saturating_add(size);
                    files.push(TorrentFileEntry {
                        file_id: idx,
                        path,
                        size,
                    });
                }
                let name = list_only
                    .info
                    .name()
                    .map(|n| n.into_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        torrent_display_name(trimmed)
                            .unwrap_or_else(|| list_only.info_hash.as_string())
                    });

                Ok(TorrentMetadataPreview {
                    source: trimmed.to_owned(),
                    info_hash: list_only.info_hash.as_string(),
                    name,
                    total_size,
                    files,
                })
            }
            _ => Err("unexpected non-list-only response while previewing torrent".to_owned()),
        }
    }

    /// Adds and starts a torrent with default options (all files, no per-torrent rate limits).
    pub async fn start(
        &self,
        download_id: &str,
        source: &str,
        output_dir: &Path,
    ) -> Result<(usize, Arc<ManagedTorrent>), String> {
        self.start_with_options(download_id, source, output_dir, None, None, None, 0)
            .await
    }

    /// Adds and starts a torrent with optional selective files, per-torrent rate caps, and initial uploaded base.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_with_options(
        &self,
        download_id: &str,
        source: &str,
        output_dir: &Path,
        only_files: Option<Vec<usize>>,
        download_bps: Option<u64>,
        upload_bps: Option<u64>,
        initial_uploaded_base: u64,
    ) -> Result<(usize, Arc<ManagedTorrent>), String> {
        let session = self.session().await?;
        let _ = std::fs::create_dir_all(output_dir);

        let add = build_add_torrent(source.trim())?;
        let output_folder = self.output_folder_arg(output_dir);
        let desired_limits = LimitsConfig {
            download_bps: download_bps.and_then(to_torrent_download_bps),
            upload_bps: upload_bps.and_then(to_torrent_upload_bps),
        };

        let opts = AddTorrentOptions {
            overwrite: true,
            paused: false,
            output_folder: output_folder.clone(),
            only_files: only_files.clone(),
            ratelimits: desired_limits,
            ..Default::default()
        };

        let resp = session
            .add_torrent(add, Some(opts))
            .await
            .map_err(|err| format!("failed to add torrent: {err}"))?;

        let (id, handle) = match resp {
            AddTorrentResponse::Added(id, handle) => (id, handle),
            AddTorrentResponse::AlreadyManaged(id, handle) => {
                // If per-torrent ratelimits changed while paused, hot-readd with cached metadata bytes.
                let prev_limits =
                    self.handles.lock().ok().and_then(|map| {
                        map.get(download_id).map(|e| (e.download_bps, e.upload_bps))
                    });
                let limits_differ = prev_limits.is_some_and(|(dl, ul)| {
                    dl.and_then(to_torrent_download_bps) != desired_limits.download_bps
                        || ul.and_then(to_torrent_upload_bps) != desired_limits.upload_bps
                });
                if limits_differ
                    && let Ok(torrent_bytes) = handle.with_metadata(|m| m.torrent_bytes.clone())
                {
                    let _ = session.delete(TorrentIdOrHash::Id(id), false).await;
                    let readd_opts = AddTorrentOptions {
                        overwrite: true,
                        paused: false,
                        output_folder,
                        only_files: only_files.clone(),
                        ratelimits: desired_limits,
                        ..Default::default()
                    };
                    match session
                        .add_torrent(AddTorrent::from_bytes(torrent_bytes), Some(readd_opts))
                        .await
                    {
                        Ok(AddTorrentResponse::Added(new_id, new_handle)) => (new_id, new_handle),
                        Ok(AddTorrentResponse::AlreadyManaged(new_id, new_handle)) => {
                            (new_id, new_handle)
                        }
                        Ok(AddTorrentResponse::ListOnly(_)) => {
                            return Err("unexpected list-only torrent response".to_owned());
                        }
                        Err(err) => {
                            return Err(format!(
                                "failed to re-add torrent with updated limits: {err}"
                            ));
                        }
                    }
                } else {
                    if let Some(ref ids) = only_files {
                        let set: HashSet<usize> = ids.iter().copied().collect();
                        if let Err(err) = session.update_only_files(&handle, &set).await {
                            warn!(torrent_id = id, error = %err, "failed to apply only_files on managed torrent");
                        }
                    } else if let Ok(file_count) = handle.with_metadata(|m| m.file_infos.len()) {
                        let all_set: HashSet<usize> = (0..file_count).collect();
                        if let Err(err) = session.update_only_files(&handle, &all_set).await {
                            warn!(torrent_id = id, error = %err, "failed to reset only_files to all files");
                        }
                    }
                    if let Err(err) = session.unpause(&handle).await {
                        warn!(torrent_id = id, error = %err, "unpause already-managed torrent failed");
                    }
                    (id, handle)
                }
            }
            AddTorrentResponse::ListOnly(_) => {
                return Err("unexpected list-only torrent response".to_owned());
            }
        };

        if let Ok(mut map) = self.handles.lock() {
            map.insert(
                download_id.to_owned(),
                ActiveTorrentEntry {
                    torrent_id: id,
                    handle: Arc::clone(&handle),
                    source: source.trim().to_owned(),
                    output_dir: output_dir.to_path_buf(),
                    download_bps,
                    upload_bps,
                    base_uploaded_bytes: initial_uploaded_base,
                    accumulated_uploaded_bytes: 0,
                },
            );
        }

        Ok((id, handle))
    }

    fn output_folder_arg(&self, output_dir: &Path) -> Option<String> {
        if output_dir == self.default_dir {
            None
        } else {
            Some(output_dir.to_string_lossy().into_owned())
        }
    }

    /// Returns `true` if `download_id` currently has a handle registered in `TorrentEngine`.
    #[must_use]
    pub fn has_handle(&self, download_id: &str) -> bool {
        self.handles
            .lock()
            .ok()
            .is_some_and(|map| map.contains_key(download_id))
    }

    /// Returns a live runtime snapshot for `download_id`, if registered in [`TorrentEngine`].
    #[must_use]
    pub fn snapshot(&self, download_id: &str) -> Option<TorrentRuntimeSnapshot> {
        let entry = self
            .handles
            .lock()
            .ok()
            .and_then(|map| map.get(download_id).cloned())?;
        let stats = entry.handle.stats();
        let is_initializing = matches!(stats.state, TorrentStatsState::Initializing { .. });
        let download_speed_bps = stats
            .live
            .as_ref()
            .map_or(0, |l| l.download_speed.as_bytes());
        let upload_speed_bps = stats.live.as_ref().map_or(0, |l| l.upload_speed.as_bytes());
        let live_peers = stats
            .live
            .as_ref()
            .map_or(0, |l| l.snapshot.peer_stats.live as usize);
        let uploaded_bytes = entry
            .base_uploaded_bytes
            .saturating_add(entry.accumulated_uploaded_bytes)
            .saturating_add(stats.uploaded_bytes);

        Some(TorrentRuntimeSnapshot {
            torrent_id: entry.torrent_id,
            output_folder: entry.handle.output_folder().to_path_buf(),
            name: entry.handle.name(),
            info_hash: entry.handle.info_hash().as_string(),
            total_bytes: stats.total_bytes,
            progress_bytes: stats.progress_bytes,
            uploaded_bytes,
            download_speed_bps,
            upload_speed_bps,
            live_peers,
            finished: stats.finished,
            is_initializing,
            error: stats.error,
        })
    }

    /// Hot-reconfigures per-torrent download and upload speed limits while preserving cumulative uploaded bytes.
    pub async fn reconfigure_limits(
        &self,
        download_id: &str,
        download_bps: Option<u64>,
        upload_bps: Option<u64>,
    ) -> Result<(), String> {
        let entry = {
            let map = self
                .handles
                .lock()
                .map_err(|_| "torrent handle map poisoned".to_owned())?;
            map.get(download_id).cloned()
        };
        let Some(entry) = entry else {
            return Ok(());
        };

        let Some(session) = self.session.get().cloned() else {
            return Ok(());
        };

        let delta_uploaded = entry.handle.stats().uploaded_bytes;
        let only_files = entry.handle.only_files();
        let was_paused = entry.handle.is_paused();
        let add = match entry.handle.with_metadata(|m| m.torrent_bytes.clone()) {
            Ok(bytes) => AddTorrent::from_bytes(bytes),
            Err(_) => build_add_torrent(&entry.source)?,
        };

        // Accumulate live uploaded bytes before deleting the old handle.
        {
            let mut map = self
                .handles
                .lock()
                .map_err(|_| "torrent handle map poisoned".to_owned())?;
            if let Some(cur) = map.get_mut(download_id) {
                cur.accumulated_uploaded_bytes = cur
                    .accumulated_uploaded_bytes
                    .saturating_add(delta_uploaded);
                cur.download_bps = download_bps;
                cur.upload_bps = upload_bps;
            }
        }

        if let Err(err) = session
            .delete(TorrentIdOrHash::Id(entry.torrent_id), false)
            .await
        {
            warn!(
                torrent_id = entry.torrent_id,
                error = %err,
                "failed to remove old torrent handle during limit reconfiguration"
            );
        }

        let opts = AddTorrentOptions {
            overwrite: true,
            paused: was_paused,
            output_folder: self.output_folder_arg(&entry.output_dir),
            only_files,
            ratelimits: LimitsConfig {
                download_bps: download_bps.and_then(to_torrent_download_bps),
                upload_bps: upload_bps.and_then(to_torrent_upload_bps),
            },
            ..Default::default()
        };

        let resp = session
            .add_torrent(add, Some(opts))
            .await
            .map_err(|err| format!("failed to restart torrent with updated limits: {err}"))?;

        let (new_id, new_handle) = match resp {
            AddTorrentResponse::Added(id, handle) => (id, handle),
            AddTorrentResponse::AlreadyManaged(id, handle) => (id, handle),
            AddTorrentResponse::ListOnly(_) => {
                return Err("unexpected list-only response while reconfiguring limits".to_owned());
            }
        };

        let removed_in_meantime = {
            let mut map = self
                .handles
                .lock()
                .map_err(|_| "torrent handle map poisoned".to_owned())?;
            if let Some(cur) = map.get_mut(download_id) {
                cur.torrent_id = new_id;
                cur.handle = new_handle;
                false
            } else {
                true
            }
        };

        if removed_in_meantime {
            let _ = session.delete(TorrentIdOrHash::Id(new_id), false).await;
        }

        Ok(())
    }

    /// Updates selective file picking on a currently managed torrent handle.
    pub async fn update_only_files(
        &self,
        download_id: &str,
        only_files: &[usize],
    ) -> Result<(), String> {
        let handle = {
            let map = self
                .handles
                .lock()
                .map_err(|_| "torrent handle map poisoned".to_owned())?;
            map.get(download_id).map(|e| Arc::clone(&e.handle))
        };
        let Some(handle) = handle else {
            return Ok(());
        };
        let Some(session) = self.session.get() else {
            return Ok(());
        };

        let file_count = handle
            .with_metadata(|m| m.file_infos.len())
            .map_err(|_| "torrent metadata is still resolving; try again in a moment".to_owned())?;
        for &fid in only_files {
            if fid >= file_count {
                return Err(format!(
                    "torrent file_id {fid} is out of range (torrent has {file_count} files)"
                ));
            }
        }

        let set: HashSet<usize> = only_files.iter().copied().collect();
        session
            .update_only_files(&handle, &set)
            .await
            .map_err(|err| format!("failed to update selected torrent files: {err}"))?;
        Ok(())
    }

    /// Collects live file progress and upload metrics for `download_id`, if registered in [`TorrentEngine`].
    #[must_use]
    pub fn live_file_details(
        &self,
        download_id: &str,
        fallback_only_files: Option<&[usize]>,
    ) -> Option<(Option<String>, Vec<TorrentFileProgress>, u64, u64)> {
        let entry = self
            .handles
            .lock()
            .ok()
            .and_then(|map| map.get(download_id).cloned())?;

        let stats = entry.handle.stats();
        let selected_set: Option<HashSet<usize>> = entry
            .handle
            .only_files()
            .or_else(|| fallback_only_files.map(<[usize]>::to_vec))
            .map(|v| v.into_iter().collect());

        let files = entry
            .handle
            .with_metadata(|meta| {
                meta.file_infos
                    .iter()
                    .enumerate()
                    .map(|(idx, fi)| TorrentFileProgress {
                        file_id: idx,
                        path: fi.relative_filename.to_string_lossy().into_owned(),
                        size: fi.len,
                        bytes_done: stats.file_progress.get(idx).copied().unwrap_or(0),
                        selected: selected_set.as_ref().is_none_or(|set| set.contains(&idx)),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let uploaded_bytes = entry
            .base_uploaded_bytes
            .saturating_add(entry.accumulated_uploaded_bytes)
            .saturating_add(stats.uploaded_bytes);
        let upload_speed_bps = stats.live.as_ref().map_or(0, |l| l.upload_speed.as_bytes());
        let info_hash = Some(entry.handle.info_hash().as_string());

        Some((info_hash, files, uploaded_bytes, upload_speed_bps))
    }

    /// Returns a loopback HTTP Range stream URL for the largest video file (or largest file)
    /// inside an active/managed torrent.
    pub async fn stream_info(&self, download_id: &str) -> Result<TorrentStreamInfo, String> {
        let handle = {
            let map = self
                .handles
                .lock()
                .map_err(|_| "torrent handle map poisoned".to_owned())?;
            map.get(download_id)
                .map(|e| Arc::clone(&e.handle))
                .ok_or_else(|| {
                    "torrent is not active in this session; start or resume it first".to_owned()
                })?
        };

        let (file_id, filename, size) = handle
            .with_metadata(|meta| {
                let mut best_video: Option<(usize, String, u64)> = None;
                let mut best_any: Option<(usize, String, u64)> = None;
                for (idx, fi) in meta.file_infos.iter().enumerate() {
                    let name = fi.relative_filename.to_string_lossy().into_owned();
                    let len = fi.len;
                    let is_video = fi
                        .relative_filename
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| VIDEO_EXTS.iter().any(|v| v.eq_ignore_ascii_case(e)));
                    if is_video && best_video.as_ref().is_none_or(|b| len > b.2) {
                        best_video = Some((idx, name.clone(), len));
                    }
                    if best_any.as_ref().is_none_or(|b| len > b.2) {
                        best_any = Some((idx, name, len));
                    }
                }
                best_video.or(best_any)
            })
            .map_err(|_| "torrent metadata is still resolving; try again in a moment".to_owned())?
            .ok_or_else(|| "torrent contains no files".to_owned())?;

        let addr = self.ensure_stream_server().await?;
        let url = format!("http://{addr}/stream/{download_id}/{file_id}");
        Ok(TorrentStreamInfo {
            url,
            filename,
            size,
        })
    }

    /// Pauses an active torrent handle.
    pub async fn pause(&self, handle: &Arc<ManagedTorrent>) {
        if let Some(session) = self.session.get()
            && let Err(err) = session.pause(handle).await
        {
            warn!(error = %err, "failed to pause torrent");
        }
    }

    /// Pauses the managed torrent associated with `download_id` and folds live uploaded bytes into its base counter.
    pub async fn pause_by_id(&self, download_id: &str) {
        let entry = self
            .handles
            .lock()
            .ok()
            .and_then(|map| map.get(download_id).cloned());
        let Some(entry) = entry else {
            return;
        };

        let delta_uploaded = entry.handle.stats().uploaded_bytes;
        if let Some(session) = self.session.get()
            && let Err(err) = session.pause(&entry.handle).await
        {
            warn!(error = %err, "failed to pause torrent");
        }

        if let Ok(mut map) = self.handles.lock()
            && let Some(cur) = map.get_mut(download_id)
        {
            cur.base_uploaded_bytes = cur
                .base_uploaded_bytes
                .saturating_add(cur.accumulated_uploaded_bytes)
                .saturating_add(delta_uploaded);
            cur.accumulated_uploaded_bytes = 0;
        }
    }

    /// Removes a torrent from the session, optionally deleting downloaded files.
    pub async fn delete(&self, download_id: &str, torrent_id: usize, delete_files: bool) {
        if let Ok(mut map) = self.handles.lock() {
            map.remove(download_id);
        }
        if let Some(session) = self.session.get()
            && let Err(err) = session
                .delete(TorrentIdOrHash::Id(torrent_id), delete_files)
                .await
        {
            warn!(torrent_id, error = %err, "failed to delete torrent from session");
        }
    }

    /// Removes the torrent associated with `download_id` from the session, optionally deleting downloaded files.
    pub async fn delete_by_id(&self, download_id: &str, delete_files: bool) {
        let torrent_id = self
            .handles
            .lock()
            .ok()
            .and_then(|mut map| map.remove(download_id).map(|e| e.torrent_id));
        if let Some(tid) = torrent_id
            && let Some(session) = self.session.get()
            && let Err(err) = session.delete(TorrentIdOrHash::Id(tid), delete_files).await
        {
            warn!(torrent_id = tid, error = %err, "failed to delete torrent from session");
        }
    }
}

fn build_add_torrent(source: &str) -> Result<AddTorrent<'_>, String> {
    if let Some(local_path) = extract_local_torrent_path(source) {
        let path_str = local_path.to_string_lossy();
        AddTorrent::from_local_filename(&path_str)
            .map_err(|err| format!("failed to read torrent file: {err}"))
    } else {
        Ok(AddTorrent::from_url(source.trim()))
    }
}

async fn serve_stream_connection(socket: TcpStream, handles: HandleMap) -> std::io::Result<()> {
    let mut reader = BufReader::new(socket);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).await? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    let method = parts.first().copied().unwrap_or("");
    let path = parts.get(1).copied().unwrap_or("");

    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("range")
        {
            range_header = Some(v.trim().to_owned());
        }
    }

    let mut socket = reader.into_inner();
    if method != "GET" && method != "HEAD" {
        socket
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    }

    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if segs.len() != 3 || segs[0] != "stream" {
        socket
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    }
    let download_id = segs[1];
    let Ok(file_id) = segs[2].parse::<usize>() else {
        socket
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    };

    let handle = handles
        .lock()
        .ok()
        .and_then(|map| map.get(download_id).map(|e| Arc::clone(&e.handle)));
    let Some(handle) = handle else {
        socket
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    };

    let Ok(mut file_stream) = handle.stream(file_id).await else {
        socket
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    };
    let total_len = file_stream.len();
    if total_len == 0 {
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await?;
        return Ok(());
    }

    let (start, end, is_partial) = parse_byte_range(range_header.as_deref(), total_len);
    let content_len = end.saturating_sub(start) + 1;

    let headers = if is_partial {
        format!(
            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Range: bytes {start}-{end}/{total_len}\r\nContent-Length: {content_len}\r\nConnection: close\r\n\r\n"
        )
    } else {
        format!(
            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {content_len}\r\nConnection: close\r\n\r\n"
        )
    };
    socket.write_all(headers.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }

    if start > 0 {
        file_stream.seek(std::io::SeekFrom::Start(start)).await?;
    }

    let mut remaining = content_len;
    let mut buf = vec![0u8; 64 * 1024];
    while remaining > 0 {
        let to_read = (buf.len() as u64).min(remaining) as usize;
        let n = file_stream.read(&mut buf[..to_read]).await?;
        if n == 0 {
            break;
        }
        socket.write_all(&buf[..n]).await?;
        remaining -= n as u64;
    }
    Ok(())
}

fn parse_byte_range(header: Option<&str>, total_len: u64) -> (u64, u64, bool) {
    let last = total_len.saturating_sub(1);
    let Some(raw) = header else {
        return (0, last, false);
    };
    let Some(spec) = raw.strip_prefix("bytes=") else {
        return (0, last, false);
    };
    let first_range = spec.split(',').next().unwrap_or("").trim();
    let Some((a, b)) = first_range.split_once('-') else {
        return (0, last, false);
    };
    let start = a.trim().parse::<u64>().unwrap_or(0).min(last);
    let end = if b.trim().is_empty() {
        last
    } else {
        b.trim().parse::<u64>().unwrap_or(last).min(last)
    };
    if end < start {
        (0, last, false)
    } else {
        (start, end, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_magnet_and_torrent_sources() {
        assert!(is_torrent_source(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Ubuntu+ISO"
        ));
        assert!(is_torrent_source("/home/user/Downloads/arch.torrent"));
        assert!(is_torrent_source("file:///tmp/test.torrent"));
        assert!(is_torrent_source("https://example.com/files/linux.torrent"));
        assert!(!is_torrent_source("https://example.com/files/linux.iso"));
    }

    #[test]
    fn extracts_magnet_display_name() {
        assert_eq!(
            extract_magnet_display_name("magnet:?xt=urn:btih:deadbeef&dn=Ubuntu%2026.04%20Desktop"),
            Some("Ubuntu 26.04 Desktop".to_owned())
        );
        assert_eq!(
            extract_magnet_display_name("magnet:?xt=urn:btih:deadbeef"),
            Some("magnet-deadbeef".to_owned())
        );
    }

    #[test]
    fn detects_torrent_metadata() {
        assert!(is_torrent_metadata(Some("game.torrent"), None));
        assert!(is_torrent_metadata(None, Some("application/x-bittorrent")));
        assert!(!is_torrent_metadata(
            Some("archive.zip"),
            Some("application/zip")
        ));
    }

    #[test]
    fn maps_torrent_speed_limit_safely() {
        assert_eq!(to_torrent_download_bps(0), None);
        assert_eq!(
            to_torrent_download_bps(1_024),
            NonZeroU32::new(MIN_TORRENT_DOWNLOAD_BPS as u32)
        );
        assert_eq!(
            to_torrent_download_bps(2 * 1024 * 1024),
            NonZeroU32::new(2 * 1024 * 1024)
        );
        assert_eq!(to_torrent_download_bps(u64::MAX), NonZeroU32::new(u32::MAX));

        assert_eq!(to_torrent_upload_bps(0), None);
        assert_eq!(
            to_torrent_upload_bps(1_024),
            NonZeroU32::new(MIN_TORRENT_UPLOAD_BPS as u32)
        );

        let engine = TorrentEngine::with_limits(PathBuf::from("/tmp"), 512 * 1024, 256 * 1024);
        assert_eq!(engine.global_speed_limit(), 512 * 1024);
        assert_eq!(engine.global_upload_limit(), 256 * 1024);
        engine.set_global_speed_limit(5 * 1024 * 1024);
        engine.set_global_upload_limit(1024 * 1024);
        assert_eq!(engine.global_speed_limit(), 5 * 1024 * 1024);
        assert_eq!(engine.global_upload_limit(), 1024 * 1024);
        engine.set_global_speed_limit(0);
        engine.set_global_upload_limit(0);
        assert_eq!(engine.global_speed_limit(), 0);
        assert_eq!(engine.global_upload_limit(), 0);
    }
}
