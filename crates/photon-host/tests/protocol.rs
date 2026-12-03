#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use photon_core::ipc::{IpcRequest, IpcResponse};
use photon_core::models::CoreStatusSummary;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

fn host_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_photon-host"))
}

fn encode_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn read_frame<R: Read>(reader: &mut R) -> Option<Value> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return None,
        Err(err) => panic!("failed to read frame header: {err}"),
    }
    let len = u32::from_le_bytes(header) as usize;
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .expect("failed to read frame payload");
    let value: Value = serde_json::from_slice(&buf).expect("valid JSON frame");
    Some(value)
}

async fn spawn_fake_core_socket(
    socket_path: &Path,
) -> (Arc<Mutex<Vec<IpcRequest>>>, tokio::task::JoinHandle<()>) {
    let listener = UnixListener::bind(socket_path).expect("bind fake core socket");
    let received: Arc<Mutex<Vec<IpcRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let received_clone = Arc::clone(&received);
    let next_id = Arc::new(AtomicUsize::new(1));

    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let received_inner = Arc::clone(&received_clone);
            let next_id_inner = Arc::clone(&next_id);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let req: IpcRequest =
                        serde_json::from_str(line.trim_end()).expect("valid IPC request");
                    let resp = match &req {
                        IpcRequest::Ping => IpcResponse::pong(),
                        IpcRequest::Status => IpcResponse::status(CoreStatusSummary {
                            active_count: 2,
                            queued_count: 1,
                            seeding_count: 0,
                            total_speed_bps: 4096,
                            ytdlp_available: true,
                        }),
                        IpcRequest::Focus => IpcResponse::ok(Some("focus_requested".to_owned())),
                        IpcRequest::AddDownload { url, .. } => {
                            if url.contains("reject-me") {
                                IpcResponse::err("rejected by test server")
                            } else {
                                let seq = next_id_inner.fetch_add(1, Ordering::Relaxed);
                                IpcResponse::added(format!("dl-fake-{seq}"))
                            }
                        }
                    };
                    received_inner.lock().unwrap().push(req);
                    let mut resp_line = serde_json::to_string(&resp).unwrap();
                    resp_line.push('\n');
                    let _ = write_half.write_all(resp_line.as_bytes()).await;
                    let _ = write_half.flush().await;
                    line.clear();
                }
            });
        }
    });

    (received, handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn valid_hello_ping_and_add_forward_to_core_socket() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("photon.sock");
    let state_dir = tmp.path().join("state");
    let (received, server) = spawn_fake_core_socket(&sock_path).await;

    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    // Feed hello byte-by-byte to exercise partial reads.
    let hello = encode_frame(br#"{"type":"hello"}"#);
    for byte in &hello {
        stdin.write_all(&[*byte]).unwrap();
        stdin.flush().unwrap();
    }
    let hello_resp = read_frame(&mut stdout).expect("hello reply");
    assert_eq!(hello_resp["ok"], true);
    assert_eq!(hello_resp["app_running"], true);
    assert_eq!(hello_resp["protocol_version"], 1);
    assert!(hello_resp["version"].is_string());

    // Ping
    let ping = encode_frame(br#"{"type":"ping"}"#);
    stdin.write_all(&ping).unwrap();
    stdin.flush().unwrap();
    let ping_resp = read_frame(&mut stdout).expect("ping reply");
    assert_eq!(ping_resp["ok"], true);
    assert_eq!(ping_resp["message"], "pong");
    assert_eq!(ping_resp["app_running"], true);

    // Add with full metadata including sensitive cookie
    let add_payload = json!({
        "type": "add",
        "url": "https://cdn.example.org/releases/distro.iso",
        "referrer": "https://cdn.example.org/downloads",
        "cookies": "session=secret-cookie-value-999",
        "user_agent": "Mozilla/5.0 PhotonTest",
        "filename": "distro.iso",
        "size": 104_857_600u64,
        "mime": "application/x-iso9660-image"
    })
    .to_string();
    stdin
        .write_all(&encode_frame(add_payload.as_bytes()))
        .unwrap();
    stdin.flush().unwrap();
    let add_resp = read_frame(&mut stdout).expect("add reply");
    assert_eq!(add_resp["ok"], true);
    assert_eq!(add_resp["id"], "dl-fake-1");

    drop(stdin);
    let status = child.wait().expect("wait host");
    assert!(status.success());

    // Verify IPC server received the exact AddDownload payload.
    let requests = received.lock().unwrap();
    let add_ipc = requests
        .iter()
        .find(|r| matches!(r, IpcRequest::AddDownload { .. }))
        .expect("AddDownload IPC call");
    match add_ipc {
        IpcRequest::AddDownload {
            url,
            referrer,
            cookies,
            filename_hint,
            size_hint,
            user_agent,
            mime_type,
            ..
        } => {
            assert_eq!(url, "https://cdn.example.org/releases/distro.iso");
            assert_eq!(
                referrer.as_deref(),
                Some("https://cdn.example.org/downloads")
            );
            assert_eq!(cookies.as_deref(), Some("session=secret-cookie-value-999"));
            assert_eq!(filename_hint.as_deref(), Some("distro.iso"));
            assert_eq!(*size_hint, Some(104_857_600));
            assert_eq!(user_agent.as_deref(), Some("Mozilla/5.0 PhotonTest"));
            assert_eq!(mime_type.as_deref(), Some("application/x-iso9660-image"));
        }
        _ => unreachable!(),
    }

    // Verify log file was created and never contains the cookie value.
    let log_file = state_dir.join("photon/photon-host.log");
    let log_contents = std::fs::read_to_string(&log_file).expect("host log file exists");
    assert!(!log_contents.contains("secret-cookie-value-999"));

    server.abort();
}

#[tokio::test]
async fn malformed_json_returns_error_and_host_stays_alive() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("photon.sock");
    let state_dir = tmp.path().join("state");

    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    stdin.write_all(&encode_frame(b"{not valid json")).unwrap();
    stdin.flush().unwrap();
    let err_resp = read_frame(&mut stdout).expect("error reply");
    assert_eq!(err_resp["ok"], false);
    assert!(err_resp["error"].as_str().unwrap().contains("invalid JSON"));

    // Subsequent valid ping still succeeds.
    stdin
        .write_all(&encode_frame(br#"{"type":"ping"}"#))
        .unwrap();
    stdin.flush().unwrap();
    let ping_resp = read_frame(&mut stdout).expect("ping reply");
    assert_eq!(ping_resp["ok"], true);
    assert_eq!(ping_resp["app_running"], false);

    drop(stdin);
    let status = child.wait().expect("wait host");
    assert!(status.success());
}

#[test]
fn oversized_frame_is_rejected_cleanly() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("photon.sock");
    let state_dir = tmp.path().join("state");

    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    // Claim a 2 MiB message without sending 2 MiB of data.
    let oversized_len: u32 = 2 * 1024 * 1024;
    stdin.write_all(&oversized_len.to_le_bytes()).unwrap();
    stdin.flush().unwrap();

    let resp = read_frame(&mut stdout).expect("oversized error reply");
    assert_eq!(resp["ok"], false);
    assert!(
        resp["error"]
            .as_str()
            .unwrap()
            .contains("exceeds maximum limit")
    );

    drop(stdin);
    let status = child.wait().expect("wait host");
    assert!(status.success());
}

#[test]
fn truncated_frames_exit_cleanly_without_stdout_garbage() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("photon.sock");
    let state_dir = tmp.path().join("state");

    // Case 1: truncated 2-byte header
    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&[0x10, 0x00])
        .unwrap();
    let out = child.wait_with_output().expect("wait");
    assert!(out.status.success());
    assert!(out.stdout.is_empty());

    // Case 2: valid length header (20 bytes) with only 5 bytes of payload
    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");
    let mut buf = Vec::new();
    buf.extend_from_slice(&20u32.to_le_bytes());
    buf.extend_from_slice(b"{\"typ");
    child.stdin.take().unwrap().write_all(&buf).unwrap();
    let out = child.wait_with_output().expect("wait");
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
}

#[test]
fn app_not_running_launches_fake_app_and_waits_for_socket() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("delayed.sock");
    let state_dir = tmp.path().join("state");
    let capture_path = tmp.path().join("captured.json");
    let fake_app = tmp.path().join("fake-photon-app.sh");

    // Fake photon-app script that sleeps 150ms, binds a Unix socket, handles Ping + AddDownload, then exits.
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, socket, time

sock_path = {sock:?}
capture_path = {capture:?}
time.sleep(0.15)
if os.path.exists(sock_path):
    os.unlink(sock_path)
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(4)
srv.settimeout(5.0)
handled_add = False
while not handled_add:
    conn, _ = srv.accept()
    with conn:
        data = b""
        while b"\n" not in data:
            chunk = conn.recv(65536)
            if not chunk:
                break
            data += chunk
        if not data:
            continue
        req = json.loads(data.decode("utf-8").strip())
        if req.get("type") == "ping":
            resp = {{"ok": True, "version": 1, "message": "pong"}}
        elif req.get("type") == "add_download":
            with open(capture_path, "w") as f:
                json.dump(req, f)
            resp = {{"ok": True, "id": "dl-launched-777", "message": "queued"}}
            handled_add = True
        else:
            resp = {{"ok": False, "error": "unexpected"}}
        conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))
srv.close()
"#,
        sock = sock_path.to_str().unwrap(),
        capture = capture_path.to_str().unwrap(),
    );
    std::fs::write(&fake_app, script).expect("write fake app");
    std::fs::set_permissions(&fake_app, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("PHOTON_APP_BIN", &fake_app)
        .env("PHOTON_LAUNCH_TIMEOUT_MS", "3000")
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    // Hello reports app_running = false without launching.
    stdin
        .write_all(&encode_frame(br#"{"type":"hello"}"#))
        .unwrap();
    stdin.flush().unwrap();
    let hello_resp = read_frame(&mut stdout).expect("hello reply");
    assert_eq!(hello_resp["ok"], true);
    assert_eq!(hello_resp["app_running"], false);

    // Add launches fake_app, waits for socket, and forwards the download.
    let add = json!({
        "type": "add",
        "url": "https://example.org/archive.tar.xz",
        "filename": "archive.tar.xz",
        "size": 42_000_000u64,
        "mime": "application/x-xz"
    })
    .to_string();
    stdin.write_all(&encode_frame(add.as_bytes())).unwrap();
    stdin.flush().unwrap();
    let add_resp = read_frame(&mut stdout).expect("add reply");
    assert_eq!(add_resp["ok"], true);
    assert_eq!(add_resp["id"], "dl-launched-777");

    drop(stdin);
    let status = child.wait().expect("wait host");
    assert!(status.success());

    // Confirm captured IPC payload from launched fake app.
    std::thread::sleep(Duration::from_millis(50));
    let captured: Value =
        serde_json::from_str(&std::fs::read_to_string(&capture_path).unwrap()).unwrap();
    assert_eq!(captured["url"], "https://example.org/archive.tar.xz");
    assert_eq!(captured["filename_hint"], "archive.tar.xz");
    assert_eq!(captured["size_hint"], 42_000_000);
    assert_eq!(captured["mime_type"], "application/x-xz");
}

#[test]
fn app_not_running_and_missing_binary_returns_error() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("missing.sock");
    let state_dir = tmp.path().join("state");

    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("PHOTON_APP_BIN", tmp.path().join("does-not-exist"))
        .env("PHOTON_LAUNCH_TIMEOUT_MS", "300")
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    let add = br#"{"type":"add","url":"https://example.org/file.zip"}"#;
    stdin.write_all(&encode_frame(add)).unwrap();
    stdin.flush().unwrap();

    let resp = read_frame(&mut stdout).expect("error reply");
    assert_eq!(resp["ok"], false);
    assert!(resp["error"].as_str().unwrap().contains("failed to launch"));

    drop(stdin);
    let status = child.wait().expect("wait host");
    assert!(status.success());
}

#[test]
fn concurrent_cold_start_launches_app_only_once() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("concurrent.sock");
    let state_dir = tmp.path().join("state");
    let launch_log = tmp.path().join("launches.log");
    let fake_app = tmp.path().join("fake-photon-app-concurrent");

    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, socket, time

sock_path = {sock:?}
launch_log = {launch_log:?}

with open(launch_log, "a") as f:
    f.write(str(os.getpid()) + "\n")

time.sleep(0.2)

srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(16)
srv.settimeout(5.0)
handled = 0
while handled < 3:
    conn, _ = srv.accept()
    with conn:
        data = b""
        while b"\n" not in data:
            chunk = conn.recv(65536)
            if not chunk:
                break
            data += chunk
        if not data:
            continue
        req = json.loads(data.decode("utf-8").strip())
        if req.get("type") == "ping":
            resp = {{"ok": True, "version": 1, "message": "pong"}}
        elif req.get("type") == "add_download":
            handled += 1
            resp = {{"ok": True, "id": f"dl-{{handled}}", "message": "queued"}}
        else:
            resp = {{"ok": False, "error": "unexpected"}}
        conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))
srv.close()
"#,
        sock = sock_path.to_str().unwrap(),
        launch_log = launch_log.to_str().unwrap(),
    );
    std::fs::write(&fake_app, script).expect("write fake app");
    std::fs::set_permissions(&fake_app, std::fs::Permissions::from_mode(0o755)).unwrap();

    let handles: Vec<_> = (0..3)
        .map(|idx| {
            let sock = sock_path.clone();
            let app = fake_app.clone();
            let state = state_dir.clone();
            std::thread::spawn(move || {
                let mut child = Command::new(host_bin())
                    .env("PHOTON_SOCKET_PATH", &sock)
                    .env("PHOTON_APP_BIN", &app)
                    .env("PHOTON_LAUNCH_TIMEOUT_MS", "4000")
                    .env("XDG_STATE_HOME", &state)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .expect("spawn photon-host");

                let mut stdin = child.stdin.take().unwrap();
                let mut stdout = child.stdout.take().unwrap();

                let add = json!({
                    "type": "add",
                    "url": format!("https://example.org/file-{idx}.iso")
                })
                .to_string();
                stdin.write_all(&encode_frame(add.as_bytes())).unwrap();
                stdin.flush().unwrap();

                let resp = read_frame(&mut stdout).expect("add reply");
                assert_eq!(resp["ok"], true, "worker {idx} failed: {resp}");

                drop(stdin);
                let status = child.wait().expect("wait host");
                assert!(status.success());
            })
        })
        .collect();

    for handle in handles {
        handle.join().expect("worker panicked");
    }

    let launches: Vec<_> = std::fs::read_to_string(&launch_log)
        .expect("read launch log")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        launches.len(),
        1,
        "expected exactly 1 app launch, got {launches:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_queries_running_core_and_never_launches_when_stopped() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("status.sock");
    let state_dir = tmp.path().join("state");
    let launch_marker = tmp.path().join("should-not-launch.marker");
    let fake_app = tmp.path().join("marker-app.sh");

    let script = format!("#!/bin/sh\ntouch {}\n", launch_marker.to_str().unwrap());
    std::fs::write(&fake_app, script).expect("write marker script");
    std::fs::set_permissions(&fake_app, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 1) Socket absent -> status returns stopped counts and NEVER launches PHOTON_APP_BIN.
    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("PHOTON_APP_BIN", &fake_app)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    stdin
        .write_all(&encode_frame(br#"{"type":"status"}"#))
        .unwrap();
    stdin.flush().unwrap();
    let stopped_resp = read_frame(&mut stdout).expect("status reply");
    assert_eq!(stopped_resp["ok"], true);
    assert_eq!(stopped_resp["app_running"], false);
    assert_eq!(stopped_resp["active_count"], 0);
    assert_eq!(stopped_resp["queued_count"], 0);
    assert!(stopped_resp.get("ytdlp_available").is_none());

    drop(stdin);
    assert!(child.wait().expect("wait host").success());
    assert!(
        !launch_marker.exists(),
        "status request must never launch photon-app"
    );

    // 2) Socket running -> status forwards IpcRequest::Status and returns counts.
    let (received, server) = spawn_fake_core_socket(&sock_path).await;
    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    stdin
        .write_all(&encode_frame(br#"{"type":"status"}"#))
        .unwrap();
    stdin.flush().unwrap();
    let running_resp = read_frame(&mut stdout).expect("status reply");
    assert_eq!(running_resp["ok"], true);
    assert_eq!(running_resp["app_running"], true);
    assert_eq!(running_resp["active_count"], 2);
    assert_eq!(running_resp["queued_count"], 1);
    assert_eq!(running_resp["ytdlp_available"], true);

    drop(stdin);
    assert!(child.wait().expect("wait host").success());
    assert!(
        received
            .lock()
            .unwrap()
            .iter()
            .any(|r| matches!(r, IpcRequest::Status))
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn add_with_ytdlp_format_and_add_batch_work_without_cookie_leaks() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("batch.sock");
    let state_dir = tmp.path().join("state");
    let (received, server) = spawn_fake_core_socket(&sock_path).await;

    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    // Single add with ytdlp_format
    let media_add = json!({
        "type": "add",
        "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        "ytdlp_format": "bestvideo[height<=1080]+bestaudio/best[height<=1080]",
        "cookies": "yt_secret=topsecret_media"
    })
    .to_string();
    stdin
        .write_all(&encode_frame(media_add.as_bytes()))
        .unwrap();
    stdin.flush().unwrap();
    let media_resp = read_frame(&mut stdout).expect("media add reply");
    assert_eq!(media_resp["ok"], true);

    // Empty add_batch rejected cleanly
    let empty_batch = br#"{"type":"add_batch","items":[]}"#;
    stdin.write_all(&encode_frame(empty_batch)).unwrap();
    stdin.flush().unwrap();
    let empty_resp = read_frame(&mut stdout).expect("empty batch reply");
    assert_eq!(empty_resp["ok"], false);
    assert!(
        empty_resp["error"]
            .as_str()
            .unwrap()
            .contains("must not be empty")
    );

    // Multi-item add_batch with partial rejection
    let batch_payload = json!({
        "type": "add_batch",
        "items": [
            {
                "url": "https://cdn.example.org/a.iso",
                "cookies": "batch_cookie=secret_batch_1",
                "filename": "a.iso"
            },
            {
                "url": "https://cdn.example.org/reject-me.zip"
            },
            {
                "url": "https://cdn.example.org/b.tar.xz",
                "ytdlp_format": "bestaudio/best"
            }
        ]
    })
    .to_string();
    stdin
        .write_all(&encode_frame(batch_payload.as_bytes()))
        .unwrap();
    stdin.flush().unwrap();
    let batch_resp = read_frame(&mut stdout).expect("batch reply");
    assert_eq!(batch_resp["ok"], true);
    assert_eq!(batch_resp["added_count"], 2);
    assert_eq!(batch_resp["ids"].as_array().unwrap().len(), 2);
    assert_eq!(batch_resp["message"], "queued 2 of 3");

    drop(stdin);
    assert!(child.wait().expect("wait host").success());

    let requests = received.lock().unwrap();
    let ytdlp_add = requests
        .iter()
        .find(|r| {
            matches!(
                r,
                IpcRequest::AddDownload { url, .. }
                if url == "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
            )
        })
        .expect("yt-dlp AddDownload forwarded");
    match ytdlp_add {
        IpcRequest::AddDownload { ytdlp_format, .. } => {
            assert_eq!(
                ytdlp_format.as_deref(),
                Some("bestvideo[height<=1080]+bestaudio/best[height<=1080]")
            );
        }
        _ => unreachable!(),
    }

    let log_file = state_dir.join("photon/photon-host.log");
    let log_contents = std::fs::read_to_string(&log_file).expect("host log file exists");
    assert!(!log_contents.contains("topsecret_media"));
    assert!(!log_contents.contains("secret_batch_1"));

    server.abort();
}

#[test]
fn add_batch_cold_start_launches_app_once() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("batch-cold.sock");
    let state_dir = tmp.path().join("state");
    let launch_log = tmp.path().join("batch-launches.log");
    let fake_app = tmp.path().join("fake-batch-app.sh");

    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, socket, time

sock_path = {sock:?}
launch_log = {launch_log:?}

with open(launch_log, "a") as f:
    f.write(str(os.getpid()) + "\n")

time.sleep(0.1)
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(8)
srv.settimeout(5.0)
handled = 0
while handled < 2:
    conn, _ = srv.accept()
    with conn:
        data = b""
        while b"\n" not in data:
            chunk = conn.recv(65536)
            if not chunk:
                break
            data += chunk
        if not data:
            continue
        req = json.loads(data.decode("utf-8").strip())
        if req.get("type") == "ping":
            resp = {{"ok": True, "version": 1, "message": "pong"}}
        elif req.get("type") == "add_download":
            handled += 1
            resp = {{"ok": True, "id": f"dl-cold-{{handled}}", "message": "queued"}}
        else:
            resp = {{"ok": False, "error": "unexpected"}}
        conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))
srv.close()
"#,
        sock = sock_path.to_str().unwrap(),
        launch_log = launch_log.to_str().unwrap(),
    );
    std::fs::write(&fake_app, script).expect("write fake app");
    std::fs::set_permissions(&fake_app, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("PHOTON_APP_BIN", &fake_app)
        .env("PHOTON_LAUNCH_TIMEOUT_MS", "3000")
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    let batch = json!({
        "type": "add_batch",
        "items": [
            { "url": "https://example.org/one.iso" },
            { "url": "https://example.org/two.zip" }
        ]
    })
    .to_string();
    stdin.write_all(&encode_frame(batch.as_bytes())).unwrap();
    stdin.flush().unwrap();
    let resp = read_frame(&mut stdout).expect("batch reply");
    assert_eq!(resp["ok"], true);
    assert_eq!(resp["added_count"], 2);
    assert_eq!(resp["ids"], json!(["dl-cold-1", "dl-cold-2"]));

    drop(stdin);
    assert!(child.wait().expect("wait host").success());

    let launches: Vec<_> = std::fs::read_to_string(&launch_log)
        .expect("launch log")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(launches.len(), 1);
}

#[test]
fn status_on_stale_unix_socket_returns_stopped_without_launching() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("stale.sock");
    let state_dir = tmp.path().join("state");
    let launch_marker = tmp.path().join("should-not-launch.marker");
    let fake_app = tmp.path().join("marker-app.sh");

    std::fs::write(
        &fake_app,
        format!("#!/bin/sh\ntouch {}\n", launch_marker.to_str().unwrap()),
    )
    .expect("write marker script");
    std::fs::set_permissions(&fake_app, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Create a stale Unix socket file with no active listener.
    {
        let _listener = std::os::unix::net::UnixListener::bind(&sock_path).expect("bind stale");
    }
    assert!(sock_path.exists());

    let mut child = Command::new(host_bin())
        .env("PHOTON_SOCKET_PATH", &sock_path)
        .env("PHOTON_APP_BIN", &fake_app)
        .env("XDG_STATE_HOME", &state_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn photon-host");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    stdin
        .write_all(&encode_frame(br#"{"type":"status"}"#))
        .unwrap();
    stdin.flush().unwrap();
    let resp = read_frame(&mut stdout).expect("status reply");
    assert_eq!(resp["ok"], true);
    assert_eq!(resp["app_running"], false);
    assert_eq!(resp["active_count"], 0);
    assert_eq!(resp["queued_count"], 0);

    drop(stdin);
    assert!(child.wait().expect("wait host").success());
    assert!(!launch_marker.exists());
}
