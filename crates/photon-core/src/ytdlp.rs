//! External `yt-dlp` drop-in detection, media probing, and progress parsing.
//!
//! Photon never bundles `yt-dlp`. Users can install `yt-dlp` on `PATH` or point to an
//! external binary in Settings.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::error::CoreError;

/// Prefix emitted by `--progress-template` for structured progress parsing.
pub const PROGRESS_PREFIX: &str = "PHOTON_PROGRESS ";

/// Prefix emitted by `--print after_move:...` to capture the final output file path.
pub const FILEPATH_PREFIX: &str = "PHOTON_FILE ";

/// Default format selector when none is explicitly chosen.
pub const DEFAULT_YTDLP_FORMAT: &str = "bestvideo+bestaudio/best";

/// Detection status of an external `yt-dlp` binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YtdlpStatus {
    /// Whether a working `yt-dlp` binary was found.
    pub available: bool,
    /// Resolved executable path, if found.
    pub resolved_path: Option<String>,
    /// Reported version string from `yt-dlp --version`, if runnable.
    pub version: Option<String>,
}

/// Selectable media format option returned by [`probe_media`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFormat {
    /// `yt-dlp` `-f` format selector (e.g. `"bestvideo+bestaudio/best"`, `"bestaudio/best"`, or `"137+140"`).
    pub format_id: String,
    /// Human-readable label shown in the Add Download dialog.
    pub label: String,
    /// Container extension (e.g. `"mp4"`, `"webm"`, `"m4a"`, `"auto"`).
    pub ext: String,
    /// Resolution string such as `"1920x1080"` or `"1080p"`, if video.
    pub resolution: Option<String>,
    /// Approximate file size in bytes, if reported.
    pub filesize: Option<u64>,
    /// Whether this option extracts audio only.
    pub audio_only: bool,
}

/// Probed media metadata returned by `yt-dlp --dump-single-json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaProbeInfo {
    /// Original media URL.
    pub url: String,
    /// Media title.
    pub title: String,
    /// Channel or uploader name, if reported.
    pub uploader: Option<String>,
    /// Duration in seconds, if reported.
    pub duration_secs: Option<u64>,
    /// Available quality presets and formats.
    pub formats: Vec<MediaFormat>,
}

/// Parsed progress line from a running `yt-dlp` process.
#[derive(Debug, Clone, PartialEq)]
pub struct YtdlpProgress {
    /// Bytes downloaded so far.
    pub downloaded_bytes: u64,
    /// Exact or estimated total bytes, if reported.
    pub total_bytes: Option<u64>,
    /// Instantaneous speed in bytes/sec, if reported.
    pub speed_bps: f64,
    /// Status string (`downloading`, `finished`, etc.).
    pub status: String,
}

/// Resolves the `yt-dlp` binary path from an optional user override or the system `PATH`.
#[must_use]
pub fn resolve_ytdlp_binary(configured_path: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = configured_path.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(custom);
        return is_executable_file(&path).then_some(path);
    }

    let bin_name = ytdlp_binary_name();
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin_name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn ytdlp_binary_name() -> &'static str {
    "yt-dlp.exe"
}

#[cfg(not(target_os = "windows"))]
fn ytdlp_binary_name() -> &'static str {
    "yt-dlp"
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Detects whether `yt-dlp` is available and queries its version.
pub async fn detect_ytdlp(configured_path: Option<&str>) -> YtdlpStatus {
    let Some(bin) = resolve_ytdlp_binary(configured_path) else {
        return YtdlpStatus {
            available: false,
            resolved_path: None,
            version: None,
        };
    };

    let output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(&bin).arg("--version").output(),
    )
    .await;

    match output {
        Ok(Ok(out)) if out.status.success() => {
            let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            YtdlpStatus {
                available: true,
                resolved_path: Some(bin.to_string_lossy().into_owned()),
                version: (!version.is_empty()).then_some(version),
            }
        }
        _ => YtdlpStatus {
            available: false,
            resolved_path: Some(bin.to_string_lossy().into_owned()),
            version: None,
        },
    }
}

/// Validates that `url` is a safe `http://` or `https://` URL before passing to `yt-dlp`.
pub fn validate_media_url(raw_url: &str) -> Result<String, CoreError> {
    let trimmed = raw_url.trim();
    let parsed = url::Url::parse(trimmed)
        .map_err(|err| CoreError::InvalidArgument(format!("invalid URL '{trimmed}': {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(CoreError::InvalidArgument(format!(
            "unsupported URL scheme '{}' for media probe",
            parsed.scheme()
        )));
    }
    Ok(trimmed.to_owned())
}

/// Probes a media URL using `yt-dlp --dump-single-json --no-playlist`.
pub async fn probe_media(
    configured_path: Option<&str>,
    raw_url: &str,
) -> Result<MediaProbeInfo, CoreError> {
    let url = validate_media_url(raw_url)?;
    let bin = resolve_ytdlp_binary(configured_path).ok_or_else(|| {
        CoreError::InvalidState(
            "yt-dlp binary not found on PATH or in Settings; install yt-dlp to probe media URLs"
                .to_owned(),
        )
    })?;

    let output = tokio::time::timeout(
        Duration::from_secs(30),
        Command::new(&bin)
            .args(["--dump-single-json", "--no-playlist", "--no-warnings", "--"])
            .arg(&url)
            .output(),
    )
    .await
    .map_err(|_| CoreError::InvalidState("yt-dlp media probe timed out after 30s".to_owned()))?
    .map_err(|err| CoreError::InvalidState(format!("failed to run yt-dlp: {err}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(CoreError::InvalidState(format!(
            "yt-dlp probe failed: {detail}"
        )));
    }

    parse_media_probe_json(&url, &output.stdout)
}

/// Parses raw JSON stdout from `yt-dlp --dump-single-json` into [`MediaProbeInfo`].
pub fn parse_media_probe_json(url: &str, json_bytes: &[u8]) -> Result<MediaProbeInfo, CoreError> {
    let value: serde_json::Value = serde_json::from_slice(json_bytes)
        .map_err(|err| CoreError::InvalidState(format!("invalid yt-dlp JSON output: {err}")))?;

    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled media")
        .to_owned();

    let uploader = value
        .get("uploader")
        .or_else(|| value.get("channel"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let duration_secs = value
        .get("duration")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)));

    // Always lead with reliable adaptive presets.
    let mut formats = vec![
        MediaFormat {
            format_id: DEFAULT_YTDLP_FORMAT.to_owned(),
            label: "Best quality (video + audio)".to_owned(),
            ext: "auto".to_owned(),
            resolution: None,
            filesize: None,
            audio_only: false,
        },
        MediaFormat {
            format_id: "bestvideo[height<=1080]+bestaudio/best[height<=1080]".to_owned(),
            label: "1080p max (video + audio)".to_owned(),
            ext: "auto".to_owned(),
            resolution: Some("1080p".to_owned()),
            filesize: None,
            audio_only: false,
        },
        MediaFormat {
            format_id: "bestvideo[height<=720]+bestaudio/best[height<=720]".to_owned(),
            label: "720p max (video + audio)".to_owned(),
            ext: "auto".to_owned(),
            resolution: Some("720p".to_owned()),
            filesize: None,
            audio_only: false,
        },
        MediaFormat {
            format_id: "bestaudio/best".to_owned(),
            label: "Audio only (best)".to_owned(),
            ext: "audio".to_owned(),
            resolution: None,
            filesize: None,
            audio_only: true,
        },
    ];

    // Append concrete formats discovered by yt-dlp (highest resolutions first, then audio-only).
    let mut concrete_video: Vec<(u64, MediaFormat)> = Vec::new();
    let mut concrete_audio: Vec<(u64, MediaFormat)> = Vec::new();

    if let Some(raw_formats) = value.get("formats").and_then(serde_json::Value::as_array) {
        for item in raw_formats {
            let Some(format_id) = item
                .get("format_id")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let ext = item
                .get("ext")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("bin")
                .to_owned();
            let vcodec = item
                .get("vcodec")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("none");
            let acodec = item
                .get("acodec")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("none");

            // Skip storyboard/image-only entries.
            if vcodec == "none" && acodec == "none" {
                continue;
            }
            if ext == "mhtml" {
                continue;
            }

            let height = item.get("height").and_then(serde_json::Value::as_u64);
            let width = item.get("width").and_then(serde_json::Value::as_u64);
            let filesize = item
                .get("filesize")
                .or_else(|| item.get("filesize_approx"))
                .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)));
            let abr = item
                .get("abr")
                .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)));

            let audio_only = vcodec == "none" && acodec != "none";
            if audio_only {
                let rate_label = abr.map_or_else(String::new, |k| format!(" {k} kbps"));
                concrete_audio.push((
                    abr.unwrap_or(0),
                    MediaFormat {
                        format_id: format_id.to_owned(),
                        label: format!("Audio {ext}{rate_label} ({format_id})"),
                        ext,
                        resolution: None,
                        filesize,
                        audio_only: true,
                    },
                ));
            } else if let Some(h) = height {
                let res = match width {
                    Some(w) => format!("{w}x{h}"),
                    None => format!("{h}p"),
                };
                let selector = if acodec == "none" {
                    format!("{format_id}+bestaudio/best")
                } else {
                    format_id.to_owned()
                };
                concrete_video.push((
                    h,
                    MediaFormat {
                        format_id: selector,
                        label: format!("{h}p {ext} ({format_id})"),
                        ext,
                        resolution: Some(res),
                        filesize,
                        audio_only: false,
                    },
                ));
            }
        }
    }

    concrete_video.sort_by_key(|a| std::cmp::Reverse(a.0));
    concrete_audio.sort_by_key(|a| std::cmp::Reverse(a.0));

    // Keep top 8 concrete video formats and top 4 audio-only formats to avoid huge menus.
    for (_, fmt) in concrete_video.into_iter().take(8) {
        if !formats.iter().any(|f| f.format_id == fmt.format_id) {
            formats.push(fmt);
        }
    }
    for (_, fmt) in concrete_audio.into_iter().take(4) {
        if !formats.iter().any(|f| f.format_id == fmt.format_id) {
            formats.push(fmt);
        }
    }

    Ok(MediaProbeInfo {
        url: url.to_owned(),
        title,
        uploader,
        duration_secs,
        formats,
    })
}

/// Parses a structured `PHOTON_PROGRESS ...` line emitted by `yt-dlp`.
#[must_use]
pub fn parse_progress_line(line: &str) -> Option<YtdlpProgress> {
    let rest = line.trim().strip_prefix(PROGRESS_PREFIX)?;
    let mut parts = rest.split('|');
    let dl_str = parts.next()?.trim();
    let total_str = parts.next()?.trim();
    let est_str = parts.next()?.trim();
    let speed_str = parts.next()?.trim();
    let status = parts.next().unwrap_or("downloading").trim().to_owned();

    let downloaded_bytes = parse_opt_u64(dl_str).unwrap_or(0);
    let total_bytes = parse_opt_u64(total_str).or_else(|| parse_opt_u64(est_str));
    let speed_bps = parse_opt_f64(speed_str).unwrap_or(0.0);

    Some(YtdlpProgress {
        downloaded_bytes,
        total_bytes,
        speed_bps,
        status,
    })
}

/// Parses a `PHOTON_FILE <filepath>` line emitted after `yt-dlp` finishes muxing/moving.
#[must_use]
pub fn parse_filepath_line(line: &str) -> Option<PathBuf> {
    let rest = line.trim().strip_prefix(FILEPATH_PREFIX)?.trim();
    if rest.is_empty() || rest == "NA" {
        return None;
    }
    Some(PathBuf::from(rest))
}

fn parse_opt_u64(raw: &str) -> Option<u64> {
    if raw.is_empty() || raw.eq_ignore_ascii_case("na") || raw.eq_ignore_ascii_case("none") {
        return None;
    }
    raw.parse::<u64>().ok().or_else(|| {
        raw.parse::<f64>()
            .ok()
            .filter(|f| *f >= 0.0)
            .map(|f| f as u64)
    })
}

fn parse_opt_f64(raw: &str) -> Option<f64> {
    if raw.is_empty() || raw.eq_ignore_ascii_case("na") || raw.eq_ignore_ascii_case("none") {
        return None;
    }
    raw.parse::<f64>()
        .ok()
        .filter(|f| f.is_finite() && *f >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_media_probe_json_with_presets_and_formats() {
        let raw = br#"{
            "title": "Rust Conf Keynote",
            "uploader": "Rust Foundation",
            "duration": 1820.5,
            "formats": [
                {"format_id": "251", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 160, "filesize": 12000000},
                {"format_id": "137", "ext": "mp4", "vcodec": "avc1", "acodec": "none", "width": 1920, "height": 1080, "filesize": 80000000},
                {"format_id": "22", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "width": 1280, "height": 720, "filesize": 40000000},
                {"format_id": "sb0", "ext": "mhtml", "vcodec": "none", "acodec": "none"}
            ]
        }"#;

        let info = parse_media_probe_json("https://example.com/watch?v=1", raw).expect("parse");
        assert_eq!(info.title, "Rust Conf Keynote");
        assert_eq!(info.uploader.as_deref(), Some("Rust Foundation"));
        assert_eq!(info.duration_secs, Some(1820));
        assert!(info.formats.len() >= 7);
        assert_eq!(info.formats[0].format_id, DEFAULT_YTDLP_FORMAT);
        assert!(
            info.formats
                .iter()
                .any(|f| f.format_id == "bestaudio/best" && f.audio_only)
        );
        assert!(
            info.formats
                .iter()
                .any(|f| f.format_id == "137+bestaudio/best")
        );
        assert!(
            info.formats
                .iter()
                .any(|f| f.format_id == "251" && f.audio_only)
        );
        assert!(!info.formats.iter().any(|f| f.ext == "mhtml"));
    }

    #[test]
    fn parses_progress_and_filepath_lines() {
        let p = parse_progress_line("PHOTON_PROGRESS 524288|1048576|NA|262144.5|downloading")
            .expect("progress");
        assert_eq!(p.downloaded_bytes, 524_288);
        assert_eq!(p.total_bytes, Some(1_048_576));
        assert!((p.speed_bps - 262_144.5).abs() < 0.01);
        assert_eq!(p.status, "downloading");

        let p_est = parse_progress_line("PHOTON_PROGRESS 100|NA|5000|NA|downloading")
            .expect("estimated progress");
        assert_eq!(p_est.total_bytes, Some(5000));
        assert_eq!(p_est.speed_bps, 0.0);

        assert_eq!(
            parse_filepath_line("PHOTON_FILE /tmp/Video.mp4"),
            Some(PathBuf::from("/tmp/Video.mp4"))
        );
        assert_eq!(parse_filepath_line("PHOTON_FILE NA"), None);
    }

    #[test]
    fn validates_media_url_scheme() {
        assert!(validate_media_url("https://youtu.be/abc").is_ok());
        assert!(validate_media_url("file:///etc/passwd").is_err());
        assert!(validate_media_url("--exec=evil").is_err());
    }
}
