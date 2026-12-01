# Architectural Decisions

This file records design decisions made during unattended implementation phases.

## Phase 2: Crash-Safe Resume

### 1. `written_up_to` semantics in `<filename>.part.photon`
- Decision: `written_up_to` is an exclusive byte offset (the half-open interval `[start, written_up_to)` has been written and `sync_data()`ed to the `.part` file). Before any bytes are written for a segment, `written_up_to == start`. When a bounded segment `[start, end]` finishes, `written_up_to == end + 1`.
- Reason: Half-open intervals avoid ambiguity between "0 bytes written" and "byte 0 written" without needing `Option<u64>`, and map directly to the next `Range: bytes={written_up_to}-{end}` header on resume.

### 2. Representing `Restarted { reason }` on `ProgressEvent`
- Decision: Keep `ProgressEvent` as a struct (as established in Phase 1) and add `DownloadStatus::Restarted` plus `restarted_reason: Option<String>`. When a resume is discarded and restarted, `ProgressTracker::emit_restarted` publishes an immediate snapshot with `status = DownloadStatus::Restarted` and retains `restarted_reason = Some(reason)` on subsequent snapshots.
- Reason: Preserves compatibility with existing Phase 1 consumers and tests, and prevents `tokio::sync::watch` channel coalescing from hiding a transient restart status if a consumer polls after `Downloading` resumes.

### 3. `If-Range` header selection
- Decision: Send `If-Range` on resume requests using the stored `ETag` when it is a strong tag (does not start with `W/`), falling back to `Last-Modified`. Also validate response `ETag`, `Last-Modified`, and `Content-Range` total size on `206 Partial Content` responses.
- Reason: RFC 9110 section 13.1.5 forbids weak ETags in `If-Range`. Checking response validators in addition to `If-Range` still catches changes even when a server only supplies weak ETags.

### 4. Auto-resume matching in `Downloader::start`
- Decision: When `start(url)` finds an existing `<filename>.part` without a finalized `<filename>`:
  - If the sidecar is valid and matches `url` or `final_url`, resume (or cleanly restart if remote validators/size changed).
  - If the sidecar is missing, corrupt, or has an unknown version, discard the partial file and sidecar, emit a restart reason, and start fresh.
  - If the sidecar is valid but belongs to a different URL, leave it untouched and allocate a unique filename (`file (1).ext`).
- Reason: Prevents clobbering an unrelated in-progress download that happens to share a filename, while guaranteeing that corrupt or orphaned sidecars never crash or block a download.

### 5. Per-attempt control channel for clean restarts
- Decision: Inside `execute_transfer`, bridge user `Pause`/`Cancel` signals into a per-attempt control channel so sibling `Abort` signals triggered by `RemoteFileChanged` do not poison the outer control channel when the download restarts cleanly.
- Reason: Allows a resume attempt rejected with HTTP 200 to stop sibling workers, delete the stale `.part` + sidecar, re-probe, and complete a fresh download while keeping user `Pause`/`Cancel` responsive throughout.

## Phase 3: Work-Stealing + Adaptive Connections

### 1. Half-open reserved bounds for race-free work-stealing
- Decision: Represent each dynamic segment internally as a half-open interval `[start, end_exclusive)` protected by a short-held per-segment mutex storing `end_exclusive`, `reserved_up_to`, and `written_up_to`. Before calling `writer.write_at`, a worker reserves its chunk (`reserved_up_to = current + allowed`). Thieves only steal above `reserved_up_to`.
- Reason: Prevents any overlap between an in-flight positional write on the victim and a newly stolen range on the thief, even when `min_segment_size` is smaller than an HTTP stream chunk. Using half-open bounds also lets a full takeover of a 0-byte stalled segment be represented cleanly as `start == end_exclusive` without integer underflow.

### 2. Sidecar serialization with dynamic segments
- Decision: Keep `SIDECAR_VERSION = 1`. When `CheckpointTracker` snapshots a segmented download, it reads all dynamic segments atomically from `SegmentCoordinator`, omits empty taken-over segments, sorts by `start` ascending, and re-indexes `id` from `0..n` before writing `.part.photon`.
- Reason: Preserves backward compatibility with Phase 2 sidecar validation (contiguous sorted segments tiling `0..total_size` with zero gaps or overlaps) while guaranteeing that every checkpoint after work-stealing is directly resumable.

### 3. Per-host connection limit key format and worker retirement
- Decision: Key `host_limits.json` by lowercase hostname for default ports (`http:80`, `https:443`) and `host:port` for non-default ports. When a worker receives HTTP 429, HTTP 503, connection refused, or connection reset while more than 1 worker is live, that worker retires, decrements the active limit, and requeues its segment (carrying over any `Retry-After` deadline as `not_before`). When only 1 worker remains, it falls back to standard retry with backoff instead of retiring.
- Reason: Local test servers on different ports do not collide, real hosts on standard ports share a single entry, servers that reject the N+1th simultaneous connection settle cleanly at N active connections without failing the download, and `Retry-After` delays are still respected when all connections are rate-limited.

### 4. Token-bucket speed limiter debt model
- Decision: Implement `SpeedLimiter` as an async token bucket with a small burst window (50 ms, clamped to 4 KiB..64 KiB) starting at 0 tokens. Both a per-download limiter (adjustable live via `DownloadHandle::set_speed_limit`) and a `Downloader`-wide global limiter are applied after each written chunk via `CompositeLimiter`. Rate updates notify sleeping tasks immediately.
- Reason: Starting with zero initial burst avoids throughput overshoot on short (10 MiB) capped downloads, keeps accuracy well within 15 percent of the configured cap, and lets `set_speed_limit(0)` uncap a sleeping download immediately.

### 5. Slow-connection detection and idle worker waiting
- Decision: Sample per-segment EMA throughput on the 1-second background tick, also record completed peer throughput in `mark_completed` (so fast peers finishing under 400 ms still establish a baseline median), and track `slow_since` whenever an active segment stays below 25 percent of the peer median speed. Once a segment stays slow for `slow_connection_threshold` (default 10 seconds), waiting workers wake up and take over its entire unreserved remainder in one shot (signaling `DynamicSegment::wait_exhausted` so the stalled HTTP stream drops immediately instead of waiting for `read_timeout`); if the taken-over range is large, other idle workers split it via standard work-stealing.
- Reason: Idle workers wait on a `Notify` without holding open HTTP connections, fast peers that finish quickly still inform the median, and taking over the full unreserved remainder avoids paying another full `slow_connection_threshold` delay per halving.

## Phase 4: Core (Queues, Scheduler, Persistence, IPC)

### 1. Ephemeral headers in `photon-engine` for cookie isolation
- Decision: Added `DownloadOptions` (`start_with_options`, `resume_with_options`) to `photon-engine` with a dedicated `ephemeral_headers` field and an optional per-queue `SpeedLimiter`. `ephemeral_headers` are attached only to that download's HTTP client and are never copied into `DownloadConfig::extra_headers` or written to `.part.photon` sidecar files.
- Reason: Keeps cookie values out of `.part.photon` sidecars and logs while still sharing `Downloader`'s global speed limiter and per-host connection limit store across all managed downloads.

### 2. Cookie persistence opt-in and `AuthRequired` recovery state
- Decision: Store `had_cookies` alongside nullable `cookies_ref` in SQLite. When `settings.keep_cookies_for_resume` is `false` (default), cookies are kept only in `Manager`'s in-memory map (`memory_cookies`) and `cookies_ref` remains `NULL`. On restart, resuming a download that had in-memory cookies transitions it to `DownloadState::AuthRequired` and returns `CoreError::AuthRequired` instead of making an unauthenticated request; `Manager::supply_cookies` lets the caller provide fresh cookies and resume.
- Reason: Prevents leaking session cookies to disk by default while giving the UI and CLI a clear, actionable state when a cookie-protected download needs re-authentication after restart.

### 3. Overnight schedule windows and injectable clock
- Decision: Represent weekly schedules with a 7-bit weekday bitmask (`Mon`..`Sun`) and `start_minute`/`stop_minute` in `0..=1440`. When `start_minute > stop_minute`, the window wraps overnight from `start_minute` on an enabled day to `stop_minute` on the following day. `Manager` accepts a `Clock` trait (`SystemClock` in production, `FakeClock` in tests). When a queue's window closes while downloads are active, those downloads are paused with `StopReason::SchedulePause` and returned to `Queued` so they resume automatically when the window re-opens.
- Reason: Supports typical overnight download schedules (for example 23:00 to 06:00) cleanly and makes scheduler behavior deterministically testable without real wall-clock waits.

### 4. Power actions gated by explicit confirmation setting
- Decision: `PostAction::Suspend` and `PostAction::PowerOff` invoke `systemctl suspend` and `systemctl poweroff`, respectively, only when `settings.allow_power_actions` is `true` (default `false`). `PostActionExecutor` is injected via a trait so tests verify queue-completion hooks without invoking `systemctl`.
- Reason: Prevents accidental suspend or power-off from a misconfigured queue and keeps tests safe.

### 5. Embedded CLI state access via `CoreConfig::start_scheduler`
- Decision: Added `start_scheduler: bool` (default `true`) to `CoreConfig`. Short-lived CLI commands (`photon list`, `photon queue ...`, and `photon add` without `--wait`) construct `Manager` with `start_scheduler = false`, while `photon add --wait` enables the scheduler and waits for completion.
- Reason: Reuses all `Manager` validation, categorization, and queue logic in `photon-cli` without spawning or interrupting background transfers during read-only or enqueue-only CLI invocations.

## Phase 5: Desktop App (`photon-app`)

### 1. Keep `photon-app` decoupled from `photon-engine`
- Decision: Added `Downloader::probe` in `photon-engine` and exposed `Manager::probe_url`, `Manager::clear_host_limits`, `Manager::list_host_limits`, `Manager::pause_all`, `Manager::resume_all`, `AddDownloadRequest::{start_paused, max_connections}`, and `SegmentSnapshot` on `CoreEvent::DownloadProgress` in `photon-core`. `photon-app` depends only on `photon-core`.
- Reason: Preserves the architecture boundary where UI never touches the engine directly while giving the Add Download dialog live probing, the detail panel real per-segment progress, and Settings direct host-limit management.

### 2. Separate desktop UI preferences from `photon-core` SQLite settings
- Decision: Store UI-only preferences (`default_download_dir`, `start_minimized_to_tray`, `close_to_tray`, `notifications_enabled`, `theme`, `clipboard_watcher`, `language` fixed to `"en"`) in `$XDG_DATA_HOME/photon/ui_settings.json` via `UiSettingsStore` in `photon-app`, and merge them with `photon-core::Settings` in the `AppSettings` DTO exchanged with React.
- Reason: Keeps `photon-core` free of desktop/tray concerns while presenting a single unified Settings form in the app.

### 3. Event batching and table virtualization
- Decision: Coalesce `CoreEvent::DownloadProgress` snapshots per download ID in `EventBatcher` and emit a `CoreEventBatch` to the webview on a 100 ms ticker (at most 10 updates per second). Virtualize the downloads table with `@tanstack/react-virtual` and manage UI state with Zustand.
- Reason: Prevents IPC and React render flooding during multi-connection transfers and keeps 5,000-row lists responsive without heavy UI libraries.

### 4. Initializing `photon-core::Manager` inside Tauri's Tokio runtime
- Decision: Construct `Manager::new(default_core_config())` inside `tauri::async_runtime::block_on(...)` during Tauri `setup`, and run single-instance IPC forwarding (`try_forward_to_running_instance`) before GTK initialization in `main.rs`.
- Reason: Tauri's `setup` callback runs on the GTK main thread outside a Tokio reactor context, while `Manager::new` spawns the async scheduler loop. Doing single-instance forwarding before GTK init also makes second launches exit immediately without flashing a window.

## Phase 6: Browser Extension + Native Host

### 1. Native messaging host name and extension identifiers
- Decision: Use `io.github.imalharr.photon` as the native messaging host name, `photon@imalharr.github.io` as the Firefox Gecko add-on ID (`strict_min_version: "142.0"` with `data_collection_permissions.required: ["none"]`), and a deterministic 2048-bit RSA public key in the Chrome MV3 manifest yielding extension ID `pkpcmnhjddlikjkcncbkkbbmhnlfhfjc`.
- Reason: Matches Chrome and Firefox native host naming rules (alphanumeric, underscores, dots), keeps the unpacked Chrome extension ID stable for `allowed_origins`, satisfies Firefox `web-ext lint` with zero warnings, and keeps private signing keys out of the repository.

### 2. Forwarding `mime_type` through `photon-core` IPC
- Decision: Added an optional `#[serde(default)] mime_type: Option<String>` field to `IpcRequest::AddDownload` in `photon-core` so `photon-host` can pass browser-reported MIME types straight into `AddDownloadRequest::mime_type`.
- Reason: Backward-compatible with existing IPC clients and lets `photon-core` categorize browser downloads accurately before the first probe finishes.

### 3. Safe fallback and Alt-key bypass in the extension
- Decision: Only cancel and erase the browser's own download after `runtime.sendNativeMessage` returns `{ ok: true }`. Implement "hold Alt to download normally" via a minimal content script (`altTracker.ts`) that reports Alt+click events to the background script with a 3-second bypass window.
- Reason: Guarantees downloads are never lost if the native host is missing or returns an error, and provides Alt-key bypass consistently across Chrome (`onDeterminingFilename`) and Firefox (`onCreated`), where the `downloads` API does not expose keyboard modifier state.


## Phase 7: Packaging + Release Prep

### 1. Geometric icon and PNG export pipeline
- Decision: Authored an original transparent-background geometric SVG (`assets/icons/photon.svg`) showing a single beam splitting into three parallel rays, and added `scripts/export-icons.sh` using `rsvg-convert` (with `magick` fallback) to export 16, 32, 48, 64, 128, 256, and 512 px PNGs into `assets/icons/hicolor/`, `photon-app/src-tauri/icons/`, and `extension/icons/`.
- Reason: Avoids emoji or rounded-square-with-glyph marks, keeps all three icon consumers synchronized from a single SVG source, and uses tools already installed on CachyOS/Arch.

### 2. Tauri CLI as devDependency and `bundle.category = "Utility"`
- Decision: Added `@tauri-apps/cli` to `photon-app/package.json` `devDependencies` (with `"tauri": "tauri"` script) and set `bundle.category` to `"Utility"` in `photon-app/src-tauri/tauri.conf.json`, while keeping `Categories=Network;FileTransfer;` in `packaging/linux/photon.desktop` and `io.github.imalharr.Photon.metainfo.xml`.
- Reason: Keeps `npx tauri build --bundles appimage,deb` reproducible in both local environments and GitHub Actions without requiring a global `cargo install tauri-cli`. Tauri 2's `bundle.category` parser accepts macOS `AppCategory` enum values (`Utility`) and rejects FreeDesktop `"Network"`.

### 3. Arch PKGBUILD options and draft-only GitHub release workflow
- Decision: Set `options=('!lto')` and `sha256sums=('SKIP')` (with a comment to run `updpkgsums` after tagging) in `packaging/arch/PKGBUILD`, and used `gh release create "${GITHUB_REF_NAME}" --draft` in `.github/workflows/release.yml` with `NO_STRIP=true` for Tauri AppImage bundling on Ubuntu 24.04.
- Reason: `!lto` avoids Arch `makepkg.conf` C/Rust LTO mismatches on native crates like `ring`; a tag tarball checksum cannot be known prior to tagging the commit containing the PKGBUILD; `NO_STRIP=true` avoids Ubuntu 24.04 `linuxdeploy` strip failures; and `--draft` enforces the rule against publishing non-draft releases.
