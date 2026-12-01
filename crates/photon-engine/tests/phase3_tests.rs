//! Phase 3 integration tests: work-stealing, adaptive per-host connection limits,
//! global and per-download speed limiting, and slow-connection handling.

use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE};
use axum::http::{HeaderMap, Method, Response, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use bytes::Bytes;
use futures_util::Stream;
use photon_engine::{
    DEFAULT_SLOW_CONNECTION_THRESHOLD, DownloadConfig, DownloadError, Downloader, HostLimitStore,
    host_key_from_url,
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;
use url::Url;

fn random_bytes(len: usize, seed: u64) -> Bytes {
    let mut state = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut out = vec![0u8; len];
    for chunk in out.chunks_mut(8) {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let val = state.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes();
        let n = chunk.len();
        chunk.copy_from_slice(&val[..n]);
    }
    Bytes::from(out)
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

fn sha256_file(path: &Path) -> [u8; 32] {
    let bytes = std::fs::read(path).expect("read downloaded file");
    sha256_bytes(&bytes)
}

async fn spawn_server(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

fn parse_range_header(headers: &HeaderMap, total: usize) -> Option<(usize, usize)> {
    let raw = headers.get("range")?.to_str().ok()?;
    let spec = raw.strip_prefix("bytes=")?;
    let (s, e) = spec.split_once('-')?;
    let start: usize = s.parse().ok()?;
    let end: usize = if e.is_empty() {
        total.checked_sub(1)?
    } else {
        e.parse().ok()?
    };
    if start <= end && end < total {
        Some((start, end))
    } else {
        None
    }
}

/// Streams `slice` at a fixed bytes-per-second cap, optionally decrementing an active counter
/// when the stream finishes or is dropped.
fn throttled_body(
    slice: Bytes,
    rate_bps: u64,
    chunk_size: usize,
    active_counter: Option<Arc<AtomicUsize>>,
) -> Body {
    struct GuardedStream<S> {
        inner: S,
        counter: Option<Arc<AtomicUsize>>,
    }

    impl<S: Stream<Item = Result<Bytes, std::io::Error>> + Unpin> Stream for GuardedStream<S> {
        type Item = Result<Bytes, std::io::Error>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Pin::new(&mut self.inner).poll_next(cx)
        }
    }

    impl<S> Drop for GuardedStream<S> {
        fn drop(&mut self) {
            if let Some(c) = self.counter.take() {
                c.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    let inner = Box::pin(futures_util::stream::unfold(
        (slice, 0usize, Instant::now(), 0u64),
        move |(buf, offset, start_time, sent)| async move {
            if offset >= buf.len() {
                return None;
            }
            let next_end = (offset + chunk_size).min(buf.len());
            let piece = buf.slice(offset..next_end);
            let piece_len = piece.len() as u64;
            let new_sent = sent + piece_len;

            if rate_bps > 0 {
                let target = Duration::from_secs_f64(new_sent as f64 / rate_bps as f64);
                let elapsed = start_time.elapsed();
                if target > elapsed {
                    tokio::time::sleep(target - elapsed).await;
                }
            }

            Some((Ok(piece), (buf, next_end, start_time, new_sent)))
        },
    ));

    Body::from_stream(GuardedStream {
        inner,
        counter: active_counter,
    })
}

#[tokio::test]
async fn work_stealing_produces_byte_identical_file() {
    let data = random_bytes(8 * 1024 * 1024, 0x3001);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();

    // Segment starting at 0 is throttled to 256 KiB/s; all other ranges serve at full speed.
    let app = Router::new().route(
        "/steal.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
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
                let body = if start == 0 {
                    throttled_body(slice.clone(), 256 * 1024, 16 * 1024, None)
                } else {
                    Body::from(slice.clone())
                };
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, slice.len().to_string())
                    .body(body)
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 512 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = dl.start(format!("http://{addr}/steal.bin"));
    let progress_rx = handle.progress();
    let path = handle.await_finish().await.expect("download finished");

    assert_eq!(sha256_file(&path), expected_hash);
    let final_event = progress_rx.borrow().clone();
    assert!(
        final_event.segments.len() > 4,
        "expected work-stealing to create dynamic segments (>4), got {}",
        final_event.segments.len()
    );
}

#[tokio::test]
async fn work_stealing_pause_and_resume_preserves_valid_sidecar() {
    let data = random_bytes(8 * 1024 * 1024, 0x3002);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();

    let app = Router::new().route(
        "/steal-resume.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, payload.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .header("etag", "\"steal-v1\"")
                        .body(Body::empty())
                        .expect("head");
                }
                let Some((start, end)) = parse_range_header(&headers, payload.len()) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                let slice = payload.slice(start..=end);
                // Slow down byte 0 and moderate speed on stolen/other ranges so pause catches
                // dynamic segments mid-flight.
                let rate = if start == 0 {
                    128 * 1024
                } else {
                    2 * 1024 * 1024
                };
                let body = throttled_body(slice.clone(), rate, 16 * 1024, None);
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header("etag", "\"steal-v1\"")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, slice.len().to_string())
                    .body(body)
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 512 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let handle = dl.start(format!("http://{addr}/steal-resume.bin"));
    let ctrl = handle.controller();
    let mut rx = handle.progress();

    // Wait until work-stealing has split at least one segment, then pause.
    tokio::spawn(async move {
        while rx.changed().await.is_ok() {
            let snap = rx.borrow().clone();
            if snap.segments.len() > 4 {
                ctrl.pause();
                break;
            }
        }
    });

    let err = handle.await_finish().await.unwrap_err();
    assert!(
        matches!(err, DownloadError::Paused),
        "expected Paused, got {err:?}"
    );

    let part_path = tmp.path().join("steal-resume.bin.part");
    let info = dl.inspect(&part_path);
    assert!(info.resumable, "sidecar should be resumable after steal");
    assert!(
        info.segments.len() > 4,
        "sidecar should preserve dynamic stolen segments (>4), got {}",
        info.segments.len()
    );

    // Resume and verify byte-identical output.
    let final_path = dl
        .resume(&part_path)
        .await_finish()
        .await
        .expect("resume after work-stealing should succeed");
    assert_eq!(sha256_file(&final_path), expected_hash);
}

#[tokio::test]
async fn throttled_per_connection_8_connections_clearly_faster_than_1() {
    let data = random_bytes(4 * 1024 * 1024, 0x3003);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();
    let per_conn_bps = 512 * 1024; // 512 KiB/s per connection -> 1 conn ~8s, 8 conns ~1s

    let app = Router::new().route(
        "/throttled.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, payload.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }
                if let Some((start, end)) = parse_range_header(&headers, payload.len()) {
                    let slice = payload.slice(start..=end);
                    let body = throttled_body(slice.clone(), per_conn_bps, 16 * 1024, None);
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(
                            CONTENT_RANGE,
                            format!("bytes {start}-{end}/{}", payload.len()),
                        )
                        .header(CONTENT_LENGTH, slice.len().to_string())
                        .body(body)
                        .expect("206")
                } else {
                    let body = throttled_body(payload.clone(), per_conn_bps, 16 * 1024, None);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(CONTENT_LENGTH, payload.len().to_string())
                        .body(body)
                        .expect("200")
                }
            }
        }),
    );
    let addr = spawn_server(app).await;
    let url = format!("http://{addr}/throttled.bin");

    let tmp1 = TempDir::new().expect("tempdir");
    let dl1 = Downloader::new(DownloadConfig {
        max_connections: 1,
        min_segment_size: 256 * 1024,
        output_dir: tmp1.path().to_path_buf(),
        host_limits_path: Some(tmp1.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("dl1");
    let t1 = Instant::now();
    let p1 = dl1.start(&url).await_finish().await.expect("1-conn");
    let elapsed_1 = t1.elapsed();
    assert_eq!(sha256_file(&p1), expected_hash);

    let tmp8 = TempDir::new().expect("tempdir");
    let dl8 = Downloader::new(DownloadConfig {
        max_connections: 8,
        min_segment_size: 256 * 1024,
        output_dir: tmp8.path().to_path_buf(),
        host_limits_path: Some(tmp8.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("dl8");
    let t8 = Instant::now();
    let p8 = dl8.start(&url).await_finish().await.expect("8-conn");
    let elapsed_8 = t8.elapsed();
    assert_eq!(sha256_file(&p8), expected_hash);

    // Theoretical ratio is 8x; assert a generous 3x margin so CI/slow machines never flake.
    assert!(
        elapsed_8.mul_f64(3.0) < elapsed_1,
        "expected 8 connections ({elapsed_8:?}) to be at least 3x faster than 1 connection ({elapsed_1:?})"
    );
}

#[tokio::test]
async fn adaptive_host_limit_rejects_5th_connection_and_learns_limit_4() {
    let data = random_bytes(8 * 1024 * 1024, 0x3004);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();
    let active_conns = Arc::new(AtomicUsize::new(0));
    let rejected_count = Arc::new(AtomicUsize::new(0));

    let srv_active = Arc::clone(&active_conns);
    let srv_rejected = Arc::clone(&rejected_count);

    let app = Router::new().route(
        "/limited.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            let active = Arc::clone(&srv_active);
            let rejected = Arc::clone(&srv_rejected);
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

                // Reject the 5th+ simultaneous connection with 503.
                let prev = active.fetch_add(1, Ordering::SeqCst);
                if prev >= 4 {
                    active.fetch_sub(1, Ordering::SeqCst);
                    rejected.fetch_add(1, Ordering::SeqCst);
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }

                let slice = payload.slice(start..=end);
                // Throttle moderately so the first 4 connections stay open while connections 5..8 arrive.
                let body = throttled_body(slice.clone(), 4 * 1024 * 1024, 32 * 1024, Some(active));
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, slice.len().to_string())
                    .body(body)
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;
    let url_str = format!("http://{addr}/limited.bin");
    let host_key = host_key_from_url(&Url::parse(&url_str).expect("url")).expect("host key");

    let tmp = TempDir::new().expect("tempdir");
    let limits_path = tmp.path().join("host_limits.json");

    let dl = Downloader::new(DownloadConfig {
        max_connections: 8,
        min_segment_size: 512 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(limits_path.clone()),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let path = dl
        .start(&url_str)
        .await_finish()
        .await
        .expect("download should adapt to 4 connections and succeed");
    assert_eq!(sha256_file(&path), expected_hash);
    assert!(
        rejected_count.load(Ordering::SeqCst) >= 4,
        "expected excess connections to be rejected"
    );
    assert_eq!(
        dl.host_limit(&host_key),
        Some(4),
        "expected learned host limit of 4"
    );

    // Verify persistence to disk.
    let reloaded = HostLimitStore::open(Some(limits_path.clone()));
    assert_eq!(reloaded.get(&host_key), Some(4));

    // Second download on the same host should start at 4 connections with zero rejections.
    rejected_count.store(0, Ordering::SeqCst);
    let path2 = dl
        .start(&url_str)
        .await_finish()
        .await
        .expect("second download should succeed without rejections");
    assert_eq!(sha256_file(&path2), expected_hash);
    assert_eq!(
        rejected_count.load(Ordering::SeqCst),
        0,
        "expected zero rejections when starting from learned limit of 4"
    );

    // Verify clearing the learned limit works.
    assert!(dl.clear_host_limit(&host_key).expect("clear host limit"));
    assert_eq!(dl.host_limit(&host_key), None);
}

#[tokio::test]
async fn speed_limiter_accuracy_on_10mib_download() {
    let total_bytes: usize = 10 * 1024 * 1024;
    let data = random_bytes(total_bytes, 0x3005);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();

    let app = Router::new().route(
        "/capped.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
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

    let cap_bps: u64 = 2_500_000; // 2.5 MB/s -> ~4.2 seconds for 10 MiB
    let tmp = TempDir::new().expect("tempdir");
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        speed_limit: cap_bps,
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let started = Instant::now();
    let path = dl
        .start(format!("http://{addr}/capped.bin"))
        .await_finish()
        .await
        .expect("download finished");
    let elapsed = started.elapsed().as_secs_f64();

    assert_eq!(sha256_file(&path), expected_hash);

    let measured_bps = total_bytes as f64 / elapsed;
    let low = cap_bps as f64 * 0.85;
    let high = cap_bps as f64 * 1.15;
    assert!(
        (low..=high).contains(&measured_bps),
        "measured throughput {measured_bps:.0} B/s outside +/-15% of cap {cap_bps} B/s (elapsed {elapsed:.2}s)"
    );
}

#[tokio::test]
async fn dynamic_set_speed_limit_accelerates_running_download() {
    let data = random_bytes(6 * 1024 * 1024, 0x3006);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();

    let app = Router::new().route(
        "/dynamic-cap.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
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
    // Start tightly capped at 150 KB/s (6 MiB would take >40s).
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 512 * 1024,
        output_dir: tmp.path().to_path_buf(),
        speed_limit: 150_000,
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let started = Instant::now();
    let handle = dl.start(format!("http://{addr}/dynamic-cap.bin"));
    let ctrl = handle.controller();
    assert_eq!(handle.speed_limit(), 150_000);

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(350)).await;
        ctrl.set_speed_limit(0);
    });

    let path = handle.await_finish().await.expect("download finished");
    let elapsed = started.elapsed();

    assert_eq!(sha256_file(&path), expected_hash);
    assert!(
        elapsed < Duration::from_secs(5),
        "expected set_speed_limit(0) to uncap download quickly, took {elapsed:?}"
    );
}

#[tokio::test]
async fn global_speed_limit_shared_across_concurrent_downloads() {
    let file_size: usize = 4 * 1024 * 1024;
    let data = random_bytes(file_size, 0x3007);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();

    let app = Router::new().route(
        "/shared/{name}",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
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

    let global_cap: u64 = 2_000_000; // 2 MB/s shared across 2 * 4 MiB = 8 MiB (~4.2s)
    let tmp = TempDir::new().expect("tempdir");
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 512 * 1024,
        output_dir: tmp.path().to_path_buf(),
        global_speed_limit: global_cap,
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("downloader");
    assert_eq!(dl.global_speed_limit(), global_cap);

    let started = Instant::now();
    let h1 = dl.start(format!("http://{addr}/shared/a.bin"));
    let h2 = dl.start(format!("http://{addr}/shared/b.bin"));
    let (p1, p2) = tokio::try_join!(h1.await_finish(), h2.await_finish()).expect("both downloads");
    let elapsed = started.elapsed().as_secs_f64();

    assert_eq!(sha256_file(&p1), expected_hash);
    assert_eq!(sha256_file(&p2), expected_hash);

    let combined_bps = (file_size * 2) as f64 / elapsed;
    let low = global_cap as f64 * 0.85;
    let high = global_cap as f64 * 1.15;
    assert!(
        (low..=high).contains(&combined_bps),
        "combined throughput {combined_bps:.0} B/s outside +/-15% of global cap {global_cap} B/s (elapsed {elapsed:.2}s)"
    );
}

#[tokio::test]
async fn slow_connection_is_stolen_from_instead_of_waiting() {
    // Verify default slow-connection threshold is 10 seconds.
    assert_eq!(DEFAULT_SLOW_CONNECTION_THRESHOLD, Duration::from_secs(10));

    let data = random_bytes(4 * 1024 * 1024, 0x3008);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();

    // Segment 0 (starting at 0) is crippled at 16 KiB/s (~64s for 1 MiB alone!).
    // All other ranges (including ranges stolen from segment 0 with start > 0) run at 2 MiB/s.
    let app = Router::new().route(
        "/straggler.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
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
                let rate = if start == 0 {
                    16 * 1024
                } else {
                    2 * 1024 * 1024
                };
                let body = throttled_body(slice.clone(), rate, 8 * 1024, None);
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, slice.len().to_string())
                    .body(body)
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    // Each segment is exactly 1 MiB == min_segment_size, so standard work-stealing (which needs
    // 2 * min_segment_size) cannot split segment 0; only slow-connection handling steals it!
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        slow_connection_threshold: Duration::from_secs(2),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let started = Instant::now();
    let path = dl
        .start(format!("http://{addr}/straggler.bin"))
        .await_finish()
        .await
        .expect("download should finish by stealing from slow connection");
    let elapsed = started.elapsed();

    assert_eq!(sha256_file(&path), expected_hash);
    assert!(
        elapsed < Duration::from_secs(12),
        "expected slow connection to be stolen from instead of waiting ~64s, took {elapsed:?}"
    );
}

#[tokio::test]
async fn slow_connection_stolen_even_when_fast_peers_finish_under_400ms() {
    let data = random_bytes(4 * 1024 * 1024, 0x3009);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();

    // Segment 0 is crippled at 16 KiB/s (~64s for 1 MiB).
    // All other ranges serve at full unthrottled localhost speed (finish in < 50ms).
    let app = Router::new().route(
        "/fast-peers.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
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
                let body = if start == 0 {
                    throttled_body(slice.clone(), 16 * 1024, 8 * 1024, None)
                } else {
                    Body::from(slice.clone())
                };
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, slice.len().to_string())
                    .body(body)
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;

    let tmp = TempDir::new().expect("tempdir");
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        slow_connection_threshold: Duration::from_secs(2),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let started = Instant::now();
    let path = tokio::time::timeout(
        Duration::from_secs(10),
        dl.start(format!("http://{addr}/fast-peers.bin"))
            .await_finish(),
    )
    .await
    .expect("download timed out waiting on slow connection instead of stealing")
    .expect("download should succeed");
    let elapsed = started.elapsed();

    assert_eq!(sha256_file(&path), expected_hash);
    assert!(
        elapsed < Duration::from_secs(8),
        "expected slow connection to be stolen quickly, took {elapsed:?}"
    );
}

#[tokio::test]
async fn adaptive_host_limit_handles_raw_tcp_close_on_5th_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let data = random_bytes(8 * 1024 * 1024, 0x3010);
    let expected_hash = sha256_bytes(&data);
    let active_conns = Arc::new(AtomicUsize::new(0));
    let dropped_conns = Arc::new(AtomicUsize::new(0));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    let srv_data = data.clone();
    let srv_active = Arc::clone(&active_conns);
    let srv_dropped = Arc::clone(&dropped_conns);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let payload = srv_data.clone();
            let active = Arc::clone(&srv_active);
            let dropped = Arc::clone(&srv_dropped);
            tokio::spawn(async move {
                let mut req_buf = [0u8; 4096];
                let Ok(n) = stream.read(&mut req_buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req_text = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req_text.lines().next().unwrap_or("");
                if first_line.starts_with("HEAD ") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                // Limit concurrent GET connections to 4 by immediately closing the 5th+ TCP socket.
                let prev = active.fetch_add(1, Ordering::SeqCst);
                if prev >= 4 {
                    active.fetch_sub(1, Ordering::SeqCst);
                    dropped.fetch_add(1, Ordering::SeqCst);
                    drop(stream);
                    return;
                }

                struct ActiveGuard(Arc<AtomicUsize>);
                impl Drop for ActiveGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let _guard = ActiveGuard(active);

                let mut range_val = None;
                for line in req_text.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("range")
                    {
                        range_val = Some(v.trim().to_owned());
                    }
                }
                let Some(raw_range) = range_val else {
                    return;
                };
                let Some(spec) = raw_range.strip_prefix("bytes=") else {
                    return;
                };
                let Some((s, e)) = spec.split_once('-') else {
                    return;
                };
                let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>()) else {
                    return;
                };
                let slice = &payload[start..=end];
                let header = format!(
                    "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len(),
                    slice.len()
                );
                if stream.write_all(header.as_bytes()).await.is_err() {
                    return;
                }

                // Stream at 4 MiB/s so first 4 stay open while 5..8 arrive.
                // Pace BEFORE writing each chunk so `_guard` drops immediately after the last byte.
                let start_time = Instant::now();
                let mut sent = 0u64;
                for chunk in slice.chunks(32 * 1024) {
                    sent += chunk.len() as u64;
                    let target = Duration::from_secs_f64(sent as f64 / (4.0 * 1024.0 * 1024.0));
                    let elapsed = start_time.elapsed();
                    if target > elapsed {
                        tokio::time::sleep(target - elapsed).await;
                    }
                    if stream.write_all(chunk).await.is_err() {
                        return;
                    }
                }
            });
        }
    });

    let url_str = format!("http://{addr}/tcp-drop.bin");
    let host_key = host_key_from_url(&Url::parse(&url_str).expect("url")).expect("host key");
    let tmp = TempDir::new().expect("tempdir");
    let dl = Downloader::new(DownloadConfig {
        max_connections: 8,
        min_segment_size: 512 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let path = dl
        .start(&url_str)
        .await_finish()
        .await
        .expect("download should adapt to raw TCP drop and succeed");
    assert_eq!(sha256_file(&path), expected_hash);
    assert!(
        dropped_conns.load(Ordering::SeqCst) >= 4,
        "expected excess TCP connections to be dropped"
    );
    assert_eq!(
        dl.host_limit(&host_key),
        Some(4),
        "expected learned host limit of 4 on raw TCP drop"
    );
}

#[tokio::test]
async fn dynamic_set_speed_limit_throttles_down_running_download() {
    let total_bytes: usize = 6 * 1024 * 1024;
    let data = random_bytes(total_bytes, 0x3011);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();

    let app = Router::new().route(
        "/throttle-down.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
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
    // Start at 6 MB/s, then drop to 1.5 MB/s after 200ms (~1.2 MB done -> remaining ~4.8 MB takes ~3.2s).
    let dl = Downloader::new(DownloadConfig {
        max_connections: 4,
        min_segment_size: 512 * 1024,
        output_dir: tmp.path().to_path_buf(),
        speed_limit: 6_000_000,
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let started = Instant::now();
    let handle = dl.start(format!("http://{addr}/throttle-down.bin"));
    let ctrl = handle.controller();

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        ctrl.set_speed_limit(1_500_000);
    });

    let path = handle.await_finish().await.expect("download finished");
    let elapsed = started.elapsed();

    assert_eq!(sha256_file(&path), expected_hash);
    assert!(
        elapsed >= Duration::from_millis(2200),
        "expected set_speed_limit(1.5 MB/s) to slow download down to >= 2.2s, finished in {elapsed:?}"
    );
}

#[tokio::test]
async fn adaptive_host_limit_with_idle_workers_learns_exact_limit_4() {
    let data = random_bytes(5 * 1024 * 1024, 0x3012);
    let expected_hash = sha256_bytes(&data);
    let shared_data = data.clone();
    let active_conns = Arc::new(AtomicUsize::new(0));
    let srv_active = Arc::clone(&active_conns);

    let app = Router::new().route(
        "/five-segs.bin",
        any(move |method: Method, headers: HeaderMap| {
            let payload = shared_data.clone();
            let active = Arc::clone(&srv_active);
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
                let prev = active.fetch_add(1, Ordering::SeqCst);
                if prev >= 4 {
                    active.fetch_sub(1, Ordering::SeqCst);
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                let slice = payload.slice(start..=end);
                let body = throttled_body(slice.clone(), 4 * 1024 * 1024, 32 * 1024, Some(active));
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(ACCEPT_RANGES, "bytes")
                    .header(
                        CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", payload.len()),
                    )
                    .header(CONTENT_LENGTH, slice.len().to_string())
                    .body(body)
                    .expect("206")
            }
        }),
    );
    let addr = spawn_server(app).await;
    let url_str = format!("http://{addr}/five-segs.bin");
    let host_key = host_key_from_url(&Url::parse(&url_str).expect("url")).expect("host key");

    let tmp = TempDir::new().expect("tempdir");
    // 5 MiB with 1 MiB min_segment_size -> 5 segments, but 8 workers (3 start idle).
    let dl = Downloader::new(DownloadConfig {
        max_connections: 8,
        min_segment_size: 1024 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        ..DownloadConfig::default()
    })
    .expect("downloader");

    let path = dl
        .start(&url_str)
        .await_finish()
        .await
        .expect("download should succeed");
    assert_eq!(sha256_file(&path), expected_hash);
    assert_eq!(
        dl.host_limit(&host_key),
        Some(4),
        "expected learned limit 4 even when idle workers existed"
    );
}
