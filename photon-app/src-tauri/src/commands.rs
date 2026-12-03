//! Tauri commands and testable service functions wrapping `photon-core::Manager`.

use std::path::{Path, PathBuf};
use std::process::Command;

use futures_util::future::join_all;
use photon_core::{
    AddDownloadRequest, BandwidthYieldStatus, Category, DownloadFilter, DownloadRecord,
    DownloadState, MediaProbeInfo, PostAction, ProbeInfo, QueueRecord, QueueUpdate, RoutingRule,
    RoutingRuleInput, SeedRatioPolicy, SpeedLimitTarget, TorrentDetails, TorrentMetadataPreview,
    YtdlpStatus,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::state::{AppSettings, AppState};

/// Input item for adding one download from the UI.
#[derive(Debug, Clone, Deserialize)]
pub struct AddDownloadInput {
    /// HTTP(S) URL.
    pub url: String,
    /// Optional target directory override.
    pub dir: Option<String>,
    /// Optional filename hint.
    pub filename_hint: Option<String>,
    /// Optional size hint in bytes.
    pub size_hint: Option<u64>,
    /// Optional queue ID or name.
    pub queue_id: Option<String>,
    /// Optional explicit category.
    pub category: Option<Category>,
    /// Optional custom HTTP headers `(name, value)`.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// Optional expected checksum (`sha256:<hex>`, `sha1:<hex>`, `md5:<hex>`).
    pub checksum_expected: Option<String>,
    /// Optional per-download connection limit (`1..=32`).
    pub max_connections: Option<usize>,
    /// Add in paused state instead of starting immediately.
    #[serde(default)]
    pub start_paused: bool,
    /// Optional alternate mirror URLs for multi-mirror racing and failover.
    #[serde(default)]
    pub mirror_urls: Vec<String>,
    /// Optional `yt-dlp` format selector to download via external `yt-dlp`.
    #[serde(default)]
    pub ytdlp_format: Option<String>,
    /// Optional selective file indices for multi-file torrents.
    #[serde(default)]
    pub torrent_only_files: Option<Vec<usize>>,
    /// Optional per-torrent upload speed cap (`None` = inherit global, `Some(0)` = unlimited).
    #[serde(default)]
    pub torrent_upload_limit: Option<u64>,
    /// Optional per-torrent seeding ratio policy.
    #[serde(default)]
    pub torrent_seed_policy: Option<SeedRatioPolicy>,
    /// Optional per-download download speed cap in bytes/sec.
    #[serde(default)]
    pub speed_limit: Option<u64>,
}

/// Input payload for updating per-torrent upload cap and seeding ratio policy.
#[derive(Debug, Clone, Deserialize)]
pub struct TorrentOptionsInput {
    /// Download ID.
    pub id: String,
    /// `None` = follow global upload cap, `Some(0)` = unlimited override, `Some(bps)` = per-torrent cap.
    pub upload_limit: Option<u64>,
    /// Explicit per-torrent seeding policy (`default`, `disabled`, `unlimited`, `ratio`).
    pub seed_policy: SeedRatioPolicy,
}

/// Result of probing a single URL in the Add Download dialog.
#[derive(Debug, Clone, Serialize)]
pub struct ProbeUrlOutcome {
    /// Original URL requested.
    pub url: String,
    /// Probed metadata if probing succeeded.
    pub info: Option<ProbeInfo>,
    /// Error message if probing failed.
    pub error: Option<String>,
}

/// Optional filter passed to `list_downloads`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DownloadFilterInput {
    /// Filter by queue ID.
    pub queue_id: Option<String>,
    /// Filter by status.
    pub status: Option<DownloadState>,
    /// Filter by category.
    pub category: Option<Category>,
}

/// Input payload for creating a queue.
#[derive(Debug, Clone, Deserialize)]
pub struct CreateQueueInput {
    /// Unique queue name.
    pub name: String,
    /// Max concurrent active downloads (`>= 1`).
    pub max_concurrent: usize,
    /// Per-queue speed cap in bytes/sec (`0` = unlimited).
    pub speed_limit: u64,
    /// Post-completion action.
    #[serde(default)]
    pub post_action: PostAction,
}

/// Input payload for updating an existing queue.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateQueueInput {
    /// Queue ID or name.
    pub id: String,
    /// Optional new name.
    pub name: Option<String>,
    /// Optional new concurrency limit.
    pub max_concurrent: Option<usize>,
    /// Optional new speed cap.
    pub speed_limit: Option<u64>,
    /// Optional new post-completion action.
    pub post_action: Option<PostAction>,
}

/// Input payload for setting a queue's weekly schedule.
#[derive(Debug, Clone, Deserialize)]
pub struct QueueScheduleInput {
    /// Queue ID or name.
    pub queue_id: String,
    /// Whether the schedule is active.
    pub enabled: bool,
    /// Bitmask of enabled weekdays (`Mon` = bit 0 .. `Sun` = bit 6).
    pub days_mask: u8,
    /// Start minute since midnight (`0..=1439`).
    pub start_minute: u16,
    /// Stop minute since midnight (`0..=1440`).
    pub stop_minute: u16,
}

/// Learned per-host connection limit entry for display in Settings.
#[derive(Debug, Clone, Serialize)]
pub struct HostLimitItem {
    /// Host key (`host` or `host:port`).
    pub host: String,
    /// Learned concurrent connection limit.
    pub max_connections: usize,
}

/// Extracts HTTP(S) URLs from CLI arguments, stripping any `photon://` prefix and ignoring flags.
#[must_use]
pub fn extract_cli_urls(args: &[String]) -> Vec<String> {
    let mut urls = Vec::new();
    for raw in args {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            continue;
        }
        let candidate = trimmed
            .strip_prefix("photon://")
            .or_else(|| trimmed.strip_prefix("PHOTON://"))
            .unwrap_or(trimmed);
        if let Ok(parsed) = url::Url::parse(candidate)
            && matches!(parsed.scheme(), "http" | "https")
        {
            urls.push(parsed.to_string());
        }
    }
    urls
}

/// Parses HTTP(S) URLs from arbitrary multi-line text (ignoring blank lines and `#` comments).
#[must_use]
pub fn parse_urls_from_text(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Ok(parsed) = url::Url::parse(trimmed)
            && matches!(parsed.scheme(), "http" | "https")
            && !out.iter().any(|u| u == parsed.as_str())
        {
            out.push(parsed.to_string());
        }
    }
    out
}

// ---- Testable service functions ----

/// Lists downloads matching `filter`.
pub fn svc_list_downloads(
    state: &AppState,
    filter: Option<DownloadFilterInput>,
) -> Result<Vec<DownloadRecord>, String> {
    let f = filter.unwrap_or_default();
    state
        .manager
        .list(DownloadFilter {
            queue_id: f.queue_id,
            status: f.status,
            category: f.category,
        })
        .map_err(|e| e.to_string())
}

/// Adds one or more downloads to the core manager.
pub fn svc_add_downloads(
    state: &AppState,
    items: Vec<AddDownloadInput>,
) -> Result<Vec<DownloadRecord>, String> {
    if items.is_empty() {
        return Err("at least one URL is required".to_owned());
    }
    let mut created = Vec::with_capacity(items.len());
    for item in items {
        let dir = item
            .dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let req = AddDownloadRequest {
            url: item.url,
            dir,
            filename_hint: item.filename_hint,
            size_hint: item.size_hint,
            queue_id: item.queue_id,
            category: item.category,
            headers: item.headers,
            checksum_expected: item.checksum_expected,
            max_connections: item.max_connections,
            start_paused: item.start_paused,
            mirror_urls: item.mirror_urls,
            ytdlp_format: item.ytdlp_format,
            torrent_only_files: item.torrent_only_files,
            torrent_upload_limit: item.torrent_upload_limit,
            torrent_seed_policy: item.torrent_seed_policy.unwrap_or_default(),
            speed_limit: item.speed_limit,
            ..AddDownloadRequest::default()
        };
        let record = state.manager.add_download(req).map_err(|e| e.to_string())?;
        created.push(record);
    }
    Ok(created)
}

/// Probes multiple URLs concurrently using `photon-core::Manager::probe_url`.
pub async fn svc_probe_urls(
    state: &AppState,
    urls: Vec<String>,
    headers: Vec<(String, String)>,
) -> Vec<ProbeUrlOutcome> {
    let futs = urls.into_iter().map(|url| {
        let manager = state.manager.clone();
        let hdrs = headers.clone();
        async move {
            match manager.probe_url(&url, &hdrs).await {
                Ok(info) => ProbeUrlOutcome {
                    url,
                    info: Some(info),
                    error: None,
                },
                Err(err) => ProbeUrlOutcome {
                    url,
                    info: None,
                    error: Some(err.to_string()),
                },
            }
        }
    });
    join_all(futs).await
}

/// Returns combined core and desktop UI settings.
#[must_use]
pub fn svc_get_settings(state: &AppState) -> AppSettings {
    let core = state.manager.settings();
    let ui = state.ui_settings.get();
    AppSettings::from_parts(&core, &ui)
}

/// Updates both core SQLite settings and desktop UI settings.
pub fn svc_update_settings(state: &AppState, input: AppSettings) -> Result<AppSettings, String> {
    let (core_settings, ui_settings) = input.into_parts();
    let saved_core = state
        .manager
        .update_settings(core_settings)
        .map_err(|e| e.to_string())?;
    let saved_ui = state.ui_settings.save(ui_settings)?;
    Ok(AppSettings::from_parts(&saved_core, &saved_ui))
}

/// Creates a new queue.
pub fn svc_create_queue(state: &AppState, input: CreateQueueInput) -> Result<QueueRecord, String> {
    state
        .manager
        .create_queue(
            input.name,
            input.max_concurrent,
            input.speed_limit,
            input.post_action,
        )
        .map_err(|e| e.to_string())
}

/// Updates an existing queue.
pub fn svc_update_queue(state: &AppState, input: UpdateQueueInput) -> Result<QueueRecord, String> {
    state
        .manager
        .update_queue(
            &input.id,
            QueueUpdate {
                name: input.name,
                max_concurrent: input.max_concurrent,
                speed_limit: input.speed_limit,
                post_action: input.post_action,
            },
        )
        .map_err(|e| e.to_string())
}

/// Sets or updates a queue schedule.
pub fn svc_set_queue_schedule(
    state: &AppState,
    input: QueueScheduleInput,
) -> Result<QueueRecord, String> {
    state
        .manager
        .set_queue_schedule(
            &input.queue_id,
            input.enabled,
            input.days_mask,
            input.start_minute,
            input.stop_minute,
        )
        .map_err(|e| e.to_string())
}

/// Reads HTTP(S) URLs from a local text file (bounded to 2 MiB).
pub fn svc_read_urls_from_file(path: &Path) -> Result<Vec<String>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read file: {e}"))?;
    if meta.len() > 2 * 1024 * 1024 {
        return Err("dropped file is larger than 2 MiB".to_owned());
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read text file: {e}"))?;
    Ok(parse_urls_from_text(&text))
}

/// Previews `.torrent` or `magnet:` metadata without adding it to the session.
pub async fn svc_probe_torrent(
    state: &AppState,
    source: String,
) -> Result<TorrentMetadataPreview, String> {
    state
        .manager
        .probe_torrent(&source)
        .await
        .map_err(|e| e.to_string())
}

/// Returns per-file progress and seeding/upload stats for a torrent download.
pub async fn svc_get_torrent_details(
    state: &AppState,
    id: String,
) -> Result<TorrentDetails, String> {
    state
        .manager
        .get_torrent_details(&id)
        .await
        .map_err(|e| e.to_string())
}

/// Updates selective file picking (`only_files`) for a torrent download.
pub async fn svc_set_torrent_files(
    state: &AppState,
    id: String,
    only_files: Vec<usize>,
) -> Result<DownloadRecord, String> {
    state
        .manager
        .set_torrent_files(&id, only_files)
        .await
        .map_err(|e| e.to_string())
}

/// Updates per-torrent upload speed cap and seeding ratio policy.
pub async fn svc_set_torrent_options(
    state: &AppState,
    input: TorrentOptionsInput,
) -> Result<DownloadRecord, String> {
    state
        .manager
        .set_torrent_options(&input.id, input.upload_limit, input.seed_policy)
        .await
        .map_err(|e| e.to_string())
}

/// Stops seeding an active seeding torrent and transitions it to `Completed`.
pub fn svc_stop_seeding(state: &AppState, id: String) -> Result<(), String> {
    state.manager.stop_seeding(&id).map_err(|e| e.to_string())
}

/// Lists all persisted smart routing rules ordered by priority descending.
pub fn svc_list_routing_rules(state: &AppState) -> Result<Vec<RoutingRule>, String> {
    state
        .manager
        .list_routing_rules()
        .map_err(|e| e.to_string())
}

/// Creates a new smart routing rule.
pub fn svc_create_routing_rule(
    state: &AppState,
    input: RoutingRuleInput,
) -> Result<RoutingRule, String> {
    state
        .manager
        .create_routing_rule(input)
        .map_err(|e| e.to_string())
}

/// Updates an existing smart routing rule.
pub fn svc_update_routing_rule(
    state: &AppState,
    id: String,
    input: RoutingRuleInput,
) -> Result<RoutingRule, String> {
    state
        .manager
        .update_routing_rule(&id, input)
        .map_err(|e| e.to_string())
}

/// Deletes a smart routing rule by ID.
pub fn svc_delete_routing_rule(state: &AppState, id: String) -> Result<(), String> {
    state
        .manager
        .delete_routing_rule(&id)
        .map_err(|e| e.to_string())
}

// ---- Tauri command wrappers ----

#[tauri::command]
pub fn list_downloads(
    state: State<'_, AppState>,
    filter: Option<DownloadFilterInput>,
) -> Result<Vec<DownloadRecord>, String> {
    svc_list_downloads(&state, filter)
}

#[tauri::command]
pub fn add_downloads(
    state: State<'_, AppState>,
    items: Vec<AddDownloadInput>,
) -> Result<Vec<DownloadRecord>, String> {
    svc_add_downloads(&state, items)
}

#[tauri::command]
pub async fn probe_urls(
    state: State<'_, AppState>,
    urls: Vec<String>,
    headers: Option<Vec<(String, String)>>,
) -> Result<Vec<ProbeUrlOutcome>, String> {
    Ok(svc_probe_urls(&state, urls, headers.unwrap_or_default()).await)
}

#[tauri::command]
pub fn pause_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.manager.pause(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn resume_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.manager.resume(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn cancel_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.manager.cancel(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn retry_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.manager.retry(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn remove_download(
    state: State<'_, AppState>,
    id: String,
    delete_file: bool,
) -> Result<(), String> {
    state
        .manager
        .remove(&id, delete_file)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn move_download_to_queue(
    state: State<'_, AppState>,
    id: String,
    queue_id: String,
) -> Result<(), String> {
    state
        .manager
        .move_to_queue(&id, &queue_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn pause_all(state: State<'_, AppState>) -> Result<usize, String> {
    state.manager.pause_all().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn resume_all(state: State<'_, AppState>) -> Result<usize, String> {
    state.manager.resume_all().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_global_speed_limit(
    state: State<'_, AppState>,
    bytes_per_sec: u64,
) -> Result<(), String> {
    state
        .manager
        .set_speed_limit(SpeedLimitTarget::Global, bytes_per_sec)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_download_speed_limit(
    state: State<'_, AppState>,
    id: String,
    bytes_per_sec: u64,
) -> Result<(), String> {
    state
        .manager
        .set_speed_limit(SpeedLimitTarget::Download(id), bytes_per_sec)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_queues(state: State<'_, AppState>) -> Result<Vec<QueueRecord>, String> {
    state.manager.list_queues().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn create_queue(
    state: State<'_, AppState>,
    input: CreateQueueInput,
) -> Result<QueueRecord, String> {
    svc_create_queue(&state, input)
}

#[tauri::command]
pub fn update_queue(
    state: State<'_, AppState>,
    input: UpdateQueueInput,
) -> Result<QueueRecord, String> {
    svc_update_queue(&state, input)
}

#[tauri::command]
pub fn delete_queue(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.manager.delete_queue(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_queue_schedule(
    state: State<'_, AppState>,
    input: QueueScheduleInput,
) -> Result<QueueRecord, String> {
    svc_set_queue_schedule(&state, input)
}

#[tauri::command]
pub fn clear_queue_schedule(
    state: State<'_, AppState>,
    queue_id: String,
) -> Result<QueueRecord, String> {
    state
        .manager
        .clear_queue_schedule(&queue_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> AppSettings {
    svc_get_settings(&state)
}

#[tauri::command]
pub fn update_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    svc_update_settings(&state, settings)
}

#[tauri::command]
pub fn clear_host_limits(state: State<'_, AppState>) -> Result<(), String> {
    state.manager.clear_host_limits().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_host_limits(state: State<'_, AppState>) -> Vec<HostLimitItem> {
    state
        .manager
        .list_host_limits()
        .into_iter()
        .map(|(host, max_connections)| HostLimitItem {
            host,
            max_connections,
        })
        .collect()
}

#[tauri::command]
pub fn open_file(path: String) -> Result<(), String> {
    let target = PathBuf::from(&path);
    if !target.exists() {
        return Err(format!("file does not exist: {}", target.display()));
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(&target)
            .spawn()
            .map_err(|e| format!("failed to open file: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("failed to launch open: {e}"))?;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("failed to launch xdg-open: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub fn open_folder(path: String) -> Result<(), String> {
    let target = PathBuf::from(&path);
    let dir = if target.is_file() {
        target.parent().unwrap_or(&target).to_path_buf()
    } else {
        target
    };
    if !dir.exists() {
        return Err(format!("folder does not exist: {}", dir.display()));
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer.exe")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("failed to launch explorer.exe: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("failed to launch open: {e}"))?;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("failed to launch xdg-open: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub fn read_urls_from_file(path: String) -> Result<Vec<String>, String> {
    svc_read_urls_from_file(Path::new(&path))
}

#[tauri::command]
pub fn check_disk_space(path: String) -> Result<photon_core::DiskSpaceInfo, String> {
    photon_core::check_disk_space(Path::new(&path))
}

#[tauri::command]
pub fn get_bandwidth_yield_status(state: State<'_, AppState>) -> BandwidthYieldStatus {
    state.manager.bandwidth_yield_status()
}

#[tauri::command]
pub async fn detect_ytdlp(state: State<'_, AppState>) -> Result<YtdlpStatus, String> {
    Ok(state.manager.detect_ytdlp().await)
}

#[tauri::command]
pub async fn probe_media_url(
    state: State<'_, AppState>,
    url: String,
) -> Result<MediaProbeInfo, String> {
    state
        .manager
        .probe_media(&url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn stream_torrent_video(
    state: State<'_, AppState>,
    id: String,
) -> Result<photon_core::TorrentStreamInfo, String> {
    let info = state
        .manager
        .torrent_stream_info(&id)
        .await
        .map_err(|e| e.to_string())?;

    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd")
            .args(["/C", "start", "", &info.url])
            .spawn();
    }

    #[cfg(not(target_os = "windows"))]
    {
        let launched = Command::new("mpv")
            .arg(&info.url)
            .spawn()
            .or_else(|_| Command::new("vlc").arg(&info.url).spawn())
            .or_else(|_| Command::new("xdg-open").arg(&info.url).spawn());
        if let Err(err) = launched {
            return Err(format!(
                "stream ready at {} but failed to launch player (install mpv or vlc): {err}",
                info.url
            ));
        }
    }

    Ok(info)
}

#[tauri::command]
pub async fn probe_torrent(
    state: State<'_, AppState>,
    source: String,
) -> Result<TorrentMetadataPreview, String> {
    svc_probe_torrent(&state, source).await
}

#[tauri::command]
pub async fn get_torrent_details(
    state: State<'_, AppState>,
    id: String,
) -> Result<TorrentDetails, String> {
    svc_get_torrent_details(&state, id).await
}

#[tauri::command]
pub async fn set_torrent_files(
    state: State<'_, AppState>,
    id: String,
    only_files: Vec<usize>,
) -> Result<DownloadRecord, String> {
    svc_set_torrent_files(&state, id, only_files).await
}

#[tauri::command]
pub async fn set_torrent_options(
    state: State<'_, AppState>,
    input: TorrentOptionsInput,
) -> Result<DownloadRecord, String> {
    svc_set_torrent_options(&state, input).await
}

#[tauri::command]
pub fn stop_seeding(state: State<'_, AppState>, id: String) -> Result<(), String> {
    svc_stop_seeding(&state, id)
}

#[tauri::command]
pub fn list_routing_rules(state: State<'_, AppState>) -> Result<Vec<RoutingRule>, String> {
    svc_list_routing_rules(&state)
}

#[tauri::command]
pub fn create_routing_rule(
    state: State<'_, AppState>,
    input: RoutingRuleInput,
) -> Result<RoutingRule, String> {
    svc_create_routing_rule(&state, input)
}

#[tauri::command]
pub fn update_routing_rule(
    state: State<'_, AppState>,
    id: String,
    input: RoutingRuleInput,
) -> Result<RoutingRule, String> {
    svc_update_routing_rule(&state, id, input)
}

#[tauri::command]
pub fn delete_routing_rule(state: State<'_, AppState>, id: String) -> Result<(), String> {
    svc_delete_routing_rule(&state, id)
}

#[cfg(test)]
mod tests {
    use photon_core::{CoreConfig, DAYS_ALL, Manager};
    use tempfile::TempDir;

    use super::*;
    use crate::state::{ThemeMode, UiSettingsStore};

    fn test_state() -> (TempDir, AppState) {
        let dir = TempDir::new().expect("temp dir");
        let data_dir = dir.path().join("data");
        let dl_dir = dir.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).expect("downloads dir");

        let mut cfg = CoreConfig::in_dirs(&data_dir, &dl_dir);
        cfg.start_scheduler = false;
        let manager = Manager::new(cfg).expect("manager");
        let ui_settings = UiSettingsStore::load(data_dir.join("ui_settings.json"), &dl_dir);
        (dir, AppState::new(manager, ui_settings))
    }

    #[test]
    fn extract_cli_urls_handles_plain_and_photon_prefixed_urls() {
        let args = vec![
            "--minimized".to_owned(),
            "https://example.com/a.iso".to_owned(),
            "photon://https://example.com/b.tar.xz".to_owned(),
            "not-a-url".to_owned(),
            "magnet:?xt=urn:btih:1234".to_owned(),
            "http://localhost:8080/file.bin".to_owned(),
        ];
        let urls = extract_cli_urls(&args);
        assert_eq!(
            urls,
            vec![
                "https://example.com/a.iso",
                "https://example.com/b.tar.xz",
                "http://localhost:8080/file.bin",
            ]
        );
    }

    #[test]
    fn parse_urls_from_text_deduplicates_and_skips_comments() {
        let text = "\n# comment\nhttps://example.com/1.zip\nftp://ignored.example/x\nhttps://example.com/1.zip\nhttp://example.org/2.pdf\n";
        let urls = parse_urls_from_text(text);
        assert_eq!(
            urls,
            vec!["https://example.com/1.zip", "http://example.org/2.pdf"]
        );
    }

    #[test]
    fn add_downloads_paused_list_pause_resume_and_remove_roundtrip() {
        let (_tmp, state) = test_state();
        let added = svc_add_downloads(
            &state,
            vec![
                AddDownloadInput {
                    url: "https://example.com/movie.mkv".to_owned(),
                    dir: None,
                    filename_hint: None,
                    size_hint: Some(4096),
                    queue_id: None,
                    category: None,
                    headers: vec![("X-Test".to_owned(), "1".to_owned())],
                    checksum_expected: None,
                    max_connections: Some(4),
                    start_paused: true,
                    mirror_urls: Vec::new(),
                    ytdlp_format: None,
                    torrent_only_files: None,
                    torrent_upload_limit: None,
                    torrent_seed_policy: None,
                    speed_limit: None,
                },
                AddDownloadInput {
                    url: "https://example.com/doc.pdf".to_owned(),
                    dir: None,
                    filename_hint: None,
                    size_hint: None,
                    queue_id: None,
                    category: None,
                    headers: Vec::new(),
                    checksum_expected: None,
                    max_connections: None,
                    start_paused: false,
                    mirror_urls: Vec::new(),
                    ytdlp_format: None,
                    torrent_only_files: None,
                    torrent_upload_limit: None,
                    torrent_seed_policy: None,
                    speed_limit: None,
                },
            ],
        )
        .expect("add_downloads");

        assert_eq!(added.len(), 2);
        assert_eq!(added[0].status, DownloadState::Paused);
        assert_eq!(added[0].category, Category::Video);
        assert_eq!(added[1].status, DownloadState::Queued);
        assert_eq!(added[1].category, Category::Documents);

        let all = svc_list_downloads(&state, None).expect("list");
        assert_eq!(all.len(), 2);

        state.manager.resume(&added[0].id).expect("resume");
        let paused_count = state.manager.pause_all().expect("pause_all");
        assert_eq!(paused_count, 2);

        let resumed_count = state.manager.resume_all().expect("resume_all");
        assert_eq!(resumed_count, 2);

        state.manager.remove(&added[0].id, false).expect("remove");
        assert_eq!(svc_list_downloads(&state, None).expect("list").len(), 1);
    }

    #[test]
    fn queue_crud_and_schedule_commands_work() {
        let (_tmp, state) = test_state();
        let q = svc_create_queue(
            &state,
            CreateQueueInput {
                name: "Overnight".to_owned(),
                max_concurrent: 2,
                speed_limit: 512_000,
                post_action: PostAction::Notify,
            },
        )
        .expect("create_queue");
        assert_eq!(q.name, "Overnight");
        assert_eq!(q.max_concurrent, 2);

        let scheduled = svc_set_queue_schedule(
            &state,
            QueueScheduleInput {
                queue_id: q.id.clone(),
                enabled: true,
                days_mask: DAYS_ALL,
                start_minute: 23 * 60,
                stop_minute: 6 * 60,
            },
        )
        .expect("set_schedule");
        assert!(scheduled.schedule.is_some());

        let updated = svc_update_queue(
            &state,
            UpdateQueueInput {
                id: q.id.clone(),
                name: Some("Night".to_owned()),
                max_concurrent: Some(4),
                speed_limit: Some(0),
                post_action: Some(PostAction::None),
            },
        )
        .expect("update_queue");
        assert_eq!(updated.name, "Night");
        assert_eq!(updated.max_concurrent, 4);

        state.manager.delete_queue(&q.id).expect("delete_queue");
    }

    #[test]
    fn settings_roundtrip_persists_core_and_ui_fields() {
        let (_tmp, state) = test_state();
        let mut settings = svc_get_settings(&state);
        assert_eq!(settings.theme, ThemeMode::System);
        assert!(!settings.clipboard_watcher);
        assert_eq!(settings.language, "en");

        settings.default_max_connections = 16;
        settings.global_speed_limit = 2_000_000;
        settings.theme = ThemeMode::Light;
        settings.clipboard_watcher = true;
        settings.close_to_tray = false;
        settings.keep_cookies_for_resume = true;
        settings.language = "fr".to_owned(); // must remain fixed to English

        let saved = svc_update_settings(&state, settings).expect("save settings");
        assert_eq!(saved.default_max_connections, 16);
        assert_eq!(saved.global_speed_limit, 2_000_000);
        assert_eq!(saved.theme, ThemeMode::Light);
        assert!(saved.clipboard_watcher);
        assert!(!saved.close_to_tray);
        assert!(saved.keep_cookies_for_resume);
        assert_eq!(saved.language, "en");
    }

    #[test]
    fn read_urls_from_file_reads_valid_lines() {
        let tmp = TempDir::new().expect("temp dir");
        let file = tmp.path().join("urls.txt");
        std::fs::write(
            &file,
            "https://example.com/a.iso\n# ignore\nhttps://example.com/b.iso\n",
        )
        .expect("write");
        let urls = svc_read_urls_from_file(&file).expect("read urls");
        assert_eq!(
            urls,
            vec!["https://example.com/a.iso", "https://example.com/b.iso"]
        );
    }

    #[test]
    fn settings_empty_category_dir_falls_back_to_default_download_dir() {
        let (_tmp, state) = test_state();
        let mut settings = svc_get_settings(&state);
        let default_dir = settings.default_download_dir.clone();
        settings
            .category_dirs
            .insert(Category::Video, "   ".to_owned());

        let saved = svc_update_settings(&state, settings).expect("save settings");
        assert_eq!(
            saved
                .category_dirs
                .get(&Category::Video)
                .map(String::as_str),
            Some(default_dir.as_str())
        );
    }

    #[tokio::test]
    async fn probe_urls_returns_metadata_and_handles_invalid_urls() {
        use axum::Router;
        use axum::http::header::{ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH};
        use axum::response::IntoResponse;
        use axum::routing::get;

        let app = Router::new().route(
            "/release",
            get(|| async {
                (
                    [
                        (ACCEPT_RANGES, "bytes"),
                        (CONTENT_LENGTH, "4096"),
                        (
                            CONTENT_DISPOSITION,
                            "attachment; filename=\"photon.tar.xz\"",
                        ),
                    ],
                    vec![0u8; 4096],
                )
                    .into_response()
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (_tmp, state) = test_state();
        let good_url = format!("http://{addr}/release");
        let bad_url = "ftp://invalid.example/file.bin".to_owned();

        let outcomes =
            svc_probe_urls(&state, vec![good_url.clone(), bad_url.clone()], Vec::new()).await;

        server.abort();

        assert_eq!(outcomes.len(), 2);
        let good = &outcomes[0];
        assert_eq!(good.url, good_url);
        assert!(good.error.is_none());
        let info = good.info.as_ref().expect("probe info");
        assert_eq!(info.filename, "photon.tar.xz");
        assert_eq!(info.size, Some(4096));
        assert!(info.resumable);
        assert_eq!(info.category, Category::Archives);

        let bad = &outcomes[1];
        assert_eq!(bad.url, bad_url);
        assert!(bad.info.is_none());
        assert!(bad.error.is_some());
    }

    #[test]
    fn settings_roundtrip_persists_torrent_fields() {
        let (_tmp, state) = test_state();
        let mut settings = svc_get_settings(&state);
        assert_eq!(settings.torrent_global_upload_limit, 0);
        assert_eq!(settings.torrent_default_seed_ratio, Some(0.0));

        settings.torrent_global_upload_limit = 512_000;
        settings.torrent_default_seed_ratio = Some(1.5);
        let saved = svc_update_settings(&state, settings).expect("save settings");
        assert_eq!(saved.torrent_global_upload_limit, 512_000);
        assert_eq!(saved.torrent_default_seed_ratio, Some(1.5));

        let mut unlimited = saved;
        unlimited.torrent_default_seed_ratio = None;
        let saved_unlimited = svc_update_settings(&state, unlimited).expect("save unlimited");
        assert_eq!(saved_unlimited.torrent_default_seed_ratio, None);
    }

    #[tokio::test]
    async fn torrent_options_details_and_routing_rules_work() {
        let (tmp, state) = test_state();
        let rule_dir = tmp.path().join("iso-downloads");
        std::fs::create_dir_all(&rule_dir).expect("rule dir");

        let rule = svc_create_routing_rule(
            &state,
            RoutingRuleInput {
                name: "Linux ISOs".to_owned(),
                enabled: true,
                priority: 10,
                domain_pattern: Some("mirrors.example.org".to_owned()),
                filename_pattern: Some("*.iso".to_owned()),
                target_dir: Some(rule_dir.clone()),
                target_queue_id: None,
                speed_limit_bps: Some(2_000_000),
            },
        )
        .expect("create routing rule");

        let listed = svc_list_routing_rules(&state).expect("list routing rules");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, rule.id);

        let added = svc_add_downloads(
            &state,
            vec![AddDownloadInput {
                url: "https://mirrors.example.org/ubuntu-24.04.iso".to_owned(),
                dir: None,
                filename_hint: None,
                size_hint: None,
                queue_id: None,
                category: None,
                headers: Vec::new(),
                checksum_expected: None,
                max_connections: None,
                start_paused: true,
                mirror_urls: Vec::new(),
                ytdlp_format: None,
                torrent_only_files: None,
                torrent_upload_limit: None,
                torrent_seed_policy: None,
                speed_limit: None,
            }],
        )
        .expect("routed download");
        assert_eq!(added[0].dir, rule_dir);
        assert_eq!(added[0].speed_limit, Some(2_000_000));

        let updated_rule = svc_update_routing_rule(
            &state,
            rule.id.clone(),
            RoutingRuleInput {
                name: "Updated ISOs".to_owned(),
                enabled: false,
                priority: 20,
                domain_pattern: Some("*.example.org".to_owned()),
                filename_pattern: None,
                target_dir: Some(rule_dir),
                target_queue_id: None,
                speed_limit_bps: Some(1_000_000),
            },
        )
        .expect("update routing rule");
        assert_eq!(updated_rule.name, "Updated ISOs");
        assert!(!updated_rule.enabled);

        svc_delete_routing_rule(&state, rule.id).expect("delete routing rule");
        assert!(
            svc_list_routing_rules(&state)
                .expect("list empty")
                .is_empty()
        );

        let torrent = svc_add_downloads(
            &state,
            vec![AddDownloadInput {
                url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=test-pack"
                    .to_owned(),
                dir: None,
                filename_hint: None,
                size_hint: None,
                queue_id: None,
                category: None,
                headers: Vec::new(),
                checksum_expected: None,
                max_connections: None,
                start_paused: true,
                mirror_urls: Vec::new(),
                ytdlp_format: None,
                torrent_only_files: Some(vec![0, 2]),
                torrent_upload_limit: Some(256_000),
                torrent_seed_policy: Some(SeedRatioPolicy::Ratio { value: 1.5 }),
                speed_limit: Some(512_000),
            }],
        )
        .expect("add torrent");
        assert_eq!(torrent[0].torrent_only_files, Some(vec![0, 2]));
        assert_eq!(torrent[0].torrent_upload_limit, Some(256_000));
        assert_eq!(
            torrent[0].torrent_seed_policy,
            SeedRatioPolicy::Ratio { value: 1.5 }
        );
        assert_eq!(torrent[0].speed_limit, Some(512_000));

        let updated_torrent = svc_set_torrent_options(
            &state,
            TorrentOptionsInput {
                id: torrent[0].id.clone(),
                upload_limit: Some(0),
                seed_policy: SeedRatioPolicy::Unlimited,
            },
        )
        .await
        .expect("set_torrent_options");
        assert_eq!(updated_torrent.torrent_upload_limit, Some(0));
        assert_eq!(
            updated_torrent.torrent_seed_policy,
            SeedRatioPolicy::Unlimited
        );

        let details = svc_get_torrent_details(&state, torrent[0].id.clone())
            .await
            .expect("get_torrent_details");
        assert_eq!(details.id, torrent[0].id);
        assert_eq!(details.upload_limit_bps, Some(0));
        assert_eq!(details.seed_policy, SeedRatioPolicy::Unlimited);

        let updated_files = svc_set_torrent_files(&state, torrent[0].id.clone(), vec![1])
            .await
            .expect("set_torrent_files");
        assert_eq!(updated_files.torrent_only_files, Some(vec![1]));

        let err = svc_stop_seeding(&state, torrent[0].id.clone())
            .expect_err("paused torrent cannot stop_seeding");
        assert!(!err.is_empty());
    }
}
