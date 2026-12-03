# Changelog

All notable changes to Photon are documented in this file.

## [0.5.0] - 2026-12-03

### Added
- **Windows Release Support (`x86_64`)**:
  - Win32 Bandwidth Yield via `tasklist` process detection + Windows microphone consent store check.
  - Native Windows `GetDiskFreeSpaceExW` disk pre-flight, `seek_write` positional `.part` writer, `127.0.0.1` loopback IPC, `explorer.exe`/`start` shell openers, and `photon-app.exe` detached launcher.
  - PowerShell native messaging host registry installer/uninstaller (`scripts/install-native-host.ps1`, `scripts/uninstall-native-host.ps1`) for Firefox, Chrome, Edge, and Brave.
  - GitHub Actions `windows-latest` CI verification and NSIS (`.exe`) + MSI (`.msi`) release installer builds.
- **Linux OS Depth**:
  - Feral GameMode (`gamemoded -s`) and PipeWire/PulseAudio (`pactl list source-outputs`) hooks in Bandwidth Yield.
  - `.sha256` / `.sha1` / `.md5` sidecar checksum parser (`parse_sidecar_checksum`) for ISO/archive integrity verification.

## [0.4.0] - 2026-12-03

### Added
- **Torrent Power Features**: selective multi-file picker (`only_files` / `update_only_files`), magnet and `.torrent` metadata preview before starting, global and per-torrent upload speed caps, and seeding ratio policies with `DownloadState::Seeding` and `Stop seeding` controls.
- **Browser Extension v2**: one-click `yt-dlp` media grabber on video pages (popup + context menu with format presets), whole-page batch link grabber with category/text filters, and a live active-downloads icon badge (`99+` cap) backed by non-launching `photon-host` status queries.
- **CI Packaging & Releases**: tag-triggered `.github/workflows/release.yml` building and attaching `x86_64` `.AppImage`, `.deb`, and `.rpm` bundles plus validated Arch `PKGBUILD` and `.SRCINFO` release artifacts.
- **Smart Routing Rules**: priority-ordered per-domain and filename-pattern rules persisted in SQLite (`routing_rules`) and editable in Settings (`RoutingRulesSection`), automatically routing matching downloads to target folders, queues, or speed caps across HTTP, `yt-dlp`, and BitTorrent.

## [0.3.0] - 2026-12-03

### Added
- **Multi-Mirror Racing**: `MirrorPool` with EMA throughput scoring, automatic segment failover, and automatic dropping of failing mirrors, with SQLite persistence and alternate mirror URLs in the Add Download dialog.
- **Gaming / Call Bandwidth Yield**: automatic ephemeral speed-cap reduction on Linux when a game (including Proton/Wine) or active voice call is detected, restoring your saved global speed cap automatically when the session ends.
- **yt-dlp Media Probing & Downloads**: probe video/audio formats and stream structured progress directly into Photon's unified Downloads ledger, with binary detection in Settings.
- **Torrent Folder Structure**: torrents now default to `Downloads/Torrents/` (with per-torrent subfolders for multi-file torrents) synced back into SQLite for Save to / Open folder.
- **Inline Row Quick Actions & Active Filter Chip**: hover/focus-revealed `Pause/Resume`, `Open folder`, and `Remove` buttons on download rows, plus an active filter chip with one-click clear in the toolbar when the sidebar is closed.
- **Desktop Keyboard Shortcuts & Search Clear**: `/` or `Ctrl/Cmd+F` to focus search, `×` clear button and `Escape` clear/blur, `Ctrl/Cmd+N` to open Add Download, and `Space` to pause/resume selected downloads.
- **Bottom-Right Toast Notification Stack**: non-layout-shifting toast stack for confirmations and errors.
- **Resizable Bottom Console & Upgraded Speed Graph**: top-edge drag handle (`180px`–`520px`, persisted in `localStorage`) and a gradient-filled `SpeedCurve` with leading-edge dot and hover speed readout.

### Changed
- **Instant Auto-Save Settings & Queue Manager**: centered layouts, custom `<ToggleSwitch>` controls, grouped Behavior & Tray settings, collapsible Category folders, human speed unit selectors (`KiB/s` / `MiB/s`) with presets, and live schedule status badges.
- **Dark Architectural Block Curtain Transitions & Responsive Breakpoints**: two-phase cover -> swap -> reveal panel transitions (`prefers-reduced-motion` compliant), GPU-composited progress bars, custom thin scrollbars, and responsive breakpoints (`1020px`, `820px`, `580px`).
- **Video-Only Stream Button**: `Stream video` now appears only for video torrents.

## [0.2.1] - 2026-12-02

### Fixed
- **BitTorrent global speed cap**: wired `global_speed_limit` into `librqbit`'s `SessionOptions::ratelimits` on startup and live runtime updates via `Session::ratelimits.set_download_bps` from both the Speed cap dropdown and Settings.

### Changed
- **Bundled self-hosted IBM Plex Sans & IBM Plex Mono** (`@fontsource/ibm-plex-sans`, `@fontsource/ibm-plex-mono`) so desktop typography matches the design system identically offline, with cleaner secondary metadata styling.
- **Bottom console proportions & subtle motion**: expanded console height (`272px`) and live speed curve (`112px`) for cleaner vertical balance, and added subtle ease-out slide-up entrance animations (`prefers-reduced-motion` compliant) for the bottom console, modals, and button presses.

## [0.2.0] - 2026-12-02

### Added
- **BitTorrent (`.torrent` & `magnet:`) support** powered by `librqbit`, unified inside the main Downloads view with pause, resume, cancel, peer telemetry, and automatic `.torrent` / `magnet:` browser extension interception.
- **1-click Torrent Video Streaming**: loopback HTTP Range stream server (`127.0.0.1`) with sequential piece prioritization launching `mpv`, `vlc`, or the system player directly from Photon.
- **Auto-Unpack Pipeline**: optional post-download extraction for `.zip`, `.tar.*`, `.7z`, and `.rar` archives into clean subfolders, with opt-in archive cleanup (off by default).
- **Disk-Space Pre-Flight Guard**: checks available free space on the destination mount in the Add Download dialog and warns when probed download size exceeds free space.
- **Import file picker**: native file picker for `.torrent` files and URL lists (`Import file`) alongside drag-and-drop.

### Changed
- **UI Redesign (Anodized Stone Light + Moody Warm Dark, System default)**: full-width Swiss ledger layout, click-only slide-over filter sidebar (`[`), collapsible bottom studio console with live 60s speed curve stacked above a 16-section byte-lane status bar, and `System` theme default.
- Switched `reqwest` to `native-tls` (system OpenSSL) with full error-chain diagnostics to avoid TLS resets on strict hosts.
- Fixed Arch `PKGBUILD` and source build instructions to pass `--features tauri/custom-protocol`.

## [0.1.0] - 2026-12-01

Initial tagged release of Photon for Linux.

### Engine (`photon-engine`)
- Multi-connection HTTP(S) download engine built on Tokio and `reqwest` (`rustls-tls`, HTTP/2).
- Server capability probing (`HEAD` with `GET Range: bytes=0-0` fallback), filename resolution (`Content-Disposition`, final URL), and preallocated positional file writes.
- Crash-safe resume via versioned JSON sidecars (`<filename>.part.photon`), atomic fsync checkpointing, `If-Range` validation (`ETag` / `Last-Modified`), and corruption/truncation recovery.
- Dynamic work-stealing across parallel segments and slow-connection takeover when a worker drops below 25% of peer median throughput.
- Adaptive per-host connection limits on HTTP 429/503 and connection resets/refusals, persisted to `$XDG_DATA_HOME/photon/host_limits.json`.
- Global, per-queue, and per-download token-bucket speed limiters with live runtime updates.

### Core (`photon-core`) and CLI (`photon-cli`)
- SQLite persistence (`~/.local/share/photon/photon.db`, WAL mode) with versioned schema migrations.
- Queues with concurrency limits, speed caps, priority and manual ordering, weekly schedules, and post-completion actions (`none`, `run_command`, `notify`, `suspend`, `power_off` gated by `allow_power_actions`).
- Extension and MIME-based file categorization, streaming SHA-256/SHA-1/MD5 checksum verification, startup crash recovery, and in-memory-by-default cookie handling with `AuthRequired` recovery.
- Local Unix-socket JSON-lines IPC server (`$XDG_RUNTIME_DIR/photon.sock`, mode `0600`) for single-instance forwarding and browser handoff.
- CLI commands for direct downloads, auto-resume, `resume`, `inspect`, `limits`, `add`, `list`, and `queue`.

### Desktop App (`photon-app`)
- Tauri 2 + React 19 + TypeScript desktop UI tuned for Wayland + Hyprland.
- Dark, light, and system themes; sortable and resizable virtualized download table; multi-select and context menu; detail panel with per-segment progress map and live SVG speed graph.
- Multi-URL Add Download dialog with live probing, Queue Manager with weekly schedule editor, Settings screen, drag-and-drop URL/text file import, system tray icon, and desktop notifications.

### Browser Integration (`photon-host` and `extension/`)
- Native messaging host binary (`io.github.imalharr.photon`) with 4-byte little-endian JSON framing, cookie-redacted file logging, IPC forwarding, and on-demand `photon-app` launch.
- Shared TypeScript + esbuild MV3 browser extension for Chrome-family browsers and Firefox with size/extension/domain rules, Alt-click bypass, cookie forwarding, safe fallback, context menus, popup, and options page.
- User-level `scripts/install-native-host.sh` and `scripts/uninstall-native-host.sh`.

### Packaging and Release Automation
- Original geometric SVG icon and PNG export script (`16` to `512` px) wired into hicolor icons, Tauri bundle config, and extension manifests.
- Linux desktop entry (`photon.desktop`), validated AppStream metainfo (`io.github.imalharr.Photon.metainfo.xml`), and Arch / CachyOS `packaging/arch/PKGBUILD`.
- GitHub Actions CI and draft release workflows (AppImage, `.deb`, CLI/host tarball, extension zips).
