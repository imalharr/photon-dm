//! Integration tests for `photon-core`: queues, concurrency, fake-clock schedules,
//! crash recovery, cookies, checksums, IPC, socket permissions, and single-instance behavior.

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use bytes::Bytes;
use chrono::{Local, TimeZone};
use futures_util::stream;
use photon_core::{
    AddDownloadRequest, CoreConfig, CoreError, CoreEvent, DAY_MON, DEFAULT_QUEUE_ID, Database,
    DownloadFilter, DownloadState, FakeClock, IPC_PROTOCOL_VERSION, IpcRequest, IpcStartOutcome,
    LATEST_SCHEMA_VERSION, Manager, PostAction, PostActionExecutor, QueueUpdate, Settings,
    SpeedLimitTarget, send_request, start_ipc_server, try_forward_to_running_instance,
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[derive(Clone)]
struct ServerState {
    payload: Bytes,
    chunk_delay: Duration,
    active: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
    required_cookie: Option<String>,
}

async fn serve_file(
    State(state): State<ServerState>,
    AxumPath(_name): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Some(expected_cookie) = &state.required_cookie {
        let got = headers
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if got != expected_cookie {
            return Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .body(Body::from("missing or invalid cookie"))
                .expect("401 response");
        }
    }

    let total = state.payload.len();
    let range_hdr = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let (status, start, end) = if let Some(raw) = range_hdr {
        if let Some(spec) = raw.strip_prefix("bytes=") {
            if let Some((s, e)) = spec.split_once('-') {
                let start: usize = s.parse().unwrap_or(0);
                let end: usize = e.parse().ok().map_or(total.saturating_sub(1), |v: usize| {
                    v.min(total.saturating_sub(1))
                });
                (StatusCode::PARTIAL_CONTENT, start, end)
            } else {
                (StatusCode::OK, 0, total.saturating_sub(1))
            }
        } else {
            (StatusCode::OK, 0, total.saturating_sub(1))
        }
    } else {
        (StatusCode::OK, 0, total.saturating_sub(1))
    };

    let slice = if total == 0 {
        Bytes::new()
    } else {
        state.payload.slice(start..=end)
    };

    let active_guard_counter = state.active.clone();
    let cur = active_guard_counter.fetch_add(1, Ordering::SeqCst) + 1;
    state.max_active.fetch_max(cur, Ordering::SeqCst);

    let delay = state.chunk_delay;
    let body_stream = stream::unfold(
        (slice, 0usize, Some(ActiveDropGuard(active_guard_counter))),
        move |(data, offset, guard)| async move {
            if offset >= data.len() {
                drop(guard);
                return None;
            }
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let next_end = (offset + 16 * 1024).min(data.len());
            let chunk = data.slice(offset..next_end);
            Some((Ok::<Bytes, std::io::Error>(chunk), (data, next_end, guard)))
        },
    );

    let mut builder = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, "\"test-etag-v1\"")
        .header(header::CONTENT_LENGTH, (end - start + 1).to_string());
    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{total}"),
        );
    }
    builder
        .body(Body::from_stream(body_stream))
        .expect("build response")
}

struct ActiveDropGuard(Arc<AtomicUsize>);

impl Drop for ActiveDropGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn start_test_server(
    payload_size: usize,
    chunk_delay: Duration,
    required_cookie: Option<String>,
) -> (SocketAddr, Bytes, Arc<AtomicUsize>) {
    let payload: Vec<u8> = (0..payload_size).map(|i| (i % 251) as u8).collect();
    let payload = Bytes::from(payload);
    let max_active = Arc::new(AtomicUsize::new(0));
    let state = ServerState {
        payload: payload.clone(),
        chunk_delay,
        active: Arc::new(AtomicUsize::new(0)),
        max_active: max_active.clone(),
        required_cookie,
    };
    let app = Router::new()
        .route("/files/{name}", get(serve_file))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, payload, max_active)
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

async fn wait_for_states(
    manager: &Manager,
    ids: &[String],
    target: impl Fn(DownloadState) -> bool,
    timeout: Duration,
) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let mut all_done = true;
        for id in ids {
            let dl = manager
                .get_download(id)
                .expect("get download")
                .expect("download exists");
            if !target(dl.status) {
                all_done = false;
                break;
            }
        }
        if all_done {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for download states"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[derive(Debug, Default)]
struct RecordingPostActions {
    recorded: Mutex<Vec<(String, PostAction, bool)>>,
}

impl PostActionExecutor for RecordingPostActions {
    fn execute(&self, queue_name: &str, action: &PostAction, settings: &Settings) {
        self.recorded.lock().expect("lock").push((
            queue_name.to_owned(),
            action.clone(),
            settings.allow_power_actions,
        ));
    }
}

#[tokio::test]
async fn migration_from_empty_db_creates_schema_and_default_queue() {
    let tmp = TempDir::new().expect("temp dir");
    let db_path = tmp.path().join("nested/photon.db");
    let db = Database::open(&db_path).expect("open db");
    assert_eq!(db.schema_version().expect("version"), LATEST_SCHEMA_VERSION);

    let queues = db.list_queues().expect("queues");
    assert_eq!(queues.len(), 1);
    assert_eq!(queues[0].id, DEFAULT_QUEUE_ID);
    assert_eq!(queues[0].name, "Default");
    assert!(queues[0].is_default);

    // Cannot delete default queue.
    assert!(db.delete_queue(DEFAULT_QUEUE_ID).is_err());
}

#[tokio::test]
async fn queue_concurrency_limit_is_respected_and_post_action_runs() {
    let tmp = TempDir::new().expect("temp dir");
    let (addr, payload, max_active) =
        start_test_server(64 * 1024, Duration::from_millis(25), None).await;

    let mut cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    cfg.schedule_tick = Duration::from_millis(50);
    // Single connection per download so active HTTP requests == active downloads.
    let recorder = Arc::new(RecordingPostActions::default());
    let manager =
        Manager::with_dependencies(cfg, Arc::new(photon_core::SystemClock), recorder.clone())
            .expect("manager");

    let mut settings = manager.settings();
    settings.default_max_connections = 1;
    manager.update_settings(settings).expect("update settings");

    let queue = manager
        .create_queue(
            "Batch",
            2,
            0,
            PostAction::RunCommand {
                command: "echo done".to_owned(),
            },
        )
        .expect("create queue");

    let mut ids = Vec::new();
    for i in 0..5 {
        let dl = manager
            .add_download(AddDownloadRequest {
                url: format!("http://{addr}/files/item-{i}.bin"),
                dir: Some(tmp.path().join("downloads")),
                filename_hint: Some(format!("item-{i}.bin")),
                queue_id: Some(queue.id.clone()),
                ..AddDownloadRequest::default()
            })
            .expect("add download");
        ids.push(dl.id);
    }

    wait_for_states(
        &manager,
        &ids,
        |s| s == DownloadState::Completed,
        Duration::from_secs(15),
    )
    .await;

    assert!(
        max_active.load(Ordering::SeqCst) <= 2,
        "observed {} concurrent downloads, expected <= 2",
        max_active.load(Ordering::SeqCst)
    );

    for i in 0..5 {
        let bytes = std::fs::read(tmp.path().join("downloads").join(format!("item-{i}.bin")))
            .expect("read downloaded file");
        assert_eq!(bytes.as_slice(), payload.as_ref());
    }

    let actions = recorder.recorded.lock().expect("lock");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].0, "Batch");
    assert!(!actions[0].2);

    manager.shutdown();
}

#[tokio::test]
async fn schedule_window_with_fake_clock_gates_and_pauses_queue() {
    let tmp = TempDir::new().expect("temp dir");
    let (addr, payload, _max_active) =
        start_test_server(32 * 1024, Duration::from_millis(5), None).await;

    // 2026-12-07 is Monday. Start outside the 09:00..17:00 window (08:30).
    let before_window = Local
        .with_ymd_and_hms(2026, 12, 7, 8, 30, 0)
        .single()
        .expect("valid dt");
    let inside_window = Local
        .with_ymd_and_hms(2026, 12, 7, 9, 5, 0)
        .single()
        .expect("valid dt");

    let clock = Arc::new(FakeClock::new(before_window));
    let mut cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    cfg.schedule_tick = Duration::from_millis(50);
    let manager = Manager::with_dependencies(
        cfg,
        clock.clone(),
        Arc::new(RecordingPostActions::default()),
    )
    .expect("manager");

    let queue = manager
        .create_queue("Scheduled", 2, 0, PostAction::None)
        .expect("create queue");
    manager
        .set_queue_schedule(&queue.id, true, DAY_MON, 9 * 60, 17 * 60)
        .expect("set schedule");

    let dl = manager
        .add_download(AddDownloadRequest {
            url: format!("http://{addr}/files/sched.bin"),
            dir: Some(tmp.path().join("downloads")),
            filename_hint: Some("sched.bin".to_owned()),
            queue_id: Some(queue.id.clone()),
            ..AddDownloadRequest::default()
        })
        .expect("add download");

    // Wait a few scheduler ticks; download must remain Queued outside the window.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let snapshot = manager.get_download(&dl.id).expect("get").expect("exists");
    assert_eq!(snapshot.status, DownloadState::Queued);

    // Move fake clock inside the window and wake scheduler.
    clock.set(inside_window);
    manager.wake_scheduler();

    wait_for_states(
        &manager,
        std::slice::from_ref(&dl.id),
        |s| s == DownloadState::Completed,
        Duration::from_secs(10),
    )
    .await;

    let saved = std::fs::read(tmp.path().join("downloads/sched.bin")).expect("read file");
    assert_eq!(saved.as_slice(), payload.as_ref());

    manager.shutdown();
}

#[tokio::test]
async fn checksum_verification_marks_verified_and_mismatch() {
    let tmp = TempDir::new().expect("temp dir");
    let (addr, payload, _) = start_test_server(64 * 1024, Duration::ZERO, None).await;
    let good_sha256 = format!("sha256:{}", sha256_hex(&payload));
    let bad_sha256 = format!("sha256:{}", "0".repeat(64));

    let cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    let manager = Manager::new(cfg).expect("manager");

    let dl_ok = manager
        .add_download(AddDownloadRequest {
            url: format!("http://{addr}/files/good.bin"),
            dir: Some(tmp.path().join("downloads")),
            filename_hint: Some("good.bin".to_owned()),
            checksum_expected: Some(good_sha256.clone()),
            ..AddDownloadRequest::default()
        })
        .expect("add good");

    let dl_bad = manager
        .add_download(AddDownloadRequest {
            url: format!("http://{addr}/files/bad.bin"),
            dir: Some(tmp.path().join("downloads")),
            filename_hint: Some("bad.bin".to_owned()),
            checksum_expected: Some(bad_sha256),
            ..AddDownloadRequest::default()
        })
        .expect("add bad");

    wait_for_states(
        &manager,
        &[dl_ok.id.clone(), dl_bad.id.clone()],
        DownloadState::is_finished,
        Duration::from_secs(10),
    )
    .await;

    let ok_rec = manager
        .get_download(&dl_ok.id)
        .expect("get")
        .expect("exists");
    assert_eq!(ok_rec.status, DownloadState::Verified);
    assert_eq!(
        ok_rec.checksum_actual.as_deref(),
        Some(good_sha256.as_str())
    );
    assert!(ok_rec.error.is_none());

    let bad_rec = manager
        .get_download(&dl_bad.id)
        .expect("get")
        .expect("exists");
    assert_eq!(bad_rec.status, DownloadState::ChecksumMismatch);
    assert_eq!(
        bad_rec.checksum_actual.as_deref(),
        Some(good_sha256.as_str())
    );
    assert!(bad_rec.error.is_some());

    manager.shutdown();
}

#[tokio::test]
async fn startup_recovery_handles_crash_and_missing_finished_files() {
    let tmp = TempDir::new().expect("temp dir");
    let data_dir = tmp.path().join("data");
    let dl_dir = tmp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("mkdir");

    let (addr, payload, _) = start_test_server(32 * 1024, Duration::ZERO, None).await;

    // First run: complete one download, then delete its file on disk; also simulate a crashed download row.
    let finished_id;
    let crashed_id;
    {
        let cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
        let manager = Manager::new(cfg).expect("manager 1");

        let done = manager
            .add_download(AddDownloadRequest {
                url: format!("http://{addr}/files/finished.bin"),
                dir: Some(dl_dir.clone()),
                filename_hint: Some("finished.bin".to_owned()),
                ..AddDownloadRequest::default()
            })
            .expect("add finished");
        finished_id = done.id.clone();

        wait_for_states(
            &manager,
            std::slice::from_ref(&finished_id),
            |s| s == DownloadState::Completed,
            Duration::from_secs(10),
        )
        .await;

        // Delete the finished file to test missing-file flagging on next launch.
        std::fs::remove_file(dl_dir.join("finished.bin")).expect("remove finished file");

        // Insert a download and force its DB status to `Downloading` to simulate an abrupt crash.
        let crashed = manager
            .add_download(AddDownloadRequest {
                url: format!("http://{addr}/files/crashed.bin"),
                dir: Some(dl_dir.clone()),
                filename_hint: Some("crashed.bin".to_owned()),
                ..AddDownloadRequest::default()
            })
            .expect("add crashed");
        crashed_id = crashed.id.clone();
        manager.pause(&crashed_id).ok();
        tokio::time::sleep(Duration::from_millis(50)).await;
        manager
            .db()
            .update_download_status(&crashed_id, DownloadState::Downloading, None)
            .expect("force downloading state");

        manager.shutdown();
    }

    // Launch 2 (default auto_resume_on_startup = false): crashed -> Paused, missing finished -> flagged.
    {
        let cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
        let manager = Manager::new(cfg).expect("manager 2");

        let crashed_rec = manager
            .get_download(&crashed_id)
            .expect("get")
            .expect("crashed exists");
        assert_eq!(crashed_rec.status, DownloadState::Paused);

        let finished_rec = manager
            .get_download(&finished_id)
            .expect("get")
            .expect("finished still in history");
        assert_eq!(finished_rec.status, DownloadState::Completed);
        assert!(finished_rec.file_missing);

        // Enable auto_resume_on_startup and force crashed_id back to Downloading for Launch 3.
        let mut settings = manager.settings();
        settings.auto_resume_on_startup = true;
        manager.update_settings(settings).expect("save settings");
        manager
            .db()
            .update_download_status(&crashed_id, DownloadState::Downloading, None)
            .expect("force downloading");
        manager.shutdown();
    }

    // Launch 3 (auto_resume_on_startup = true): crashed download resumes and completes.
    {
        let cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
        let manager = Manager::new(cfg).expect("manager 3");

        wait_for_states(
            &manager,
            std::slice::from_ref(&crashed_id),
            |s| s == DownloadState::Completed,
            Duration::from_secs(10),
        )
        .await;

        let saved = std::fs::read(dl_dir.join("crashed.bin")).expect("read resumed file");
        assert_eq!(saved.as_slice(), payload.as_ref());
        manager.shutdown();
    }
}

#[tokio::test]
async fn cookies_stay_in_memory_by_default_and_fail_cleanly_after_restart() {
    let tmp = TempDir::new().expect("temp dir");
    let data_dir = tmp.path().join("data");
    let dl_dir = tmp.path().join("downloads");
    let cookie = "session=top_secret_cookie_value".to_owned();
    let (addr, payload, _) =
        start_test_server(32 * 1024, Duration::ZERO, Some(cookie.clone())).await;

    // Same-session download with cookie succeeds, and cookie is NOT persisted in DB.
    let paused_id;
    {
        let cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
        let manager = Manager::new(cfg).expect("manager 1");
        assert!(!manager.settings().keep_cookies_for_resume);

        let dl = manager
            .add_download(AddDownloadRequest {
                url: format!("http://{addr}/files/protected.bin"),
                dir: Some(dl_dir.clone()),
                filename_hint: Some("protected.bin".to_owned()),
                cookies: Some(cookie.clone()),
                ..AddDownloadRequest::default()
            })
            .expect("add protected");

        // Verify cookies_ref is None in DB and headers do not contain Cookie.
        let stored = manager.get_download(&dl.id).expect("get").expect("exists");
        assert!(stored.had_cookies);
        assert!(stored.cookies_ref.is_none());
        assert!(stored.headers.is_empty());

        wait_for_states(
            &manager,
            std::slice::from_ref(&dl.id),
            |s| s == DownloadState::Completed,
            Duration::from_secs(10),
        )
        .await;
        let bytes = std::fs::read(dl_dir.join("protected.bin")).expect("read protected");
        assert_eq!(bytes.as_slice(), payload.as_ref());

        // Add another cookie-protected download and pause it in a paused state to test restart.
        let q = manager
            .create_queue("Hold", 1, 0, PostAction::None)
            .expect("queue");
        manager
            .set_queue_schedule(&q.id, true, 0, 0, 1440)
            .expect("disable via empty days");
        let dl2 = manager
            .add_download(AddDownloadRequest {
                url: format!("http://{addr}/files/protected2.bin"),
                dir: Some(dl_dir.clone()),
                filename_hint: Some("protected2.bin".to_owned()),
                queue_id: Some(q.id),
                cookies: Some(cookie.clone()),
                ..AddDownloadRequest::default()
            })
            .expect("add dl2");
        manager.pause(&dl2.id).expect("pause dl2");
        paused_id = dl2.id;
        manager.shutdown();
    }

    // Restart: in-memory cookie is gone, so resume fails cleanly with AuthRequired.
    {
        let cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
        let manager = Manager::new(cfg).expect("manager 2");

        let err = manager
            .resume(&paused_id)
            .expect_err("resume without persisted cookies must fail cleanly");
        assert!(matches!(err, CoreError::AuthRequired { .. }));

        let rec = manager
            .get_download(&paused_id)
            .expect("get")
            .expect("exists");
        assert_eq!(rec.status, DownloadState::AuthRequired);

        // Supply fresh cookies, move to default queue, resume, and verify completion.
        manager
            .supply_cookies(&paused_id, cookie)
            .expect("supply cookies");
        manager
            .move_to_queue(&paused_id, DEFAULT_QUEUE_ID)
            .expect("move to default");
        manager.resume(&paused_id).expect("resume after cookies");

        wait_for_states(
            &manager,
            std::slice::from_ref(&paused_id),
            |s| s == DownloadState::Completed,
            Duration::from_secs(10),
        )
        .await;
        manager.shutdown();
    }
}

#[tokio::test]
async fn ipc_roundtrip_socket_permissions_stale_cleanup_and_single_instance() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("photon-test.sock");
    let (addr, payload, _) = start_test_server(16 * 1024, Duration::ZERO, None).await;

    // Create a stale socket file by binding a UnixListener and dropping it without unlink.
    {
        let _stale = std::os::unix::net::UnixListener::bind(&sock_path).expect("bind stale");
    }
    assert!(sock_path.exists());

    let cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    let manager = Manager::new(cfg).expect("manager");
    let mut events = manager.subscribe();

    // Starting the server cleans up the stale socket and sets 0600 permissions.
    let handle = match start_ipc_server(&sock_path, manager.clone())
        .await
        .expect("start ipc")
    {
        IpcStartOutcome::Started(h) => h,
        IpcStartOutcome::AlreadyRunning => panic!("stale socket should have been cleaned up"),
    };

    let mode = std::fs::metadata(&sock_path)
        .expect("stat socket")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "socket permissions must be 0600, got {mode:o}");

    // Ping round trip.
    let pong = send_request(&sock_path, &IpcRequest::Ping)
        .await
        .expect("ping");
    assert!(pong.ok);
    assert_eq!(pong.version, Some(IPC_PROTOCOL_VERSION));

    // Focus round trip emits FocusRequested event.
    let focus_resp = send_request(&sock_path, &IpcRequest::Focus)
        .await
        .expect("focus");
    assert!(focus_resp.ok);
    let mut saw_focus = false;
    for _ in 0..10 {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), events.recv()).await
            && matches!(ev, CoreEvent::FocusRequested)
        {
            saw_focus = true;
            break;
        }
    }
    assert!(saw_focus, "expected CoreEvent::FocusRequested");

    // Second start_ipc_server detects single-instance.
    let second = start_ipc_server(&sock_path, manager.clone())
        .await
        .expect("second start check");
    assert!(matches!(second, IpcStartOutcome::AlreadyRunning));

    // Single-instance forwarding adds a download to the running instance.
    let forwarded = try_forward_to_running_instance(
        &sock_path,
        &[IpcRequest::AddDownload {
            url: format!("http://{addr}/files/ipc-file.bin"),
            referrer: Some("https://example.org/page".to_owned()),
            cookies: None,
            headers: vec![("X-Test".to_owned(), "1".to_owned())],
            filename_hint: Some("ipc-file.bin".to_owned()),
            size_hint: Some(payload.len() as u64),
            user_agent: None,
            dir: Some(tmp.path().join("downloads")),
            queue_id: None,
            checksum: None,
        }],
    )
    .await
    .expect("forward")
    .expect("instance was running");
    assert_eq!(forwarded.len(), 1);
    assert!(forwarded[0].ok);
    let added_id = forwarded[0].id.clone().expect("returned download id");

    wait_for_states(
        &manager,
        &[added_id],
        |s| s == DownloadState::Completed,
        Duration::from_secs(10),
    )
    .await;

    let saved = std::fs::read(tmp.path().join("downloads/ipc-file.bin")).expect("read ipc file");
    assert_eq!(saved.as_slice(), payload.as_ref());

    handle.shutdown().await;
    assert!(!sock_path.exists());
    manager.shutdown();
}

#[tokio::test]
async fn reorder_priority_and_speed_limit_apis_work() {
    let tmp = TempDir::new().expect("temp dir");
    let cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    let manager = Manager::new(cfg).expect("manager");

    // Pause queue via empty schedule so downloads stay Queued while we test ordering.
    let q = manager
        .create_queue("Ordered", 1, 0, PostAction::None)
        .expect("queue");
    manager
        .set_queue_schedule(&q.id, true, 0, 0, 1440)
        .expect("schedule");

    let a = manager
        .add_download(AddDownloadRequest {
            url: "https://example.com/a.bin".to_owned(),
            queue_id: Some(q.id.clone()),
            ..AddDownloadRequest::default()
        })
        .expect("a");
    let b = manager
        .add_download(AddDownloadRequest {
            url: "https://example.com/b.bin".to_owned(),
            queue_id: Some(q.id.clone()),
            ..AddDownloadRequest::default()
        })
        .expect("b");
    let c = manager
        .add_download(AddDownloadRequest {
            url: "https://example.com/c.bin".to_owned(),
            queue_id: Some(q.id.clone()),
            ..AddDownloadRequest::default()
        })
        .expect("c");

    // Manual reorder: c, a, b.
    manager
        .reorder(&q.id, &[c.id.clone(), a.id.clone(), b.id.clone()])
        .expect("reorder");
    let listed = manager
        .list(DownloadFilter {
            queue_id: Some(q.id.clone()),
            ..DownloadFilter::default()
        })
        .expect("list");
    let ids: Vec<&str> = listed.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec![c.id.as_str(), a.id.as_str(), b.id.as_str()]);

    // Priority overrides manual position: give b priority 10.
    manager.set_priority(&b.id, 10).expect("set priority");
    let listed = manager
        .list(DownloadFilter {
            queue_id: Some(q.id.clone()),
            ..DownloadFilter::default()
        })
        .expect("list");
    assert_eq!(listed[0].id, b.id);

    // Speed limit updates persist for global and queue.
    manager
        .set_speed_limit(SpeedLimitTarget::Global, 512 * 1024)
        .expect("global limit");
    assert_eq!(manager.settings().global_speed_limit, 512 * 1024);

    manager
        .set_speed_limit(SpeedLimitTarget::Queue(q.id.clone()), 256 * 1024)
        .expect("queue limit");
    assert_eq!(
        manager
            .get_queue(&q.id)
            .expect("get")
            .expect("exists")
            .speed_limit,
        256 * 1024
    );

    manager
        .update_queue(
            &q.id,
            QueueUpdate {
                max_concurrent: Some(4),
                ..QueueUpdate::default()
            },
        )
        .expect("update queue");
    assert_eq!(
        manager
            .get_queue(&q.id)
            .expect("get")
            .expect("exists")
            .max_concurrent,
        4
    );

    manager.shutdown();
}
