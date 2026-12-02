//! Per-segment and single-connection download workers with verification, retries,
//! work-stealing bounds, speed limiting, and adaptive host limit retirement.

use std::error::Error as StdError;
use std::io::ErrorKind;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt;
use rand::Rng;
use reqwest::header::{CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE, RETRY_AFTER};
use reqwest::{Client, Response, StatusCode};
use tokio::sync::watch;
use tracing::{debug, warn};

use crate::coordinator::{DynamicSegment, SegmentCoordinator};
use crate::error::DownloadError;
use crate::limiter::CompositeLimiter;
use crate::mirrors::MirrorPool;
use crate::probe::parse_content_range;
use crate::progress::{ProgressTracker, SegmentState};
use crate::sidecar::CheckpointTracker;
use crate::writer::PartWriter;

/// Maximum number of retries per segment after the initial attempt.
pub const MAX_RETRIES: u32 = 5;

/// Base backoff duration in milliseconds for the first retry.
const BASE_BACKOFF_MS: u64 = 200;

/// Maximum delay respected from a server `Retry-After` header.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);

/// Lifecycle control signal broadcast to all worker tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlSignal {
    /// Normal execution.
    Run,
    /// Stop cleanly and keep `.part` file.
    Pause,
    /// Stop cleanly and delete `.part` file.
    Cancel,
    /// Internal stop triggered when a sibling segment fails fatally.
    Abort,
}

/// Validator expectations attached to range requests for detecting remote file changes.
#[derive(Debug, Clone, Default)]
pub struct ResumeValidators {
    /// Value sent in the `If-Range` HTTP header (strong ETag or Last-Modified), if any.
    pub if_range: Option<String>,
    /// Expected `ETag` header value from the initial probe/sidecar.
    pub expected_etag: Option<String>,
    /// Expected `Last-Modified` header value from the initial probe/sidecar.
    pub expected_last_modified: Option<String>,
    /// Whether this transfer is resuming previously written bytes.
    pub is_resuming: bool,
}

/// Outcome of running a single dynamic segment assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SegmentRunOutcome {
    /// Segment finished writing all bytes up to its current `end_exclusive`.
    Completed,
    /// Host rejected this connection; worker retired to lower active concurrency.
    RetiredForLimit,
}

/// Downloads a dynamic byte-range segment with strict `206` / `Content-Range` verification,
/// atomic work-stealing bounds, token-bucket speed limiting, multi-mirror racing/failover,
/// and adaptive host-limit retirement.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_dynamic_segment(
    client: Client,
    mirrors: MirrorPool,
    seg: Arc<DynamicSegment>,
    total_size: u64,
    validators: ResumeValidators,
    writer: PartWriter,
    tracker: ProgressTracker,
    coordinator: SegmentCoordinator,
    limiter: CompositeLimiter,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<SegmentRunOutcome, DownloadError> {
    let mut current = seg.written_up_to();
    let mut retries_used: u32 = 0;
    let mut last_failed_mirror: Option<usize> = None;

    if current >= seg.current_end_exclusive() {
        tracker.set_segment_state(seg.id, SegmentState::Completed);
        debug!(segment = seg.id, "segment already complete");
        return Ok(SegmentRunOutcome::Completed);
    }

    tracker.set_segment_state(seg.id, SegmentState::Active);

    loop {
        let end_excl = seg.current_end_exclusive();
        if current >= end_excl {
            break;
        }

        if let Some(err) = check_stop(&ctrl_rx) {
            mark_stopped(&tracker, seg.id, *ctrl_rx.borrow());
            return Err(err);
        }

        if let Some(deadline) = seg.take_not_before() {
            let now = Instant::now();
            if deadline > now {
                tracker.set_segment_state(seg.id, SegmentState::Retrying);
                let slept = tokio::select! {
                    () = tokio::time::sleep(deadline - now) => true,
                    _ = wait_for_stop(&mut ctrl_rx) => false,
                };
                if !slept {
                    let sig = *ctrl_rx.borrow();
                    mark_stopped(&tracker, seg.id, sig);
                    return Err(signal_to_error(sig));
                }
                tracker.set_segment_state(seg.id, SegmentState::Active);
                continue;
            }
        }

        let Some(lease) = mirrors.acquire_mirror(last_failed_mirror) else {
            tracker.set_segment_state(seg.id, SegmentState::Failed);
            return Err(DownloadError::Internal(
                "all configured mirrors failed".to_owned(),
            ));
        };
        let url = lease.url.clone();
        let mirror_idx = lease.idx;
        let enforce_validators = lease.is_primary || !mirrors.is_multi();
        let attempt_start = Instant::now();

        let req_end = end_excl - 1;
        let range_header = format!("bytes={current}-{req_end}");
        debug!(
            segment = seg.id,
            mirror = %url,
            range = %range_header,
            retries_used,
            "requesting segment range"
        );

        let mut req = client.get(url.clone()).header(RANGE, &range_header);
        if enforce_validators && let Some(if_range) = &validators.if_range {
            req = req.header(IF_RANGE, if_range);
        }

        let send_res = tokio::select! {
            res = req.send() => Some(Some(res)),
            () = seg.wait_exhausted(current) => Some(None),
            _ = wait_for_stop(&mut ctrl_rx) => None,
        };

        let Some(send_res) = send_res else {
            let sig = *ctrl_rx.borrow();
            mark_stopped(&tracker, seg.id, sig);
            return Err(signal_to_error(sig));
        };

        let Some(send_res) = send_res else {
            // Another worker took over our remaining range while we waited for the response.
            break;
        };

        let resp = match send_res {
            Ok(resp) => resp,
            Err(err) => {
                let err_msg = err.to_string();
                if mirrors.is_multi() && mirrors.record_failure(mirror_idx, false, &err_msg) {
                    last_failed_mirror = Some(mirror_idx);
                    drop(lease);
                    continue;
                }
                if !mirrors.is_multi()
                    && is_connection_limit_reqwest_error(&err)
                    && coordinator.try_retire_on_limit(seg.id, None, &tracker)
                {
                    return Ok(SegmentRunOutcome::RetiredForLimit);
                }
                drop(lease);
                handle_retry(
                    seg.id,
                    &mut retries_used,
                    None,
                    err_msg,
                    &tracker,
                    &mut ctrl_rx,
                )
                .await?;
                continue;
            }
        };

        let status = resp.status();
        if is_connection_limit_status(status) {
            let retry_after = parse_retry_after(&resp);
            if mirrors.is_multi()
                && mirrors.record_failure(mirror_idx, false, &format!("HTTP {status}"))
            {
                last_failed_mirror = Some(mirror_idx);
                drop(resp);
                drop(lease);
                continue;
            }
            if !mirrors.is_multi() && coordinator.try_retire_on_limit(seg.id, retry_after, &tracker)
            {
                drop(resp);
                return Ok(SegmentRunOutcome::RetiredForLimit);
            }
        }

        if is_retryable_status(status) {
            let retry_after = parse_retry_after(&resp);
            let msg = format!("HTTP {status}");
            drop(resp);
            if mirrors.is_multi() && mirrors.record_failure(mirror_idx, false, &msg) {
                last_failed_mirror = Some(mirror_idx);
                drop(lease);
                continue;
            }
            drop(lease);
            handle_retry(
                seg.id,
                &mut retries_used,
                retry_after,
                msg,
                &tracker,
                &mut ctrl_rx,
            )
            .await?;
            continue;
        }

        if status == StatusCode::OK {
            if mirrors.is_multi()
                && mirrors.record_failure(mirror_idx, true, "HTTP 200 instead of 206")
            {
                last_failed_mirror = Some(mirror_idx);
                drop(resp);
                drop(lease);
                continue;
            }
            tracker.set_segment_state(seg.id, SegmentState::Failed);
            if validators.is_resuming || validators.if_range.is_some() {
                return Err(DownloadError::RemoteFileChanged {
                    reason: format!(
                        "server returned HTTP 200 instead of 206 for segment {} (If-Range mismatch or range rejected)",
                        seg.id
                    ),
                });
            }
            return Err(DownloadError::RangeNotHonored { segment_id: seg.id });
        }

        if status == StatusCode::RANGE_NOT_SATISFIABLE && validators.is_resuming {
            if mirrors.is_multi() && mirrors.record_failure(mirror_idx, true, "HTTP 416") {
                last_failed_mirror = Some(mirror_idx);
                drop(resp);
                drop(lease);
                continue;
            }
            tracker.set_segment_state(seg.id, SegmentState::Failed);
            return Err(DownloadError::RemoteFileChanged {
                reason: format!(
                    "server returned HTTP 416 Range Not Satisfiable for segment {} (remote file likely shrank)",
                    seg.id
                ),
            });
        }

        if status != StatusCode::PARTIAL_CONTENT {
            let msg = format!("HTTP {status}");
            if mirrors.is_multi() && mirrors.record_failure(mirror_idx, true, &msg) {
                last_failed_mirror = Some(mirror_idx);
                drop(resp);
                drop(lease);
                continue;
            }
            tracker.set_segment_state(seg.id, SegmentState::Failed);
            return Err(DownloadError::HttpStatus {
                status: status.as_u16(),
                url: url.to_string(),
            });
        }

        if enforce_validators && let Err(err) = check_response_validators(&resp, &validators) {
            tracker.set_segment_state(seg.id, SegmentState::Failed);
            return Err(err);
        }

        if let Err(err) = validate_content_range(
            seg.id,
            &resp,
            current,
            req_end,
            Some(total_size),
            validators.is_resuming && enforce_validators,
        ) {
            if mirrors.is_multi() && mirrors.record_failure(mirror_idx, true, &err.to_string()) {
                last_failed_mirror = Some(mirror_idx);
                drop(resp);
                drop(lease);
                continue;
            }
            tracker.set_segment_state(seg.id, SegmentState::Failed);
            return Err(err);
        }

        let mut stream = resp.bytes_stream();
        let mut stream_err: Option<(String, bool)> = None;
        let mut attempt_bytes: u64 = 0;

        while current < seg.current_end_exclusive() {
            let next_chunk = tokio::select! {
                chunk = stream.next() => Some(Some(chunk)),
                () = seg.wait_exhausted(current) => Some(None),
                _ = wait_for_stop(&mut ctrl_rx) => None,
            };

            let Some(next_chunk) = next_chunk else {
                let sig = *ctrl_rx.borrow();
                mark_stopped(&tracker, seg.id, sig);
                return Err(signal_to_error(sig));
            };

            let Some(next_chunk) = next_chunk else {
                // Remaining range was stolen while waiting for the next chunk.
                break;
            };

            match next_chunk {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let chunk_len = chunk.len() as u64;
                    let req_remaining = (req_end - current) + 1;
                    if chunk_len > req_remaining {
                        if mirrors.is_multi()
                            && mirrors.record_failure(mirror_idx, true, "unexpected extra bytes")
                        {
                            last_failed_mirror = Some(mirror_idx);
                            stream_err = Some(("unexpected extra bytes".to_owned(), false));
                            break;
                        }
                        tracker.set_segment_state(seg.id, SegmentState::Failed);
                        return Err(DownloadError::UnexpectedByteCount {
                            segment_id: seg.id,
                            expected: req_end - seg.start + 1,
                            actual: (current - seg.start).saturating_add(chunk_len),
                        });
                    }

                    // Atomically reserve bytes under the current (possibly stolen/shrunk) end bound.
                    let allowed = seg.reserve_chunk(current, chunk_len);
                    if allowed == 0 {
                        // A thief shrank our end bound down to <= current; stop cleanly.
                        break;
                    }
                    let to_write = if allowed < chunk_len {
                        chunk.slice(..allowed as usize)
                    } else {
                        chunk
                    };

                    if let Err(err) = writer.write_at(current, to_write).await {
                        seg.rollback_uncommitted();
                        tracker.set_segment_state(seg.id, SegmentState::Failed);
                        return Err(err);
                    }
                    current += allowed;
                    attempt_bytes += allowed;
                    seg.commit_written(current);
                    tracker.record_bytes(seg.id, allowed);

                    if let Err(err) = limiter.acquire(allowed, &mut ctrl_rx).await {
                        mark_stopped(&tracker, seg.id, *ctrl_rx.borrow());
                        return Err(err);
                    }
                }
                Some(Err(err)) => {
                    let is_limit = is_connection_limit_reqwest_error(&err);
                    stream_err = Some((err.to_string(), is_limit));
                    break;
                }
                None => {
                    break;
                }
            }
        }

        if attempt_bytes > 0 {
            mirrors.record_progress(mirror_idx, attempt_bytes, attempt_start.elapsed());
        }

        let current_end_excl = seg.current_end_exclusive();
        if current >= current_end_excl {
            // Only verify no trailing bytes when the segment was NOT shrunk by a thief.
            if current_end_excl == req_end + 1 {
                let trailing = tokio::select! {
                    next = stream.next() => Some(next),
                    _ = wait_for_stop(&mut ctrl_rx) => None,
                };
                let Some(trailing) = trailing else {
                    let sig = *ctrl_rx.borrow();
                    mark_stopped(&tracker, seg.id, sig);
                    return Err(signal_to_error(sig));
                };
                if let Some(Ok(extra)) = trailing
                    && !extra.is_empty()
                {
                    tracker.set_segment_state(seg.id, SegmentState::Failed);
                    let expected = current_end_excl.saturating_sub(seg.start);
                    return Err(DownloadError::UnexpectedByteCount {
                        segment_id: seg.id,
                        expected,
                        actual: expected.saturating_add(extra.len() as u64),
                    });
                }
            }
            mirrors.record_success(mirror_idx);
            break;
        }

        if !mirrors.is_multi()
            && let Some((_, true)) = &stream_err
            && coordinator.try_retire_on_limit(seg.id, None, &tracker)
        {
            return Ok(SegmentRunOutcome::RetiredForLimit);
        }

        let reason = stream_err.map(|(m, _)| m).unwrap_or_else(|| {
            format!(
                "premature EOF: wrote {} of {} bytes",
                current.saturating_sub(seg.start),
                current_end_excl.saturating_sub(seg.start)
            )
        });

        if mirrors.is_multi() && mirrors.record_failure(mirror_idx, false, &reason) {
            last_failed_mirror = Some(mirror_idx);
            drop(lease);
            continue;
        }
        drop(lease);
        handle_retry(
            seg.id,
            &mut retries_used,
            None,
            reason,
            &tracker,
            &mut ctrl_rx,
        )
        .await?;
    }

    tracker.set_segment_state(seg.id, SegmentState::Completed);
    debug!(
        segment = seg.id,
        written = current.saturating_sub(seg.start),
        "segment completed"
    );
    Ok(SegmentRunOutcome::Completed)
}

/// Downloads a file over a single HTTP connection, supporting unknown content length,
/// servers without `Range` support, and automatic mirror failover.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_single(
    client: Client,
    mirrors: MirrorPool,
    total_size: Option<u64>,
    accept_ranges: bool,
    initial_written_up_to: u64,
    validators: ResumeValidators,
    writer: PartWriter,
    tracker: ProgressTracker,
    checkpoint: CheckpointTracker,
    limiter: CompositeLimiter,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<u64, DownloadError> {
    const SEG_ID: usize = 0;

    let mut current: u64 = initial_written_up_to;
    let mut retries_used: u32 = 0;
    let mut last_failed_mirror: Option<usize> = None;

    if let Some(total) = total_size
        && current >= total
    {
        tracker.set_segment_state(SEG_ID, SegmentState::Completed);
        debug!(
            written = current,
            "single-connection file already complete from sidecar"
        );
        return Ok(current);
    }

    tracker.set_segment_state(SEG_ID, SegmentState::Active);

    loop {
        if let Some(err) = check_stop(&ctrl_rx) {
            mark_stopped(&tracker, SEG_ID, *ctrl_rx.borrow());
            return Err(err);
        }

        let Some(lease) = mirrors.acquire_mirror(last_failed_mirror) else {
            tracker.set_segment_state(SEG_ID, SegmentState::Failed);
            return Err(DownloadError::Internal(
                "all configured mirrors failed".to_owned(),
            ));
        };
        let url = lease.url.clone();
        let mirror_idx = lease.idx;
        let enforce_validators = lease.is_primary || !mirrors.is_multi();

        let resuming_with_range = current > 0 && accept_ranges;
        if current > 0 && !accept_ranges {
            current = 0;
            writer.set_len(0).await?;
            checkpoint.record_written_up_to(SEG_ID, 0);
            tracker.reset_segment_bytes(SEG_ID);
        }

        let mut req = client.get(url.clone());
        if resuming_with_range {
            let range_header = match total_size {
                Some(total) if total > 0 => format!("bytes={current}-{}", total - 1),
                _ => format!("bytes={current}-"),
            };
            req = req.header(RANGE, range_header);
            if enforce_validators && let Some(if_range) = &validators.if_range {
                req = req.header(IF_RANGE, if_range);
            }
        }

        let send_res = tokio::select! {
            res = req.send() => Some(res),
            _ = wait_for_stop(&mut ctrl_rx) => None,
        };

        let Some(send_res) = send_res else {
            let sig = *ctrl_rx.borrow();
            mark_stopped(&tracker, SEG_ID, sig);
            return Err(signal_to_error(sig));
        };

        let resp = match send_res {
            Ok(resp) => resp,
            Err(err) => {
                let msg = err.to_string();
                if mirrors.is_multi() && mirrors.record_failure(mirror_idx, false, &msg) {
                    last_failed_mirror = Some(mirror_idx);
                    drop(lease);
                    continue;
                }
                drop(lease);
                handle_retry(SEG_ID, &mut retries_used, None, msg, &tracker, &mut ctrl_rx).await?;
                continue;
            }
        };

        let status = resp.status();
        if is_retryable_status(status) {
            let retry_after = parse_retry_after(&resp);
            let msg = format!("HTTP {status}");
            drop(resp);
            if mirrors.is_multi() && mirrors.record_failure(mirror_idx, false, &msg) {
                last_failed_mirror = Some(mirror_idx);
                drop(lease);
                continue;
            }
            drop(lease);
            handle_retry(
                SEG_ID,
                &mut retries_used,
                retry_after,
                msg,
                &tracker,
                &mut ctrl_rx,
            )
            .await?;
            continue;
        }

        if resuming_with_range {
            if status == StatusCode::OK {
                if mirrors.is_multi()
                    && mirrors.record_failure(mirror_idx, true, "HTTP 200 on range resume")
                {
                    last_failed_mirror = Some(mirror_idx);
                    drop(resp);
                    drop(lease);
                    continue;
                }
                tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                if validators.is_resuming || validators.if_range.is_some() {
                    return Err(DownloadError::RemoteFileChanged {
                        reason: "server returned HTTP 200 instead of 206 on range resume"
                            .to_owned(),
                    });
                }
                return Err(DownloadError::RangeNotHonored { segment_id: SEG_ID });
            }
            if status == StatusCode::RANGE_NOT_SATISFIABLE && validators.is_resuming {
                if mirrors.is_multi() && mirrors.record_failure(mirror_idx, true, "HTTP 416") {
                    last_failed_mirror = Some(mirror_idx);
                    drop(resp);
                    drop(lease);
                    continue;
                }
                tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                return Err(DownloadError::RemoteFileChanged {
                    reason:
                        "server returned HTTP 416 Range Not Satisfiable on resume (remote file likely shrank)"
                            .to_owned(),
                });
            }
            if status != StatusCode::PARTIAL_CONTENT {
                let msg = format!("HTTP {status}");
                if mirrors.is_multi() && mirrors.record_failure(mirror_idx, true, &msg) {
                    last_failed_mirror = Some(mirror_idx);
                    drop(resp);
                    drop(lease);
                    continue;
                }
                tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                return Err(DownloadError::HttpStatus {
                    status: status.as_u16(),
                    url: url.to_string(),
                });
            }
            if enforce_validators && let Err(err) = check_response_validators(&resp, &validators) {
                tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                return Err(err);
            }
            let validation = match total_size {
                Some(total) if total > 0 => validate_content_range(
                    SEG_ID,
                    &resp,
                    current,
                    total - 1,
                    Some(total),
                    validators.is_resuming && enforce_validators,
                ),
                _ => validate_content_range_start(SEG_ID, &resp, current),
            };
            if let Err(err) = validation {
                if mirrors.is_multi() && mirrors.record_failure(mirror_idx, true, &err.to_string())
                {
                    last_failed_mirror = Some(mirror_idx);
                    drop(resp);
                    drop(lease);
                    continue;
                }
                tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                return Err(err);
            }
        } else if !status.is_success() {
            let msg = format!("HTTP {status}");
            if mirrors.is_multi() && mirrors.record_failure(mirror_idx, true, &msg) {
                last_failed_mirror = Some(mirror_idx);
                drop(resp);
                drop(lease);
                continue;
            }
            tracker.set_segment_state(SEG_ID, SegmentState::Failed);
            return Err(DownloadError::HttpStatus {
                status: status.as_u16(),
                url: url.to_string(),
            });
        }

        let mut stream = resp.bytes_stream();
        let mut stream_err: Option<String> = None;

        loop {
            let next_chunk = tokio::select! {
                chunk = stream.next() => Some(chunk),
                _ = wait_for_stop(&mut ctrl_rx) => None,
            };

            let Some(next_chunk) = next_chunk else {
                let sig = *ctrl_rx.borrow();
                mark_stopped(&tracker, SEG_ID, sig);
                return Err(signal_to_error(sig));
            };

            match next_chunk {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let chunk_len = chunk.len() as u64;
                    if let Some(expected) = total_size
                        && current.saturating_add(chunk_len) > expected
                    {
                        tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                        return Err(DownloadError::UnexpectedByteCount {
                            segment_id: SEG_ID,
                            expected,
                            actual: current.saturating_add(chunk_len),
                        });
                    }
                    if let Err(err) = writer.write_at(current, chunk).await {
                        tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                        return Err(err);
                    }
                    current += chunk_len;
                    checkpoint.record_written_up_to(SEG_ID, current);
                    tracker.record_bytes(SEG_ID, chunk_len);

                    if let Err(err) = limiter.acquire(chunk_len, &mut ctrl_rx).await {
                        mark_stopped(&tracker, SEG_ID, *ctrl_rx.borrow());
                        return Err(err);
                    }
                }
                Some(Err(err)) => {
                    stream_err = Some(err.to_string());
                    break;
                }
                None => {
                    break;
                }
            }
        }

        if let Some(err_msg) = stream_err {
            if mirrors.is_multi() && mirrors.record_failure(mirror_idx, false, &err_msg) {
                last_failed_mirror = Some(mirror_idx);
                drop(lease);
                continue;
            }
            drop(lease);
            handle_retry(
                SEG_ID,
                &mut retries_used,
                None,
                err_msg,
                &tracker,
                &mut ctrl_rx,
            )
            .await?;
            continue;
        }

        if let Some(expected) = total_size
            && current != expected
        {
            let msg = format!("premature EOF: wrote {current} of {expected} bytes");
            if mirrors.is_multi() && mirrors.record_failure(mirror_idx, false, &msg) {
                last_failed_mirror = Some(mirror_idx);
                drop(lease);
                continue;
            }
            drop(lease);
            handle_retry(SEG_ID, &mut retries_used, None, msg, &tracker, &mut ctrl_rx).await?;
            continue;
        }

        mirrors.record_success(mirror_idx);
        break;
    }

    tracker.set_segment_state(SEG_ID, SegmentState::Completed);
    debug!(written = current, "single-connection download completed");
    Ok(current)
}

fn check_response_validators(
    resp: &Response,
    validators: &ResumeValidators,
) -> Result<(), DownloadError> {
    if let Some(expected_etag) = &validators.expected_etag
        && let Some(actual_etag) = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        && actual_etag != expected_etag
    {
        return Err(DownloadError::RemoteFileChanged {
            reason: format!("ETag changed from {expected_etag} to {actual_etag}"),
        });
    }

    if let Some(expected_lm) = &validators.expected_last_modified
        && let Some(actual_lm) = resp
            .headers()
            .get(LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        && actual_lm != expected_lm
    {
        return Err(DownloadError::RemoteFileChanged {
            reason: format!("Last-Modified changed from {expected_lm} to {actual_lm}"),
        });
    }

    Ok(())
}

fn validate_content_range(
    segment_id: usize,
    resp: &Response,
    expected_start: u64,
    expected_end: u64,
    expected_total: Option<u64>,
    is_resuming: bool,
) -> Result<(), DownloadError> {
    let expected_desc = match expected_total {
        Some(total) => format!("bytes {expected_start}-{expected_end}/{total}"),
        None => format!("bytes {expected_start}-{expected_end}/*"),
    };

    let Some(raw) = resp
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
    else {
        return Err(DownloadError::InvalidContentRange {
            segment_id,
            expected: expected_desc,
            actual: "<missing>".to_owned(),
        });
    };

    let Some((start, end, total)) = parse_content_range(raw) else {
        return Err(DownloadError::InvalidContentRange {
            segment_id,
            expected: expected_desc,
            actual: raw.to_owned(),
        });
    };

    if let (Some(exp), Some(act)) = (expected_total, total)
        && exp != act
    {
        if is_resuming {
            return Err(DownloadError::RemoteFileChanged {
                reason: format!("remote size changed from {exp} to {act} bytes"),
            });
        }
        return Err(DownloadError::InvalidContentRange {
            segment_id,
            expected: expected_desc,
            actual: raw.to_owned(),
        });
    }

    if start != expected_start || end != expected_end {
        return Err(DownloadError::InvalidContentRange {
            segment_id,
            expected: expected_desc,
            actual: raw.to_owned(),
        });
    }

    Ok(())
}

fn validate_content_range_start(
    segment_id: usize,
    resp: &Response,
    expected_start: u64,
) -> Result<(), DownloadError> {
    let expected_desc = format!("bytes {expected_start}-*/*");
    let Some(raw) = resp
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
    else {
        return Err(DownloadError::InvalidContentRange {
            segment_id,
            expected: expected_desc,
            actual: "<missing>".to_owned(),
        });
    };

    let Some((start, _, _)) = parse_content_range(raw) else {
        return Err(DownloadError::InvalidContentRange {
            segment_id,
            expected: expected_desc,
            actual: raw.to_owned(),
        });
    };

    if start != expected_start {
        return Err(DownloadError::InvalidContentRange {
            segment_id,
            expected: expected_desc,
            actual: raw.to_owned(),
        });
    }

    Ok(())
}

fn is_connection_limit_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
    )
}

fn is_connection_limit_reqwest_error(err: &reqwest::Error) -> bool {
    if err.is_timeout() {
        return false;
    }
    if err.is_connect() {
        return true;
    }
    if error_message_indicates_connection_limit(&err.to_string()) {
        return true;
    }
    let mut source = err.source();
    while let Some(cause) = source {
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>()
            && matches!(
                io_err.kind(),
                ErrorKind::ConnectionRefused
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::BrokenPipe
                    | ErrorKind::UnexpectedEof
            )
        {
            return true;
        }
        if error_message_indicates_connection_limit(&cause.to_string()) {
            return true;
        }
        source = cause.source();
    }
    false
}

fn error_message_indicates_connection_limit(raw: &str) -> bool {
    // Some HTTP servers drop or reset the TCP socket immediately without sending a response,
    // which hyper reports on the inner source error as an incomplete message / closed connection.
    let msg = raw.to_ascii_lowercase();
    msg.contains("connection reset")
        || msg.contains("connection refused")
        || msg.contains("connection closed before message completed")
        || msg.contains("incomplete message")
        || msg.contains("broken pipe")
        || msg.contains("channel closed")
}

fn is_retryable_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn parse_retry_after(resp: &Response) -> Option<Duration> {
    let raw = resp
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())?
        .trim();

    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs).min(MAX_RETRY_AFTER));
    }

    if let Ok(target) = httpdate::parse_http_date(raw) {
        let delay = target
            .duration_since(SystemTime::now())
            .unwrap_or(Duration::ZERO);
        return Some(delay.min(MAX_RETRY_AFTER));
    }

    None
}

fn backoff_duration(retry_attempt: u32, retry_after: Option<Duration>) -> Duration {
    if let Some(delay) = retry_after {
        return delay;
    }
    let exp = retry_attempt.saturating_sub(1).min(6);
    let base_ms = BASE_BACKOFF_MS.saturating_mul(1u64 << exp);
    let max_jitter = (base_ms / 2).max(1);
    let jitter_ms = rand::thread_rng().gen_range(0..=max_jitter);
    Duration::from_millis(base_ms.saturating_add(jitter_ms))
}

async fn handle_retry(
    segment_id: usize,
    retries_used: &mut u32,
    retry_after: Option<Duration>,
    reason: String,
    tracker: &ProgressTracker,
    ctrl_rx: &mut watch::Receiver<ControlSignal>,
) -> Result<(), DownloadError> {
    if *retries_used >= MAX_RETRIES {
        tracker.set_segment_state(segment_id, SegmentState::Failed);
        return Err(DownloadError::RetriesExhausted {
            segment_id,
            attempts: *retries_used + 1,
            last_error: reason,
        });
    }

    *retries_used += 1;
    let delay = backoff_duration(*retries_used, retry_after);
    warn!(
        segment = segment_id,
        retry = *retries_used,
        max_retries = MAX_RETRIES,
        delay_ms = delay.as_millis(),
        reason = %reason,
        "retrying segment"
    );

    tracker.set_segment_state(segment_id, SegmentState::Retrying);

    let slept = tokio::select! {
        () = tokio::time::sleep(delay) => true,
        _ = wait_for_stop(ctrl_rx) => false,
    };

    if !slept {
        let sig = *ctrl_rx.borrow();
        mark_stopped(tracker, segment_id, sig);
        return Err(signal_to_error(sig));
    }

    tracker.set_segment_state(segment_id, SegmentState::Active);
    Ok(())
}

fn check_stop(ctrl_rx: &watch::Receiver<ControlSignal>) -> Option<DownloadError> {
    match *ctrl_rx.borrow() {
        ControlSignal::Run => None,
        sig => Some(signal_to_error(sig)),
    }
}

async fn wait_for_stop(ctrl_rx: &mut watch::Receiver<ControlSignal>) {
    while *ctrl_rx.borrow() == ControlSignal::Run {
        if ctrl_rx.changed().await.is_err() {
            return;
        }
    }
}

fn mark_stopped(tracker: &ProgressTracker, segment_id: usize, sig: ControlSignal) {
    let state = match sig {
        ControlSignal::Pause => SegmentState::Paused,
        ControlSignal::Cancel => SegmentState::Cancelled,
        ControlSignal::Abort | ControlSignal::Run => SegmentState::Failed,
    };
    tracker.set_segment_state(segment_id, state);
}

fn signal_to_error(sig: ControlSignal) -> DownloadError {
    match sig {
        ControlSignal::Pause => DownloadError::Paused,
        ControlSignal::Cancel => DownloadError::Cancelled,
        ControlSignal::Abort => {
            DownloadError::Internal("aborted due to sibling failure".to_owned())
        }
        ControlSignal::Run => DownloadError::Internal("unexpected run signal".to_owned()),
    }
}
