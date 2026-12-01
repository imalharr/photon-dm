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
