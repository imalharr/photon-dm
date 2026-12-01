use std::net::SocketAddr;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, ETAG, RANGE};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use bytes::Bytes;
use futures_util::stream;
use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use sha2::{Digest, Sha256};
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

fn random_bytes(len: usize, seed: u64) -> Bytes {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut buf = vec![0u8; len];
    rng.fill_bytes(&mut buf);
    Bytes::from(buf)
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

fn sha256_file(path: &std::path::Path) -> [u8; 32] {
    let data = std::fs::read(path).expect("read downloaded file");
    sha256_bytes(&data)
}

#[tokio::test]
async fn cli_sigkill_30mib_at_halfway_resumes_under_110_percent_and_matches_sha256() {
    let total_size = 30 * 1024 * 1024usize;
    let payload = random_bytes(total_size, 0x30_30_30);
    let expected_hash = sha256_bytes(&payload);

    let bytes_sent = Arc::new(AtomicU64::new(0));
    let throttle = Arc::new(AtomicBool::new(true));

    let shared_payload = payload.clone();
    let shared_sent = Arc::clone(&bytes_sent);
    let shared_throttle = Arc::clone(&throttle);

    let app = Router::new().route(
        "/crash30.bin",
        any(move |method: Method, headers: HeaderMap| {
            let data = shared_payload.clone();
            let sent = Arc::clone(&shared_sent);
            let slow = Arc::clone(&shared_throttle);
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .header(ETAG, "\"crash30-v1\"")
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
                let is_slow = slow.load(Ordering::Relaxed);
                let chunk_stream = stream::unfold(
                    (slice, 0usize, sent, is_slow),
                    |(buf, pos, sent, is_slow)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        if is_slow {
                            // ~640 KiB/s per connection (~2.5 MiB/s across 4 connections) so
                            // 1s checkpoints lose < 8.5% of 30 MiB on SIGKILL.
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        let next = (pos + 64 * 1024).min(buf.len());
                        let chunk = buf.slice(pos..next);
                        sent.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                        Some((
                            Ok::<Bytes, std::io::Error>(chunk),
                            (buf, next, sent, is_slow),
                        ))
                    },
                );
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(ETAG, "\"crash30-v1\"")
                    .header(CONTENT_RANGE, format!("bytes {start}-{end}/{}", data.len()))
                    .header(CONTENT_LENGTH, (end - start + 1).to_string())
                    .body(Body::from_stream(chunk_stream))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let part_file = tmp.path().join("crash30.bin.part");
    let sidecar_file = tmp.path().join("crash30.bin.part.photon");
    let final_file = tmp.path().join("crash30.bin");
    let bin = env!("CARGO_BIN_EXE_photon");

    let mut child = Command::new(bin)
        .arg(format!("http://{addr}/crash30.bin"))
        .arg("-o")
        .arg(tmp.path())
        .arg("-c")
        .arg("4")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn photon CLI");

    let half_target = (total_size / 2) as u64;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while bytes_sent.load(Ordering::Relaxed) < half_target {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for 50% transfer (sent {} / {})",
            bytes_sent.load(Ordering::Relaxed),
            total_size
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Hard kill with SIGKILL (-9).
    let pid = child.id().expect("child pid");
    let kill_status = Command::new("kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .status()
        .await
        .expect("send SIGKILL");
    assert!(kill_status.success(), "kill -KILL failed");

    let kill_exit = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("child did not terminate after SIGKILL")
        .expect("wait on child");
    assert!(!kill_exit.success(), "SIGKILL child should not exit 0");

    assert!(part_file.exists(), ".part file must exist after SIGKILL");
    assert!(
        sidecar_file.exists(),
        ".part.photon sidecar must exist after SIGKILL"
    );

    // Inspect the interrupted .part file with `photon inspect`.
    let inspect_out = Command::new(bin)
        .arg("inspect")
        .arg(&part_file)
        .output()
        .await
        .expect("run photon inspect");
    assert!(inspect_out.status.success(), "photon inspect failed");
    let inspect_stdout = String::from_utf8_lossy(&inspect_out.stdout);
    assert!(
        inspect_stdout.contains("Resumable:  yes"),
        "expected resumable inspect output, got:\n{inspect_stdout}"
    );

    // Disable throttling and resume with `photon resume <part-file>`.
    throttle.store(false, Ordering::Relaxed);

    let resume_out = Command::new(bin)
        .arg("resume")
        .arg(&part_file)
        .output()
        .await
        .expect("run photon resume");
    assert!(
        resume_out.status.success(),
        "photon resume failed: {}",
        String::from_utf8_lossy(&resume_out.stderr)
    );

    assert!(final_file.exists(), "final file must exist after resume");
    assert!(
        !part_file.exists(),
        ".part file must be removed after resume"
    );
    assert!(
        !sidecar_file.exists(),
        ".part.photon must be removed after resume"
    );
    assert_eq!(sha256_file(&final_file), expected_hash);

    let total_transferred = bytes_sent.load(Ordering::Relaxed);
    let max_allowed = (total_size as u64 * 110) / 100;
    assert!(
        total_transferred < max_allowed,
        "expected total transferred ({total_transferred} bytes) < 110% of {total_size} ({max_allowed} bytes)"
    );
}

#[tokio::test]
async fn cli_url_auto_resumes_existing_part_and_sidecar() {
    let total_size = 4 * 1024 * 1024usize;
    let payload = random_bytes(total_size, 0xA070);
    let expected_hash = sha256_bytes(&payload);

    let bytes_sent = Arc::new(AtomicU64::new(0));
    let throttle = Arc::new(AtomicBool::new(true));

    let shared_payload = payload.clone();
    let shared_sent = Arc::clone(&bytes_sent);
    let shared_throttle = Arc::clone(&throttle);

    let app = Router::new().route(
        "/auto.bin",
        any(move |method: Method, headers: HeaderMap| {
            let data = shared_payload.clone();
            let sent = Arc::clone(&shared_sent);
            let slow = Arc::clone(&shared_throttle);
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .header(ETAG, "\"auto-v1\"")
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
                let is_slow = slow.load(Ordering::Relaxed);
                let chunk_stream = stream::unfold(
                    (slice, 0usize, sent, is_slow),
                    |(buf, pos, sent, is_slow)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        if is_slow {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                        let next = (pos + 64 * 1024).min(buf.len());
                        let chunk = buf.slice(pos..next);
                        sent.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                        Some((
                            Ok::<Bytes, std::io::Error>(chunk),
                            (buf, next, sent, is_slow),
                        ))
                    },
                );
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(ETAG, "\"auto-v1\"")
                    .header(CONTENT_RANGE, format!("bytes {start}-{end}/{}", data.len()))
                    .header(CONTENT_LENGTH, (end - start + 1).to_string())
                    .body(Body::from_stream(chunk_stream))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let bin = env!("CARGO_BIN_EXE_photon");
    let url = format!("http://{addr}/auto.bin");

    let mut child = Command::new(bin)
        .arg(&url)
        .arg("-o")
        .arg(tmp.path())
        .arg("-c")
        .arg("2")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn photon CLI");

    // Wait > 1.2s so at least one periodic checkpoint lands.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let pid = child.id().expect("child pid");
    let _ = Command::new("kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .status()
        .await;
    let _ = child.wait().await;

    // Reset byte counter and re-run `photon <URL>` (auto-resume).
    bytes_sent.store(0, Ordering::Relaxed);
    throttle.store(false, Ordering::Relaxed);

    let out = Command::new(bin)
        .arg(&url)
        .arg("-o")
        .arg(tmp.path())
        .arg("-c")
        .arg("2")
        .output()
        .await
        .expect("re-run photon <URL>");
    assert!(
        out.status.success(),
        "auto-resume failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let final_file = tmp.path().join("auto.bin");
    assert_eq!(sha256_file(&final_file), expected_hash);
    assert!(
        bytes_sent.load(Ordering::Relaxed) < total_size as u64,
        "auto-resume should transfer fewer bytes than total size"
    );
}

#[tokio::test]
async fn cli_resume_replays_saved_auth_headers_from_sidecar() {
    let total_size = 4 * 1024 * 1024usize;
    let payload = random_bytes(total_size, 0xCAFE);
    let expected_hash = sha256_bytes(&payload);

    let throttle = Arc::new(AtomicBool::new(true));
    let shared_payload = payload.clone();
    let shared_throttle = Arc::clone(&throttle);

    let app = Router::new().route(
        "/auth-resume.bin",
        any(move |method: Method, headers: HeaderMap| {
            let data = shared_payload.clone();
            let slow = Arc::clone(&shared_throttle);
            async move {
                let token = headers.get("x-photon-token").and_then(|v| v.to_str().ok());
                if token != Some("resume-secret") {
                    return StatusCode::FORBIDDEN.into_response();
                }
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .header(ETAG, "\"auth-v1\"")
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
                let is_slow = slow.load(Ordering::Relaxed);
                let chunk_stream =
                    stream::unfold((slice, 0usize, is_slow), |(buf, pos, is_slow)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        if is_slow {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                        let next = (pos + 64 * 1024).min(buf.len());
                        let chunk = buf.slice(pos..next);
                        Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next, is_slow)))
                    });
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(ETAG, "\"auth-v1\"")
                    .header(CONTENT_RANGE, format!("bytes {start}-{end}/{}", data.len()))
                    .header(CONTENT_LENGTH, (end - start + 1).to_string())
                    .body(Body::from_stream(chunk_stream))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let part_file = tmp.path().join("auth-resume.bin.part");
    let final_file = tmp.path().join("auth-resume.bin");
    let bin = env!("CARGO_BIN_EXE_photon");

    let mut child = Command::new(bin)
        .arg(format!("http://{addr}/auth-resume.bin"))
        .arg("-o")
        .arg(tmp.path())
        .arg("-c")
        .arg("2")
        .arg("--header")
        .arg("X-Photon-Token: resume-secret")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn photon CLI");

    tokio::time::sleep(Duration::from_millis(1300)).await;
    let pid = child.id().expect("child pid");
    let _ = Command::new("kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .status()
        .await;
    let _ = child.wait().await;

    throttle.store(false, Ordering::Relaxed);

    // Resume WITHOUT passing --header again; CLI must replay headers saved in the sidecar.
    let resume_out = Command::new(bin)
        .arg("resume")
        .arg(&part_file)
        .output()
        .await
        .expect("run photon resume");
    assert!(
        resume_out.status.success(),
        "photon resume should replay saved auth headers, stderr: {}",
        String::from_utf8_lossy(&resume_out.stderr)
    );
    assert_eq!(sha256_file(&final_file), expected_hash);
}

#[tokio::test]
async fn cli_speed_limit_and_limits_subcommand_roundtrip() {
    use std::sync::atomic::AtomicUsize;

    let total_size = 4 * 1024 * 1024usize;
    let payload = random_bytes(total_size, 0xBEEF);
    let expected_hash = sha256_bytes(&payload);
    let active = Arc::new(AtomicUsize::new(0));

    let shared_payload = payload.clone();
    let shared_active = Arc::clone(&active);

    let app = Router::new().route(
        "/cli-limits.bin",
        any(move |method: Method, headers: HeaderMap| {
            let data = shared_payload.clone();
            let active_conns = Arc::clone(&shared_active);
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }
                let prev = active_conns.fetch_add(1, Ordering::SeqCst);
                if prev >= 2 {
                    active_conns.fetch_sub(1, Ordering::SeqCst);
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }

                struct Guard(Arc<AtomicUsize>);
                impl Drop for Guard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let guard = Arc::new(Guard(active_conns));

                let (start, end) = headers
                    .get(RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("bytes="))
                    .and_then(|s| s.split_once('-'))
                    .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
                    .unwrap_or((0, data.len() - 1));
                let slice = data.slice(start..=end);
                let chunk_stream =
                    stream::unfold((slice, 0usize, guard), |(buf, pos, guard)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        let next = (pos + 64 * 1024).min(buf.len());
                        let chunk = buf.slice(pos..next);
                        Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next, guard)))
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
    let xdg_dir = tmp.path().join("xdg_data");
    let bin = env!("CARGO_BIN_EXE_photon");
    let host_key = format!("127.0.0.1:{}", addr.port());

    let started = std::time::Instant::now();
    let dl_out = Command::new(bin)
        .env("XDG_DATA_HOME", &xdg_dir)
        .arg(format!("http://{addr}/cli-limits.bin"))
        .arg("-o")
        .arg(tmp.path())
        .arg("-c")
        .arg("4")
        .arg("-l")
        .arg("2M")
        .output()
        .await
        .expect("run photon with -l 2M");
    let elapsed = started.elapsed();

    assert!(
        dl_out.status.success(),
        "download failed: {}",
        String::from_utf8_lossy(&dl_out.stderr)
    );
    assert_eq!(
        sha256_file(&tmp.path().join("cli-limits.bin")),
        expected_hash
    );
    assert!(
        elapsed >= Duration::from_millis(1400),
        "expected -l 2M to pace 4 MiB download to >= 1.4s, took {elapsed:?}"
    );

    // `photon limits` should show the learned limit of 2 for this host.
    let list_out = Command::new(bin)
        .env("XDG_DATA_HOME", &xdg_dir)
        .arg("limits")
        .output()
        .await
        .expect("run photon limits");
    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(
        list_stdout.contains(&format!("{host_key}: 2")),
        "expected learned limit 2 for {host_key}, got:\n{list_stdout}"
    );

    // `photon limits --clear <host>` should remove it.
    let clear_out = Command::new(bin)
        .env("XDG_DATA_HOME", &xdg_dir)
        .arg("limits")
        .arg("--clear")
        .arg(&host_key)
        .output()
        .await
        .expect("run photon limits --clear");
    assert!(clear_out.status.success());

    let list_after = Command::new(bin)
        .env("XDG_DATA_HOME", &xdg_dir)
        .arg("limits")
        .output()
        .await
        .expect("run photon limits after clear");
    assert!(list_after.status.success());
    let after_stdout = String::from_utf8_lossy(&list_after.stdout);
    assert!(
        after_stdout.contains("No learned per-host connection limits."),
        "expected empty limits after clear, got:\n{after_stdout}"
    );
}
