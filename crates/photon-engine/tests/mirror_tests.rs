use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, RANGE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use bytes::Bytes;
use photon_engine::{DownloadConfig, DownloadOptions, Downloader};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[derive(Clone)]
struct MirrorServerState {
    data: Bytes,
    hits: Arc<AtomicUsize>,
    fail_ranges: bool,
    fail_all: bool,
}

fn make_payload(len: usize) -> Bytes {
    let mut buf = Vec::with_capacity(len);
    for i in 0..len {
        buf.push(((i.wrapping_mul(31) ^ (i >> 7)) & 0xff) as u8);
    }
    Bytes::from(buf)
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

async fn handle_mirror_file(
    State(state): State<MirrorServerState>,
    method: axum::http::Method,
    headers: HeaderMap,
) -> Response {
    if state.fail_all {
        return (StatusCode::SERVICE_UNAVAILABLE, "mirror down").into_response();
    }

    let total = state.data.len();

    if method == axum::http::Method::HEAD {
        return Response::builder()
            .status(StatusCode::OK)
            .header(ACCEPT_RANGES, "bytes")
            .header(CONTENT_LENGTH, total.to_string())
            .body(Body::empty())
            .unwrap();
    }

    state.hits.fetch_add(1, Ordering::SeqCst);

    if let Some(range_hdr) = headers.get(RANGE).and_then(|v| v.to_str().ok()) {
        if state.fail_ranges {
            return (StatusCode::INTERNAL_SERVER_ERROR, "range error").into_response();
        }
        if let Some(spec) = range_hdr.strip_prefix("bytes=")
            && let Some((s, e)) = spec.split_once('-')
            && let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>())
            && start <= end
            && end < total
        {
            let slice = state.data.slice(start..=end);
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(ACCEPT_RANGES, "bytes")
                .header(CONTENT_LENGTH, slice.len().to_string())
                .header(CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
                .body(Body::from(slice))
                .unwrap();
        }
        return (StatusCode::RANGE_NOT_SATISFIABLE, "bad range").into_response();
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(ACCEPT_RANGES, "bytes")
        .header(CONTENT_LENGTH, total.to_string())
        .body(Body::from(state.data.clone()))
        .unwrap()
}

async fn spawn_mirror(state: MirrorServerState) -> String {
    let app = Router::new()
        .route(
            "/payload.bin",
            get(handle_mirror_file).head(handle_mirror_file),
        )
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/payload.bin")
}

#[tokio::test]
async fn multi_mirror_racing_uses_both_mirrors_and_matches_sha256() {
    let payload = make_payload(4 * 1024 * 1024);
    let expected_hash = sha256_hex(&payload);

    let hits1 = Arc::new(AtomicUsize::new(0));
    let hits2 = Arc::new(AtomicUsize::new(0));

    let url1 = spawn_mirror(MirrorServerState {
        data: payload.clone(),
        hits: Arc::clone(&hits1),
        fail_ranges: false,
        fail_all: false,
    })
    .await;
    let url2 = spawn_mirror(MirrorServerState {
        data: payload,
        hits: Arc::clone(&hits2),
        fail_ranges: false,
        fail_all: false,
    })
    .await;

    let tmp = TempDir::new().expect("tempdir");
    let cfg = DownloadConfig {
        max_connections: 4,
        min_segment_size: 256 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        timeout: Duration::from_secs(10),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(cfg).expect("downloader");

    let handle = downloader.start_with_options(
        url1,
        DownloadOptions {
            mirror_urls: vec![url2],
            ..DownloadOptions::default()
        },
    );
    let out_path = handle.await_finish().await.expect("download finished");
    let downloaded = tokio::fs::read(&out_path).await.expect("read file");
    assert_eq!(sha256_hex(&downloaded), expected_hash);
    assert!(
        hits1.load(Ordering::SeqCst) > 0 && hits2.load(Ordering::SeqCst) > 0,
        "expected both mirrors to serve segments (hits1={}, hits2={})",
        hits1.load(Ordering::SeqCst),
        hits2.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn failing_primary_mid_transfer_fails_over_to_healthy_mirror() {
    let payload = make_payload(2 * 1024 * 1024);
    let expected_hash = sha256_hex(&payload);

    let bad_hits = Arc::new(AtomicUsize::new(0));
    let good_hits = Arc::new(AtomicUsize::new(0));

    // Primary passes HEAD probe but fails all byte-range GETs with 500.
    let bad_primary = spawn_mirror(MirrorServerState {
        data: payload.clone(),
        hits: Arc::clone(&bad_hits),
        fail_ranges: true,
        fail_all: false,
    })
    .await;
    let good_mirror = spawn_mirror(MirrorServerState {
        data: payload,
        hits: Arc::clone(&good_hits),
        fail_ranges: false,
        fail_all: false,
    })
    .await;

    let tmp = TempDir::new().expect("tempdir");
    let cfg = DownloadConfig {
        max_connections: 4,
        min_segment_size: 256 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        timeout: Duration::from_secs(10),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(cfg).expect("downloader");

    let handle = downloader.start_with_options(
        bad_primary,
        DownloadOptions {
            mirror_urls: vec![good_mirror],
            ..DownloadOptions::default()
        },
    );
    let out_path = handle
        .await_finish()
        .await
        .expect("failover download finished");
    let downloaded = tokio::fs::read(&out_path).await.expect("read file");
    assert_eq!(sha256_hex(&downloaded), expected_hash);
    assert!(good_hits.load(Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn dead_primary_at_probe_fails_over_to_working_mirror() {
    let payload = make_payload(1024 * 1024);
    let expected_hash = sha256_hex(&payload);

    let dead_primary = spawn_mirror(MirrorServerState {
        data: payload.clone(),
        hits: Arc::new(AtomicUsize::new(0)),
        fail_ranges: false,
        fail_all: true,
    })
    .await;
    let live_mirror = spawn_mirror(MirrorServerState {
        data: payload,
        hits: Arc::new(AtomicUsize::new(0)),
        fail_ranges: false,
        fail_all: false,
    })
    .await;

    let tmp = TempDir::new().expect("tempdir");
    let cfg = DownloadConfig {
        max_connections: 4,
        min_segment_size: 128 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        timeout: Duration::from_secs(10),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(cfg).expect("downloader");

    let handle = downloader.start_with_options(
        dead_primary,
        DownloadOptions {
            mirror_urls: vec![live_mirror],
            ..DownloadOptions::default()
        },
    );
    let out_path = handle
        .await_finish()
        .await
        .expect("probe failover succeeded");
    let downloaded = tokio::fs::read(&out_path).await.expect("read file");
    assert_eq!(sha256_hex(&downloaded), expected_hash);
}

#[tokio::test]
async fn mismatched_size_mirror_is_rejected_and_does_not_corrupt_output() {
    let payload = make_payload(1024 * 1024);
    let wrong_payload = make_payload(512 * 1024);
    let expected_hash = sha256_hex(&payload);

    let wrong_hits = Arc::new(AtomicUsize::new(0));
    let primary = spawn_mirror(MirrorServerState {
        data: payload,
        hits: Arc::new(AtomicUsize::new(0)),
        fail_ranges: false,
        fail_all: false,
    })
    .await;
    let wrong_mirror = spawn_mirror(MirrorServerState {
        data: wrong_payload,
        hits: Arc::clone(&wrong_hits),
        fail_ranges: false,
        fail_all: false,
    })
    .await;

    let tmp = TempDir::new().expect("tempdir");
    let cfg = DownloadConfig {
        max_connections: 4,
        min_segment_size: 128 * 1024,
        output_dir: tmp.path().to_path_buf(),
        host_limits_path: Some(tmp.path().join("host_limits.json")),
        timeout: Duration::from_secs(10),
        ..DownloadConfig::default()
    };
    let downloader = Downloader::new(cfg).expect("downloader");

    let handle = downloader.start_with_options(
        primary,
        DownloadOptions {
            mirror_urls: vec![wrong_mirror],
            ..DownloadOptions::default()
        },
    );
    let out_path = handle.await_finish().await.expect("download finished");
    let downloaded = tokio::fs::read(&out_path).await.expect("read file");
    assert_eq!(sha256_hex(&downloaded), expected_hash);
    assert_eq!(
        wrong_hits.load(Ordering::SeqCst),
        0,
        "mismatched mirror should never receive segment GETs"
    );
}
