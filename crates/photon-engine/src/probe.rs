//! URL probing, metadata extraction, and safe filename resolution.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use percent_encoding::percent_decode_str;
use reqwest::header::{
    ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG,
    LAST_MODIFIED, RANGE,
};
use reqwest::{Client, Response, StatusCode};
use tokio::sync::watch;
use tracing::{debug, warn};
use url::Url;

use crate::error::DownloadError;
use crate::segment::ControlSignal;

/// Default fallback filename when neither `Content-Disposition` nor the URL path yields a usable name.
pub const DEFAULT_FILENAME: &str = "download";

/// Maximum filename length in bytes before appending collision suffixes or `.part`.
const MAX_FILENAME_BYTES: usize = 240;

/// Metadata extracted by probing a remote URL before downloading.
#[derive(Debug, Clone)]
pub struct ProbeResult {
    /// Final URL after following any HTTP redirects.
    pub final_url: Url,
    /// Total file size in bytes, if reported by the server.
    pub content_length: Option<u64>,
    /// Whether the server advertised or confirmed byte-range support.
    pub accept_ranges: bool,
    /// `ETag` header value, if present.
    pub etag: Option<String>,
    /// `Last-Modified` header value, if present.
    pub last_modified: Option<String>,
    /// Sanitized filename derived from `Content-Disposition`, URL path, or fallback.
    pub filename: String,
    /// Normalized MIME type from `Content-Type` (without parameters), if present.
    pub content_type: Option<String>,
}

/// Probes a URL using `HEAD`, falling back to `GET` with `Range: bytes=0-0` if `HEAD` fails or is blocked.
pub async fn probe_url(
    client: &Client,
    url: &Url,
    ctrl_rx: &mut watch::Receiver<ControlSignal>,
) -> Result<ProbeResult, DownloadError> {
    check_control(ctrl_rx)?;

    debug!(%url, "probing URL with HEAD");
    let head_res = tokio::select! {
        res = client.head(url.clone()).send() => Some(res),
        _ = wait_for_stop(ctrl_rx) => None,
    };

    let Some(head_res) = head_res else {
        return Err(control_to_error(*ctrl_rx.borrow()));
    };

    match head_res {
        Ok(resp) if resp.status().is_success() => {
            let head_probe = extract_from_head(resp);
            if head_probe.content_length == Some(0) {
                debug!(
                    %url,
                    "HEAD probe reported Content-Length: 0; verifying with GET Range: bytes=0-0"
                );
                return probe_with_range_get(client, url, Some(&head_probe), ctrl_rx).await;
            }
            debug!(
                final_url = %head_probe.final_url,
                ?head_probe.content_length,
                head_probe.accept_ranges,
                "HEAD probe succeeded"
            );
            Ok(head_probe)
        }
        Ok(resp) => {
            warn!(
                status = %resp.status(),
                %url,
                "HEAD probe returned non-success status; falling back to GET Range: bytes=0-0"
            );
            probe_with_range_get(client, url, None, ctrl_rx).await
        }
        Err(err) => {
            warn!(
                error = %err,
                %url,
                "HEAD probe failed; falling back to GET Range: bytes=0-0"
            );
            probe_with_range_get(client, url, None, ctrl_rx).await
        }
    }
}

async fn probe_with_range_get(
    client: &Client,
    url: &Url,
    head_fallback: Option<&ProbeResult>,
    ctrl_rx: &mut watch::Receiver<ControlSignal>,
) -> Result<ProbeResult, DownloadError> {
    check_control(ctrl_rx)?;

    let get_res = tokio::select! {
        res = client.get(url.clone()).header(RANGE, "bytes=0-0").send() => Some(res),
        _ = wait_for_stop(ctrl_rx) => None,
    };

    let Some(get_res) = get_res else {
        return Err(control_to_error(*ctrl_rx.borrow()));
    };

    let resp = get_res?;
    let status = resp.status();
    let final_url = resp.url().clone();

    if status == StatusCode::RANGE_NOT_SATISFIABLE {
        let content_length = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total)
            .or(Some(0));
        let etag =
            header_string(&resp, ETAG).or_else(|| head_fallback.and_then(|h| h.etag.clone()));
        let last_modified = header_string(&resp, LAST_MODIFIED)
            .or_else(|| head_fallback.and_then(|h| h.last_modified.clone()));
        let has_cd = resp.headers().contains_key(CONTENT_DISPOSITION);
        let filename = if !has_cd && let Some(head) = head_fallback {
            head.filename.clone()
        } else {
            extract_filename(&resp, &final_url)
        };
        let content_type = head_fallback
            .and_then(|h| h.content_type.clone())
            .or_else(|| parse_content_type(&resp));
        drop(resp);
        return Ok(ProbeResult {
            final_url,
            content_length,
            accept_ranges: false,
            etag,
            last_modified,
            filename,
            content_type,
        });
    }

    if !status.is_success() {
        return Err(DownloadError::HttpStatus {
            status: status.as_u16(),
            url: final_url.to_string(),
        });
    }

    let (content_length, accept_ranges) = if status == StatusCode::PARTIAL_CONTENT {
        match resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range)
        {
            Some((_, _, total)) => (total, true),
            None => (None, false),
        }
    } else {
        let len = parse_content_length(&resp);
        (len, false)
    };

    let etag = header_string(&resp, ETAG);
    let last_modified = header_string(&resp, LAST_MODIFIED);
    let filename = extract_filename(&resp, &final_url);
    let content_type = parse_content_type(&resp);

    // Drop the response without draining the body so a 200 OK fallback does not download the whole file.
    drop(resp);

    debug!(
        %final_url,
        ?content_length,
        accept_ranges,
        %filename,
        "GET Range fallback probe succeeded"
    );

    Ok(ProbeResult {
        final_url,
        content_length,
        accept_ranges,
        etag,
        last_modified,
        filename,
        content_type,
    })
}

fn extract_from_head(resp: Response) -> ProbeResult {
    let final_url = resp.url().clone();
    let content_length = parse_content_length(&resp);
    let accept_ranges = resp
        .headers()
        .get(ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|val| {
            val.split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("bytes"))
        });
    let etag = header_string(&resp, ETAG);
    let last_modified = header_string(&resp, LAST_MODIFIED);
    let filename = extract_filename(&resp, &final_url);
    let content_type = parse_content_type(&resp);

    ProbeResult {
        final_url,
        content_length,
        accept_ranges,
        etag,
        last_modified,
        filename,
        content_type,
    }
}

fn parse_content_type(resp: &Response) -> Option<String> {
    resp.headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(';').next())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

fn parse_content_length(resp: &Response) -> Option<u64> {
    resp.headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn header_string(resp: &Response, name: reqwest::header::HeaderName) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Parses the total length from a byte `Content-Range` header such as `bytes 0-0/12345` or `bytes */0`.
pub(crate) fn parse_content_range_total(header: &str) -> Option<u64> {
    let trimmed = header.trim();
    let (unit, rest) = trimmed.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (_, total_part) = rest.trim().rsplit_once('/')?;
    let total_part = total_part.trim();
    if total_part == "*" {
        return None;
    }
    total_part.parse::<u64>().ok()
}

/// Parses a `Content-Range` header of the form `bytes <start>-<end>/<total_or_star>`.
///
/// Returns `(start, end, Option<total>)`.
pub(crate) fn parse_content_range(header: &str) -> Option<(u64, u64, Option<u64>)> {
    let trimmed = header.trim();
    let rest = trimmed
        .strip_prefix("bytes ")
        .or_else(|| trimmed.strip_prefix("BYTES "))
        .or_else(|| {
            let (unit, remainder) = trimmed.split_once(' ')?;
            if unit.eq_ignore_ascii_case("bytes") {
                Some(remainder)
            } else {
                None
            }
        })?
        .trim();

    let (range_part, total_part) = rest.split_once('/')?;
    let (start_str, end_str) = range_part.trim().split_once('-')?;
    let start = start_str.trim().parse::<u64>().ok()?;
    let end = end_str.trim().parse::<u64>().ok()?;
    if start > end {
        return None;
    }

    let total_str = total_part.trim();
    let total = if total_str == "*" {
        None
    } else {
        Some(total_str.parse::<u64>().ok()?)
    };

    Some((start, end, total))
}

fn extract_filename(resp: &Response, final_url: &Url) -> String {
    if let Some(cd) = resp
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        && let Some(raw) = parse_content_disposition_filename(cd)
    {
        return sanitize_filename(&raw);
    }

    if let Some(raw) = filename_from_url(final_url) {
        return sanitize_filename(&raw);
    }

    DEFAULT_FILENAME.to_owned()
}

/// Extracts a filename from a `Content-Disposition` header, preferring RFC 5987 `filename*=`.
pub fn parse_content_disposition_filename(header: &str) -> Option<String> {
    let mut ext_filename: Option<String> = None;
    let mut plain_filename: Option<String> = None;

    for param in split_header_params(header) {
        let Some((raw_key, raw_val)) = param.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();

        if key.eq_ignore_ascii_case("filename*") {
            if let Some(decoded) = decode_rfc5987(val)
                && !decoded.trim().is_empty()
            {
                ext_filename = Some(decoded);
            }
        } else if key.eq_ignore_ascii_case("filename") {
            let unquoted = unquote_param(val);
            if !unquoted.trim().is_empty() {
                plain_filename = Some(unquoted);
            }
        }
    }

    ext_filename.or(plain_filename)
}

fn split_header_params(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= input.len() {
        parts.push(&input[start..]);
    }
    parts
}

fn decode_rfc5987(value: &str) -> Option<String> {
    let trimmed = value.trim().trim_matches('"');
    let first_quote = trimmed.find('\'')?;
    let charset = trimmed[..first_quote].trim();
    let rest = &trimmed[first_quote + 1..];
    let second_quote = rest.find('\'')?;
    let encoded = &rest[second_quote + 1..];

    if charset.eq_ignore_ascii_case("utf-8")
        || charset.eq_ignore_ascii_case("utf8")
        || charset.is_empty()
    {
        let decoded = percent_decode_str(encoded).decode_utf8_lossy().into_owned();
        Some(decoded)
    } else if charset.eq_ignore_ascii_case("iso-8859-1") || charset.eq_ignore_ascii_case("latin1") {
        let bytes: Vec<u8> = percent_decode_str(encoded).collect();
        let decoded: String = bytes.into_iter().map(char::from).collect();
        Some(decoded)
    } else {
        // Best-effort UTF-8 fallback for other charsets.
        let decoded = percent_decode_str(encoded).decode_utf8_lossy().into_owned();
        Some(decoded)
    }
}

fn unquote_param(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut escaped = false;
        for ch in inner.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        trimmed.to_owned()
    }
}

fn filename_from_url(url: &Url) -> Option<String> {
    let segment = url.path_segments()?.rev().find(|seg| !seg.is_empty())?;
    let decoded = percent_decode_str(segment).decode_utf8_lossy().into_owned();
    if decoded.trim().is_empty() {
        None
    } else {
        Some(decoded)
    }
}

/// Sanitizes an untrusted filename so it cannot escape the output directory or contain
/// path separators or control characters.
pub fn sanitize_filename(raw: &str) -> String {
    // Take only the last non-empty segment after splitting on both Unix and Windows separators.
    let candidate = raw
        .split(['/', '\\'])
        .rfind(|part| !part.is_empty())
        .unwrap_or("");

    // Strip all control characters (including NUL, CR, LF, TAB, DEL).
    let cleaned: String = candidate
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '/' && *ch != '\\')
        .collect();

    let trimmed = cleaned.trim().trim_start_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return DEFAULT_FILENAME.to_owned();
    }

    let truncated = truncate_utf8_bytes(trimmed, MAX_FILENAME_BYTES);
    let truncated = truncated.trim();
    if truncated.is_empty() || truncated == "." || truncated == ".." {
        return DEFAULT_FILENAME.to_owned();
    }

    // Final invariant check: must be exactly one normal path component.
    let mut components = Path::new(truncated).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => truncated.to_owned(),
        _ => DEFAULT_FILENAME.to_owned(),
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Returns the temporary `.part` path corresponding to a final destination path.
pub fn part_path(final_path: &Path) -> PathBuf {
    let mut os = OsString::from(final_path.as_os_str());
    os.push(".part");
    PathBuf::from(os)
}

/// Resolves a non-colliding destination path inside `output_dir`.
///
/// If `<filename>` (or `<filename>.part`) already exists, appends ` (1)`, ` (2)`, etc.
/// before the file extension.
pub fn resolve_unique_path(output_dir: &Path, filename: &str) -> PathBuf {
    let safe_name = sanitize_filename(filename);
    let initial = output_dir.join(&safe_name);
    if !initial.exists() && !part_path(&initial).exists() {
        return initial;
    }

    let (stem, ext) = split_stem_and_ext(&safe_name);
    for counter in 1u64.. {
        let candidate_name = match ext {
            Some(ext) => format!("{stem} ({counter}).{ext}"),
            None => format!("{stem} ({counter})"),
        };
        let candidate = output_dir.join(candidate_name);
        if !candidate.exists() && !part_path(&candidate).exists() {
            return candidate;
        }
    }

    unreachable!("u64 counter cannot be exhausted in practice")
}

fn split_stem_and_ext(filename: &str) -> (&str, Option<&str>) {
    match filename.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < filename.len() => {
            (&filename[..idx], Some(&filename[idx + 1..]))
        }
        _ => (filename, None),
    }
}

fn check_control(ctrl_rx: &watch::Receiver<ControlSignal>) -> Result<(), DownloadError> {
    match *ctrl_rx.borrow() {
        ControlSignal::Run => Ok(()),
        other => Err(control_to_error(other)),
    }
}

async fn wait_for_stop(ctrl_rx: &mut watch::Receiver<ControlSignal>) {
    while *ctrl_rx.borrow() == ControlSignal::Run {
        if ctrl_rx.changed().await.is_err() {
            return;
        }
    }
}

fn control_to_error(signal: ControlSignal) -> DownloadError {
    match signal {
        ControlSignal::Pause => DownloadError::Paused,
        ControlSignal::Cancel => DownloadError::Cancelled,
        ControlSignal::Abort => DownloadError::Internal("download aborted".to_owned()),
        ControlSignal::Run => DownloadError::Internal("unexpected run signal".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_blocks_path_traversal_and_separators() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("a/b.txt"), "b.txt");
        assert_eq!(
            sanitize_filename("..\\..\\windows\\system32\\cmd.exe"),
            "cmd.exe"
        );
        assert_eq!(sanitize_filename(".."), DEFAULT_FILENAME);
        assert_eq!(sanitize_filename("."), DEFAULT_FILENAME);
        assert_eq!(sanitize_filename("///"), DEFAULT_FILENAME);
        assert_eq!(sanitize_filename("hello\0world\r\n.bin"), "helloworld.bin");
        assert_eq!(sanitize_filename("\x00\x01\x1f"), DEFAULT_FILENAME);
    }

    #[test]
    fn content_disposition_rfc5987_and_fallback() {
        let cd =
            r#"attachment; filename="fallback.bin"; filename*=UTF-8''my%20file%20%C3%A9.tar.gz"#;
        assert_eq!(
            parse_content_disposition_filename(cd).as_deref(),
            Some("my file \u{00e9}.tar.gz")
        );

        let cd_plain = r#"attachment; filename="report \"final\".pdf""#;
        assert_eq!(
            parse_content_disposition_filename(cd_plain).as_deref(),
            Some(r#"report "final".pdf"#)
        );
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(
            parse_content_range("bytes 0-99/1000"),
            Some((0, 99, Some(1000)))
        );
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, 0, None)));
        assert_eq!(parse_content_range("bytes 10-5/100"), None);
        assert_eq!(parse_content_range("items 0-5/10"), None);

        assert_eq!(parse_content_range_total("bytes 0-0/12345"), Some(12345));
        assert_eq!(parse_content_range_total("bytes */0"), Some(0));
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
        assert_eq!(parse_content_range_total("items 0-0/100"), None);
    }
}
