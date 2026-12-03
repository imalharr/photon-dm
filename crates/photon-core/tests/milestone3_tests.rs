//! Milestone 3 integration & unit tests for `photon-core`:
//! - SQLite migration v3 & persistence (download torrent fields, settings, routing_rules)
//! - R1a: Multi-file torrent metadata preview (.torrent & magnet:) & selective file picking
//! - R1b: Upload speed cap, seeding lifecycle, ratio enforcement, slot exclusion, pre-pause persistence
//! - R4: Smart routing rules CRUD, matching, priority, overrides, and speed_limit wiring
//! - R2 IPC: `IpcRequest::Status` and `IpcRequest::AddDownload { ytdlp_format }`

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use bytes::Bytes;
use librqbit::spawn_utils::BlockingSpawner;
use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
    create_torrent,
};
use photon_core::{
    AddDownloadRequest, Category, CoreConfig, CoreError, CoreEvent, DEFAULT_QUEUE_ID, Database,
    DownloadFilter, DownloadState, IpcRequest, IpcStartOutcome, LATEST_SCHEMA_VERSION, Manager,
    PostAction, RoutingRuleInput, SeedRatioPolicy, Settings, SpeedLimitTarget,
    evaluate_routing_rules, send_request, start_ipc_server,
};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[derive(Clone, Default)]
struct TrackerState {
    ports: Arc<Mutex<HashSet<u16>>>,
}

#[derive(serde::Deserialize)]
struct AnnounceQuery {
    port: Option<u16>,
    event: Option<String>,
}

async fn handle_announce(
    State(state): State<TrackerState>,
    Query(query): Query<AnnounceQuery>,
) -> Response {
    {
        let mut guard = state.ports.lock().expect("tracker lock");
        if let Some(p) = query.port
            && p > 0
        {
            if query.event.as_deref() == Some("stopped") {
                guard.remove(&p);
            } else {
                guard.insert(p);
            }
        }
    }

    let ports: Vec<u16> = state
        .ports
        .lock()
        .expect("tracker lock")
        .iter()
        .copied()
        .collect();
    let mut compact = Vec::with_capacity(ports.len() * 6);
    for port in ports {
        compact.extend_from_slice(&[127, 0, 0, 1]);
        compact.extend_from_slice(&port.to_be_bytes());
    }

    let mut body = Vec::new();
    body.extend_from_slice(b"d8:intervali2e5:peers");
    body.extend_from_slice(compact.len().to_string().as_bytes());
    body.push(b':');
    body.extend_from_slice(&compact);
    body.push(b'e');

    Response::builder()
        .status(StatusCode::OK)
        .body(Body::from(body))
        .expect("tracker response")
}

async fn start_local_tracker() -> (SocketAddr, TrackerState) {
    let state = TrackerState::default();
    let app = Router::new()
        .route("/announce", get(handle_announce))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local tracker");
    let addr = listener.local_addr().expect("tracker addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state)
}

async fn start_local_seeder(
    content_dir: &std::path::Path,
    torrent_bytes: Bytes,
) -> (Arc<Session>, SocketAddr) {
    let session = Session::new_with_opts(
        content_dir.to_path_buf(),
        SessionOptions {
            dht: None,
            disable_local_service_discovery: true,
            listen: Some(ListenerOptions {
                listen_addr: (Ipv4Addr::LOCALHOST, 0).into(),
                ipv4_only: true,
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await
    .expect("start seeder session");

    let handle = session
        .add_torrent(
            AddTorrent::from_bytes(torrent_bytes),
            Some(AddTorrentOptions {
                overwrite: true,
                output_folder: Some(content_dir.to_string_lossy().into_owned()),
                ..Default::default()
            }),
        )
        .await
        .expect("add torrent to seeder")
        .into_handle()
        .expect("seeder handle");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let stats = handle.stats();
        if stats.finished && stats.live.is_some() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for local seeder to initialize"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let addr = session.listen_addr().expect("seeder listen addr");
    (session, addr)
}

async fn wait_for_download_state(
    manager: &Manager,
    id: &str,
    pred: impl Fn(DownloadState) -> bool,
    timeout: Duration,
) -> photon_core::DownloadRecord {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let rec = manager
            .get_download(id)
            .expect("get download")
            .expect("download exists");
        if pred(rec.status) {
            return rec;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for download '{id}' state (last state: {:?}, error: {:?})",
            rec.status,
            rec.error
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

async fn start_simple_http_server(payload: Bytes) -> SocketAddr {
    let app = Router::new()
        .route(
            "/files/{name}",
            get(
                |AxumPath(_name): AxumPath<String>, State(data): State<Bytes>| async move {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("accept-ranges", "bytes")
                        .header("content-length", data.len().to_string())
                        .body(Body::from(data))
                        .expect("http response")
                },
            ),
        )
        .with_state(payload);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind http server");
    let addr = listener.local_addr().expect("http addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

#[tokio::test]
async fn sqlite_migration_v3_persists_torrent_settings_and_routing_rules() {
    let tmp = TempDir::new().expect("temp dir");
    let data_dir = tmp.path().join("data");
    let dl_dir = tmp.path().join("downloads");
    let db_path = data_dir.join("photon.db");

    let dl_id;
    let rule_id;
    let custom_q_id;
    {
        let mut cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
        cfg.start_scheduler = false;
        let manager = Manager::new(cfg).expect("manager 1");
        assert_eq!(
            manager.db().schema_version().expect("schema version"),
            LATEST_SCHEMA_VERSION
        );
        assert_eq!(LATEST_SCHEMA_VERSION, 3);

        // Legacy settings JSON without M3 fields must deserialize with safe defaults.
        let mut settings = manager.settings();
        assert_eq!(settings.torrent_global_upload_limit, 0);
        assert_eq!(settings.torrent_default_seed_ratio, Some(0.0));
        settings.torrent_global_upload_limit = 512 * 1024;
        settings.torrent_default_seed_ratio = Some(1.5);
        manager.update_settings(settings).expect("update settings");

        // Invalid negative/NaN seed ratios must be rejected.
        let mut bad_settings = manager.settings();
        bad_settings.torrent_default_seed_ratio = Some(-0.5);
        assert!(manager.update_settings(bad_settings.clone()).is_err());
        bad_settings.torrent_default_seed_ratio = Some(f64::NAN);
        assert!(manager.update_settings(bad_settings).is_err());

        let q = manager
            .create_queue("Linux", 2, 0, PostAction::None)
            .expect("create queue");
        custom_q_id = q.id.clone();

        let rule = manager
            .create_routing_rule(RoutingRuleInput {
                name: "ISO Rule".to_owned(),
                enabled: true,
                priority: 10,
                domain_pattern: Some("example.org".to_owned()),
                filename_pattern: Some("*.iso".to_owned()),
                target_dir: Some(tmp.path().join("isos")),
                target_queue_id: Some(custom_q_id.clone()),
                speed_limit_bps: Some(1_500_000),
            })
            .expect("create rule");
        rule_id = rule.id;

        let dl = manager
            .add_download(AddDownloadRequest {
                url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=MultiBundle"
                    .to_owned(),
                start_paused: true,
                torrent_only_files: Some(vec![2, 0, 2]),
                torrent_upload_limit: Some(256 * 1024),
                torrent_seed_policy: SeedRatioPolicy::Ratio { value: 2.0 },
                speed_limit: Some(1_000_000),
                ..AddDownloadRequest::default()
            })
            .expect("add torrent");
        dl_id = dl.id.clone();
        assert_eq!(dl.torrent_only_files, Some(vec![0, 2]));
        assert_eq!(dl.torrent_upload_limit, Some(256 * 1024));
        assert_eq!(
            dl.torrent_seed_policy,
            SeedRatioPolicy::Ratio { value: 2.0 }
        );
        assert_eq!(dl.speed_limit, Some(1_000_000));

        manager
            .db()
            .update_download_uploaded_bytes(&dl_id, 65_536)
            .expect("update uploaded bytes");

        // Deleting referenced queue sets routing_rules.target_queue_id to NULL cleanly.
        manager.delete_queue(&custom_q_id).expect("delete queue");
    }

    // Reopen DB via fresh Manager and verify everything persisted.
    {
        let mut cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
        cfg.start_scheduler = false;
        let manager = Manager::new(cfg).expect("manager 2");

        let settings = manager.settings();
        assert_eq!(settings.torrent_global_upload_limit, 512 * 1024);
        assert_eq!(settings.torrent_default_seed_ratio, Some(1.5));

        let loaded_dl = manager
            .get_download(&dl_id)
            .expect("get dl")
            .expect("dl exists");
        assert_eq!(loaded_dl.torrent_only_files, Some(vec![0, 2]));
        assert_eq!(loaded_dl.torrent_upload_limit, Some(256 * 1024));
        assert_eq!(
            loaded_dl.torrent_seed_policy,
            SeedRatioPolicy::Ratio { value: 2.0 }
        );
        assert_eq!(loaded_dl.uploaded_bytes, 65_536);
        assert_eq!(loaded_dl.speed_limit, Some(1_000_000));

        let rules = manager.list_routing_rules().expect("list rules");
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].id, rule_id);
        assert_eq!(rules[0].target_queue_id, None);
        assert_eq!(rules[0].speed_limit_bps, Some(1_500_000));
    }

    // Also verify legacy Settings JSON without M3 fields opens with defaults.
    let raw_db = Database::open(&db_path).expect("reopen raw db");
    let legacy_json = serde_json::json!({
        "global_speed_limit": 1234,
        "default_max_connections": 4,
        "auto_resume_on_startup": false,
        "keep_cookies_for_resume": false,
        "allow_power_actions": false,
        "category_dirs": {}
    })
    .to_string();
    let parsed_legacy: Settings =
        serde_json::from_str(&legacy_json).expect("parse legacy settings");
    assert_eq!(parsed_legacy.torrent_global_upload_limit, 0);
    assert_eq!(parsed_legacy.torrent_default_seed_ratio, Some(0.0));
    drop(raw_db);
}

#[tokio::test(flavor = "multi_thread")]
async fn r1a_torrent_preview_and_selective_file_picking_with_local_seeder() {
    let tmp = TempDir::new().expect("temp dir");
    let seed_dir = tmp.path().join("seed/bundle");
    std::fs::create_dir_all(&seed_dir).expect("mkdir seed");

    // Create 2 files each spanning multiple 16 KiB pieces so pieces never overlap.
    let alpha_data: Vec<u8> = (0..(64 * 1024)).map(|i| ((i * 3) % 251) as u8).collect();
    let beta_data: Vec<u8> = (0..(64 * 1024))
        .map(|i| ((i * 7 + 11) % 251) as u8)
        .collect();
    std::fs::write(seed_dir.join("alpha.bin"), &alpha_data).expect("write alpha");
    std::fs::write(seed_dir.join("beta.bin"), &beta_data).expect("write beta");

    let (tracker_addr, tracker_state) = start_local_tracker().await;
    let announce_url = format!("http://{tracker_addr}/announce");

    let created = create_torrent(
        &seed_dir,
        CreateTorrentOptions {
            name: Some("bundle"),
            trackers: vec![announce_url],
            piece_length: Some(16_384),
        },
        &BlockingSpawner::new(1),
    )
    .await
    .expect("create torrent");

    let torrent_bytes = created.as_bytes().expect("torrent bytes");
    let torrent_file = tmp.path().join("bundle.torrent");
    std::fs::write(&torrent_file, &torrent_bytes).expect("write torrent file");
    let magnet_uri = created.as_magnet().to_string();

    let (_seeder_session, seeder_addr) = start_local_seeder(&seed_dir, torrent_bytes).await;
    tracker_state
        .ports
        .lock()
        .expect("lock")
        .insert(seeder_addr.port());

    let data_dir = tmp.path().join("data");
    let dl_dir = tmp.path().join("downloads");
    let mut cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
    cfg.schedule_tick = Duration::from_millis(40);
    let manager = Manager::new(cfg).expect("manager");

    let torrent_path_str = torrent_file.to_string_lossy().into_owned();

    // 1. Preview from local .torrent file before starting.
    let preview_file = manager
        .probe_torrent(&torrent_path_str)
        .await
        .expect("probe .torrent");
    assert_eq!(preview_file.name, "bundle");
    assert_eq!(preview_file.files.len(), 2);
    assert_eq!(preview_file.total_size, 128 * 1024);
    assert!(!dl_dir.join("Torrents/bundle/alpha.bin").exists());

    // 2. Preview from magnet URI via local tracker + seeder.
    let preview_magnet = manager
        .probe_torrent(&magnet_uri)
        .await
        .expect("probe magnet");
    assert_eq!(preview_magnet.info_hash, preview_file.info_hash);
    assert_eq!(preview_magnet.files.len(), 2);

    let alpha_idx = preview_file
        .files
        .iter()
        .find(|f| f.path.ends_with("alpha.bin"))
        .expect("alpha file entry")
        .file_id;
    let beta_idx = preview_file
        .files
        .iter()
        .find(|f| f.path.ends_with("beta.bin"))
        .expect("beta file entry")
        .file_id;

    // 3. Download only alpha.bin (SeedRatioPolicy::Disabled -> completes cleanly).
    let rec = manager
        .add_download(AddDownloadRequest {
            url: torrent_path_str.clone(),
            torrent_only_files: Some(vec![alpha_idx]),
            torrent_seed_policy: SeedRatioPolicy::Disabled,
            ..AddDownloadRequest::default()
        })
        .expect("add selective torrent");

    let done = wait_for_download_state(
        &manager,
        &rec.id,
        |s| s == DownloadState::Completed,
        Duration::from_secs(20),
    )
    .await;

    let downloaded_alpha = std::fs::read(done.dir.join("alpha.bin")).expect("read alpha.bin");
    assert_eq!(downloaded_alpha, alpha_data);

    let details = manager
        .get_torrent_details(&rec.id)
        .await
        .expect("get details");
    assert_eq!(details.files.len(), 2);
    let alpha_det = details
        .files
        .iter()
        .find(|f| f.file_id == alpha_idx)
        .expect("alpha detail");
    let beta_det = details
        .files
        .iter()
        .find(|f| f.file_id == beta_idx)
        .expect("beta detail");
    assert!(alpha_det.selected);
    assert_eq!(alpha_det.bytes_done, alpha_data.len() as u64);
    assert!(!beta_det.selected);
    assert_eq!(beta_det.bytes_done, 0);

    // 4. Validation on set_torrent_files (empty and out-of-range rejected before DB update).
    assert!(matches!(
        manager.set_torrent_files(&rec.id, vec![]).await,
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        manager.set_torrent_files(&rec.id, vec![99]).await,
        Err(CoreError::InvalidArgument(_))
    ));

    // 5. Offline get_torrent_details fallback after fresh Manager reopen (empty TorrentEngine::handles).
    manager.shutdown();
    {
        let mut cfg2 = CoreConfig::in_dirs(&data_dir, &dl_dir);
        cfg2.start_scheduler = false;
        let manager2 = Manager::new(cfg2).expect("manager 2");
        let offline = manager2
            .get_torrent_details(&rec.id)
            .await
            .expect("offline details");
        assert_eq!(offline.files.len(), 2);
        assert!(
            offline
                .files
                .iter()
                .find(|f| f.file_id == alpha_idx)
                .unwrap()
                .selected
        );
        assert!(
            !offline
                .files
                .iter()
                .find(|f| f.file_id == beta_idx)
                .unwrap()
                .selected
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn r1b_seeding_lifecycle_ratio_slot_exclusion_and_uploaded_persistence() {
    let tmp = TempDir::new().expect("temp dir");
    let seed_dir = tmp.path().join("seed/payload");
    std::fs::create_dir_all(&seed_dir).expect("mkdir seed");

    let file_data: Vec<u8> = (0..(128 * 1024))
        .map(|i| ((i * 5 + 3) % 251) as u8)
        .collect();
    std::fs::write(seed_dir.join("payload.bin"), &file_data).expect("write payload");

    let (tracker_addr, tracker_state) = start_local_tracker().await;
    let announce_url = format!("http://{tracker_addr}/announce");

    let created = create_torrent(
        &seed_dir,
        CreateTorrentOptions {
            name: Some("payload"),
            trackers: vec![announce_url],
            piece_length: Some(16_384),
        },
        &BlockingSpawner::new(1),
    )
    .await
    .expect("create torrent");

    let torrent_bytes = created.as_bytes().expect("torrent bytes");
    let torrent_file = tmp.path().join("payload.torrent");
    std::fs::write(&torrent_file, &torrent_bytes).expect("write torrent file");

    let (seeder_session, seeder_addr) = start_local_seeder(&seed_dir, torrent_bytes.clone()).await;
    tracker_state
        .ports
        .lock()
        .expect("lock")
        .insert(seeder_addr.port());

    let http_payload = Bytes::from(vec![42u8; 32 * 1024]);
    let http_addr = start_simple_http_server(http_payload.clone()).await;

    let data_dir = tmp.path().join("data");
    let dl_dir = tmp.path().join("downloads");
    let mut cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
    cfg.schedule_tick = Duration::from_millis(40);
    let manager = Manager::new(cfg).expect("manager");

    // Set Default queue max_concurrent = 1 to verify seeding torrents free the active slot!
    manager
        .update_queue(
            DEFAULT_QUEUE_ID,
            photon_core::QueueUpdate {
                max_concurrent: Some(1),
                ..photon_core::QueueUpdate::default()
            },
        )
        .expect("update default queue");

    let mut rx = manager.subscribe();

    let torrent_rec = manager
        .add_download(AddDownloadRequest {
            url: torrent_file.to_string_lossy().into_owned(),
            torrent_seed_policy: SeedRatioPolicy::Unlimited,
            torrent_upload_limit: Some(512 * 1024),
            ..AddDownloadRequest::default()
        })
        .expect("add torrent");

    // Queue a second HTTP download in the same max_concurrent=1 queue.
    let http_rec = manager
        .add_download(AddDownloadRequest {
            url: format!("http://{http_addr}/files/after-seed.bin"),
            dir: Some(dl_dir.clone()),
            filename_hint: Some("after-seed.bin".to_owned()),
            ..AddDownloadRequest::default()
        })
        .expect("add http");

    // Wait for torrent to enter Seeding.
    let seeding_rec = wait_for_download_state(
        &manager,
        &torrent_rec.id,
        |s| s == DownloadState::Seeding,
        Duration::from_secs(20),
    )
    .await;
    let first_finished_at = seeding_rec.finished_at.expect("finished_at populated");

    // Because `is_seeding` excludes the seeding torrent from active queue slots, the HTTP download starts and finishes!
    wait_for_download_state(
        &manager,
        &http_rec.id,
        |s| s == DownloadState::Completed,
        Duration::from_secs(15),
    )
    .await;
    assert_eq!(
        std::fs::read(dl_dir.join("after-seed.bin")).expect("read http"),
        http_payload.as_ref()
    );

    // Drop original seeder and remove its port from the tracker so the leecher MUST download from our seeding Manager.
    tracker_state
        .ports
        .lock()
        .expect("lock")
        .remove(&seeder_addr.port());
    drop(seeder_session);

    // Start a local leecher that downloads from our seeding Manager via the local tracker.
    let leech_dir = tmp.path().join("leech");
    std::fs::create_dir_all(&leech_dir).expect("mkdir leech");
    let leech_session = Session::new_with_opts(
        leech_dir.clone(),
        SessionOptions {
            dht: None,
            disable_local_service_discovery: true,
            listen: Some(ListenerOptions {
                listen_addr: (Ipv4Addr::LOCALHOST, 0).into(),
                ipv4_only: true,
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await
    .expect("start leech session");

    let leech_handle = leech_session
        .add_torrent(
            AddTorrent::from_bytes(torrent_bytes),
            Some(AddTorrentOptions {
                overwrite: true,
                ..Default::default()
            }),
        )
        .await
        .expect("add torrent to leecher")
        .into_handle()
        .expect("leech handle");

    tokio::time::timeout(Duration::from_secs(20), leech_handle.wait_until_completed())
        .await
        .expect("leecher timeout")
        .expect("leecher completed");
    drop(leech_session);

    // Wait briefly for seeding tick to observe uploaded_bytes > 0.
    let details_before = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let det = manager
                .get_torrent_details(&torrent_rec.id)
                .await
                .expect("details");
            if det.uploaded_bytes > 0 {
                break det;
            }
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    assert!(details_before.uploaded_bytes >= 16 * 1024);
    assert!(details_before.seeding);

    // Verify CoreEvent::DownloadProgress emitted Seeding status with uploaded_bytes > 0.
    let mut saw_seeding_progress = false;
    let ev_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < ev_deadline {
        if let Ok(Ok(CoreEvent::DownloadProgress {
            id,
            status: DownloadState::Seeding,
            uploaded_bytes,
            ..
        })) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
            && id == torrent_rec.id
            && uploaded_bytes > 0
        {
            saw_seeding_progress = true;
            break;
        }
    }
    assert!(saw_seeding_progress, "expected Seeding progress event");

    // Hot-reconfigure upload limit while seeding and verify uploaded_bytes is NOT lost!
    let updated_opts = manager
        .set_torrent_options(
            &torrent_rec.id,
            Some(256 * 1024),
            SeedRatioPolicy::Unlimited,
        )
        .await
        .expect("reconfigure options");
    assert_eq!(updated_opts.torrent_upload_limit, Some(256 * 1024));
    let details_after_reconfig = manager
        .get_torrent_details(&torrent_rec.id)
        .await
        .expect("details after reconfig");
    assert!(
        details_after_reconfig.uploaded_bytes >= details_before.uploaded_bytes,
        "uploaded_bytes must be preserved across hot-restart"
    );

    // Pause while seeding -> persists uploaded_bytes BEFORE pausing handle!
    manager.pause(&torrent_rec.id).expect("pause seeding");
    let paused_rec = wait_for_download_state(
        &manager,
        &torrent_rec.id,
        |s| s == DownloadState::Paused,
        Duration::from_secs(10),
    )
    .await;
    assert!(paused_rec.uploaded_bytes >= details_before.uploaded_bytes);

    // Resume -> returns to Seeding and preserves finished_at (no duplicate completion).
    manager.resume(&torrent_rec.id).expect("resume seeding");
    let resumed_seeding = wait_for_download_state(
        &manager,
        &torrent_rec.id,
        |s| s == DownloadState::Seeding,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(resumed_seeding.finished_at, Some(first_finished_at));
    assert!(resumed_seeding.uploaded_bytes >= paused_rec.uploaded_bytes);

    // pause_all includes Seeding torrents.
    let paused_count = manager.pause_all().expect("pause all");
    assert_eq!(paused_count, 1);
    wait_for_download_state(
        &manager,
        &torrent_rec.id,
        |s| s == DownloadState::Paused,
        Duration::from_secs(10),
    )
    .await;

    // Resume and test ratio-based auto-completion (uploaded >= 0.05 * size).
    manager.resume(&torrent_rec.id).expect("resume again");
    wait_for_download_state(
        &manager,
        &torrent_rec.id,
        |s| s == DownloadState::Seeding,
        Duration::from_secs(10),
    )
    .await;

    manager
        .set_torrent_options(
            &torrent_rec.id,
            None,
            SeedRatioPolicy::Ratio { value: 0.05 },
        )
        .await
        .expect("set low ratio target");

    let completed_by_ratio = wait_for_download_state(
        &manager,
        &torrent_rec.id,
        |s| s == DownloadState::Completed,
        Duration::from_secs(10),
    )
    .await;
    assert!(completed_by_ratio.uploaded_bytes >= details_before.uploaded_bytes);

    manager.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn r1b_stop_seeding_transitions_to_completed() {
    let tmp = TempDir::new().expect("temp dir");
    let seed_dir = tmp.path().join("seed/single");
    std::fs::create_dir_all(&seed_dir).expect("mkdir seed");
    std::fs::write(seed_dir.join("solo.bin"), vec![9u8; 32 * 1024]).expect("write solo");

    let (tracker_addr, tracker_state) = start_local_tracker().await;
    let created = create_torrent(
        &seed_dir,
        CreateTorrentOptions {
            name: Some("solo"),
            trackers: vec![format!("http://{tracker_addr}/announce")],
            piece_length: Some(16_384),
        },
        &BlockingSpawner::new(1),
    )
    .await
    .expect("create torrent");
    let torrent_bytes = created.as_bytes().expect("bytes");
    let torrent_file = tmp.path().join("solo.torrent");
    std::fs::write(&torrent_file, &torrent_bytes).expect("write torrent");

    let (_seeder, seeder_addr) = start_local_seeder(&seed_dir, torrent_bytes).await;
    tracker_state
        .ports
        .lock()
        .expect("lock")
        .insert(seeder_addr.port());

    let mut cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    cfg.schedule_tick = Duration::from_millis(40);
    let manager = Manager::new(cfg).expect("manager");

    let rec = manager
        .add_download(AddDownloadRequest {
            url: torrent_file.to_string_lossy().into_owned(),
            torrent_seed_policy: SeedRatioPolicy::Unlimited,
            ..AddDownloadRequest::default()
        })
        .expect("add");

    wait_for_download_state(
        &manager,
        &rec.id,
        |s| s == DownloadState::Seeding,
        Duration::from_secs(15),
    )
    .await;

    manager.stop_seeding(&rec.id).expect("stop seeding");
    let finished = wait_for_download_state(
        &manager,
        &rec.id,
        |s| s == DownloadState::Completed,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(finished.status, DownloadState::Completed);

    // Calling stop_seeding on non-seeding download fails cleanly.
    assert!(matches!(
        manager.stop_seeding(&rec.id),
        Err(CoreError::InvalidState(_))
    ));

    manager.shutdown();
}

#[tokio::test]
async fn r4_smart_routing_rules_matching_overrides_and_speed_limit_wiring() {
    let tmp = TempDir::new().expect("temp dir");
    let dl_dir = tmp.path().join("downloads");
    let iso_dir = tmp.path().join("routed-isos");
    let archive_dir = tmp.path().join("routed-archives");

    let payload = Bytes::from(vec![7u8; 48 * 1024]);
    let addr = start_simple_http_server(payload.clone()).await;

    let mut cfg = CoreConfig::in_dirs(tmp.path().join("data"), &dl_dir);
    cfg.schedule_tick = Duration::from_millis(40);
    let manager = Manager::new(cfg).expect("manager");
    let mut rx = manager.subscribe();

    let fast_q = manager
        .create_queue("Fast", 2, 0, PostAction::None)
        .expect("create queue");

    // 1. Validation checks.
    assert!(
        manager
            .create_routing_rule(RoutingRuleInput {
                name: "".to_owned(),
                domain_pattern: Some("example.com".to_owned()),
                target_dir: Some(iso_dir.clone()),
                ..RoutingRuleInput::default()
            })
            .is_err()
    );
    assert!(
        manager
            .create_routing_rule(RoutingRuleInput {
                name: "MissingQueue".to_owned(),
                domain_pattern: Some("example.com".to_owned()),
                target_queue_id: Some("does-not-exist".to_owned()),
                ..RoutingRuleInput::default()
            })
            .is_err()
    );

    // 2. Create rules with priorities.
    let low_rule = manager
        .create_routing_rule(RoutingRuleInput {
            name: "Local HTTP".to_owned(),
            enabled: true,
            priority: 1,
            domain_pattern: Some("127.0.0.1".to_owned()),
            filename_pattern: None,
            target_dir: Some(archive_dir.clone()),
            target_queue_id: None,
            speed_limit_bps: Some(500_000),
        })
        .expect("low rule");

    let high_rule = manager
        .create_routing_rule(RoutingRuleInput {
            name: "Local ISOs".to_owned(),
            enabled: true,
            priority: 10,
            domain_pattern: Some("127.0.0.1".to_owned()),
            filename_pattern: Some("*.iso".to_owned()),
            target_dir: Some(iso_dir.clone()),
            target_queue_id: Some(fast_q.id.clone()),
            speed_limit_bps: Some(2_000_000),
        })
        .expect("high rule");

    let listed = manager.list_routing_rules().expect("list rules");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, high_rule.id);
    assert_eq!(listed[1].id, low_rule.id);

    // 3. Matching download inherits dir, queue_id, and speed_limit from high_rule.
    let routed = manager
        .add_download(AddDownloadRequest {
            url: format!("http://{addr}/files/distro.iso"),
            queue_id: Some("   ".to_owned()), // normalized empty string -> auto-route
            dir: Some(PathBuf::from("")),     // normalized empty path -> auto-route
            speed_limit: Some(0),             // normalized 0 -> auto-route
            ..AddDownloadRequest::default()
        })
        .expect("add routed");
    assert_eq!(routed.dir, iso_dir);
    assert_eq!(routed.queue_id, fast_q.id);
    assert_eq!(routed.speed_limit, Some(2_000_000));

    wait_for_download_state(
        &manager,
        &routed.id,
        |s| s == DownloadState::Completed,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(
        std::fs::read(iso_dir.join("distro.iso")).expect("read routed iso"),
        payload.as_ref()
    );

    // 4. Explicit overrides take precedence over matched rule.
    let custom_dir = tmp.path().join("explicit-dir");
    let overridden = manager
        .add_download(AddDownloadRequest {
            url: format!("http://{addr}/files/manual.iso"),
            dir: Some(custom_dir.clone()),
            queue_id: Some(DEFAULT_QUEUE_ID.to_owned()),
            speed_limit: Some(3_000_000),
            start_paused: true,
            ..AddDownloadRequest::default()
        })
        .expect("add overridden");
    assert_eq!(overridden.dir, custom_dir);
    assert_eq!(overridden.queue_id, DEFAULT_QUEUE_ID);
    assert_eq!(overridden.speed_limit, Some(3_000_000));

    // 5. set_speed_limit(Download) persists on paused/queued downloads.
    manager
        .set_speed_limit(SpeedLimitTarget::Download(overridden.id.clone()), 750_000)
        .expect("set paused download speed limit");
    assert_eq!(
        manager
            .get_download(&overridden.id)
            .expect("get")
            .expect("exists")
            .speed_limit,
        Some(750_000)
    );
    manager
        .set_speed_limit(SpeedLimitTarget::Download(overridden.id.clone()), 0)
        .expect("clear download speed limit");
    assert_eq!(
        manager
            .get_download(&overridden.id)
            .expect("get")
            .expect("exists")
            .speed_limit,
        None
    );

    // 6. Update & delete rule emit events and affect subsequent evaluations.
    let updated = manager
        .update_routing_rule(
            &high_rule.id,
            RoutingRuleInput {
                name: "Local ISOs Disabled".to_owned(),
                enabled: false,
                priority: 10,
                domain_pattern: Some("127.0.0.1".to_owned()),
                filename_pattern: Some("*.iso".to_owned()),
                target_dir: Some(iso_dir.clone()),
                target_queue_id: Some(fast_q.id.clone()),
                speed_limit_bps: None,
            },
        )
        .expect("update rule");
    assert!(!updated.enabled);

    let after_disable = evaluate_routing_rules(
        &manager.list_routing_rules().expect("rules"),
        &format!("http://{addr}/files/distro.iso"),
        None,
    );
    assert_eq!(
        after_disable.matched_rule_id.as_deref(),
        Some(low_rule.id.as_str())
    );

    manager
        .delete_routing_rule(&low_rule.id)
        .expect("delete low rule");
    assert_eq!(manager.list_routing_rules().expect("rules").len(), 1);

    let mut saw_rule_updated = false;
    let mut saw_rule_removed = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            CoreEvent::RoutingRuleUpdated { .. } => saw_rule_updated = true,
            CoreEvent::RoutingRuleRemoved { id } if id == low_rule.id => saw_rule_removed = true,
            _ => {}
        }
    }
    assert!(saw_rule_updated);
    assert!(saw_rule_removed);

    manager.shutdown();
}

#[tokio::test]
async fn r2_ipc_status_and_ytdlp_format_forward_cleanly() {
    let tmp = TempDir::new().expect("temp dir");
    let sock_path = tmp.path().join("m3-ipc.sock");
    let dl_dir = tmp.path().join("downloads");

    let mut cfg = CoreConfig::in_dirs(tmp.path().join("data"), &dl_dir);
    cfg.start_scheduler = false;
    let manager = Manager::new(cfg).expect("manager");
    let mut rx = manager.subscribe();

    // Add a queued download so queued_count == 1.
    manager
        .add_download(AddDownloadRequest {
            url: "https://example.com/queued.bin".to_owned(),
            ..AddDownloadRequest::default()
        })
        .expect("add queued");

    let handle = match start_ipc_server(&sock_path, manager.clone())
        .await
        .expect("start ipc")
    {
        IpcStartOutcome::Started(h) => h,
        IpcStartOutcome::AlreadyRunning => panic!("unexpected already running"),
    };

    // 1. Status request returns counts without triggering FocusRequested.
    let status_resp = send_request(&sock_path, &IpcRequest::Status)
        .await
        .expect("status");
    assert!(status_resp.ok);
    assert_eq!(status_resp.active_count, Some(0));
    assert_eq!(status_resp.queued_count, Some(1));
    assert_eq!(status_resp.seeding_count, Some(0));
    assert_eq!(status_resp.total_speed_bps, Some(0));
    assert!(status_resp.ytdlp_available.is_some());

    while let Ok(ev) = rx.try_recv() {
        assert!(
            !matches!(ev, CoreEvent::FocusRequested),
            "Status request must not emit FocusRequested"
        );
    }

    // 2. AddDownload with ytdlp_format forwards to Manager cleanly.
    let add_resp = send_request(
        &sock_path,
        &IpcRequest::AddDownload {
            url: "https://example.com/watch?v=123".to_owned(),
            referrer: None,
            cookies: None,
            headers: Vec::new(),
            filename_hint: Some("Audio Track".to_owned()),
            size_hint: None,
            user_agent: None,
            dir: None,
            queue_id: None,
            checksum: None,
            mime_type: None,
            ytdlp_format: Some("bestaudio/best".to_owned()),
        },
    )
    .await
    .expect("add ytdlp");
    assert!(add_resp.ok);
    let added_id = add_resp.id.expect("id");

    let stored = manager
        .get_download(&added_id)
        .expect("get")
        .expect("exists");
    assert_eq!(stored.ytdlp_format.as_deref(), Some("bestaudio/best"));
    assert_eq!(stored.category, Category::Audio);

    let list_all = manager.list(DownloadFilter::default()).expect("list all");
    assert_eq!(list_all.len(), 2);

    handle.shutdown().await;
    manager.shutdown();
}

#[tokio::test]
async fn r1_boundary_checks_corrupt_probe_and_seed_policy_validation() {
    let tmp = TempDir::new().expect("temp dir");
    let mut cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    cfg.start_scheduler = false;
    let manager = Manager::new(cfg).expect("manager");

    // SeedRatioPolicy validation boundaries.
    assert!(matches!(
        SeedRatioPolicy::Ratio { value: f64::NAN }.validate(),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        SeedRatioPolicy::Ratio {
            value: f64::INFINITY
        }
        .validate(),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        SeedRatioPolicy::Ratio {
            value: f64::NEG_INFINITY
        }
        .validate(),
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        SeedRatioPolicy::Ratio { value: -0.01 }.validate(),
        Err(CoreError::InvalidArgument(_))
    ));
    assert_eq!(
        SeedRatioPolicy::Ratio { value: 0.0 }
            .validate()
            .expect("zero normalizes"),
        SeedRatioPolicy::Disabled
    );

    // Non-torrent download rejects torrent operations.
    let http_dl = manager
        .add_download(AddDownloadRequest {
            url: "https://example.com/archive.zip".to_owned(),
            start_paused: true,
            ..AddDownloadRequest::default()
        })
        .expect("add http");
    assert!(matches!(
        manager
            .set_torrent_options(&http_dl.id, Some(64_000), SeedRatioPolicy::Unlimited)
            .await,
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        manager.set_torrent_files(&http_dl.id, vec![0]).await,
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        manager.get_torrent_details(&http_dl.id).await,
        Err(CoreError::InvalidArgument(_))
    ));
    assert!(matches!(
        manager.stop_seeding(&http_dl.id),
        Err(CoreError::InvalidState(_))
    ));

    // Empty only_files rejected at add_download.
    assert!(matches!(
        manager.add_download(AddDownloadRequest {
            url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
            torrent_only_files: Some(vec![]),
            ..AddDownloadRequest::default()
        }),
        Err(CoreError::InvalidArgument(_))
    ));

    // probe_torrent rejects corrupt and non-existent .torrent files cleanly.
    let corrupt_path = tmp.path().join("corrupt.torrent");
    std::fs::write(&corrupt_path, b"not-a-valid-bencode-payload").expect("write corrupt");
    assert!(matches!(
        manager.probe_torrent(corrupt_path.to_str().unwrap()).await,
        Err(CoreError::InvalidState(_))
    ));
    assert!(matches!(
        manager
            .probe_torrent(tmp.path().join("missing.torrent").to_str().unwrap())
            .await,
        Err(CoreError::InvalidState(_))
    ));

    manager.shutdown();
}

#[tokio::test]
async fn r4_torrent_url_and_local_path_match_torrent_filename_routing_rule() {
    let tmp = TempDir::new().expect("temp dir");
    let mut cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    cfg.start_scheduler = false;
    let manager = Manager::new(cfg).expect("manager");

    let routed_dir = tmp.path().join("routed-torrents");
    manager
        .create_routing_rule(RoutingRuleInput {
            name: "Route Torrents".to_owned(),
            enabled: true,
            priority: 100,
            domain_pattern: None,
            filename_pattern: Some("*.torrent".to_owned()),
            target_dir: Some(routed_dir.clone()),
            target_queue_id: None,
            speed_limit_bps: None,
        })
        .expect("create torrent routing rule");

    let dl_http = manager
        .add_download(AddDownloadRequest {
            url: "https://example.com/ubuntu-24.04.torrent".to_owned(),
            start_paused: true,
            ..AddDownloadRequest::default()
        })
        .expect("add http torrent");
    assert_eq!(
        dl_http.dir, routed_dir,
        "HTTP .torrent URL should match '*.torrent' filename routing rule"
    );

    let dl_local = manager
        .add_download(AddDownloadRequest {
            url: "/tmp/ubuntu-24.04.torrent".to_owned(),
            start_paused: true,
            ..AddDownloadRequest::default()
        })
        .expect("add local torrent");
    assert_eq!(
        dl_local.dir, routed_dir,
        "local .torrent path should match '*.torrent' filename routing rule"
    );

    manager.shutdown();
}
