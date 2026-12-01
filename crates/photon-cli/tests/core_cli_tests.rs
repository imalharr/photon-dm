//! Integration tests for `photon-cli` embedded core subcommands (`add`, `list`, `queue`).

use tokio::process::Command;

use axum::Router;
use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;

fn photon_bin() -> &'static str {
    env!("CARGO_BIN_EXE_photon")
}

#[tokio::test]
async fn cli_add_list_and_queue_subcommands_work_end_to_end() {
    let tmp = TempDir::new().expect("temp dir");
    let db_path = tmp.path().join("data/photon.db");
    let dl_dir = tmp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");

    let payload = b"hello from photon-core cli integration test!".to_vec();
    let expected_sha256 = {
        let digest = Sha256::digest(&payload);
        let mut s = String::from("sha256:");
        for b in digest {
            s.push_str(&format!("{b:02x}"));
        }
        s
    };

    let body_clone = payload.clone();
    let app = Router::new().route(
        "/archive.tar.xz",
        get(move || {
            let data = body_clone.clone();
            async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_LENGTH, data.len().to_string())
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from(data))
                    .expect("response")
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Create a queue and configure its schedule.
    let out = Command::new(photon_bin())
        .args([
            "queue",
            "create",
            "Nightly",
            "--max-concurrent",
            "2",
            "--speed-limit",
            "1M",
            "--db",
            db_path.to_str().unwrap(),
        ])
        .output()
        .await
        .expect("run queue create");
    assert!(
        out.status.success(),
        "queue create failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = Command::new(photon_bin())
        .args([
            "queue",
            "schedule",
            "Nightly",
            "--days",
            "mon,wed,fri",
            "--start",
            "23:00",
            "--stop",
            "06:00",
            "--db",
            db_path.to_str().unwrap(),
        ])
        .output()
        .await
        .expect("run queue schedule");
    assert!(
        out.status.success(),
        "queue schedule failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = Command::new(photon_bin())
        .args(["queue", "list", "--db", db_path.to_str().unwrap()])
        .output()
        .await
        .expect("run queue list");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Default (default)"));
    assert!(stdout.contains("Nightly"));
    assert!(stdout.contains("23:00-06:00"));

    // 2. Add a download without --wait into Nightly and confirm `photon list` shows it as queued.
    let out = Command::new(photon_bin())
        .args([
            "add",
            &format!("http://{addr}/archive.tar.xz"),
            "--queue",
            "Nightly",
            "--dir",
            dl_dir.to_str().unwrap(),
            "--db",
            db_path.to_str().unwrap(),
        ])
        .output()
        .await
        .expect("run photon add");
    assert!(
        out.status.success(),
        "photon add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = Command::new(photon_bin())
        .args([
            "list",
            "--queue",
            "Nightly",
            "--status",
            "queued",
            "--db",
            db_path.to_str().unwrap(),
        ])
        .output()
        .await
        .expect("run photon list");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("queued"));
    assert!(stdout.contains("archives"));

    // 3. Add a download with --wait and --checksum in default queue; verify Verified status.
    let out = Command::new(photon_bin())
        .args([
            "add",
            &format!("http://{addr}/archive.tar.xz"),
            "--dir",
            dl_dir.to_str().unwrap(),
            "--filename",
            "verified.tar.xz",
            "--checksum",
            &expected_sha256,
            "--wait",
            "--db",
            db_path.to_str().unwrap(),
        ])
        .output()
        .await
        .expect("run photon add --wait");
    assert!(
        out.status.success(),
        "photon add --wait failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("verified"));
    assert_eq!(
        std::fs::read(dl_dir.join("verified.tar.xz")).expect("read file"),
        payload
    );

    // 4. Delete the custom queue.
    let out = Command::new(photon_bin())
        .args([
            "queue",
            "delete",
            "Nightly",
            "--db",
            db_path.to_str().unwrap(),
        ])
        .output()
        .await
        .expect("run queue delete");
    assert!(out.status.success());
}
