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
