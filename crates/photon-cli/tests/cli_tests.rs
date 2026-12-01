use std::net::SocketAddr;
use std::process::Stdio;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, RANGE};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use bytes::Bytes;
use futures_util::stream;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::process::Command;

async fn spawn_server(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve axum");
    });
    addr
}

#[tokio::test]
async fn cli_forwards_headers_and_downloads_file() {
    let payload = Bytes::from(vec![0x5Au8; 64 * 1024]);
    let shared = payload.clone();

    let app = Router::new().route(
        "/cli-auth.bin",
        any(move |method: Method, headers: HeaderMap| {
            let body_data = shared.clone();
            async move {
                let token = headers.get("x-photon-token").and_then(|v| v.to_str().ok());
                if token != Some("cli-secret") {
                    return StatusCode::FORBIDDEN.into_response();
                }
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, body_data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_LENGTH, body_data.len().to_string())
                    .body(Body::from(body_data))
                    .expect("200")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let bin = env!("CARGO_BIN_EXE_photon");
    let output = Command::new(bin)
        .arg(format!("http://{addr}/cli-auth.bin"))
        .arg("-o")
        .arg(tmp.path())
        .arg("-c")
        .arg("2")
        .arg("--header")
        .arg("X-Photon-Token: cli-secret")
        .output()
        .await
        .expect("spawn photon CLI");

    assert!(
        output.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let dest = tmp.path().join("cli-auth.bin");
    assert_eq!(std::fs::read(&dest).expect("read output"), payload.as_ref());
}

#[tokio::test]
async fn cli_sigint_cancels_cleanly_and_deletes_part_file() {
    let total_size = 4 * 1024 * 1024usize;
    let payload = Bytes::from(vec![0xA5u8; total_size]);
    let shared = payload.clone();

    let app = Router::new().route(
        "/slow-cli.bin",
        any(move |method: Method, headers: HeaderMap| {
            let data = shared.clone();
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }
                let (start, end) = headers
                    .get(RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("bytes="))
                    .and_then(|s| s.split_once('-'))
                    .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
                    .unwrap_or((0, data.len() - 1));
                let slice = data.slice(start..=end);
                let chunk_stream = stream::unfold((slice, 0usize), |(buf, pos)| async move {
                    if pos >= buf.len() {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let next = (pos + 16 * 1024).min(buf.len());
                    let chunk = buf.slice(pos..next);
                    Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next)))
                });
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(CONTENT_RANGE, format!("bytes {start}-{end}/{}", data.len()))
                    .header(CONTENT_LENGTH, (end - start + 1).to_string())
                    .body(Body::from_stream(chunk_stream))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let part_file = tmp.path().join("slow-cli.bin.part");
    let final_file = tmp.path().join("slow-cli.bin");
    let bin = env!("CARGO_BIN_EXE_photon");

    let mut child = Command::new(bin)
        .arg(format!("http://{addr}/slow-cli.bin"))
        .arg("-o")
        .arg(tmp.path())
        .arg("-c")
        .arg("2")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn photon CLI");

    // Wait until the .part file is created so we know the download is in progress.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !part_file.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for .part file to appear"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let pid = child.id().expect("child pid");
    let kill_status = Command::new("kill")
        .arg("-INT")
        .arg(pid.to_string())
        .status()
        .await
        .expect("send SIGINT");
    assert!(kill_status.success(), "kill -INT failed");

    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("photon CLI did not exit after SIGINT")
        .expect("wait on child");

    assert_eq!(
        status.code(),
        Some(130),
        "expected exit code 130 on Ctrl+C cancel, got: {status:?}"
    );
    assert!(
        !part_file.exists(),
        ".part file must be removed after SIGINT cancel"
    );
    assert!(
        !final_file.exists(),
        "final file must not exist after SIGINT cancel"
    );
}
