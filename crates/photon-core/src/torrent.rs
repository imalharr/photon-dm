//! BitTorrent (`.torrent` file and `magnet:` URI) support powered by `librqbit`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, Session, SessionOptions,
};
use tokio::sync::OnceCell;
use tracing::{info, warn};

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
    // Fallback to xt infohash tail if no dn is provided.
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

/// Lazily initialized shared `librqbit` session for all BitTorrent downloads.
pub struct TorrentEngine {
    default_dir: PathBuf,
    session: OnceCell<Arc<Session>>,
}

impl TorrentEngine {
    /// Creates a lazy torrent engine (no network sockets opened until a torrent starts).
    #[must_use]
    pub fn new(default_dir: PathBuf) -> Self {
        Self {
            default_dir,
            session: OnceCell::new(),
        }
    }

    async fn session(&self) -> Result<Arc<Session>, String> {
        let dir = self.default_dir.clone();
        self.session
            .get_or_try_init(|| async move {
                let _ = std::fs::create_dir_all(&dir);
                let opts = SessionOptions {
                    fastresume: true,
                    persistence: None,
                    ..Default::default()
                };
                info!(dir = %dir.display(), "initializing librqbit BitTorrent session");
                Session::new_with_opts(dir, opts)
                    .await
                    .map_err(|err| format!("failed to initialize BitTorrent session: {err}"))
            })
            .await
            .cloned()
    }

    /// Adds and starts a torrent from a `magnet:` URI, local `.torrent` path, or HTTP(S) `.torrent` URL.
    pub async fn start(
        &self,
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

        let opts = AddTorrentOptions {
            overwrite: true,
            paused: false,
            output_folder: Some(output_dir.to_string_lossy().into_owned()),
            ..Default::default()
        };

        let resp = session
            .add_torrent(add, Some(opts))
            .await
            .map_err(|err| format!("failed to add torrent: {err}"))?;

        match resp {
            AddTorrentResponse::Added(id, handle) => Ok((id, handle)),
            AddTorrentResponse::AlreadyManaged(id, handle) => {
                if let Err(err) = session.unpause(&handle).await {
                    warn!(torrent_id = id, error = %err, "unpause already-managed torrent failed");
                }
                Ok((id, handle))
            }
            AddTorrentResponse::ListOnly(_) => {
                Err("unexpected list-only torrent response".to_owned())
            }
        }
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
    pub async fn delete(&self, torrent_id: usize, delete_files: bool) {
        if let Some(session) = self.session.get()
            && let Err(err) = session
                .delete(TorrentIdOrHash::Id(torrent_id), delete_files)
                .await
        {
            warn!(torrent_id, error = %err, "failed to delete torrent from session");
        }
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
}
