//! Error types for the Photon download engine.

use thiserror::Error;

fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut cur = err.source();
    while let Some(src) = cur {
        out.push_str(": ");
        out.push_str(&src.to_string());
        cur = src.source();
    }
    out
}

/// All errors that can occur during configuration, probing, or downloading.
#[derive(Debug, Error)]
pub enum DownloadError {
    /// Invalid engine or download configuration.
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    /// Invalid URL or unsupported URL scheme.
    #[error("invalid URL '{url}': {reason}")]
    InvalidUrl {
        /// The URL that failed validation.
        url: String,
        /// Explanation of why the URL is invalid.
        reason: String,
    },

    /// Invalid HTTP header name or value.
    #[error("invalid header '{name}': {reason}")]
    InvalidHeader {
        /// Header name.
        name: String,
        /// Explanation of why the header is invalid.
        reason: String,
    },

    /// Transport or client error from `reqwest`.
    #[error("HTTP client error: {}", format_error_chain(.0))]
    Http(#[from] reqwest::Error),

    /// Server responded with an unexpected HTTP status code.
    #[error("unexpected HTTP status {status} for {url}")]
    HttpStatus {
        /// HTTP status code returned by the server.
        status: u16,
        /// URL that returned the error status.
        url: String,
    },

    /// Server ignored a `Range` request and returned `200 OK` mid-download.
    #[error("server ignored Range request and returned HTTP 200 for segment {segment_id}")]
    RangeNotHonored {
        /// Segment index that received HTTP 200 instead of HTTP 206.
        segment_id: usize,
    },

    /// Server returned a missing or mismatched `Content-Range` header on HTTP 206.
    #[error("invalid Content-Range for segment {segment_id}: expected {expected}, got {actual}")]
    InvalidContentRange {
        /// Segment index.
        segment_id: usize,
        /// Expected byte range description.
        expected: String,
        /// Actual header value (or `<missing>`).
        actual: String,
    },

    /// Segment or download received a different number of bytes than expected.
    #[error("unexpected byte count for segment {segment_id}: expected {expected}, got {actual}")]
    UnexpectedByteCount {
        /// Segment index.
        segment_id: usize,
        /// Expected number of bytes.
        expected: u64,
        /// Actual number of bytes written.
        actual: u64,
    },

    /// All retry attempts for a segment were exhausted.
    #[error("segment {segment_id} failed after {attempts} attempts: {last_error}")]
    RetriesExhausted {
        /// Segment index.
        segment_id: usize,
        /// Total number of attempts made.
        attempts: u32,
        /// Description of the final error.
        last_error: String,
    },

    /// Filesystem I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Download was paused by the caller (`.part` file preserved).
    #[error("download paused")]
    Paused,

    /// Download was cancelled by the caller (`.part` file removed).
    #[error("download cancelled")]
    Cancelled,

    /// Part file or sidecar cannot be resumed (missing, corrupt, or unsupported version).
    #[error("download is not resumable: {reason}")]
    NotResumable {
        /// Explanation of why the download cannot be resumed.
        reason: String,
    },

    /// Remote resource changed between probe/runs (validators, size, or HTTP 200 on If-Range).
    #[error("remote file changed: {reason}")]
    RemoteFileChanged {
        /// Explanation of what changed on the remote server.
        reason: String,
    },

    /// Internal task join or channel failure.
    #[error("internal task error: {0}")]
    Internal(String),
}
