# Progress Log

## Phase 1: Engine + CLI
- Status: Complete (merged to `main` at `0b1b263`).
- Summary: Pure Rust multi-connection HTTP(S) download engine (`photon-engine`) and CLI (`photon-cli`) with probing, range splitting, preallocated positional writes, retries with backoff and `Retry-After`, progress reporting, and pause/cancel.

## Phase 2: Crash-Safe Resume
- Timestamp: 2026-12-01 06:20 IST
- Branch: `phase-2-resume`
- Summary:
  - Added versioned JSON sidecar persistence (`<filename>.part.photon`, version 1) in `crates/photon-engine/src/sidecar.rs`.
  - Implemented crash-safe checkpointing: `.part` `sync_data()` is always completed before advancing `written_up_to` in the sidecar; sidecar writes use temp file + `sync_data()` + atomic `rename` + parent directory `sync_all()`. Periodic checkpointing runs every ~1 second and on pause/error, never per chunk.
  - Added `Downloader::resume(part_path)` and `Downloader::inspect(part_path) -> ResumeInfo` (plus `inspect_part`).
  - Added `If-Range` validation (strong `ETag` with `Last-Modified` fallback) and validator/size checks on resume; remote changes discard stale `.part` + sidecar, emit `DownloadStatus::Restarted` with `restarted_reason`, and restart cleanly.
  - Handled missing, corrupt, and unknown-version sidecars without panicking, and clamped segment progress when a `.part` file is truncated shorter than the sidecar claims.
  - Updated `photon-cli` so `photon <URL>` auto-resumes matching `.part` + sidecar files, and added `photon resume <part-file>` (replaying saved sidecar config/headers unless overridden) and `photon inspect <part-file>`.
  - Hardened resume edge cases: HTTP `416 Range Not Satisfiable` on resume triggers a clean restart, `RemoteFileChanged` during fresh downloads discards the partial file instead of keeping spliced bytes, and `CheckpointTracker::checkpoint` is serialized with an async mutex.
- Test results:
  - `cargo fmt --check`: pass
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass
  - `cargo test --workspace`: 37 passed, 0 failed (10 engine unit tests, 14 engine Phase 1 integration tests, 8 engine Phase 2 resume tests, 5 CLI integration tests including 30 MiB SIGKILL at ~50% with <110% bytes transferred and saved auth header replay, plus 1 doctest).

## Phase 3: Work-Stealing + Adaptive Connections
- Timestamp: 2026-12-01 06:53 IST
- Branch: `phase-3-work-stealing`
- Summary:
  - Implemented dynamic work-stealing in `crates/photon-engine/src/coordinator.rs`: idle workers claim the upper half of the active segment with the most remaining bytes (when remaining >= `2 * min_segment_size`), using per-segment reserved/written half-open bounds so in-flight writes never overlap stolen ranges and dynamic segments serialize cleanly into `.part.photon` sidecars.
  - Added slow-connection handling: active segments below 25% of peer median throughput for `slow_connection_threshold` (default 10s) wake waiting workers to steal or take over remaining bytes instead of stalling the download.
  - Implemented adaptive per-host connection limits in `crates/photon-engine/src/host_limits.rs`: HTTP 429, HTTP 503, connection refused, and connection reset retire excess workers down to 1 connection (requeuing incomplete segments and preserving `Retry-After` deadlines) without failing the download. Learned limits persist atomically to `$XDG_DATA_HOME/photon/host_limits.json` (or `~/.local/share/photon/host_limits.json`, overridable via `DownloadConfig::host_limits_path`) with `host_limit`, `clear_host_limit`, and `clear_all_host_limits` APIs.
  - Implemented global and per-download token-bucket speed limiters in `crates/photon-engine/src/limiter.rs`, configurable via `DownloadConfig::{speed_limit, global_speed_limit}` and changeable while running via `DownloadHandle::set_speed_limit`, `DownloadController::set_speed_limit`, and `Downloader::set_global_speed_limit`.
  - Updated `photon-cli` with `-l`/`--limit` and the `photon limits [--clear HOST | --clear-all]` subcommand.
  - Added local throttled-server benchmark `crates/photon-engine/benches/connections.rs` comparing 1, 4, 16, and 32 connections (16 MiB at 1 MiB/s per connection: 16.00s / 4.00s / 1.00s / 0.51s) and recorded results in `README.md`.
  - Review hardening: walked the full `reqwest::Error` source chain in `is_connection_limit_reqwest_error` so raw TCP closes/resets trigger worker retirement, recorded completed peer speeds and full-remainder slow-connection takeover with immediate `wait_exhausted` stream cancellation, fixed `Notify::notified()` lost-wakeup races in `SpeedLimiter` and `SegmentCoordinator`, retired excess idle workers on host-limit reduction, and serialized `HostLimitStore` atomic persistence with unique temp filenames on `spawn_blocking`.
- Test results:
  - `cargo fmt --check`: pass
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass
  - `cargo test --workspace`: 60 passed, 0 failed (19 engine unit tests, 14 Phase 1 integration tests, 8 Phase 2 resume tests, 12 Phase 3 integration tests, 6 CLI tests, 1 doctest).

## Phase 4: Core (Queues, Scheduler, Persistence, IPC)
- Timestamp: 2026-12-01 07:28 IST
- Branch: `phase-4-core`
- Summary:
  - Added per-download `DownloadOptions` (`start_with_options`, `resume_with_options`) to `photon-engine`, including request-only `ephemeral_headers` (never written to `.part.photon` sidecars), optional per-queue `SpeedLimiter`, `filename_override`, and probe `final_url`/`content_type` metadata on `ProgressEvent`.
  - Created `crates/photon-core` with bundled `rusqlite` SQLite persistence in XDG data dir (`~/.local/share/photon/photon.db`), WAL mode, foreign keys, and a versioned migration runner (`schema_migrations`, version 1) covering `downloads`, `queues`, `schedules`, and `settings` plus the built-in `default` queue.
  - Implemented `Manager` API (`add_download`, `pause`, `resume`, `cancel`, `remove`, `retry`, `list`, `get_download`, `subscribe`, `set_speed_limit`, `move_to_queue`, `reorder`, `set_priority`, `supply_cookies`, queue/schedule CRUD, settings CRUD, and `shutdown`).
  - Implemented per-queue concurrency limits, priority + manual ordering, weekly schedules (with overnight windows and injectable `Clock`/`FakeClock`), and post-completion actions (`none`, `run_command`, `notify`, `suspend`, `power_off` via `systemctl` gated by `settings.allow_power_actions = false` by default).
  - Implemented file categorization by extension and MIME type (`Video`, `Audio`, `Documents`, `Archives`, `Programs`, `DiskImages`, `Other`) with configurable default category folders under XDG downloads dir.
  - Implemented async streaming SHA-256, SHA-1, and MD5 checksum verification (`Verified` / `ChecksumMismatch`), startup crash recovery (`Downloading` -> `Paused` or auto-resume via Phase 2, and `file_missing` flagging for deleted finished files), and in-memory-by-default cookie handling (`keep_cookies_for_resume` opt-in, `AuthRequired` recovery state).
  - Implemented local Unix-socket JSON-lines IPC server (`$XDG_RUNTIME_DIR/photon.sock` or `/tmp/photon-<uid>.sock` with `0600` permissions, `Ping`/`AddDownload`/`Focus`, stale socket cleanup, single-instance detection and forwarding) and documented the protocol in `docs/ipc.md`.
  - Extended `photon-cli` with embedded core subcommands `photon add`, `photon list`, and `photon queue <list|create|update|delete|schedule>`.
- Test results:
  - `cargo fmt --check`: pass
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass
  - `cargo test --workspace`: 77 passed, 0 failed (8 core unit tests, 8 core integration tests, 1 core CLI test, 6 existing CLI tests, 19 engine unit tests, 14 Phase 1 engine tests, 8 Phase 2 resume tests, 12 Phase 3 engine tests, 1 doctest).

## Phase 5: Desktop App (Tauri 2 + React + TypeScript)
- Timestamp: 2026-12-01 08:05 IST
- Branch: `phase-5-app`
- Summary:
  - Extended `photon-engine` (`Downloader::probe`) and `photon-core` (`Manager::probe_url`, `Manager::clear_host_limits`, `Manager::list_host_limits`, `Manager::pause_all`, `Manager::resume_all`, `AddDownloadRequest::{start_paused, max_connections}`, and `SegmentSnapshot` in `CoreEvent::DownloadProgress`) so `photon-app` wraps only `photon-core` and never touches the engine directly.
  - Added `photon-app/` (Vite + React 19 + TypeScript strict + Zustand + `@tanstack/react-virtual` + `lucide-react`) and `photon-app/src-tauri/` (workspace crate `photon-app`, Tauri 2 with tray icon, dialog, notification, and clipboard plugins).
  - Implemented dense dark-by-default UI with light and system themes via CSS variables, 4px spacing grid, visible keyboard focus, plain text "Photon" wordmark, sortable/resizable virtualized table (5,000-row tested), Shift/Ctrl multi-select, right-click context menu, right-hand detail panel (URL, save path, active connections, per-segment progress map, live SVG speed graph, checksum), Add Download dialog (multi-line URLs, live probe preview, folder/queue/category/connections/headers/checksum, start now or add paused), Queue Manager (CRUD, concurrency, speed cap, weekly schedule editor, post-completion action), Settings screen (default folder, connections 1-32, global speed cap, per-category folders, auto-resume, tray toggles, notifications, optional clipboard watcher off by default, theme, fixed English language, clear learned host limits, keep cookies toggle), drag-and-drop URL or text file support, 100 ms (~10 Hz) batched event bridge, system tray (Show/Hide, Pause All, Resume All, Quit, close-to-tray), desktop notifications on completion/failure, and single-instance forwarding via `photon-core` Unix-socket IPC.
  - Added `--version` and `--help` flags in `photon-app` before GTK initialization.
  - Verified live Wayland startup (`timeout 3s ./target/debug/photon-app` with isolated `XDG_DATA_HOME`): process stayed alive cleanly for the full 3 seconds, applied SQLite migration, and bound `$XDG_RUNTIME_DIR/photon.sock` with `0600` permissions. Interactive visual inspection of the rendered WebKitGTK window, tray menu clicks, and native folder picker dialogs was not automated in this unattended run.
- Test results:
  - `npm run lint` (`eslint src`): pass
  - `npx tsc --noEmit`: pass
  - `npm test` (Vitest + React Testing Library): 7 passed, 0 failed (`DownloadsTable`, `AddDownloadDialog`, `SettingsView`, including 5,000-row virtualization)
  - `npm run build`: pass
  - `cargo fmt --check`: pass
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass
  - `cargo test --workspace`: 90 passed, 0 failed (7 `photon-app` command/batcher tests, 14 core integration tests, 8 core unit tests, 1 core CLI test, 6 CLI tests, 19 engine unit tests, 14 Phase 1 engine tests, 8 Phase 2 resume tests, 12 Phase 3 engine tests, 1 doctest)
  - `cargo build -p photon-app` and `./target/debug/photon-app --version`: pass (`photon-app 0.1.0`)

## Phase 6: Browser Extension + Native Host
- Timestamp: 2026-12-01 08:35 IST
- Branch: `phase-6-extension`
- Summary:
  - Added optional `mime_type` forwarding to `photon_core::ipc::IpcRequest::AddDownload` and updated `docs/ipc.md`.
  - Created `crates/photon-host` (native messaging host binary `io.github.imalharr.photon`): speaks 4-byte little-endian length-prefixed JSON on stdin/stdout, handles `hello`, `ping`, and `add`, logs only to `$XDG_STATE_HOME/photon/photon-host.log` (or stderr fallback, never stdout, with cookies redacted), forwards downloads to `photon-core` Unix-socket IPC, launches `photon-app` with detached stdio and waits up to 5 seconds when the app is not running, and handles partial reads, malformed JSON, >1 MiB frames, truncated frames, and closed pipes cleanly.
  - Created `extension/` (shared TypeScript + esbuild MV3 codebase building `extension/dist/chrome` with service worker and deterministic Chrome extension ID `pkpcmnhjddlikjkcncbkkbbmhnlfhfjc`, and `extension/dist/firefox` with `background.scripts` and Gecko ID `photon@imalharr.github.io`). Implemented rules engine (enabled toggle, 2 MiB default minimum size, included/excluded extensions, excluded domains, Alt-click bypass via `altTracker.ts`), safe fallback (cancel/erase browser download only after host acknowledgment), cookie collection, link and selection context menus, popup (toggle + host status + options link), and options page using the desktop app's CSS variable palette.
  - Added idempotent `scripts/install-native-host.sh` and `scripts/uninstall-native-host.sh` targeting `~/.local/bin/photon-host` and all 7 Linux browser native messaging directories (Chrome, Chromium, Brave, Vivaldi, Edge, Opera, Firefox), verified in an isolated temporary `$HOME`.
  - Added `docs/extension-testing.md` with manual unpacked Chrome and temporary Firefox load steps, key regeneration instructions, and documented the Flatpak/Snap sandbox limitation in `README.md`.
- Test results:
  - `cargo fmt --check`: pass
  - `cargo clippy --workspace --all-targets -- -D warnings`: pass
  - `cargo test --workspace`: 102 passed, 0 failed (3 `photon-host` unit tests, 6 `photon-host` binary protocol/socket/launch integration tests, 10 `photon-app` tests, 22 `photon-core` tests, 7 `photon-cli` tests, 53 `photon-engine` tests, 1 doctest)
  - `photon-app`: `npm run lint`, `npx tsc --noEmit`, `npm test` (11 passed), `npm run build`: pass
  - `extension`: `npm run lint`, `npx tsc --noEmit`, `npm test` (15 passed), `npm run build`, `npm run validate`, `npx web-ext lint --source-dir dist/firefox` (0 errors, 0 warnings, 0 notices): pass
  - Isolated temp-HOME test of `scripts/install-native-host.sh` and `scripts/uninstall-native-host.sh` (idempotent install/uninstall + JSON validation): pass


## Phase 7: Packaging + Release Prep
- Timestamp: 2026-12-01 09:15 IST
- Branch: `phase-7-packaging`
- Summary:
  - Designed original geometric SVG icon (`assets/icons/photon.svg`, incoming beam splitting into three parallel rays on transparent background) and wrote `scripts/export-icons.sh` exporting 16, 32, 48, 64, 128, 256, and 512 px PNGs into `assets/icons/hicolor/`, `photon-app/src-tauri/icons/`, and `extension/icons/`.
  - Added Linux desktop integration: `packaging/linux/photon.desktop` (`Categories=Network;FileTransfer;`, `StartupWMClass=photon-app`, no risky `MimeType` entries) and `packaging/linux/io.github.imalharr.Photon.metainfo.xml`, validated with `appstreamcli validate --pedantic --no-net` and `desktop-file-validate`.
  - Added Arch / CachyOS `packaging/arch/PKGBUILD` building from the `v$pkgver` tag tarball and installing `photon-app`, `photon-host`, `photon` CLI, desktop entry, hicolor icons, AppStream metainfo, license, and system native-messaging manifests (`/etc/opt/chrome/native-messaging-hosts`, `/etc/chromium/native-messaging-hosts`, `/usr/lib/mozilla/native-messaging-hosts`). Verified with a full local `makepkg -f --noconfirm --nodeps` test build from a `git archive` tarball (`namcap` not installed; recorded in `BLOCKED.md`).
  - Enabled Tauri 2 bundling (`@tauri-apps/cli` devDependency, `bundle.active: true`) and verified local `NO_STRIP=true npx tauri build --bundles appimage,deb`, producing `Photon_0.1.0_amd64.AppImage` (114.18 MiB) and `Photon_0.1.0_amd64.deb` (9.84 MiB). Documented `scripts/install-native-host.sh` for AppImage browser integration in `README.md`.
  - Added `.github/workflows/ci.yml` and `.github/workflows/release.yml` (tag `v*`, draft release only, attaching AppImage, `.deb`, CLI/host tarball, Chrome/Firefox extension zips, and `SHA256SUMS.txt`).
  - Completed release documentation: updated `README.md`, added `CONTRIBUTING.md`, `CHANGELOG.md` (`0.1.0`), `docs/architecture.md`, and `SECURITY.md` (with verified no-telemetry grep audit).
  - Ran honest audit: zero `unwrap(`, `expect(`, `todo!`, `unimplemented!`, `TODO`, or `FIXME` in non-test code; zero em dashes, emojis, or banned style words in docs and packaging files.
  - Verified clean-clone build from scratch (`git clone` -> `photon-app` `npm ci`/lint/typecheck/test/build, `extension` `npm ci`/lint/typecheck/test/build/validate, `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`).
- Test results:
  - `appstreamcli validate --pedantic --no-net packaging/linux/io.github.imalharr.Photon.metainfo.xml`: pass
  - `desktop-file-validate packaging/linux/photon.desktop`: pass
  - Local `makepkg -f --noconfirm --nodeps` test build: pass (all expected package paths verified)
  - Local `NO_STRIP=true npx tauri build --bundles appimage,deb`: pass (`Photon_0.1.0_amd64.AppImage` + `Photon_0.1.0_amd64.deb`)
  - Clean-clone verification:
    - `photon-app`: `npm ci`, `npm run lint`, `npx tsc --noEmit`, `npm test` (11 passed), `npm run build`: pass
    - `extension`: `npm ci`, `npm run lint`, `npx tsc --noEmit`, `npm test` (23 passed), `npm run build`, `npm run validate`: pass
    - Rust workspace: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (103 passed, 0 failed): pass
