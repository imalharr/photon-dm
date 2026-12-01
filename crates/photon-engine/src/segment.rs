//! Per-segment and single-connection download workers with verification and retries.

use std::time::{Duration, SystemTime};

use futures_util::StreamExt;
use rand::Rng;
use reqwest::header::{CONTENT_RANGE, RANGE, RETRY_AFTER};
use reqwest::{Client, Response, StatusCode};
use tokio::sync::watch;
use tracing::{debug, warn};
use url::Url;

use crate::error::DownloadError;
use crate::plan::SegmentSpec;
use crate::probe::parse_content_range;
use crate::progress::{ProgressTracker, SegmentState};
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

/// Downloads a single byte range segment with strict `206` / `Content-Range` verification and retries.
pub async fn run_segment(
    client: Client,
    url: Url,
    spec: SegmentSpec,
    total_size: u64,
    writer: PartWriter,
    tracker: ProgressTracker,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<u64, DownloadError> {
    let mut current = spec.start;
    let end = spec.end;
    let mut retries_used: u32 = 0;

    tracker.set_segment_state(spec.id, SegmentState::Active);

    while current <= end {
        if let Some(err) = check_stop(&ctrl_rx) {
            mark_stopped(&tracker, spec.id, *ctrl_rx.borrow());
            return Err(err);
        }

        let range_header = format!("bytes={current}-{end}");
        debug!(
            segment = spec.id,
            range = %range_header,
            retries_used,
            "requesting segment range"
        );

        let send_res = tokio::select! {
            res = client.get(url.clone()).header(RANGE, &range_header).send() => Some(res),
            _ = wait_for_stop(&mut ctrl_rx) => None,
        };

        let Some(send_res) = send_res else {
            let sig = *ctrl_rx.borrow();
            mark_stopped(&tracker, spec.id, sig);
            return Err(signal_to_error(sig));
        };

        let resp = match send_res {
            Ok(resp) => resp,
            Err(err) => {
                handle_retry(
                    spec.id,
                    &mut retries_used,
                    None,
                    err.to_string(),
                    &tracker,
                    &mut ctrl_rx,
                )
                .await?;
                continue;
            }
        };

        let status = resp.status();
        if is_retryable_status(status) {
            let retry_after = parse_retry_after(&resp);
            let msg = format!("HTTP {status}");
            handle_retry(
                spec.id,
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
            tracker.set_segment_state(spec.id, SegmentState::Failed);
            return Err(DownloadError::RangeNotHonored {
                segment_id: spec.id,
            });
        }

        if status != StatusCode::PARTIAL_CONTENT {
            tracker.set_segment_state(spec.id, SegmentState::Failed);
            return Err(DownloadError::HttpStatus {
                status: status.as_u16(),
                url: url.to_string(),
            });
        }

        if let Err(err) = validate_content_range(spec.id, &resp, current, end, Some(total_size)) {
            tracker.set_segment_state(spec.id, SegmentState::Failed);
            return Err(err);
        }

        let mut stream = resp.bytes_stream();
        let mut stream_err: Option<String> = None;

        while current <= end {
            let next_chunk = tokio::select! {
                chunk = stream.next() => Some(chunk),
                _ = wait_for_stop(&mut ctrl_rx) => None,
            };

            let Some(next_chunk) = next_chunk else {
                let sig = *ctrl_rx.borrow();
                mark_stopped(&tracker, spec.id, sig);
                return Err(signal_to_error(sig));
            };

            match next_chunk {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    let chunk_len = chunk.len() as u64;
                    let remaining = (end - current) + 1;
                    if chunk_len > remaining {
                        tracker.set_segment_state(spec.id, SegmentState::Failed);
                        return Err(DownloadError::UnexpectedByteCount {
                            segment_id: spec.id,
                            expected: spec.len(),
                            actual: (current - spec.start).saturating_add(chunk_len),
                        });
                    }

                    if let Err(err) = writer.write_at(current, chunk).await {
                        tracker.set_segment_state(spec.id, SegmentState::Failed);
                        return Err(err);
                    }
                    current += chunk_len;
                    tracker.record_bytes(spec.id, chunk_len);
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

        if current > end {
            // Confirm server did not send trailing bytes beyond the requested range.
            let trailing = tokio::select! {
                next = stream.next() => Some(next),
                _ = wait_for_stop(&mut ctrl_rx) => None,
            };
            let Some(trailing) = trailing else {
                let sig = *ctrl_rx.borrow();
                mark_stopped(&tracker, spec.id, sig);
                return Err(signal_to_error(sig));
            };
            if let Some(Ok(extra)) = trailing
                && !extra.is_empty()
            {
                tracker.set_segment_state(spec.id, SegmentState::Failed);
                return Err(DownloadError::UnexpectedByteCount {
                    segment_id: spec.id,
                    expected: spec.len(),
                    actual: spec.len().saturating_add(extra.len() as u64),
                });
            }
            break;
        }

        let reason = stream_err.unwrap_or_else(|| {
            format!(
                "premature EOF: wrote {} of {} bytes",
                current - spec.start,
                spec.len()
            )
        });
        handle_retry(
            spec.id,
            &mut retries_used,
            None,
            reason,
            &tracker,
            &mut ctrl_rx,
        )
        .await?;
    }

    let written = current - spec.start;
    if written != spec.len() {
        tracker.set_segment_state(spec.id, SegmentState::Failed);
        return Err(DownloadError::UnexpectedByteCount {
            segment_id: spec.id,
            expected: spec.len(),
            actual: written,
        });
    }

    tracker.set_segment_state(spec.id, SegmentState::Completed);
    debug!(segment = spec.id, written, "segment completed");
    Ok(written)
}

/// Downloads a file over a single HTTP connection, supporting unknown content length
/// and servers without `Range` support.
pub async fn run_single(
    client: Client,
    url: Url,
    total_size: Option<u64>,
    accept_ranges: bool,
    writer: PartWriter,
    tracker: ProgressTracker,
    mut ctrl_rx: watch::Receiver<ControlSignal>,
) -> Result<u64, DownloadError> {
    const SEG_ID: usize = 0;

    let mut current: u64 = 0;
    let mut retries_used: u32 = 0;

    tracker.set_segment_state(SEG_ID, SegmentState::Active);

    loop {
        if let Some(err) = check_stop(&ctrl_rx) {
            mark_stopped(&tracker, SEG_ID, *ctrl_rx.borrow());
            return Err(err);
        }

        let resuming_with_range = current > 0 && accept_ranges;
        if current > 0 && !accept_ranges {
            current = 0;
            writer.set_len(0).await?;
            tracker.reset_segment_bytes(SEG_ID);
        }

        let mut req = client.get(url.clone());
        if resuming_with_range {
            let range_header = match total_size {
                Some(total) if total > 0 => format!("bytes={current}-{}", total - 1),
                _ => format!("bytes={current}-"),
            };
            req = req.header(RANGE, range_header);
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
                handle_retry(
                    SEG_ID,
                    &mut retries_used,
                    None,
                    err.to_string(),
                    &tracker,
                    &mut ctrl_rx,
                )
                .await?;
                continue;
            }
        };

        let status = resp.status();
        if is_retryable_status(status) {
            let retry_after = parse_retry_after(&resp);
            let msg = format!("HTTP {status}");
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
                tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                return Err(DownloadError::RangeNotHonored { segment_id: SEG_ID });
            }
            if status != StatusCode::PARTIAL_CONTENT {
                tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                return Err(DownloadError::HttpStatus {
                    status: status.as_u16(),
                    url: url.to_string(),
                });
            }
            let validation = match total_size {
                Some(total) if total > 0 => {
                    validate_content_range(SEG_ID, &resp, current, total - 1, Some(total))
                }
                _ => validate_content_range_start(SEG_ID, &resp, current),
            };
            if let Err(err) = validation {
                tracker.set_segment_state(SEG_ID, SegmentState::Failed);
                return Err(err);
            }
        } else if !status.is_success() {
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
                    tracker.record_bytes(SEG_ID, chunk_len);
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
            handle_retry(SEG_ID, &mut retries_used, None, msg, &tracker, &mut ctrl_rx).await?;
            continue;
        }

        break;
    }

    tracker.set_segment_state(SEG_ID, SegmentState::Completed);
    debug!(written = current, "single-connection download completed");
    Ok(current)
}

fn validate_content_range(
    segment_id: usize,
    resp: &Response,
    expected_start: u64,
    expected_end: u64,
    expected_total: Option<u64>,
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

    let total_matches = match (expected_total, total) {
        (Some(exp), Some(act)) => exp == act,
        (Some(_), None) | (None, _) => true,
    };

    if start != expected_start || end != expected_end || !total_matches {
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
