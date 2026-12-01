//! Download segmentation planner.

use crate::probe::ProbeResult;

/// A single inclusive byte range `[start, end]` assigned to one worker task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentSpec {
    /// Zero-based segment identifier.
    pub id: usize,
    /// First byte offset (inclusive).
    pub start: u64,
    /// Last byte offset (inclusive).
    pub end: u64,
}

impl SegmentSpec {
    /// Total number of bytes in this segment.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    /// Always false for valid inclusive ranges, provided for Clippy completeness.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.start > self.end
    }
}

/// Execution strategy chosen for a download after probing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadPlan {
    /// Multi-connection ranged download split into contiguous segments.
    Segmented {
        /// Total file size in bytes.
        total_size: u64,
        /// Non-empty list of contiguous byte segments covering `0..total_size`.
        segments: Vec<SegmentSpec>,
    },
    /// Single-connection streaming download.
    Single {
        /// Known file size in bytes, if reported by the server.
        total_size: Option<u64>,
        /// Whether the server supports `Range: bytes=...` (used to resume on retry).
        accept_ranges: bool,
    },
}

/// Builds a [`DownloadPlan`] from probe metadata and engine settings.
#[must_use]
pub fn build_plan(
    probe: &ProbeResult,
    max_connections: usize,
    min_segment_size: u64,
) -> DownloadPlan {
    let min_seg = min_segment_size.max(1);
    let max_conn = max_connections.max(1);

    if let Some(total_size) = probe.content_length
        && probe.accept_ranges
        && max_conn > 1
        && total_size >= min_seg.saturating_mul(2)
    {
        let by_size = (total_size / min_seg) as usize;
        let count = max_conn.min(by_size);
        if count >= 2 {
            let segments = split_into_segments(total_size, count);
            return DownloadPlan::Segmented {
                total_size,
                segments,
            };
        }
    }

    DownloadPlan::Single {
        total_size: probe.content_length,
        accept_ranges: probe.accept_ranges,
    }
}

fn split_into_segments(total_size: u64, count: usize) -> Vec<SegmentSpec> {
    let count_u64 = count as u64;
    let base = total_size / count_u64;
    let rem = total_size % count_u64;

    let mut segments = Vec::with_capacity(count);
    let mut offset = 0u64;

    for id in 0..count {
        let len = base + u64::from((id as u64) < rem);
        let start = offset;
        let end = start + len - 1;
        segments.push(SegmentSpec { id, start, end });
        offset = end + 1;
    }

    segments
}

#[cfg(test)]
mod tests {
    use url::Url;

    use super::*;

    fn sample_probe(content_length: Option<u64>, accept_ranges: bool) -> ProbeResult {
        ProbeResult {
            final_url: Url::parse("https://example.com/file.bin").expect("valid test url"),
            content_length,
            accept_ranges,
            etag: None,
            last_modified: None,
            filename: "file.bin".to_owned(),
            content_type: None,
        }
    }

    #[test]
    fn splits_evenly_and_covers_entire_file() {
        let probe = sample_probe(Some(10_000_003), true);
        let plan = build_plan(&probe, 8, 1024 * 1024);

        let DownloadPlan::Segmented {
            total_size,
            segments,
        } = plan
        else {
            panic!("expected segmented plan");
        };
        assert_eq!(total_size, 10_000_003);
        assert_eq!(segments.len(), 8);
        assert_eq!(segments.first().expect("first").start, 0);
        assert_eq!(segments.last().expect("last").end, total_size - 1);

        let mut covered = 0u64;
        for pair in segments.windows(2) {
            assert_eq!(pair[0].end + 1, pair[1].start);
        }
        for seg in &segments {
            covered += seg.len();
        }
        assert_eq!(covered, total_size);
    }

    #[test]
    fn falls_back_when_too_small_or_no_ranges_or_unknown_size() {
        let small = sample_probe(Some(1024 * 1024), true);
        assert!(matches!(
            build_plan(&small, 8, 1024 * 1024),
            DownloadPlan::Single {
                total_size: Some(1_048_576),
                ..
            }
        ));

        let no_range = sample_probe(Some(20 * 1024 * 1024), false);
        assert!(matches!(
            build_plan(&no_range, 8, 1024 * 1024),
            DownloadPlan::Single {
                accept_ranges: false,
                ..
            }
        ));

        let unknown = sample_probe(None, true);
        assert!(matches!(
            build_plan(&unknown, 8, 1024 * 1024),
            DownloadPlan::Single {
                total_size: None,
                ..
            }
        ));
    }
}
