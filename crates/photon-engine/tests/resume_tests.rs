use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{
    ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE,
};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use bytes::Bytes;
use futures_util::stream;
use photon_engine::{DownloadConfig, DownloadError, DownloadStatus, Downloader, sidecar_path};
use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;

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
    let data = std::fs::read(path).expect("read file");
    sha256_bytes(&data)
}

fn parse_range_header(headers: &HeaderMap, total: usize) -> Option<(usize, usize)> {
    let raw = headers.get(RANGE)?.to_str().ok()?.trim();
    let rest = raw.strip_prefix("bytes=")?;
    let (start_s, end_s) = rest.split_once('-')?;
    let start: usize = start_s.parse().ok()?;
    let end: usize = if end_s.is_empty() {
        total.checked_sub(1)?
    } else {
        end_s.parse::<usize>().ok()?.min(total.checked_sub(1)?)
    };
    if start > end || start >= total {
        return None;
    }
    Some((start, end))
}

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

#[derive(Clone)]
struct VersionedPayload {
    data: Bytes,
    etag: String,
    last_modified: String,
}

#[tokio::test]
async fn pause_then_resume_in_same_process() {
    let total_size = 4 * 1024 * 1024usize;
    let data = random_bytes(total_size, 0x2026);
    let expected_hash = sha256_bytes(&data);

    let bytes_sent = Arc::new(AtomicU64::new(0));
    let throttle = Arc::new(AtomicBool::new(true));
    let seen_if_ranges: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let shared_data = data.clone();
    let shared_sent = Arc::clone(&bytes_sent);
    let shared_throttle = Arc::clone(&throttle);
    let shared_if_ranges = Arc::clone(&seen_if_ranges);

    let app = Router::new().route(
        "/resumable.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            let sent = Arc::clone(&shared_sent);
            let slow = Arc::clone(&shared_throttle);
            let if_ranges = Arc::clone(&shared_if_ranges);
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, payload.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .header(ETAG, "\"etag-v1\"")
                        .body(Body::empty())
                        .expect("head");
                }

                if let Some(ir) = headers.get(IF_RANGE).and_then(|v| v.to_str().ok()) {
                    if_ranges.lock().expect("lock").push(ir.to_owned());
                }

                let Some((start, end)) = parse_range_header(&headers, payload.len()) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let slice = payload.slice(start..=end);
                let is_slow = slow.load(Ordering::Relaxed);
                let chunk_stream = stream::unfold(
                    (slice, 0usize, sent, is_slow),
                    |(buf, pos, sent, is_slow)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        if is_slow {
                            tokio::time::sleep(Duration::from_millis(20)).await;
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
                    .header(ETAG, "\"etag-v1\"")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, (end - start + 1).to_string())
                    .body(Body::from_stream(chunk_stream))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let downloader = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = downloader.start(format!("http://{addr}/resumable.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done < 512 * 1024 {
        rx.changed().await.expect("progress channel open");
    }
    handle.pause();
    let err = handle
        .await_finish()
        .await
        .expect_err("pause must return Paused error");
    assert!(matches!(err, DownloadError::Paused));

    let part_file = tmp.path().join("resumable.bin.part");
    let sc_file = sidecar_path(&part_file);
    assert!(part_file.exists(), ".part file should remain after pause");
    assert!(
        sc_file.exists(),
        ".part.photon sidecar should remain after pause"
    );

    let info = downloader.inspect(&part_file);
    assert!(info.resumable);
    assert!(info.bytes_done >= 512 * 1024);
    assert_eq!(info.total_size, Some(total_size as u64));

    // Reset counter and disable throttling for fast resume.
    bytes_sent.store(0, Ordering::Relaxed);
    throttle.store(false, Ordering::Relaxed);

    let resume_handle = downloader.resume(&part_file);
    let resume_rx = resume_handle.progress();
    let final_path = resume_handle
        .await_finish()
        .await
        .expect("resume should complete");

    assert_eq!(sha256_file(&final_path), expected_hash);
    assert!(!part_file.exists(), ".part should be removed after finish");
    assert!(!sc_file.exists(), "sidecar should be removed after finish");

    let resumed_bytes_sent = bytes_sent.load(Ordering::Relaxed);
    assert!(
        resumed_bytes_sent < total_size as u64,
        "resume should transfer fewer bytes than total size ({resumed_bytes_sent} vs {total_size})"
    );
    assert!(
        resume_rx.borrow().restarted_reason.is_none(),
        "clean resume should not report a restart"
    );
    assert_eq!(resume_rx.borrow().status, DownloadStatus::Completed);

    let irs = seen_if_ranges.lock().expect("lock");
    assert!(
        !irs.is_empty() && irs.iter().all(|v| v == "\"etag-v1\""),
        "expected If-Range: \"etag-v1\" on resume requests, got: {irs:?}"
    );
}

#[tokio::test]
async fn etag_change_between_runs_restarts_cleanly_and_matches_new_sha256() {
    let v1 = VersionedPayload {
        data: random_bytes(4 * 1024 * 1024, 0x1111),
        etag: "\"v1\"".to_owned(),
        last_modified: "Mon, 01 Jan 2024 00:00:00 GMT".to_owned(),
    };
    let v2 = VersionedPayload {
        data: random_bytes(4 * 1024 * 1024, 0x2222),
        etag: "\"v2\"".to_owned(),
        last_modified: "Tue, 02 Jan 2024 00:00:00 GMT".to_owned(),
    };
    let expected_v2_hash = sha256_bytes(&v2.data);

    let current = Arc::new(Mutex::new(v1));
    let throttle = Arc::new(AtomicBool::new(true));

    let shared_cur = Arc::clone(&current);
    let shared_throttle = Arc::clone(&throttle);

    let app = Router::new().route(
        "/changing.bin",
        any(move |method: Method, headers: HeaderMap| {
            let cur = Arc::clone(&shared_cur);
            let slow = Arc::clone(&shared_throttle);
            async move {
                let state = cur.lock().expect("lock").clone();
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, state.data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .header(ETAG, state.etag)
                        .header(LAST_MODIFIED, state.last_modified)
                        .body(Body::empty())
                        .expect("head");
                }

                // Honor If-Range strictly per RFC 9110.
                if let Some(ir) = headers.get(IF_RANGE).and_then(|v| v.to_str().ok())
                    && ir != state.etag
                    && ir != state.last_modified
                {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, state.data.len().to_string())
                        .header(ETAG, state.etag)
                        .header(LAST_MODIFIED, state.last_modified)
                        .body(Body::from(state.data))
                        .expect("200 on If-Range mismatch");
                }

                let Some((start, end)) = parse_range_header(&headers, state.data.len()) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let slice = state.data.slice(start..=end);
                let is_slow = slow.load(Ordering::Relaxed);
                let chunk_stream =
                    stream::unfold((slice, 0usize, is_slow), |(buf, pos, is_slow)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        if is_slow {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        let next = (pos + 64 * 1024).min(buf.len());
                        let chunk = buf.slice(pos..next);
                        Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next, is_slow)))
                    });

                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(ETAG, state.etag)
                    .header(LAST_MODIFIED, state.last_modified)
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", state.data.len()),
                    )
                    .header(CONTENT_LENGTH, (end - start + 1).to_string())
                    .body(Body::from_stream(chunk_stream))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let downloader = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    // Start v1 and pause partway.
    let handle = downloader.start(format!("http://{addr}/changing.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done < 512 * 1024 {
        rx.changed().await.expect("progress open");
    }
    handle.pause();
    let err = handle.await_finish().await.expect_err("paused");
    assert!(matches!(err, DownloadError::Paused));

    // Switch remote resource to v2 (different ETag and content).
    *current.lock().expect("lock") = v2;
    throttle.store(false, Ordering::Relaxed);

    let part_file = tmp.path().join("changing.bin.part");
    let resume_handle = downloader.resume(&part_file);
    let resume_rx = resume_handle.progress();
    let final_path = resume_handle
        .await_finish()
        .await
        .expect("should restart cleanly and succeed with v2");

    assert_eq!(sha256_file(&final_path), expected_v2_hash);
    assert!(
        resume_rx
            .borrow()
            .restarted_reason
            .as_deref()
            .is_some_and(|r| r.contains("ETag")),
        "expected restarted_reason mentioning ETag, got: {:?}",
        resume_rx.borrow().restarted_reason
    );
    assert!(!part_file.exists());
    assert!(!sidecar_path(&part_file).exists());
}

#[tokio::test]
async fn if_range_200_response_triggers_clean_restart() {
    let v1 = random_bytes(4 * 1024 * 1024, 0x3333);
    let v2 = random_bytes(3 * 1024 * 1024, 0x4444);
    let expected_v2_hash = sha256_bytes(&v2);

    // Phase 0: serve v1 with ETag "v1".
    // Phase 1: HEAD still reports v1 (simulating race), but GET with If-Range: "v1" returns 200 OK
    //          and advances phase to 2 (v2 with ETag "v2").
    let phase = Arc::new(AtomicU64::new(0));
    let throttle = Arc::new(AtomicBool::new(true));

    let shared_v1 = v1.clone();
    let shared_v2 = v2.clone();
    let shared_phase = Arc::clone(&phase);
    let shared_throttle = Arc::clone(&throttle);

    let app = Router::new().route(
        "/ifrange-race.bin",
        any(move |method: Method, headers: HeaderMap| {
            let d1 = shared_v1.clone();
            let d2 = shared_v2.clone();
            let ph = Arc::clone(&shared_phase);
            let slow = Arc::clone(&shared_throttle);
            async move {
                let p = ph.load(Ordering::SeqCst);
                let (data, etag) = if p < 2 {
                    (d1, "\"v1\"")
                } else {
                    (d2, "\"v2\"")
                };

                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .header(ETAG, etag)
                        .body(Body::empty())
                        .expect("head");
                }

                if p == 1 && headers.get(IF_RANGE).is_some() {
                    // Simulate resource changing between HEAD and GET: return 200 OK per RFC 9110.
                    ph.store(2, Ordering::SeqCst);
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ETAG, "\"v2\"")
                        .body(Body::from(data))
                        .expect("200 on If-Range failure");
                }

                let Some((start, end)) = parse_range_header(&headers, data.len()) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let slice = data.slice(start..=end);
                let is_slow = slow.load(Ordering::Relaxed);
                let chunk_stream =
                    stream::unfold((slice, 0usize, is_slow), |(buf, pos, is_slow)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        if is_slow {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        let next = (pos + 64 * 1024).min(buf.len());
                        let chunk = buf.slice(pos..next);
                        Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next, is_slow)))
                    });

                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(ETAG, etag)
                    .header(CONTENT_RANGE, format!("bytes {start}-{end}/{}", data.len()))
                    .header(CONTENT_LENGTH, (end - start + 1).to_string())
                    .body(Body::from_stream(chunk_stream))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let downloader = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = downloader.start(format!("http://{addr}/ifrange-race.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done < 256 * 1024 {
        rx.changed().await.expect("progress open");
    }
    handle.pause();
    assert!(matches!(
        handle.await_finish().await,
        Err(DownloadError::Paused)
    ));

    phase.store(1, Ordering::SeqCst);
    throttle.store(false, Ordering::Relaxed);

    let part_file = tmp.path().join("ifrange-race.bin.part");
    let resume_handle = downloader.resume(&part_file);
    let resume_rx = resume_handle.progress();
    let final_path = resume_handle
        .await_finish()
        .await
        .expect("should restart on HTTP 200 and finish with v2");

    assert_eq!(sha256_file(&final_path), expected_v2_hash);
    assert!(
        resume_rx
            .borrow()
            .restarted_reason
            .as_deref()
            .is_some_and(|r| r.contains("200")),
        "expected restarted_reason mentioning HTTP 200, got: {:?}",
        resume_rx.borrow().restarted_reason
    );
}

#[tokio::test]
async fn corrupt_and_unknown_version_sidecar_never_crash_and_restart_cleanly() {
    let data = random_bytes(2 * 1024 * 1024, 0x5555);
    let expected_hash = sha256_bytes(&data);
    let shared = data.clone();

    let app = Router::new().route(
        "/corrupt.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared.clone();
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, payload.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }
                let Some((start, end)) = parse_range_header(&headers, payload.len()) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let slice = payload.slice(start..=end);
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, slice.len().to_string())
                    .body(Body::from(slice))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let part_file = tmp.path().join("corrupt.bin.part");
    let sc_file = sidecar_path(&part_file);

    // Plant a .part file with garbage sidecar JSON.
    std::fs::write(&part_file, vec![0xFFu8; 4096]).expect("write part");
    std::fs::write(&sc_file, b"{{broken json!!!").expect("write corrupt sidecar");

    let downloader = Downloader::new(DownloadConfig {
        max_connections: 2,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    // inspect() must report not resumable and never panic.
    let info = downloader.inspect(&part_file);
    assert!(!info.resumable);
    assert!(info.reason.is_some());

    // resume() must return NotResumable and never panic.
    let resume_err = downloader
        .resume(&part_file)
        .await_finish()
        .await
        .expect_err("corrupt sidecar should not be resumable directly");
    assert!(matches!(resume_err, DownloadError::NotResumable { .. }));

    // start(url) must discard the corrupt .part + sidecar, emit restart reason, and succeed cleanly.
    let handle = downloader.start(format!("http://{addr}/corrupt.bin"));
    let rx = handle.progress();
    let final_path = handle
        .await_finish()
        .await
        .expect("start should recover from corrupt sidecar");
    assert_eq!(sha256_file(&final_path), expected_hash);
    assert!(rx.borrow().restarted_reason.is_some());

    // Also test unknown sidecar version via start(url).
    std::fs::remove_file(&final_path).expect("remove first output");
    std::fs::write(&part_file, vec![0xAAu8; 4096]).expect("write part");
    std::fs::write(&sc_file, br#"{"version": 999}"#).expect("write unknown version sidecar");

    let handle2 = downloader.start(format!("http://{addr}/corrupt.bin"));
    let rx2 = handle2.progress();
    let final_path2 = handle2
        .await_finish()
        .await
        .expect("start should recover from unknown sidecar version");
    assert_eq!(sha256_file(&final_path2), expected_hash);
    assert!(
        rx2.borrow()
            .restarted_reason
            .as_deref()
            .is_some_and(|r| r.contains("unsupported sidecar version"))
    );
}

#[tokio::test]
async fn truncated_part_file_clamps_progress_and_resumes_correctly() {
    let total_size = 4 * 1024 * 1024usize;
    let data = random_bytes(total_size, 0x6666);
    let expected_hash = sha256_bytes(&data);
    let throttle = Arc::new(AtomicBool::new(true));

    let shared_data = data.clone();
    let shared_throttle = Arc::clone(&throttle);

    let app = Router::new().route(
        "/truncate.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            let slow = Arc::clone(&shared_throttle);
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, payload.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }
                let Some((start, end)) = parse_range_header(&headers, payload.len()) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let slice = payload.slice(start..=end);
                let is_slow = slow.load(Ordering::Relaxed);
                let chunk_stream =
                    stream::unfold((slice, 0usize, is_slow), |(buf, pos, is_slow)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        if is_slow {
                            tokio::time::sleep(Duration::from_millis(15)).await;
                        }
                        let next = (pos + 64 * 1024).min(buf.len());
                        let chunk = buf.slice(pos..next);
                        Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next, is_slow)))
                    });
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, (end - start + 1).to_string())
                    .body(Body::from_stream(chunk_stream))
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let downloader = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = downloader.start(format!("http://{addr}/truncate.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done < 1024 * 1024 {
        rx.changed().await.expect("progress open");
    }
    handle.pause();
    assert!(matches!(
        handle.await_finish().await,
        Err(DownloadError::Paused)
    ));

    // Truncate the .part file to 128 KiB, much shorter than what the sidecar claims.
    let part_file = tmp.path().join("truncate.bin.part");
    let truncated_len = 128 * 1024u64;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&part_file)
        .expect("open part")
        .set_len(truncated_len)
        .expect("truncate part");

    let info = downloader.inspect(&part_file);
    assert!(info.resumable);
    assert!(info.clamped_to_part_len);
    assert!(info.bytes_done <= truncated_len);

    throttle.store(false, Ordering::Relaxed);
    let final_path = downloader
        .resume(&part_file)
        .await_finish()
        .await
        .expect("resume after truncation should succeed");

    assert_eq!(sha256_file(&final_path), expected_hash);
}

#[tokio::test]
async fn single_connection_pause_resume_with_last_modified_if_range() {
    let total_size = 2 * 1024 * 1024usize;
    let data = random_bytes(total_size, 0x7777);
    let expected_hash = sha256_bytes(&data);
    let last_modified = "Wed, 21 Oct 2015 07:28:00 GMT";

    let bytes_sent = Arc::new(AtomicU64::new(0));
    let throttle = Arc::new(AtomicBool::new(true));
    let seen_if_ranges: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let shared_data = data.clone();
    let shared_sent = Arc::clone(&bytes_sent);
    let shared_throttle = Arc::clone(&throttle);
    let shared_if_ranges = Arc::clone(&seen_if_ranges);

    let app = Router::new().route(
        "/single-lm.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            let sent = Arc::clone(&shared_sent);
            let slow = Arc::clone(&shared_throttle);
            let if_ranges = Arc::clone(&shared_if_ranges);
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, payload.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .header(LAST_MODIFIED, last_modified)
                        .body(Body::empty())
                        .expect("head");
                }

                if let Some(ir) = headers.get(IF_RANGE).and_then(|v| v.to_str().ok()) {
                    if_ranges.lock().expect("lock").push(ir.to_owned());
                }

                let is_slow = slow.load(Ordering::Relaxed);
                if let Some((start, end)) = parse_range_header(&headers, payload.len()) {
                    let slice = payload.slice(start..=end);
                    let chunk_stream = stream::unfold(
                        (slice, 0usize, sent, is_slow),
                        |(buf, pos, sent, is_slow)| async move {
                            if pos >= buf.len() {
                                return None;
                            }
                            if is_slow {
                                tokio::time::sleep(Duration::from_millis(20)).await;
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
                        .header(LAST_MODIFIED, last_modified)
                        .header(
                            CONTENT_RANGE,
                            format!("bytes {start}-{end}/{}", payload.len()),
                        )
                        .header(CONTENT_LENGTH, (end - start + 1).to_string())
                        .body(Body::from_stream(chunk_stream))
                        .expect("206")
                } else {
                    let chunk_stream = stream::unfold(
                        (payload.clone(), 0usize, sent, is_slow),
                        |(buf, pos, sent, is_slow)| async move {
                            if pos >= buf.len() {
                                return None;
                            }
                            if is_slow {
                                tokio::time::sleep(Duration::from_millis(20)).await;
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
                        .status(StatusCode::OK)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(LAST_MODIFIED, last_modified)
                        .header(CONTENT_LENGTH, payload.len().to_string())
                        .body(Body::from_stream(chunk_stream))
                        .expect("200")
                }
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let downloader = Downloader::new(DownloadConfig {
        max_connections: 1,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = downloader.start(format!("http://{addr}/single-lm.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done < 256 * 1024 {
        rx.changed().await.expect("progress open");
    }
    handle.pause();
    assert!(matches!(
        handle.await_finish().await,
        Err(DownloadError::Paused)
    ));

    bytes_sent.store(0, Ordering::Relaxed);
    throttle.store(false, Ordering::Relaxed);

    let part_file = tmp.path().join("single-lm.bin.part");
    let final_path = downloader
        .resume(&part_file)
        .await_finish()
        .await
        .expect("single-connection resume should succeed");

    assert_eq!(sha256_file(&final_path), expected_hash);
    assert!(bytes_sent.load(Ordering::Relaxed) < total_size as u64);

    let irs = seen_if_ranges.lock().expect("lock");
    assert!(
        !irs.is_empty() && irs.iter().all(|v| v == last_modified),
        "expected If-Range to fall back to Last-Modified, got: {irs:?}"
    );
}

#[tokio::test]
async fn range_not_satisfiable_416_on_resume_triggers_clean_restart() {
    let v1 = random_bytes(4 * 1024 * 1024, 0x8888);
    let v2 = random_bytes(512 * 1024, 0x9999);
    let expected_v2_hash = sha256_bytes(&v2);

    // Phase 0: serve v1.
    // Phase 1: HEAD still reports v1 size (race), GET returns 416 Range Not Satisfiable
    //          and advances phase to 2 (serving smaller v2).
    let phase = Arc::new(AtomicU64::new(0));
    let throttle = Arc::new(AtomicBool::new(true));

    let shared_v1 = v1.clone();
    let shared_v2 = v2.clone();
    let shared_phase = Arc::clone(&phase);
    let shared_throttle = Arc::clone(&throttle);

    let app = Router::new().route(
        "/shrink-416.bin",
        any(move |method: Method, headers: HeaderMap| {
            let d1 = shared_v1.clone();
            let d2 = shared_v2.clone();
            let ph = Arc::clone(&shared_phase);
            let slow = Arc::clone(&shared_throttle);
            async move {
                let p = ph.load(Ordering::SeqCst);
                let data = if p < 2 { d1 } else { d2 };

                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }

                if p == 1 && headers.get(RANGE).is_some() {
                    ph.store(2, Ordering::SeqCst);
                    return Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header(CONTENT_RANGE, format!("bytes */{}", 512 * 1024))
                        .body(Body::empty())
                        .expect("416");
                }

                let is_slow = slow.load(Ordering::Relaxed);
                if let Some((start, end)) = parse_range_header(&headers, data.len()) {
                    let slice = data.slice(start..=end);
                    let chunk_stream = stream::unfold(
                        (slice, 0usize, is_slow),
                        |(buf, pos, is_slow)| async move {
                            if pos >= buf.len() {
                                return None;
                            }
                            if is_slow {
                                tokio::time::sleep(Duration::from_millis(15)).await;
                            }
                            let next = (pos + 64 * 1024).min(buf.len());
                            let chunk = buf.slice(pos..next);
                            Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next, is_slow)))
                        },
                    );
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(CONTENT_RANGE, format!("bytes {start}-{end}/{}", data.len()))
                        .header(CONTENT_LENGTH, (end - start + 1).to_string())
                        .body(Body::from_stream(chunk_stream))
                        .expect("206")
                } else {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .body(Body::from(data))
                        .expect("200")
                }
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let downloader = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = downloader.start(format!("http://{addr}/shrink-416.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done < 512 * 1024 {
        rx.changed().await.expect("progress open");
    }
    handle.pause();
    assert!(matches!(
        handle.await_finish().await,
        Err(DownloadError::Paused)
    ));

    phase.store(1, Ordering::SeqCst);
    throttle.store(false, Ordering::Relaxed);

    let part_file = tmp.path().join("shrink-416.bin.part");
    let resume_handle = downloader.resume(&part_file);
    let resume_rx = resume_handle.progress();
    let final_path = resume_handle
        .await_finish()
        .await
        .expect("416 on resume should trigger clean restart and succeed");

    assert_eq!(sha256_file(&final_path), expected_v2_hash);
    assert!(
        resume_rx
            .borrow()
            .restarted_reason
            .as_deref()
            .is_some_and(|r| r.contains("416")),
        "expected restarted_reason mentioning 416, got: {:?}",
        resume_rx.borrow().restarted_reason
    );
}

#[tokio::test]
async fn remote_size_change_without_validators_restarts_cleanly() {
    let v1 = random_bytes(2 * 1024 * 1024, 0xAAAA);
    let v2 = random_bytes(3 * 1024 * 1024, 0xBBBB);
    let expected_v2_hash = sha256_bytes(&v2);

    let current = Arc::new(Mutex::new(v1));
    let throttle = Arc::new(AtomicBool::new(true));

    let shared_cur = Arc::clone(&current);
    let shared_throttle = Arc::clone(&throttle);

    let app = Router::new().route(
        "/no-validators.bin",
        any(move |method: Method, headers: HeaderMap| {
            let cur = Arc::clone(&shared_cur);
            let slow = Arc::clone(&shared_throttle);
            async move {
                let data = cur.lock().expect("lock").clone();
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }
                let Some((start, end)) = parse_range_header(&headers, data.len()) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let slice = data.slice(start..=end);
                let is_slow = slow.load(Ordering::Relaxed);
                let chunk_stream =
                    stream::unfold((slice, 0usize, is_slow), |(buf, pos, is_slow)| async move {
                        if pos >= buf.len() {
                            return None;
                        }
                        if is_slow {
                            tokio::time::sleep(Duration::from_millis(15)).await;
                        }
                        let next = (pos + 64 * 1024).min(buf.len());
                        let chunk = buf.slice(pos..next);
                        Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next, is_slow)))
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
    let downloader = Downloader::new(DownloadConfig {
        max_connections: 2,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = downloader.start(format!("http://{addr}/no-validators.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done < 256 * 1024 {
        rx.changed().await.expect("progress open");
    }
    handle.pause();
    assert!(matches!(
        handle.await_finish().await,
        Err(DownloadError::Paused)
    ));

    // Grow remote file with no ETag or Last-Modified headers.
    *current.lock().expect("lock") = v2;
    throttle.store(false, Ordering::Relaxed);

    let part_file = tmp.path().join("no-validators.bin.part");
    let resume_handle = downloader.resume(&part_file);
    let resume_rx = resume_handle.progress();
    let final_path = resume_handle
        .await_finish()
        .await
        .expect("size change without validators should restart cleanly");

    assert_eq!(sha256_file(&final_path), expected_v2_hash);
    assert!(
        resume_rx
            .borrow()
            .restarted_reason
            .as_deref()
            .is_some_and(|r| r.contains("size changed")),
        "expected restarted_reason mentioning size changed, got: {:?}",
        resume_rx.borrow().restarted_reason
    );
}
