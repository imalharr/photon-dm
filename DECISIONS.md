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
