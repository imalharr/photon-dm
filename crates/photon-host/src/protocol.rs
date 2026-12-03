//! Native messaging framing and message types for `photon-host`.

use std::fmt;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Maximum accepted native messaging payload size (1 MiB).
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// Single item inside [`HostRequest::AddBatch`].
#[derive(Clone, Deserialize)]
pub struct BatchAddItem {
    /// HTTP(S) or magnet URL to download.
    pub url: String,
    /// Optional HTTP `Referer` URL.
    #[serde(default)]
    pub referrer: Option<String>,
    /// Optional raw `Cookie` header value (never logged).
    #[serde(default)]
    pub cookies: Option<String>,
    /// Optional browser `User-Agent` string.
    #[serde(default)]
    pub user_agent: Option<String>,
    /// Optional filename hint from the browser.
    #[serde(default)]
    pub filename: Option<String>,
    /// Optional file size hint in bytes.
    #[serde(default)]
    pub size: Option<u64>,
    /// Optional MIME type from the browser.
    #[serde(default)]
    pub mime: Option<String>,
    /// Optional `yt-dlp` format selector.
    #[serde(default)]
    pub ytdlp_format: Option<String>,
}

impl fmt::Debug for BatchAddItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BatchAddItem")
            .field("url", &self.url)
            .field("referrer", &self.referrer)
            .field("cookies", &self.cookies.as_ref().map(|_| "<redacted>"))
            .field("user_agent", &self.user_agent)
            .field("filename", &self.filename)
            .field("size", &self.size)
            .field("mime", &self.mime)
            .field("ytdlp_format", &self.ytdlp_format)
            .finish()
    }
}

/// Incoming request from the browser extension.
#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostRequest {
    /// Handshake returning host version and whether `photon-app` is running.
    Hello,
    /// Liveness check.
    Ping,
    /// Query running core download counts and `yt-dlp` availability without launching `photon-app`.
    Status,
    /// Hand off a download to `photon-core`.
    Add {
        /// HTTP(S) URL to download.
        url: String,
        /// Optional HTTP `Referer` URL.
        #[serde(default)]
        referrer: Option<String>,
        /// Optional raw `Cookie` header value (never logged).
        #[serde(default)]
        cookies: Option<String>,
        /// Optional browser `User-Agent` string.
        #[serde(default)]
        user_agent: Option<String>,
        /// Optional filename hint from the browser.
        #[serde(default)]
        filename: Option<String>,
        /// Optional file size hint in bytes.
        #[serde(default)]
        size: Option<u64>,
        /// Optional MIME type from the browser.
        #[serde(default)]
        mime: Option<String>,
        /// Optional `yt-dlp` format selector.
        #[serde(default)]
        ytdlp_format: Option<String>,
    },
    /// Queue multiple downloads in one native messaging round-trip.
    AddBatch {
        /// Items to forward to `photon-core`.
        items: Vec<BatchAddItem>,
    },
}

impl fmt::Debug for HostRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hello => f.write_str("HostRequest::Hello"),
            Self::Ping => f.write_str("HostRequest::Ping"),
            Self::Status => f.write_str("HostRequest::Status"),
            Self::Add {
                url,
                referrer,
                cookies,
                user_agent,
                filename,
                size,
                mime,
                ytdlp_format,
            } => f
                .debug_struct("HostRequest::Add")
                .field("url", url)
                .field("referrer", referrer)
                .field("cookies", &cookies.as_ref().map(|_| "<redacted>"))
                .field("user_agent", user_agent)
                .field("filename", filename)
                .field("size", size)
                .field("mime", mime)
                .field("ytdlp_format", ytdlp_format)
                .finish(),
            Self::AddBatch { items } => f
                .debug_struct("HostRequest::AddBatch")
                .field("items", items)
                .finish(),
        }
    }
}

/// Outgoing response written to the browser extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResponse {
    /// Whether the request succeeded.
    pub ok: bool,
    /// Host binary version (returned by `hello`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Core IPC protocol version (returned by `hello`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    /// Whether the core IPC socket is currently reachable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_running: Option<bool>,
    /// Created download ID (returned by `add`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional status message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Error description when `ok == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Active download count (returned by `status`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_count: Option<usize>,
    /// Queued download count (returned by `status`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queued_count: Option<usize>,
    /// Whether `yt-dlp` is available (returned by `status`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ytdlp_available: Option<bool>,
    /// Number of queued items (returned by `add_batch`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_count: Option<usize>,
    /// Created download IDs (returned by `add_batch`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ids: Option<Vec<String>>,
}

impl HostResponse {
    /// Builds a `hello` response.
    #[must_use]
    pub fn hello(version: &str, protocol_version: u32, app_running: bool) -> Self {
        Self {
            ok: true,
            version: Some(version.to_owned()),
            protocol_version: Some(protocol_version),
            app_running: Some(app_running),
            id: None,
            message: None,
            error: None,
            active_count: None,
            queued_count: None,
            ytdlp_available: None,
            added_count: None,
            ids: None,
        }
    }

    /// Builds a `ping` response.
    #[must_use]
    pub fn pong(app_running: bool) -> Self {
        Self {
            ok: true,
            version: None,
            protocol_version: None,
            app_running: Some(app_running),
            id: None,
            message: Some("pong".to_owned()),
            error: None,
            active_count: None,
            queued_count: None,
            ytdlp_available: None,
            added_count: None,
            ids: None,
        }
    }

    /// Builds a `status` response when `photon-app` is stopped.
    #[must_use]
    pub fn status_stopped() -> Self {
        Self {
            ok: true,
            version: None,
            protocol_version: None,
            app_running: Some(false),
            id: None,
            message: None,
            error: None,
            active_count: Some(0),
            queued_count: Some(0),
            ytdlp_available: None,
            added_count: None,
            ids: None,
        }
    }

    /// Builds a `status` response when `photon-app` is running.
    #[must_use]
    pub fn status(active_count: usize, queued_count: usize, ytdlp_available: Option<bool>) -> Self {
        Self {
            ok: true,
            version: None,
            protocol_version: None,
            app_running: Some(true),
            id: None,
            message: None,
            error: None,
            active_count: Some(active_count),
            queued_count: Some(queued_count),
            ytdlp_available,
            added_count: None,
            ids: None,
        }
    }

    /// Builds a successful `add` response.
    #[must_use]
    pub fn added(id: Option<String>, message: Option<String>) -> Self {
        Self {
            ok: true,
            version: None,
            protocol_version: None,
            app_running: Some(true),
            id,
            message,
            error: None,
            active_count: None,
            queued_count: None,
            ytdlp_available: None,
            added_count: None,
            ids: None,
        }
    }

    /// Builds a successful `add_batch` response.
    #[must_use]
    pub fn batch_added(ids: Vec<String>, message: Option<String>) -> Self {
        Self {
            ok: true,
            version: None,
            protocol_version: None,
            app_running: Some(true),
            id: None,
            message,
            error: None,
            active_count: None,
            queued_count: None,
            ytdlp_available: None,
            added_count: Some(ids.len()),
            ids: Some(ids),
        }
    }

    /// Builds an error response.
    #[must_use]
    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            version: None,
            protocol_version: None,
            app_running: None,
            id: None,
            message: None,
            error: Some(msg.into()),
            active_count: None,
            queued_count: None,
            ytdlp_available: None,
            added_count: None,
            ids: None,
        }
    }
}

/// Errors encountered while reading a length-prefixed native messaging frame.
#[derive(Debug)]
pub enum FrameReadError {
    /// Clean end-of-stream before the next frame header.
    Eof,
    /// End-of-stream mid-header or mid-payload.
    Truncated,
    /// Zero-length frame header.
    Empty,
    /// Frame length exceeded [`MAX_MESSAGE_BYTES`].
    TooLarge(usize),
    /// Underlying I/O error.
    Io(io::Error),
}

/// Reads a single 4-byte little-endian length-prefixed frame from `reader`.
///
/// Handles arbitrary partial reads safely and rejects frames larger than [`MAX_MESSAGE_BYTES`]
/// before allocating the payload buffer.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Vec<u8>, FrameReadError> {
    let mut header = [0u8; 4];
    let mut read_so_far = 0;

    while read_so_far < 4 {
        match reader.read(&mut header[read_so_far..]) {
            Ok(0) => {
                if read_so_far == 0 {
                    return Err(FrameReadError::Eof);
                }
                return Err(FrameReadError::Truncated);
            }
            Ok(n) => read_so_far += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(FrameReadError::Io(err)),
        }
    }

    let len = u32::from_le_bytes(header) as usize;
    if len == 0 {
        return Err(FrameReadError::Empty);
    }
    if len > MAX_MESSAGE_BYTES {
        return Err(FrameReadError::TooLarge(len));
    }

    let mut payload = vec![0u8; len];
    let mut offset = 0;
    while offset < len {
        match reader.read(&mut payload[offset..]) {
            Ok(0) => return Err(FrameReadError::Truncated),
            Ok(n) => offset += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(FrameReadError::Io(err)),
        }
    }

    Ok(payload)
}

/// Writes a single 4-byte little-endian length-prefixed JSON frame to `writer`.
pub fn write_frame<W: Write>(writer: &mut W, response: &HostResponse) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(response)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    if bytes.len() > MAX_MESSAGE_BYTES {
        let fallback = HostResponse::err("response exceeded 1 MiB native messaging limit");
        bytes = serde_json::to_vec(&fallback)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    }

    let len = u32::try_from(bytes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame length overflow"))?;

    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct ChunkedReader<'a> {
        data: &'a [u8],
        pos: usize,
        chunk_size: usize,
    }

    impl Read for ChunkedReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let n = buf
                .len()
                .min(self.chunk_size)
                .min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    #[test]
    fn round_trip_with_single_byte_reads() {
        let resp = HostResponse::hello("0.1.0", 1, true);
        let mut wire = Vec::new();
        write_frame(&mut wire, &resp).expect("write frame");

        let mut reader = ChunkedReader {
            data: &wire,
            pos: 0,
            chunk_size: 1,
        };
        let payload = read_frame(&mut reader).expect("read frame");
        let decoded: HostResponse = serde_json::from_slice(&payload).expect("decode");
        assert_eq!(decoded, resp);
        assert!(matches!(read_frame(&mut reader), Err(FrameReadError::Eof)));
    }

    #[test]
    fn rejects_oversized_and_truncated_frames() {
        let too_big = ((MAX_MESSAGE_BYTES as u32) + 1).to_le_bytes();
        assert!(matches!(
            read_frame(&mut Cursor::new(&too_big)),
            Err(FrameReadError::TooLarge(_))
        ));

        let truncated_header = [1u8, 0u8];
        assert!(matches!(
            read_frame(&mut Cursor::new(&truncated_header)),
            Err(FrameReadError::Truncated)
        ));

        let mut truncated_payload = Vec::new();
        truncated_payload.extend_from_slice(&10u32.to_le_bytes());
        truncated_payload.extend_from_slice(b"short");
        assert!(matches!(
            read_frame(&mut Cursor::new(&truncated_payload)),
            Err(FrameReadError::Truncated)
        ));

        let zero = 0u32.to_le_bytes();
        assert!(matches!(
            read_frame(&mut Cursor::new(&zero)),
            Err(FrameReadError::Empty)
        ));
    }

    #[test]
    fn debug_redacts_cookies() {
        let req = HostRequest::Add {
            url: "https://example.com/file.bin".to_owned(),
            referrer: None,
            cookies: Some("session=supersecret".to_owned()),
            user_agent: None,
            filename: None,
            size: None,
            mime: None,
            ytdlp_format: Some("bestvideo+bestaudio/best".to_owned()),
        };
        let rendered = format!("{req:?}");
        assert!(!rendered.contains("supersecret"));
        assert!(rendered.contains("<redacted>"));

        let batch = HostRequest::AddBatch {
            items: vec![BatchAddItem {
                url: "https://example.com/a.zip".to_owned(),
                referrer: None,
                cookies: Some("auth=batchsecret".to_owned()),
                user_agent: None,
                filename: None,
                size: None,
                mime: None,
                ytdlp_format: None,
            }],
        };
        let batch_rendered = format!("{batch:?}");
        assert!(!batch_rendered.contains("batchsecret"));
        assert!(batch_rendered.contains("<redacted>"));
    }

    #[test]
    fn status_and_batch_responses_round_trip() {
        for resp in [
            HostResponse::status_stopped(),
            HostResponse::status(3, 1, Some(true)),
            HostResponse::batch_added(vec!["id-1".to_owned(), "id-2".to_owned()], None),
        ] {
            let mut wire = Vec::new();
            write_frame(&mut wire, &resp).expect("write frame");
            let payload = read_frame(&mut Cursor::new(&wire)).expect("read frame");
            let decoded: HostResponse = serde_json::from_slice(&payload).expect("decode");
            assert_eq!(decoded, resp);
        }
    }
}
