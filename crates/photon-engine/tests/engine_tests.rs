use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::header::{
    ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, RANGE,
};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use bytes::Bytes;
use futures_util::stream;
use photon_engine::{DownloadConfig, DownloadError, DownloadStatus, Downloader};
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
    let data = std::fs::read(path).expect("read downloaded file");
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
struct RangeState {
    data: Bytes,
    range_requests: Arc<Mutex<usize>>,
    content_disposition: Option<String>,
    block_head: bool,
}

async fn range_handler(
    State(state): State<RangeState>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if method == Method::HEAD {
        if state.block_head {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_LENGTH, state.data.len().to_string())
            .header(ACCEPT_RANGES, "bytes");
        if let Some(cd) = &state.content_disposition {
            builder = builder.header(CONTENT_DISPOSITION, cd.as_str());
        }
        return builder.body(Body::empty()).expect("head response");
    }

    if let Some((start, end)) = parse_range_header(&headers, state.data.len()) {
        *state.range_requests.lock().expect("lock") += 1;
        let slice = state.data.slice(start..=end);
        let mut builder = Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(ACCEPT_RANGES, "bytes")
            .header(
                CONTENT_RANGE,
                format!("bytes {start}-{end}/{}", state.data.len()),
            )
            .header(CONTENT_LENGTH, slice.len().to_string());
        if let Some(cd) = &state.content_disposition {
            builder = builder.header(CONTENT_DISPOSITION, cd.as_str());
        }
        return builder.body(Body::from(slice)).expect("206 response");
    }

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(ACCEPT_RANGES, "bytes")
        .header(CONTENT_LENGTH, state.data.len().to_string());
    if let Some(cd) = &state.content_disposition {
        builder = builder.header(CONTENT_DISPOSITION, cd.as_str());
    }
    builder
        .body(Body::from(state.data.clone()))
        .expect("200 response")
}

#[tokio::test]
async fn multi_segment_20mib_matches_sha256() {
    let data = random_bytes(20 * 1024 * 1024, 0xC0FFEE);
    let expected_hash = sha256_bytes(&data);
    let range_requests = Arc::new(Mutex::new(0usize));

    let state = RangeState {
        data,
        range_requests: Arc::clone(&range_requests),
        content_disposition: None,
        block_head: false,
    };

    let app = Router::new()
        .route("/payload.bin", any(range_handler))
        .with_state(state);
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let config = DownloadConfig {
        max_connections: 8,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(config).expect("downloader");
    let handle = downloader.start(format!("http://{addr}/payload.bin"));
    let progress_rx = handle.progress();

    let path = handle.await_finish().await.expect("download succeeded");
    assert_eq!(
        path.file_name().and_then(|n| n.to_str()),
        Some("payload.bin")
    );
    assert_eq!(sha256_file(&path), expected_hash);
    assert!(!tmp.path().join("payload.bin.part").exists());
    assert!(*range_requests.lock().expect("lock") >= 8);

    let final_event = progress_rx.borrow().clone();
    assert_eq!(final_event.status, DownloadStatus::Completed);
    assert_eq!(final_event.segments.len(), 8);
}

#[tokio::test]
async fn head_blocked_falls_back_to_range_get_probe() {
    let data = random_bytes(4 * 1024 * 1024, 0xBEEF);
    let expected_hash = sha256_bytes(&data);
    let range_requests = Arc::new(Mutex::new(0usize));

    let state = RangeState {
        data,
        range_requests: Arc::clone(&range_requests),
        content_disposition: None,
        block_head: true,
    };

    let app = Router::new()
        .route("/nohead.bin", any(range_handler))
        .with_state(state);
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let config = DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(config).expect("downloader");
    let path = downloader
        .start(format!("http://{addr}/nohead.bin"))
        .await_finish()
        .await
        .expect("download succeeded");

    assert_eq!(sha256_file(&path), expected_hash);
    // 1 probe Range: bytes=0-0 + 4 segment requests
    assert!(*range_requests.lock().expect("lock") >= 5);
}

#[tokio::test]
async fn no_range_support_falls_back_to_single_connection() {
    let data = random_bytes(3 * 1024 * 1024, 0x1234);
    let expected_hash = sha256_bytes(&data);
    let shared = data.clone();

    let app = Router::new().route(
        "/norange.bin",
        any(move |method: Method| {
            let body_data = shared.clone();
            async move {
                let mut builder = Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_LENGTH, body_data.len().to_string())
                    .header(ACCEPT_RANGES, "none");
                if method == Method::HEAD {
                    builder = builder.header(ACCEPT_RANGES, "none");
                    builder.body(Body::empty()).expect("head")
                } else {
                    builder.body(Body::from(body_data)).expect("get")
                }
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let config = DownloadConfig {
        max_connections: 8,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(config).expect("downloader");
    let handle = downloader.start(format!("http://{addr}/norange.bin"));
    let progress_rx = handle.progress();

    let path = handle.await_finish().await.expect("download succeeded");
    assert_eq!(sha256_file(&path), expected_hash);
    assert_eq!(progress_rx.borrow().segments.len(), 1);
}

#[tokio::test]
async fn unknown_content_length_works() {
    let data = random_bytes(1_500_000, 0x5678);
    let expected_hash = sha256_bytes(&data);
    let shared = data.clone();

    let app = Router::new().route(
        "/stream.bin",
        any(move |method: Method| {
            let payload = shared.clone();
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .body(Body::empty())
                        .expect("head");
                }
                let chunks: Vec<Result<Bytes, std::io::Error>> = payload
                    .chunks(64 * 1024)
                    .map(|c| Ok(Bytes::copy_from_slice(c)))
                    .collect();
                let body = Body::from_stream(stream::iter(chunks));
                Response::builder()
                    .status(StatusCode::OK)
                    .body(body)
                    .expect("stream")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let config = DownloadConfig {
        max_connections: 8,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(config).expect("downloader");
    let path = downloader
        .start(format!("http://{addr}/stream.bin"))
        .await_finish()
        .await
        .expect("download succeeded");

    assert_eq!(sha256_file(&path), expected_hash);
}

#[tokio::test]
async fn retries_after_two_503_errors_per_segment() {
    let data = random_bytes(4 * 1024 * 1024, 0x9999);
    let expected_hash = sha256_bytes(&data);
    let attempts_per_start: Arc<Mutex<HashMap<usize, usize>>> =
        Arc::new(Mutex::new(HashMap::new()));

    let shared_data = data.clone();
    let shared_attempts = Arc::clone(&attempts_per_start);

    let app = Router::new().route(
        "/flaky.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            let counts = Arc::clone(&shared_attempts);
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

                let attempt = {
                    let mut map = counts.lock().expect("lock");
                    let entry = map.entry(start).or_insert(0);
                    *entry += 1;
                    *entry
                };

                if attempt <= 2 {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }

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
    let config = DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(config).expect("downloader");
    let path = downloader
        .start(format!("http://{addr}/flaky.bin"))
        .await_finish()
        .await
        .expect("download should recover from two 503s per segment");

    assert_eq!(sha256_file(&path), expected_hash);

    let map = attempts_per_start.lock().expect("lock");
    assert_eq!(map.len(), 4);
    for count in map.values() {
        assert_eq!(*count, 3);
    }
}

#[tokio::test]
async fn filename_sanitization_and_rfc5987_content_disposition() {
    let data = random_bytes(16 * 1024, 0xABCD);
    let expected_hash = sha256_bytes(&data);

    let traversal_state = RangeState {
        data: data.clone(),
        range_requests: Arc::new(Mutex::new(0)),
        content_disposition: Some(r#"attachment; filename="../../etc/passwd""#.to_owned()),
        block_head: false,
    };
    let slash_state = RangeState {
        data: data.clone(),
        range_requests: Arc::new(Mutex::new(0)),
        content_disposition: Some(r#"attachment; filename="a/b.txt""#.to_owned()),
        block_head: false,
    };
    let rfc5987_state = RangeState {
        data,
        range_requests: Arc::new(Mutex::new(0)),
        content_disposition: Some(
            r#"attachment; filename="fallback.bin"; filename*=UTF-8''hello%20world%20%E2%9C%93.bin"#
                .to_owned(),
        ),
        block_head: false,
    };

    let app = Router::new()
        .route("/traversal", any(range_handler).with_state(traversal_state))
        .route("/slash", any(range_handler).with_state(slash_state))
        .route("/rfc5987", any(range_handler).with_state(rfc5987_state));
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let config = DownloadConfig {
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(config).expect("downloader");

    let p1 = downloader
        .start(format!("http://{addr}/traversal"))
        .await_finish()
        .await
        .expect("traversal download");
    assert_eq!(p1.parent(), Some(tmp.path()));
    assert_eq!(p1.file_name().and_then(|n| n.to_str()), Some("passwd"));
    assert_eq!(sha256_file(&p1), expected_hash);

    let p2 = downloader
        .start(format!("http://{addr}/slash"))
        .await_finish()
        .await
        .expect("slash download");
    assert_eq!(p2.parent(), Some(tmp.path()));
    assert_eq!(p2.file_name().and_then(|n| n.to_str()), Some("b.txt"));
    assert_eq!(sha256_file(&p2), expected_hash);

    // Downloading the same name again must not overwrite; it appends " (1)".
    let p2_dup = downloader
        .start(format!("http://{addr}/slash"))
        .await_finish()
        .await
        .expect("duplicate download");
    assert_eq!(
        p2_dup.file_name().and_then(|n| n.to_str()),
        Some("b (1).txt")
    );

    let p3 = downloader
        .start(format!("http://{addr}/rfc5987"))
        .await_finish()
        .await
        .expect("rfc5987 download");
    assert_eq!(p3.parent(), Some(tmp.path()));
    assert_eq!(
        p3.file_name().and_then(|n| n.to_str()),
        Some("hello world \u{2713}.bin")
    );
    assert_eq!(sha256_file(&p3), expected_hash);
}

#[tokio::test]
async fn cancel_removes_part_file_and_pause_keeps_part_file() {
    let total_size = 4 * 1024 * 1024usize;
    let data = random_bytes(total_size, 0xFACE);
    let shared = data.clone();

    let app = Router::new().route(
        "/slow.bin",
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
                let (start, end) =
                    parse_range_header(&headers, payload.len()).unwrap_or((0, payload.len() - 1));
                let slice = payload.slice(start..=end);
                let chunk_stream = stream::unfold((slice, 0usize), |(buf, pos)| async move {
                    if pos >= buf.len() {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    let next = (pos + 32 * 1024).min(buf.len());
                    let chunk = buf.slice(pos..next);
                    Some((Ok::<Bytes, std::io::Error>(chunk), (buf, next)))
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
                    .expect("slow 206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    // 1. Test cancel removes .part
    let cancel_dir = TempDir::new().expect("tempdir");
    let cancel_dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: cancel_dir.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = cancel_dl.start(format!("http://{addr}/slow.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done == 0 {
        rx.changed().await.expect("progress channel open");
    }
    handle.cancel();
    let err = handle
        .await_finish()
        .await
        .expect_err("cancel should return error");
    assert!(matches!(err, DownloadError::Cancelled));
    assert!(!cancel_dir.path().join("slow.bin").exists());
    assert!(!cancel_dir.path().join("slow.bin.part").exists());

    // 2. Test pause keeps .part
    let pause_dir = TempDir::new().expect("tempdir");
    let pause_dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: pause_dir.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = pause_dl.start(format!("http://{addr}/slow.bin"));
    let mut rx = handle.progress();
    while rx.borrow().bytes_done == 0 {
        rx.changed().await.expect("progress channel open");
    }
    handle.pause();
    let err = handle
        .await_finish()
        .await
        .expect_err("pause should return error");
    assert!(matches!(err, DownloadError::Paused));
    assert!(!pause_dir.path().join("slow.bin").exists());
    assert!(pause_dir.path().join("slow.bin.part").exists());
}

#[tokio::test]
async fn server_returning_200_mid_ranged_download_errors() {
    let data = random_bytes(4 * 1024 * 1024, 0xDEAD);
    let shared = data.clone();

    let app = Router::new().route(
        "/broken-range.bin",
        any(move |method: Method| {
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
                // Deliberately ignore Range and return 200 OK
                Response::builder()
                    .status(StatusCode::OK)
                    .header(CONTENT_LENGTH, payload.len().to_string())
                    .body(Body::from(payload))
                    .expect("200")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let err = dl
        .start(format!("http://{addr}/broken-range.bin"))
        .await_finish()
        .await
        .expect_err("must fail when server ignores Range");
    assert!(matches!(err, DownloadError::RangeNotHonored { .. }));
}

#[tokio::test]
async fn retry_resumes_from_last_written_byte() {
    let data = random_bytes(2 * 1024 * 1024, 0x7777);
    let expected_hash = sha256_bytes(&data);
    let seen_starts: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    let truncated_once: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));

    let shared_data = data.clone();
    let shared_starts = Arc::clone(&seen_starts);
    let shared_trunc = Arc::clone(&truncated_once);

    let app = Router::new().route(
        "/resume-seg.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            let starts = Arc::clone(&shared_starts);
            let trunc = Arc::clone(&shared_trunc);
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
                starts.lock().expect("lock").push(start);

                // For segment 0 (start == 0), truncate the stream halfway on the first attempt.
                if start == 0 {
                    let mut flag = trunc.lock().expect("lock");
                    if !*flag {
                        *flag = true;
                        let half = (end - start).div_ceil(2);
                        let first_half = payload.slice(start..start + half);
                        let body = Body::from_stream(stream::iter(vec![
                            Ok::<Bytes, std::io::Error>(first_half),
                            Err(std::io::Error::new(
                                std::io::ErrorKind::ConnectionReset,
                                "simulated mid-stream drop",
                            )),
                        ]));
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(ACCEPT_RANGES, "bytes")
                            .header(
                                CONTENT_RANGE,
                                format!("bytes {start}-{end}/{}", payload.len()),
                            )
                            .header(CONTENT_LENGTH, (end - start + 1).to_string())
                            .body(body)
                            .expect("truncated 206");
                    }
                }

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
    let dl = Downloader::new(DownloadConfig {
        max_connections: 2,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let path = dl
        .start(format!("http://{addr}/resume-seg.bin"))
        .await_finish()
        .await
        .expect("should resume segment 0 from mid-stream offset");

    assert_eq!(sha256_file(&path), expected_hash);

    // Verify segment 0 resumed from offset 512 KiB (not 0) on retry!
    let starts = seen_starts.lock().expect("lock");
    assert!(
        starts.contains(&(512 * 1024)),
        "expected retry to resume from 524288, saw starts: {starts:?}"
    );
    assert_eq!(
        starts.iter().filter(|&&s| s == 0).count(),
        1,
        "segment 0 should not restart from 0 after writing 512 KiB"
    );
}
