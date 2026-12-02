use std::sync::{Arc, Mutex};
use std::time::Duration;

use photon_core::{
    ActivityDetector, AddDownloadRequest, CoreConfig, CoreEvent, DownloadState, Manager,
    SystemClock, SystemPostActionExecutor, YieldTrigger, YieldTriggerKind,
};
use tempfile::TempDir;

struct FakeDetector {
    trigger: Arc<Mutex<Option<YieldTrigger>>>,
}

impl ActivityDetector for FakeDetector {
    fn detect(&self, _custom_processes: &[String]) -> Option<YieldTrigger> {
        self.trigger.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn bandwidth_yield_applies_ephemeral_cap_and_restores_saved_limit() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let dl_dir = tmp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("dl_dir");

    let trigger_slot = Arc::new(Mutex::new(None::<YieldTrigger>));
    let mut cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
    cfg.start_scheduler = false;

    let manager = Manager::with_all_dependencies(
        cfg,
        Arc::new(SystemClock),
        Arc::new(SystemPostActionExecutor),
        Arc::new(FakeDetector {
            trigger: Arc::clone(&trigger_slot),
        }),
    )
    .expect("manager");

    let mut events = manager.subscribe();

    // Configure user speed cap = 10 MB/s, yield enabled with 1 MB/s yield cap.
    let mut settings = manager.settings();
    settings.global_speed_limit = 10_000_000;
    settings.bandwidth_yield_enabled = true;
    settings.bandwidth_yield_limit_bps = 1_000_000;
    manager.update_settings(settings).expect("update settings");

    // Initially inactive.
    let st = manager.evaluate_bandwidth_yield();
    assert!(!st.active);
    assert_eq!(st.effective_limit_bps, 10_000_000);
    assert_eq!(st.saved_limit_bps, 10_000_000);

    // Simulate game launch -> ephemeral cap drops to 1 MB/s without mutating saved 10 MB/s.
    *trigger_slot.lock().unwrap() = Some(YieldTrigger {
        kind: YieldTriggerKind::Game,
        process_name: "cs2".to_owned(),
    });
    let st_active = manager.evaluate_bandwidth_yield();
    assert!(st_active.active);
    assert_eq!(st_active.effective_limit_bps, 1_000_000);
    assert_eq!(st_active.saved_limit_bps, 10_000_000);
    assert_eq!(manager.settings().global_speed_limit, 10_000_000);

    // If user lowers saved speed cap to 500 KB/s while yield is active, effective cap never exceeds saved cap.
    manager
        .set_speed_limit(photon_core::SpeedLimitTarget::Global, 500_000)
        .expect("lower global limit");
    let st_lower = manager.bandwidth_yield_status();
    assert!(st_lower.active);
    assert_eq!(st_lower.effective_limit_bps, 500_000);
    assert_eq!(st_lower.saved_limit_bps, 500_000);

    // Raise saved cap back to unlimited (0) while yield is still active -> effective cap is 1 MB/s.
    manager
        .set_speed_limit(photon_core::SpeedLimitTarget::Global, 0)
        .expect("set unlimited");
    let st_unlim_yield = manager.bandwidth_yield_status();
    assert!(st_unlim_yield.active);
    assert_eq!(st_unlim_yield.effective_limit_bps, 1_000_000);
    assert_eq!(st_unlim_yield.saved_limit_bps, 0);

    // Game exits -> effective cap restores cleanly to 0 (unlimited).
    *trigger_slot.lock().unwrap() = None;
    let st_restored = manager.evaluate_bandwidth_yield();
    assert!(!st_restored.active);
    assert_eq!(st_restored.effective_limit_bps, 0);
    assert_eq!(st_restored.saved_limit_bps, 0);

    // Verify BandwidthYieldChanged events were broadcast.
    let mut saw_yield_event = false;
    while let Ok(ev) = events.try_recv() {
        if matches!(ev, CoreEvent::BandwidthYieldChanged { .. }) {
            saw_yield_event = true;
        }
    }
    assert!(saw_yield_event, "expected BandwidthYieldChanged event");
}

#[tokio::test]
async fn mirror_urls_persist_in_sqlite_and_validate_schemes() {
    let tmp = TempDir::new().expect("tempdir");
    let mut cfg = CoreConfig::in_dirs(tmp.path().join("data"), tmp.path().join("downloads"));
    cfg.start_scheduler = false;
    let manager = Manager::new(cfg).expect("manager");

    // Rejects non-http(s) mirror scheme.
    let err = manager.add_download(AddDownloadRequest {
        url: "https://primary.example/file.iso".to_owned(),
        mirror_urls: vec!["ftp://bad.example/file.iso".to_owned()],
        start_paused: true,
        ..AddDownloadRequest::default()
    });
    assert!(err.is_err());

    // Persists deduplicated valid mirrors.
    let rec = manager
        .add_download(AddDownloadRequest {
            url: "https://primary.example/file.iso".to_owned(),
            mirror_urls: vec![
                "https://mirror1.example/file.iso".to_owned(),
                "https://mirror1.example/file.iso".to_owned(),
                "https://mirror2.example/file.iso".to_owned(),
            ],
            start_paused: true,
            ..AddDownloadRequest::default()
        })
        .expect("add with mirrors");

    assert_eq!(
        rec.mirror_urls,
        vec![
            "https://mirror1.example/file.iso",
            "https://mirror2.example/file.iso",
        ]
    );

    let loaded = manager
        .db()
        .get_download(&rec.id)
        .expect("get")
        .expect("download exists");
    assert_eq!(loaded.mirror_urls, rec.mirror_urls);
}

#[cfg(unix)]
#[tokio::test]
async fn ytdlp_drop_in_detects_probes_and_downloads_with_progress() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let dl_dir = tmp.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).expect("dl_dir");

    // Create a fake executable yt-dlp script in TempDir.
    let fake_bin = tmp.path().join("fake-yt-dlp");
    let out_file = dl_dir.join("Demo Video.mp4");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "2026.03.01"
  exit 0
fi
for arg in "$@"; do
  if [ "$arg" = "--dump-single-json" ]; then
    echo '{{"title":"Demo Video","uploader":"Photon Channel","duration":95,"formats":[{{"format_id":"137","ext":"mp4","vcodec":"avc1","acodec":"none","width":1920,"height":1080,"filesize":2048}},{{"format_id":"251","ext":"webm","vcodec":"none","acodec":"opus","abr":128,"filesize":512}}]}}'
    exit 0
  fi
done
echo "PHOTON_PROGRESS 512|1024|NA|512.0|downloading"
printf '%01024d' 0 > "{out_path}"
echo "PHOTON_PROGRESS 1024|1024|NA|1024.0|finished"
echo "PHOTON_FILE {out_path}"
exit 0
"#,
        out_path = out_file.display()
    );
    std::fs::write(&fake_bin, script).expect("write fake yt-dlp");
    std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).expect("chmod +x");

    let mut cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
    cfg.schedule_tick = Duration::from_millis(50);
    let manager = Manager::new(cfg).expect("manager");

    // Configure external yt-dlp path in Settings.
    let mut settings = manager.settings();
    settings.ytdlp_path = Some(fake_bin.to_string_lossy().into_owned());
    manager.update_settings(settings).expect("save ytdlp_path");

    // 1. Detect
    let status = manager.detect_ytdlp().await;
    assert!(status.available);
    assert_eq!(status.version.as_deref(), Some("2026.03.01"));

    // 2. Probe
    let probe = manager
        .probe_media("https://example.com/watch?v=demo")
        .await
        .expect("probe media");
    assert_eq!(probe.title, "Demo Video");
    assert_eq!(probe.uploader.as_deref(), Some("Photon Channel"));
    assert_eq!(probe.duration_secs, Some(95));
    assert!(probe.formats.iter().any(|f| f.audio_only));

    // 3. Download into Photon's unified ledger
    let mut rx = manager.subscribe();
    let rec = manager
        .add_download(AddDownloadRequest {
            url: "https://example.com/watch?v=demo".to_owned(),
            dir: Some(dl_dir.clone()),
            filename_hint: Some("Demo Video".to_owned()),
            ytdlp_format: Some("bestvideo+bestaudio/best".to_owned()),
            ..AddDownloadRequest::default()
        })
        .expect("add ytdlp download");

    let mut saw_progress = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(current) = manager.db().get_download(&rec.id).expect("get")
            && current.status == DownloadState::Completed
        {
            assert_eq!(current.filename.as_deref(), Some("Demo Video.mp4"));
            assert_eq!(current.bytes_done, 1024);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for yt-dlp download completion"
        );
        if let Ok(Ok(CoreEvent::DownloadProgress { id, .. })) =
            tokio::time::timeout(Duration::from_millis(100), rx.recv()).await
            && id == rec.id
        {
            saw_progress = true;
        }
    }

    assert!(out_file.exists());
    assert!(
        saw_progress,
        "expected live DownloadProgress events from yt-dlp"
    );
    manager.shutdown();
}

#[tokio::test]
async fn torrent_defaults_to_torrents_subfolder() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let dl_dir = tmp.path().join("Downloads");
    let mut cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
    cfg.start_scheduler = false;
    let manager = Manager::new(cfg).expect("manager");

    let rec = manager
        .add_download(AddDownloadRequest {
            url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Ubuntu+ISO"
                .to_owned(),
            start_paused: true,
            ..AddDownloadRequest::default()
        })
        .expect("add magnet");

    assert_eq!(rec.dir, dl_dir.join("Torrents"));
    manager.shutdown();
}
