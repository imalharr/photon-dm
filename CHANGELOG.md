# Changelog

All notable changes to Photon are documented in this file.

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
