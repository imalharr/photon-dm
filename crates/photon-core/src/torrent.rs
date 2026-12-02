//! BitTorrent (`.torrent` file and `magnet:` URI) support powered by `librqbit`,
//! including loopback HTTP Range streaming for native video players (`mpv`, `vlc`).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use librqbit::api::TorrentIdOrHash;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, Session, SessionOptions,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::OnceCell;
use tracing::{info, warn};

/// Local HTTP stream details for playing a video inside a torrent in `mpv` / `vlc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TorrentStreamInfo {
    /// Loopback HTTP URL (`http://127.0.0.1:<port>/torrents/<id>/stream/<file_id>`).
    pub url: String,
    /// Relative filename of the chosen video file inside the torrent.
    pub filename: String,
    /// File length in bytes.
    pub size: u64,
}

const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "webm", "avi", "mov", "m4v", "ts", "flv", "wmv", "ogv",
];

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

fn to_torrent_download_bps(bytes_per_sec: u64) -> Option<NonZeroU32> {
    if bytes_per_sec == 0 {
        return None;
    }
    let clamped = bytes_per_sec.clamp(MIN_TORRENT_DOWNLOAD_BPS, u64::from(u32::MAX));
    NonZeroU32::new(clamped as u32)
}

type HandleMap = Arc<Mutex<HashMap<String, (usize, Arc<ManagedTorrent>)>>>;

/// Lazily initialized shared `librqbit` session and loopback HTTP Range stream server.
pub struct TorrentEngine {
    default_dir: PathBuf,
    global_download_bps: AtomicU64,
    session: OnceCell<Arc<Session>>,
    stream_addr: OnceCell<SocketAddr>,
    handles: HandleMap,
}

impl TorrentEngine {
    /// Creates a lazy torrent engine (no network sockets opened until a torrent starts).
    #[must_use]
    pub fn new(default_dir: PathBuf, initial_speed_limit: u64) -> Self {
        Self {
            default_dir,
            global_download_bps: AtomicU64::new(initial_speed_limit),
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

    /// Returns the currently configured BitTorrent global speed cap in bytes/sec (`0` = unlimited).
    #[must_use]
    pub fn global_speed_limit(&self) -> u64 {
        self.global_download_bps.load(Ordering::Relaxed)
    }

    async fn session(&self) -> Result<Arc<Session>, String> {
        let dir = self.default_dir.clone();
        let initial_limit = self.global_download_bps.load(Ordering::Relaxed);
        let session = self
            .session
            .get_or_try_init(|| async move {
                let _ = std::fs::create_dir_all(&dir);
                let opts = SessionOptions {
                    fastresume: true,
                    persistence: None,
                    ratelimits: LimitsConfig {
                        download_bps: to_torrent_download_bps(initial_limit),
                        upload_bps: None,
                    },
                    ..Default::default()
                };
                info!(
                    dir = %dir.display(),
                    download_bps = initial_limit,
                    "initializing librqbit BitTorrent session"
                );
                Session::new_with_opts(dir, opts)
                    .await
                    .map_err(|err| format!("failed to initialize BitTorrent session: {err}"))
            })
            .await
            .cloned()?;
        // Sync in case the user changed the speed cap while the session was initializing.
        let latest = self.global_download_bps.load(Ordering::Relaxed);
        session
            .ratelimits
            .set_download_bps(to_torrent_download_bps(latest));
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

    /// Adds and starts a torrent from a `magnet:` URI, local `.torrent` path, or HTTP(S) `.torrent` URL.
    pub async fn start(
        &self,
        download_id: &str,
        source: &str,
        output_dir: &Path,
    ) -> Result<(usize, Arc<ManagedTorrent>), String> {
        let session = self.session().await?;
        let _ = std::fs::create_dir_all(output_dir);

        let add = if let Some(local_path) = extract_local_torrent_path(source) {
            let path_str = local_path.to_string_lossy();
            AddTorrent::from_local_filename(&path_str)
                .map_err(|err| format!("failed to read torrent file: {err}"))?
        } else {
            AddTorrent::from_url(source.trim())
        };

        // When saving to the default Torrents directory, leave `output_folder` unset so
        // `librqbit` automatically creates `<default_dir>/<torrent name>` for multi-file
        // torrents while keeping single-file torrents directly inside `<default_dir>`.
        let output_folder = if output_dir == self.default_dir {
            None
        } else {
            Some(output_dir.to_string_lossy().into_owned())
        };

        let opts = AddTorrentOptions {
            overwrite: true,
            paused: false,
            output_folder,
            ..Default::default()
        };

        let resp = session
            .add_torrent(add, Some(opts))
            .await
            .map_err(|err| format!("failed to add torrent: {err}"))?;

        let (id, handle) = match resp {
            AddTorrentResponse::Added(id, handle) => (id, handle),
            AddTorrentResponse::AlreadyManaged(id, handle) => {
                if let Err(err) = session.unpause(&handle).await {
                    warn!(torrent_id = id, error = %err, "unpause already-managed torrent failed");
                }
                (id, handle)
            }
            AddTorrentResponse::ListOnly(_) => {
                return Err("unexpected list-only torrent response".to_owned());
            }
        };

        if let Ok(mut map) = self.handles.lock() {
            map.insert(download_id.to_owned(), (id, Arc::clone(&handle)));
        }

        Ok((id, handle))
    }

    /// Returns a loopback HTTP Range stream URL for the largest video file (or largest file)
    /// inside an active/managed torrent.
    pub async fn stream_info(&self, download_id: &str) -> Result<TorrentStreamInfo, String> {
        let (_torrent_id, handle) = {
            let map = self
                .handles
                .lock()
                .map_err(|_| "torrent handle map poisoned".to_owned())?;
            map.get(download_id).cloned().ok_or_else(|| {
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
        .and_then(|map| map.get(download_id).map(|(_, h)| Arc::clone(h)));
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

        let engine = TorrentEngine::new(PathBuf::from("/tmp"), 512 * 1024);
        assert_eq!(engine.global_speed_limit(), 512 * 1024);
        engine.set_global_speed_limit(5 * 1024 * 1024);
        assert_eq!(engine.global_speed_limit(), 5 * 1024 * 1024);
        engine.set_global_speed_limit(0);
        assert_eq!(engine.global_speed_limit(), 0);
    }
}
