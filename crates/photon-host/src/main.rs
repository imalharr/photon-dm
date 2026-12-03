//! Browser native messaging host for Photon.
//!
//! Speaks the browser native messaging protocol (4-byte little-endian length prefix + JSON)
//! over stdin/stdout and forwards download requests to the local `photon-core` Unix socket.
//! Never writes anything except protocol frames to stdout.

mod launcher;
mod protocol;

use std::fs::OpenOptions;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use photon_core::ipc::{IPC_PROTOCOL_VERSION, IpcRequest, is_instance_running, send_request};
use tracing::{debug, error, info, warn};

use crate::launcher::{launch_app_and_wait, resolve_launch_timeout, resolve_socket_path};
use crate::protocol::{FrameReadError, HostRequest, HostResponse, read_frame, write_frame};

const HOST_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    init_logging();

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            error!(%err, "failed to create Tokio runtime");
            std::process::exit(1);
        }
    };

    let socket_path = resolve_socket_path();
    let launch_timeout = resolve_launch_timeout();
    info!(
        version = HOST_VERSION,
        socket = %socket_path.display(),
        "photon-host started"
    );

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    loop {
        let payload = match read_frame(&mut reader) {
            Ok(bytes) => bytes,
            Err(FrameReadError::Eof) => {
                debug!("stdin closed cleanly");
                break;
            }
            Err(FrameReadError::Truncated) => {
                warn!("stdin closed mid-frame; exiting");
                break;
            }
            Err(FrameReadError::Empty) => {
                warn!("received empty native messaging frame");
                if send_reply(&mut writer, &HostResponse::err("empty message frame")) {
                    break;
                }
                continue;
            }
            Err(FrameReadError::TooLarge(len)) => {
                warn!(len, "rejecting oversized native messaging frame");
                let _ = send_reply(
                    &mut writer,
                    &HostResponse::err(format!(
                        "message length {len} exceeds maximum limit of {} bytes",
                        protocol::MAX_MESSAGE_BYTES
                    )),
                );
                // Cannot safely resynchronize the stream after declining to read an oversized frame.
                break;
            }
            Err(FrameReadError::Io(err)) => {
                warn!(%err, "I/O error reading stdin");
                break;
            }
        };

        let response = match std::str::from_utf8(&payload) {
            Ok(text) => match serde_json::from_str::<HostRequest>(text) {
                Ok(request) => {
                    debug!(?request, "handling native messaging request");
                    rt.block_on(handle_request(request, &socket_path, launch_timeout))
                }
                Err(err) => {
                    warn!(%err, "malformed JSON request");
                    HostResponse::err(format!("invalid JSON request: {err}"))
                }
            },
            Err(err) => {
                warn!(%err, "invalid UTF-8 payload");
                HostResponse::err(format!("invalid UTF-8 payload: {err}"))
            }
        };

        if send_reply(&mut writer, &response) {
            break;
        }
    }

    info!("photon-host exiting");
}

/// Writes a framed reply. Returns `true` if stdout is closed and the loop should exit.
fn send_reply<W: io::Write>(writer: &mut W, response: &HostResponse) -> bool {
    match write_frame(writer, response) {
        Ok(()) => false,
        Err(err) if err.kind() == ErrorKind::BrokenPipe => {
            debug!("stdout pipe closed by browser");
            true
        }
        Err(err) => {
            warn!(%err, "failed to write response frame");
            true
        }
    }
}

async fn handle_request(
    request: HostRequest,
    socket_path: &Path,
    launch_timeout: Duration,
) -> HostResponse {
    match request {
        HostRequest::Hello => {
            let running = is_instance_running(socket_path).await;
            HostResponse::hello(HOST_VERSION, IPC_PROTOCOL_VERSION, running)
        }
        HostRequest::Ping => {
            let running = is_instance_running(socket_path).await;
            HostResponse::pong(running)
        }
        HostRequest::Status => {
            if !is_instance_running(socket_path).await {
                return HostResponse::status_stopped();
            }
            match send_request(socket_path, &IpcRequest::Status).await {
                Ok(resp) if resp.ok => HostResponse::status(
                    resp.active_count.unwrap_or(0),
                    resp.queued_count.unwrap_or(0),
                    resp.ytdlp_available,
                ),
                Ok(resp) => HostResponse::err(
                    resp.error
                        .unwrap_or_else(|| "photon-core rejected status query".to_owned()),
                ),
                Err(err) => {
                    warn!(%err, "IPC status query failed");
                    HostResponse::status_stopped()
                }
            }
        }
        HostRequest::Add {
            url,
            referrer,
            cookies,
            user_agent,
            filename,
            size,
            mime,
            ytdlp_format,
        } => {
            if url.trim().is_empty() {
                return HostResponse::err("url must not be empty");
            }

            let ipc_request = IpcRequest::AddDownload {
                url,
                referrer,
                cookies,
                headers: Vec::new(),
                filename_hint: filename,
                size_hint: size,
                user_agent,
                dir: None,
                queue_id: None,
                checksum: None,
                mime_type: mime,
                ytdlp_format,
            };

            if is_instance_running(socket_path).await {
                match send_request(socket_path, &ipc_request).await {
                    Ok(resp) => return map_ipc_response(resp),
                    Err(err) => {
                        warn!(%err, "IPC send failed on previously running socket; attempting relaunch");
                    }
                }
            }

            if let Err(err) = launch_app_and_wait(socket_path, launch_timeout).await {
                return HostResponse::err(err);
            }

            match send_request(socket_path, &ipc_request).await {
                Ok(resp) => map_ipc_response(resp),
                Err(err) => HostResponse::err(format!("IPC request failed: {err}")),
            }
        }
        HostRequest::AddBatch { items } => {
            if items.is_empty() {
                return HostResponse::err("items must not be empty");
            }

            let mut launched = is_instance_running(socket_path).await;
            if !launched {
                if let Err(err) = launch_app_and_wait(socket_path, launch_timeout).await {
                    return HostResponse::err(err);
                }
                launched = true;
            }

            let total = items.len();
            let mut ids = Vec::new();
            let mut first_error: Option<String> = None;

            for item in items {
                if item.url.trim().is_empty() {
                    first_error.get_or_insert_with(|| "url must not be empty".to_owned());
                    continue;
                }

                let ipc_request = IpcRequest::AddDownload {
                    url: item.url,
                    referrer: item.referrer,
                    cookies: item.cookies,
                    headers: Vec::new(),
                    filename_hint: item.filename,
                    size_hint: item.size,
                    user_agent: item.user_agent,
                    dir: None,
                    queue_id: None,
                    checksum: None,
                    mime_type: item.mime,
                    ytdlp_format: item.ytdlp_format,
                };

                let mut resp = send_request(socket_path, &ipc_request).await;
                if resp.is_err() && launched {
                    // Socket may have closed between probe and first item; attempt relaunch once.
                    if launch_app_and_wait(socket_path, launch_timeout)
                        .await
                        .is_ok()
                    {
                        resp = send_request(socket_path, &ipc_request).await;
                    }
                    launched = false;
                }

                match resp {
                    Ok(ipc_resp) if ipc_resp.ok => {
                        if let Some(id) = ipc_resp.id {
                            ids.push(id);
                        }
                    }
                    Ok(ipc_resp) => {
                        first_error.get_or_insert_with(|| {
                            ipc_resp
                                .error
                                .unwrap_or_else(|| "photon-core rejected download".to_owned())
                        });
                    }
                    Err(err) => {
                        first_error.get_or_insert_with(|| format!("IPC request failed: {err}"));
                    }
                }
            }

            if !ids.is_empty() {
                let message =
                    (ids.len() < total).then(|| format!("queued {} of {total}", ids.len()));
                HostResponse::batch_added(ids, message)
            } else {
                HostResponse::err(
                    first_error
                        .unwrap_or_else(|| "photon-core rejected all batch items".to_owned()),
                )
            }
        }
    }
}

fn map_ipc_response(resp: photon_core::ipc::IpcResponse) -> HostResponse {
    if resp.ok {
        HostResponse::added(resp.id, resp.message)
    } else {
        HostResponse::err(
            resp.error
                .unwrap_or_else(|| "photon-core rejected the download request".to_owned()),
        )
    }
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    if let Some(log_path) = resolve_log_path()
        && let Some(parent) = log_path.parent()
        && std::fs::create_dir_all(parent).is_ok()
        && let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path)
    {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(file)
            .try_init();
        return;
    }

    // Fallback to stderr only; stdout is strictly reserved for native messaging frames.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(io::stderr)
        .try_init();
}

fn resolve_log_path() -> Option<PathBuf> {
    if let Ok(state_home) = std::env::var("XDG_STATE_HOME")
        && !state_home.trim().is_empty()
    {
        return Some(PathBuf::from(state_home).join("photon/photon-host.log"));
    }
    let home = std::env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(".local/state/photon/photon-host.log"))
}
