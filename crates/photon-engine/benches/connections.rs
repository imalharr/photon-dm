//! Local throttled-server benchmark comparing 1, 4, 16, and 32 concurrent connections.
//!
//! Run with:
//! ```bash
//! cargo bench -p photon-engine --bench connections
//! ```

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE};
use axum::http::{HeaderMap, Method, Response, StatusCode};
use axum::routing::any;
use bytes::Bytes;
use photon_engine::{DownloadConfig, Downloader};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;

const FILE_SIZE: usize = 16 * 1024 * 1024; // 16 MiB
const PER_CONN_BPS: u64 = 1024 * 1024; // 1 MiB/s per connection
const CHUNK_SIZE: usize = 16 * 1024;
const CONNECTION_COUNTS: [usize; 4] = [1, 4, 16, 32];

fn generate_payload(len: usize) -> Bytes {
    let mut state: u64 = 0x5068_6F74_6F6E_4265;
    let mut buf = vec![0u8; len];
    for chunk in buf.chunks_mut(8) {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let v = state.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes();
        let n = chunk.len();
        chunk.copy_from_slice(&v[..n]);
    }
    Bytes::from(buf)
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

fn throttled_body(slice: Bytes, rate_bps: u64) -> Body {
    let stream = futures_util::stream::unfold(
        (slice, 0usize, Instant::now(), 0u64),
        move |(buf, offset, start_time, sent)| async move {
            if offset >= buf.len() {
                return None;
            }
            let next_end = (offset + CHUNK_SIZE).min(buf.len());
            let piece = buf.slice(offset..next_end);
            let new_sent = sent + piece.len() as u64;
            let target = Duration::from_secs_f64(new_sent as f64 / rate_bps as f64);
            let elapsed = start_time.elapsed();
            if target > elapsed {
                tokio::time::sleep(target - elapsed).await;
            }
            Some((
                Ok::<Bytes, std::io::Error>(piece),
                (buf, next_end, start_time, new_sent),
            ))
        },
    );
    Body::from_stream(stream)
}

async fn spawn_throttled_server(payload: Bytes) -> SocketAddr {
    let app = Router::new().route(
        "/bench.bin",
        any(move |method: Method, headers: HeaderMap| {
            let data = payload.clone();
            async move {
                if method == Method::HEAD {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .header(ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .expect("head");
                }
                if let Some((start, end)) = parse_range_header(&headers, data.len()) {
                    let slice = data.slice(start..=end);
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(CONTENT_RANGE, format!("bytes {start}-{end}/{}", data.len()))
                        .header(CONTENT_LENGTH, slice.len().to_string())
                        .body(throttled_body(slice, PER_CONN_BPS))
                        .expect("206")
                } else {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(CONTENT_LENGTH, data.len().to_string())
                        .body(throttled_body(data, PER_CONN_BPS))
                        .expect("200")
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind benchmark server");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

fn main() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    rt.block_on(async {
        let payload = generate_payload(FILE_SIZE);
        let expected_hash = sha256_bytes(&payload);
        let addr = spawn_throttled_server(payload).await;
        let url = format!("http://{addr}/bench.bin");

        println!(
            "Photon local throttled benchmark: {} MiB file, 1.00 MiB/s per connection",
            FILE_SIZE / (1024 * 1024)
        );
        println!();
        println!("| Connections | Elapsed | Average speed | Speedup |");
        println!("| ----------- | ------- | ------------- | ------- |");

        let mut baseline_secs: Option<f64> = None;

        for conns in CONNECTION_COUNTS {
            let tmp = TempDir::new().expect("tempdir");
            let dl = Downloader::new(DownloadConfig {
                max_connections: conns,
                min_segment_size: 256 * 1024,
                output_dir: tmp.path().to_path_buf(),
                host_limits_path: Some(tmp.path().join("host_limits.json")),
                ..DownloadConfig::default()
            })
            .expect("downloader");

            let started = Instant::now();
            let path = dl
                .start(&url)
                .await_finish()
                .await
                .expect("benchmark download");
            let elapsed = started.elapsed().as_secs_f64();

            assert_eq!(
                sha256_file(&path),
                expected_hash,
                "SHA-256 mismatch for {conns} connections"
            );

            let speed_mib = (FILE_SIZE as f64 / (1024.0 * 1024.0)) / elapsed;
            let base = *baseline_secs.get_or_insert(elapsed);
            let speedup = base / elapsed;

            println!(
                "| {conns:<11} | {elapsed:>6.2}s | {speed_mib:>8.2} MiB/s | {speedup:>6.2}x |"
            );
        }
    });
}
