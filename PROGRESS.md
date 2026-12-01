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
