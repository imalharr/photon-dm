//! Tauri 2 desktop application library for Photon.

pub mod commands;
pub mod events;
pub mod state;

use std::time::Duration;

use photon_core::{
    AddDownloadRequest, CoreEvent, DownloadState, IpcStartOutcome, Manager, default_core_config,
    default_data_dir, default_downloads_dir, default_socket_path, start_ipc_server,
};
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager as TauriManager, WindowEvent};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tokio::sync::broadcast;
use tracing::{error, info, warn};

use crate::events::{EventBatcher, send_desktop_notification};
use crate::state::{AppState, UiSettingsStore};

const EVENT_FLUSH_INTERVAL: Duration = Duration::from_millis(100);
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(1500);

fn show_and_focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let visible = window.is_visible().unwrap_or(true);
        if visible {
            let _ = window.hide();
        } else {
            show_and_focus_main_window(app);
        }
    }
}

fn setup_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let toggle_item = MenuItemBuilder::with_id("toggle", "Show / Hide").build(app)?;
    let pause_all_item = MenuItemBuilder::with_id("pause_all", "Pause All").build(app)?;
    let resume_all_item = MenuItemBuilder::with_id("resume_all", "Resume All").build(app)?;
    let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;

    let menu = MenuBuilder::new(app)
        .item(&toggle_item)
        .separator()
        .item(&pause_all_item)
        .item(&resume_all_item)
        .separator()
        .item(&quit_item)
        .build()?;

    let mut builder = TrayIconBuilder::with_id("photon-tray")
        .menu(&menu)
        .tooltip("Photon")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "toggle" => toggle_main_window(app),
            "pause_all" => {
                let state = app.state::<AppState>();
                if let Err(err) = state.manager.pause_all() {
                    warn!(%err, "tray pause_all failed");
                }
            }
            "resume_all" => {
                let state = app.state::<AppState>();
                if let Err(err) = state.manager.resume_all() {
                    warn!(%err, "tray resume_all failed");
                }
            }
            "quit" => {
                let state = app.state::<AppState>();
                state.shutdown_sync();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let _tray = builder.build(app)?;
    Ok(())
}

fn spawn_event_bridge(app: AppHandle, manager: Manager, ui_settings: UiSettingsStore) {
    tauri::async_runtime::spawn(async move {
        let mut rx = manager.subscribe();
        let mut batcher = EventBatcher::new();
        let mut ticker = tokio::time::interval(EVENT_FLUSH_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                recv = rx.recv() => {
                    match recv {
                        Ok(CoreEvent::FocusRequested) => {
                            show_and_focus_main_window(&app);
                        }
                        Ok(event) => {
                            maybe_notify(&event, &ui_settings);
                            batcher.push(event);
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "UI event subscriber lagged; frontend will refresh on next update");
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = ticker.tick() => {
                    if let Some(batch) = batcher.take_batch()
                        && let Err(err) = app.emit("photon://events", &batch)
                    {
                        warn!(%err, "failed to emit batched core events");
                    }
                }
            }
        }
    });
}

fn maybe_notify(event: &CoreEvent, ui_settings: &UiSettingsStore) {
    if !ui_settings.get().notifications_enabled {
        return;
    }
    if let CoreEvent::DownloadUpdated { download } = event {
        let name = download
            .filename
            .as_deref()
            .unwrap_or(download.url.as_str());
        match download.status {
            DownloadState::Completed | DownloadState::Verified => {
                send_desktop_notification("Download complete", name);
            }
            DownloadState::ChecksumMismatch => {
                send_desktop_notification("Checksum mismatch", name);
            }
            DownloadState::Failed => {
                let detail = download
                    .error
                    .as_deref()
                    .map(|e| format!("{name}: {e}"))
                    .unwrap_or_else(|| name.to_owned());
                send_desktop_notification("Download failed", &detail);
            }
            _ => {}
        }
    }
}

fn spawn_clipboard_watcher(app: AppHandle, ui_settings: UiSettingsStore) {
    tauri::async_runtime::spawn(async move {
        let mut last_seen: Option<String> = None;
        let mut ticker = tokio::time::interval(CLIPBOARD_POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            ticker.tick().await;
            if !ui_settings.get().clipboard_watcher {
                last_seen = None;
                continue;
            }
            let Ok(text) = app.clipboard().read_text() else {
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() || last_seen.as_deref() == Some(trimmed) {
                continue;
            }
            let is_http_url = url::Url::parse(trimmed)
                .ok()
                .is_some_and(|u| matches!(u.scheme(), "http" | "https"));
            if is_http_url {
                let url_str = trimmed.to_owned();
                last_seen = Some(url_str.clone());
                show_and_focus_main_window(&app);
                let _ = app.emit("photon://clipboard-url", url_str);
            }
        }
    });
}

/// Runs the Tauri desktop application.
pub fn run(initial_urls: Vec<String>) {
    let data_dir = default_data_dir();
    let downloads_dir = default_downloads_dir();
    let ui_settings = UiSettingsStore::load(data_dir.join("ui_settings.json"), &downloads_dir);

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(move |app| {
            let core_cfg = default_core_config();
            let manager = tauri::async_runtime::block_on(async move { Manager::new(core_cfg) })
                .map_err(|err| std::io::Error::other(format!("init photon-core: {err}")))?;

            let state = AppState::new(manager.clone(), ui_settings.clone());
            app.manage(state);

            if let Err(err) = setup_tray(app) {
                warn!(%err, "system tray initialization failed; continuing without tray");
            }

            if ui_settings.get().start_minimized_to_tray
                && let Some(window) = app.get_webview_window("main")
            {
                let _ = window.hide();
            }

            let app_handle = app.handle().clone();
            let mgr_for_ipc = manager.clone();
            tauri::async_runtime::spawn(async move {
                let sock = default_socket_path();
                match start_ipc_server(&sock, mgr_for_ipc).await {
                    Ok(IpcStartOutcome::Started(handle)) => {
                        let st = app_handle.state::<AppState>();
                        st.set_ipc_handle(handle);
                    }
                    Ok(IpcStartOutcome::AlreadyRunning) => {
                        info!("another Photon instance took the IPC socket");
                    }
                    Err(err) => {
                        warn!(%err, path = %sock.display(), "failed to start local IPC server");
                    }
                }
            });

            for url in initial_urls {
                let _ = manager.add_download(AddDownloadRequest {
                    url,
                    ..AddDownloadRequest::default()
                });
            }

            spawn_event_bridge(app.handle().clone(), manager, ui_settings.clone());
            spawn_clipboard_watcher(app.handle().clone(), ui_settings);

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.app_handle().state::<AppState>();
                if state.ui_settings.get().close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    state.shutdown_sync();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_downloads,
            commands::add_downloads,
            commands::probe_urls,
            commands::pause_download,
            commands::resume_download,
            commands::cancel_download,
            commands::retry_download,
            commands::remove_download,
            commands::move_download_to_queue,
            commands::pause_all,
            commands::resume_all,
            commands::set_global_speed_limit,
            commands::set_download_speed_limit,
            commands::list_queues,
            commands::create_queue,
            commands::update_queue,
            commands::delete_queue,
            commands::set_queue_schedule,
            commands::clear_queue_schedule,
            commands::get_settings,
            commands::update_settings,
            commands::clear_host_limits,
            commands::list_host_limits,
            commands::open_file,
            commands::open_folder,
            commands::read_urls_from_file,
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        error!(%err, "Photon desktop application exited with error");
        std::process::exit(1);
    }
}
