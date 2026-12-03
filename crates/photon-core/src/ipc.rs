//! JSON-lines local IPC server and client over a Unix domain socket.

use std::fmt;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
#[cfg(windows)]
use tokio::net::{TcpListener, TcpStream};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::error::CoreError;
use crate::manager::Manager;
use crate::models::{AddDownloadRequest, CoreStatusSummary};

/// Protocol version reported in `Ping` responses.
pub const IPC_PROTOCOL_VERSION: u32 = 1;

/// Maximum accepted JSON-line message length in bytes (1 MiB).
const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Short timeout used when probing an existing socket for single-instance detection.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Returns the default Unix socket path: `$XDG_RUNTIME_DIR/photon.sock`,
/// falling back to `/tmp/photon-<uid>.sock` if `XDG_RUNTIME_DIR` is unset or empty.
#[must_use]
pub fn default_socket_path() -> PathBuf {
    #[cfg(unix)]
    {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
            && !runtime_dir.trim().is_empty()
        {
            return PathBuf::from(runtime_dir).join("photon.sock");
        }
        let uid = unsafe { libc::geteuid() };
        PathBuf::from(format!("/tmp/photon-{uid}.sock"))
    }
    #[cfg(windows)]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
            && !local_app_data.trim().is_empty()
        {
            return PathBuf::from(local_app_data)
                .join("Photon")
                .join("photon.ipc");
        }
        std::env::temp_dir().join("photon.ipc")
    }
}

/// Client-to-server IPC request (serialized as one JSON line).
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum IpcRequest {
    /// Liveness and protocol version check.
    Ping,
    /// Queue a new download in the running core instance.
    AddDownload {
        /// HTTP(S) URL to download.
        url: String,
        /// Optional HTTP `Referer` URL.
        #[serde(default)]
        referrer: Option<String>,
        /// Optional raw `Cookie` header value (never logged).
        #[serde(default)]
        cookies: Option<String>,
        /// Additional HTTP headers `(name, value)`.
        #[serde(default)]
        headers: Vec<(String, String)>,
        /// Optional filename hint.
        #[serde(default)]
        filename_hint: Option<String>,
        /// Optional size hint in bytes.
        #[serde(default)]
        size_hint: Option<u64>,
        /// Optional `User-Agent` override.
        #[serde(default)]
        user_agent: Option<String>,
        /// Optional destination directory override.
        #[serde(default)]
        dir: Option<PathBuf>,
        /// Optional target queue ID or name.
        #[serde(default)]
        queue_id: Option<String>,
        /// Optional expected checksum (`sha256:<hex>`, `sha1:<hex>`, `md5:<hex>`).
        #[serde(default)]
        checksum: Option<String>,
        /// Optional MIME type hint for initial categorization.
        #[serde(default)]
        mime_type: Option<String>,
        /// Optional `yt-dlp` format selector to route this download through external `yt-dlp`.
        #[serde(default)]
        ytdlp_format: Option<String>,
    },
    /// Query active/queued download counts and yt-dlp availability (never auto-launches UI).
    Status,
    /// Request the running desktop UI to bring its window to the foreground.
    Focus,
}

impl fmt::Debug for IpcRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ping => f.write_str("IpcRequest::Ping"),
            Self::Status => f.write_str("IpcRequest::Status"),
            Self::Focus => f.write_str("IpcRequest::Focus"),
            Self::AddDownload {
                url,
                referrer,
                cookies,
                headers,
                filename_hint,
                size_hint,
                user_agent,
                dir,
                queue_id,
                checksum,
                mime_type,
                ytdlp_format,
            } => f
                .debug_struct("IpcRequest::AddDownload")
                .field("url", url)
                .field("referrer", referrer)
                .field("cookies", &cookies.as_ref().map(|_| "<redacted>"))
                .field("headers", headers)
                .field("filename_hint", filename_hint)
                .field("size_hint", size_hint)
                .field("user_agent", user_agent)
                .field("dir", dir)
                .field("queue_id", queue_id)
                .field("checksum", checksum)
                .field("mime_type", mime_type)
                .field("ytdlp_format", ytdlp_format)
                .finish(),
        }
    }
}

/// Server-to-client IPC response (serialized as one JSON line).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcResponse {
    /// `true` if the request succeeded, `false` otherwise.
    pub ok: bool,
    /// Download ID created by `AddDownload`, if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Protocol version returned by `Ping`, if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// Optional human-readable status message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Error message when `ok == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Active download count returned by `Status`, if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_count: Option<usize>,
    /// Queued download count returned by `Status`, if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queued_count: Option<usize>,
    /// Seeding torrent count returned by `Status`, if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeding_count: Option<usize>,
    /// Aggregate transfer speed in bytes/sec returned by `Status`, if applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_speed_bps: Option<u64>,
    /// Whether external `yt-dlp` is available, returned by `Status`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ytdlp_available: Option<bool>,
}

impl IpcResponse {
    /// Success response with an optional message.
    #[must_use]
    pub fn ok(message: Option<String>) -> Self {
        Self {
            ok: true,
            id: None,
            version: None,
            message,
            error: None,
            active_count: None,
            queued_count: None,
            seeding_count: None,
            total_speed_bps: None,
            ytdlp_available: None,
        }
    }

    /// Success response for `Ping`.
    #[must_use]
    pub fn pong() -> Self {
        Self {
            ok: true,
            id: None,
            version: Some(IPC_PROTOCOL_VERSION),
            message: Some("pong".to_owned()),
            error: None,
            active_count: None,
            queued_count: None,
            seeding_count: None,
            total_speed_bps: None,
            ytdlp_available: None,
        }
    }

    /// Success response for `AddDownload`.
    #[must_use]
    pub fn added(id: String) -> Self {
        Self {
            ok: true,
            id: Some(id),
            version: None,
            message: Some("queued".to_owned()),
            error: None,
            active_count: None,
            queued_count: None,
            seeding_count: None,
            total_speed_bps: None,
            ytdlp_available: None,
        }
    }

    /// Success response for `Status`.
    #[must_use]
    pub fn status(summary: CoreStatusSummary) -> Self {
        Self {
            ok: true,
            id: None,
            version: None,
            message: None,
            error: None,
            active_count: Some(summary.active_count),
            queued_count: Some(summary.queued_count),
            seeding_count: Some(summary.seeding_count),
            total_speed_bps: Some(summary.total_speed_bps),
            ytdlp_available: Some(summary.ytdlp_available),
        }
    }

    /// Error response.
    #[must_use]
    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            id: None,
            version: None,
            message: None,
            error: Some(msg.into()),
            active_count: None,
            queued_count: None,
            seeding_count: None,
            total_speed_bps: None,
            ytdlp_available: None,
        }
    }
}

/// Outcome of attempting to bind the single-instance IPC socket.
#[derive(Debug)]
pub enum IpcStartOutcome {
    /// This process owns the socket and the IPC server is running.
    Started(IpcServerHandle),
    /// Another live Photon instance is already listening on this socket.
    AlreadyRunning,
}

/// Handle for cleanly shutting down a running IPC server.
pub struct IpcServerHandle {
    socket_path: PathBuf,
    shutdown_tx: watch::Sender<bool>,
    join_handle: tokio::task::JoinHandle<()>,
}

impl fmt::Debug for IpcServerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcServerHandle")
            .field("socket_path", &self.socket_path)
            .finish_non_exhaustive()
    }
}

impl IpcServerHandle {
    /// Returns the path of the bound Unix socket.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Stops accepting new connections, waits for the server loop to exit, and removes the socket file.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.join_handle.await;
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

/// Sends a single [`IpcRequest`] to the IPC endpoint at `socket_path` and returns the parsed [`IpcResponse`].
pub async fn send_request(
    socket_path: impl AsRef<Path>,
    request: &IpcRequest,
) -> Result<IpcResponse, CoreError> {
    #[cfg(unix)]
    let mut stream = UnixStream::connect(socket_path.as_ref()).await?;
    #[cfg(windows)]
    let mut stream = {
        let addr = tokio::fs::read_to_string(socket_path.as_ref()).await?;
        TcpStream::connect(addr.trim()).await?
    };
    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    stream.write_all(line.as_bytes()).await?;
    stream.flush().await?;

    let mut reader = BufReader::new(stream);
    let resp_line = read_bounded_line(&mut reader).await?;
    let resp: IpcResponse = serde_json::from_str(&resp_line)?;
    Ok(resp)
}

/// Probes `socket_path` with `Ping`. Returns `true` if a live Photon IPC server answered.
pub async fn is_instance_running(socket_path: impl AsRef<Path>) -> bool {
    let path = socket_path.as_ref();
    if !path.exists() {
        return false;
    }
    matches!(
        tokio::time::timeout(PROBE_TIMEOUT, send_request(path, &IpcRequest::Ping)).await,
        Ok(Ok(resp)) if resp.ok
    )
}

/// Checks if a live instance is running on `socket_path`; if so, forwards `requests` to it
/// (or sends `Focus` when `requests` is empty) and returns `Ok(Some(responses))`.
/// If no live instance is listening, returns `Ok(None)`.
pub async fn try_forward_to_running_instance(
    socket_path: impl AsRef<Path>,
    requests: &[IpcRequest],
) -> Result<Option<Vec<IpcResponse>>, CoreError> {
    let path = socket_path.as_ref();
    if !is_instance_running(path).await {
        return Ok(None);
    }

    let mut responses = Vec::new();
    if requests.is_empty() {
        responses.push(send_request(path, &IpcRequest::Focus).await?);
    } else {
        for req in requests {
            responses.push(send_request(path, req).await?);
        }
    }
    Ok(Some(responses))
}

/// Starts the single-instance IPC server at `socket_path`, dispatching requests to `manager`.
///
/// - If another live instance responds to `Ping` on `socket_path`, returns [`IpcStartOutcome::AlreadyRunning`].
/// - If a stale socket file exists, removes it and binds cleanly.
/// - Sets socket file permissions to `0600`.
pub async fn start_ipc_server(
    socket_path: impl AsRef<Path>,
    manager: Manager,
) -> Result<IpcStartOutcome, CoreError> {
    let socket_path = socket_path.as_ref().to_path_buf();
    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    #[cfg(unix)]
    if let Ok(meta) = std::fs::symlink_metadata(&socket_path) {
        if !meta.file_type().is_socket() {
            return Err(CoreError::Ipc(format!(
                "refusing to overwrite non-socket path '{}'",
                socket_path.display()
            )));
        }
        if is_instance_running(&socket_path).await {
            return Ok(IpcStartOutcome::AlreadyRunning);
        }
        warn!(
            path = %socket_path.display(),
            "removing stale IPC socket before binding"
        );
        std::fs::remove_file(&socket_path)?;
    }

    #[cfg(windows)]
    if socket_path.exists() {
        if is_instance_running(&socket_path).await {
            return Ok(IpcStartOutcome::AlreadyRunning);
        }
        let _ = std::fs::remove_file(&socket_path);
    }

    #[cfg(unix)]
    let listener = bind_private_unix_socket(&socket_path)?;
    #[cfg(windows)]
    let listener = {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        std::fs::write(&socket_path, addr.to_string())?;
        listener
    };

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let path_for_task = socket_path.clone();

    info!(path = %socket_path.display(), "IPC server listening");

    let join_handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, _addr)) => {
                            let mgr = manager.clone();
                            tokio::spawn(async move {
                                if let Err(err) = handle_connection(stream, mgr).await {
                                    debug!(%err, "IPC connection closed with error");
                                }
                            });
                        }
                        Err(err) => {
                            warn!(%err, "IPC accept error");
                        }
                    }
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
        debug!(path = %path_for_task.display(), "IPC server loop stopped");
    });

    Ok(IpcStartOutcome::Started(IpcServerHandle {
        socket_path,
        shutdown_tx,
        join_handle,
    }))
}

async fn handle_connection<S>(stream: S, manager: Manager) -> Result<(), CoreError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    loop {
        let line = match read_bounded_line(&mut reader).await {
            Ok(line) if line.is_empty() => break,
            Ok(line) => line,
            Err(CoreError::Io(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(err) => {
                let resp = IpcResponse::err(err.to_string());
                write_response(&mut write_half, &resp).await?;
                break;
            }
        };

        let response = match serde_json::from_str::<IpcRequest>(&line) {
            Ok(req) => dispatch_request(req, &manager),
            Err(err) => IpcResponse::err(format!("invalid JSON request: {err}")),
        };
        write_response(&mut write_half, &response).await?;
    }

    Ok(())
}

fn dispatch_request(req: IpcRequest, manager: &Manager) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::pong(),
        IpcRequest::Status => IpcResponse::status(manager.status_summary()),
        IpcRequest::Focus => {
            manager.emit_focus_requested();
            IpcResponse::ok(Some("focus_requested".to_owned()))
        }
        IpcRequest::AddDownload {
            url,
            referrer,
            cookies,
            headers,
            filename_hint,
            size_hint,
            user_agent,
            dir,
            queue_id,
            checksum,
            mime_type,
            ytdlp_format,
        } => {
            let add_req = AddDownloadRequest {
                url,
                dir,
                filename_hint,
                size_hint,
                queue_id,
                referrer,
                cookies,
                headers,
                user_agent,
                checksum_expected: checksum,
                mime_type,
                ytdlp_format,
                ..AddDownloadRequest::default()
            };
            match manager.add_download(add_req) {
                Ok(dl) => IpcResponse::added(dl.id),
                Err(err) => IpcResponse::err(err.to_string()),
            }
        }
    }
}

async fn write_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    resp: &IpcResponse,
) -> Result<(), CoreError> {
    let mut out = serde_json::to_string(resp)?;
    out.push('\n');
    writer.write_all(out.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<String, CoreError> {
    let mut buf = Vec::new();
    let mut limited = reader.take((MAX_LINE_BYTES + 1) as u64);
    let n = limited.read_until(b'\n', &mut buf).await?;
    if n == 0 {
        return Ok(String::new());
    }
    if buf.len() > MAX_LINE_BYTES {
        return Err(CoreError::Ipc(format!(
            "message exceeds maximum line length of {MAX_LINE_BYTES} bytes"
        )));
    }
    let text = String::from_utf8(buf)
        .map_err(|err| CoreError::Ipc(format!("invalid UTF-8 in IPC frame: {err}")))?;
    Ok(text.trim_end_matches(['\r', '\n']).to_owned())
}

/// Binds a Unix socket with `0600` permissions without exposing a looser-permission window.
///
/// Creates a private `0700` sibling staging directory, binds the socket inside it, sets `0600`
/// permissions, and atomically renames the socket into place before removing the staging dir.
/// Falls back to direct bind + chmod only if the staging path would approach the Linux `sun_path`
/// 108-byte limit.
#[cfg(unix)]
fn bind_private_unix_socket(socket_path: &Path) -> Result<UnixListener, CoreError> {
    let parent = socket_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let staging_dir = parent.join(format!(".photon-{short_id}"));
    let staging_sock = staging_dir.join("s");

    if staging_sock.as_os_str().len() < 100 {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&staging_dir)?;
        let bind_result = (|| -> Result<UnixListener, CoreError> {
            let listener = UnixListener::bind(&staging_sock)?;
            std::fs::set_permissions(&staging_sock, std::fs::Permissions::from_mode(0o600))?;
            std::fs::rename(&staging_sock, socket_path)?;
            Ok(listener)
        })();
        let _ = std::fs::remove_dir(&staging_dir);
        if bind_result.is_err() {
            let _ = std::fs::remove_file(&staging_sock);
            let _ = std::fs::remove_dir(&staging_dir);
        }
        return bind_result;
    }

    let listener = UnixListener::bind(socket_path)?;
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}
