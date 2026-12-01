import { Copy, ExternalLink, FolderOpen, Pause, Play, RotateCcw } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import { CATEGORY_LABELS, type SegmentSnapshot } from "../types";
import {
  displayName,
  formatBytes,
  formatSpeed,
  formatTimestamp,
  fullSavePath,
  progressPercent,
  statusLabel,
} from "../utils/format";

function SpeedSparkline({ samples }: { samples: number[] }) {
  const width = 288;
  const height = 64;
  const pad = 4;

  if (samples.length < 2) {
    return (
      <svg
        className="speed-graph"
        viewBox={`0 0 ${width} ${height}`}
        aria-label="Live speed graph"
      >
        <line
          x1={pad}
          y1={height - pad}
          x2={width - pad}
          y2={height - pad}
          stroke="var(--border-subtle)"
          strokeWidth="1"
        />
      </svg>
    );
  }

  const maxVal = Math.max(1, ...samples);
  const stepX = (width - pad * 2) / (samples.length - 1);
  const points = samples
    .map((v, i) => {
      const x = pad + i * stepX;
      const y = height - pad - (v / maxVal) * (height - pad * 2);
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");

  return (
    <svg
      className="speed-graph"
      viewBox={`0 0 ${width} ${height}`}
      aria-label="Live speed graph"
    >
      <polyline
        fill="none"
        stroke="var(--accent)"
        strokeWidth="1.5"
        points={points}
      />
    </svg>
  );
}

function SegmentMap({
  segments,
  totalSize,
  fallbackPercent,
  status,
}: {
  segments: SegmentSnapshot[];
  totalSize: number | null;
  fallbackPercent: number;
  status: string;
}) {
  if (segments.length === 0) {
    return (
      <div className="segment-map" aria-label="Segment progress map">
        <div className="segment-slot" style={{ flex: 1 }}>
          <div
            className={`segment-slot-fill ${
              status === "completed" || status === "verified" ? "seg-completed" : ""
            }`}
            style={{ width: `${fallbackPercent}%` }}
          />
        </div>
      </div>
    );
  }

  const total =
    totalSize && totalSize > 0
      ? totalSize
      : segments.reduce((acc, s) => acc + (s.end !== null ? s.end - s.start + 1 : 1), 0);

  return (
    <div className="segment-map" aria-label="Per-segment progress map">
      {segments.map((seg) => {
        const segLen = seg.end !== null ? Math.max(1, seg.end - seg.start + 1) : 1;
        const pct = Math.min(100, (seg.bytes_done / segLen) * 100);
        const flexGrow = total > 0 ? segLen / total : 1 / segments.length;
        return (
          <div
            key={seg.id}
            className="segment-slot"
            style={{ flexGrow }}
            title={`Segment ${seg.id + 1}: ${formatBytes(seg.bytes_done)} / ${formatBytes(segLen)} (${seg.state})`}
          >
            <div
              className={`segment-slot-fill seg-${seg.state}`}
              style={{ width: `${pct}%` }}
            />
          </div>
        );
      })}
    </div>
  );
}

export function DetailPanel() {
  const downloads = useAppStore((s) => s.downloads);
  const selectedIds = useAppStore((s) => s.selectedIds);
  const metricsById = useAppStore((s) => s.metricsById);
  const queues = useAppStore((s) => s.queues);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);

  const selectedId = selectedIds.length === 1 ? selectedIds[0] : null;
  const dl = selectedId ? downloads.find((d) => d.id === selectedId) : undefined;

  if (!dl) {
    return (
      <aside className="detail-panel" aria-label="Download details">
        <div className="empty-state">
          {selectedIds.length > 1
            ? `${selectedIds.length} downloads selected`
            : "Select a download to inspect details"}
        </div>
      </aside>
    );
  }

  const metrics = metricsById[dl.id];
  const pct = progressPercent(dl);
  const savePath = fullSavePath(dl);
  const queueName = queues.find((q) => q.id === dl.queue_id)?.name ?? dl.queue_id;
  const peakSpeed =
    metrics && metrics.speed_history.length > 0
      ? Math.max(...metrics.speed_history)
      : 0;
  const isFinished =
    dl.status === "completed" ||
    dl.status === "verified" ||
    dl.status === "checksum_mismatch";

  const copyUrl = async () => {
    try {
      await navigator.clipboard.writeText(dl.url);
    } catch {
      // Fallback ignored in headless environments
    }
  };

  return (
    <aside className="detail-panel" aria-label="Download details">
      <div className="detail-header">
        <h2 className="detail-title" title={displayName(dl)}>
          {displayName(dl)}
        </h2>
        <span className={`status-text status-${dl.status}`}>
          {statusLabel(dl.status)} ({pct.toFixed(1)}%)
        </span>
      </div>

      {dl.error && <div className="detail-error">{dl.error}</div>}

      <div className="detail-actions">
        {(dl.status === "downloading" ||
          dl.status === "probing" ||
          dl.status === "queued") && (
          <button
            type="button"
            className="btn"
            onClick={() =>
              void api.pauseDownload(dl.id).catch((e) => setErrorBanner(String(e)))
            }
          >
            <Pause size={13} aria-hidden="true" />
            Pause
          </button>
        )}
        {(dl.status === "paused" ||
          dl.status === "failed" ||
          dl.status === "auth_required") && (
          <button
            type="button"
            className="btn"
            onClick={() =>
              void api.resumeDownload(dl.id).catch((e) => setErrorBanner(String(e)))
            }
          >
            <Play size={13} aria-hidden="true" />
            Resume
          </button>
        )}
        {(dl.status === "failed" ||
          dl.status === "cancelled" ||
          dl.status === "checksum_mismatch") && (
          <button
            type="button"
            className="btn"
            onClick={() =>
              void api.retryDownload(dl.id).catch((e) => setErrorBanner(String(e)))
            }
          >
            <RotateCcw size={13} aria-hidden="true" />
            Retry
          </button>
        )}
        {isFinished && !dl.file_missing && (
          <button
            type="button"
            className="btn"
            onClick={() =>
              void api.openFile(savePath).catch((e) => setErrorBanner(String(e)))
            }
          >
            <ExternalLink size={13} aria-hidden="true" />
            Open file
          </button>
        )}
        <button
          type="button"
          className="btn"
          onClick={() =>
            void api.openFolder(dl.dir).catch((e) => setErrorBanner(String(e)))
          }
        >
          <FolderOpen size={13} aria-hidden="true" />
          Open folder
        </button>
        <button type="button" className="btn" onClick={() => void copyUrl()}>
          <Copy size={13} aria-hidden="true" />
          Copy URL
        </button>
      </div>

      <div className="detail-section">
        <span className="detail-label">Segments</span>
        <SegmentMap
          segments={metrics?.segments ?? []}
          totalSize={dl.size}
          fallbackPercent={pct}
          status={dl.status}
        />
        <span className="detail-value detail-mono">
          {formatBytes(dl.bytes_done)} / {formatBytes(dl.size)}
        </span>
      </div>

      <div className="detail-section">
        <span className="detail-label">
          Speed ({formatSpeed(metrics?.speed_bps ?? 0)} | peak {formatSpeed(peakSpeed)})
        </span>
        <SpeedSparkline samples={metrics?.speed_history ?? []} />
      </div>

      <div className="detail-grid">
        <div className="detail-section">
          <span className="detail-label">Connections</span>
          <span className="detail-value detail-mono">
            {metrics?.active_connections ?? 0}
          </span>
        </div>
        <div className="detail-section">
          <span className="detail-label">Queue</span>
          <span className="detail-value">{queueName}</span>
        </div>
        <div className="detail-section">
          <span className="detail-label">Category</span>
          <span className="detail-value">{CATEGORY_LABELS[dl.category]}</span>
        </div>
        <div className="detail-section">
          <span className="detail-label">Added</span>
          <span className="detail-value detail-mono">
            {formatTimestamp(dl.created_at)}
          </span>
        </div>
      </div>

      <div className="detail-section">
        <span className="detail-label">URL</span>
        <span className="detail-value detail-mono">{dl.url}</span>
      </div>

      <div className="detail-section">
        <span className="detail-label">Save path</span>
        <span className="detail-value detail-mono">
          {savePath}
          {dl.file_missing ? " (missing on disk)" : ""}
        </span>
      </div>

      {(dl.checksum_expected || dl.checksum_actual) && (
        <div className="detail-section">
          <span className="detail-label">Checksum</span>
          {dl.checksum_expected && (
            <span className="detail-value detail-mono">
              Expected: {dl.checksum_expected}
            </span>
          )}
          {dl.checksum_actual && (
            <span className="detail-value detail-mono">
              Actual: {dl.checksum_actual}
            </span>
          )}
        </div>
      )}
    </aside>
  );
}
