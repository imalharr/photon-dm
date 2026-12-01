import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import { CATEGORY_LABELS, type SegmentSnapshot } from "../types";
import {
  displayName,
  formatBytes,
  formatSpeed,
  fullSavePath,
  isTorrentDownload,
  progressPercent,
  statusLabel,
} from "../utils/format";

function SpeedSparkline({ samples }: { samples: number[] }) {
  const width = 300;
  const height = 56;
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
        strokeWidth="1.75"
        strokeLinejoin="round"
        strokeLinecap="round"
        points={points}
      />
    </svg>
  );
}

function SegmentBlocks({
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
  const isOk = status === "completed" || status === "verified";

  if (segments.length === 0) {
    const count = 12;
    const filled = (fallbackPercent / 100) * count;
    return (
      <div className="segment-blocks" aria-label="Segment progress map">
        {Array.from({ length: count }, (_, i) => {
          const pct = Math.max(0, Math.min(1, filled - i)) * 100;
          return (
            <div key={i} className="segment-block">
              <div
                className={`segment-block-fill ${isOk ? "seg-completed" : ""}`}
                style={{ width: `${pct}%` }}
              />
            </div>
          );
        })}
      </div>
    );
  }

  const total =
    totalSize && totalSize > 0
      ? totalSize
      : segments.reduce(
          (acc, s) => acc + (s.end !== null ? s.end - s.start + 1 : 1),
          0,
        );

  return (
    <div className="segment-blocks" aria-label="Per-segment progress map">
      {segments.map((seg) => {
        const segLen =
          seg.end !== null ? Math.max(1, seg.end - seg.start + 1) : 1;
        const pct = Math.min(100, (seg.bytes_done / segLen) * 100);
        const flexGrow = total > 0 ? segLen / total : 1 / segments.length;
        return (
          <div
            key={seg.id}
            className="segment-block"
            style={{ flexGrow }}
            title={`Segment ${seg.id + 1}: ${formatBytes(seg.bytes_done)} / ${formatBytes(segLen)} (${seg.state})`}
          >
            <div
              className={`segment-block-fill seg-${isOk ? "completed" : seg.state}`}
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
  const clearSelection = useAppStore((s) => s.clearSelection);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);

  if (selectedIds.length === 0) {
    return null;
  }

  const selectedId = selectedIds.length === 1 ? selectedIds[0] : null;
  const dl = selectedId ? downloads.find((d) => d.id === selectedId) : undefined;

  if (!dl) {
    return (
      <aside className="detail-panel" aria-label="Download details">
        <div className="detail-header-row">
          <h2 className="detail-title">{selectedIds.length} downloads selected</h2>
          <button
            type="button"
            className="esc-btn"
            onClick={clearSelection}
            title="Clear selection (Esc)"
          >
            Esc
          </button>
        </div>
        <p className="detail-caption">
          Use the toolbar actions above to pause, resume, cancel, or remove all
          selected items.
        </p>
      </aside>
    );
  }

  const metrics = metricsById[dl.id];
  const pct = progressPercent(dl);
  const savePath = fullSavePath(dl);
  const queueName = queues.find((q) => q.id === dl.queue_id)?.name ?? dl.queue_id;
  const currentSpeed = metrics?.speed_bps ?? 0;
  const peakSpeed =
    metrics && metrics.speed_history.length > 0
      ? Math.max(...metrics.speed_history)
      : 0;
  const isFinished =
    dl.status === "completed" ||
    dl.status === "verified" ||
    dl.status === "checksum_mismatch";
  const torrent = isTorrentDownload(dl);
  const connCount = metrics?.active_connections ?? 0;

  const copyUrl = async () => {
    try {
      await navigator.clipboard.writeText(dl.url);
    } catch {
      // Ignore in headless environments
    }
  };

  return (
    <aside className="detail-panel" aria-label="Download details">
      <div className="detail-body">
        <div className="detail-header">
          <div className="detail-header-row">
            <h2 className="detail-title" title={displayName(dl)}>
              {displayName(dl)}
            </h2>
            <button
              type="button"
              className="esc-btn"
              onClick={clearSelection}
              title="Close details (Esc)"
            >
              Esc
            </button>
          </div>
          <span className={`detail-status status-${dl.status}`}>
            {statusLabel(dl.status)} · {pct.toFixed(0)}%
          </span>
        </div>

        {dl.error && <div className="detail-error">{dl.error}</div>}

        <div className="detail-section">
          <span className="detail-label">
            {torrent ? `PEERS · ${connCount}` : `CONNECTIONS · ${connCount}`}
          </span>
          <SegmentBlocks
            segments={metrics?.segments ?? []}
            totalSize={dl.size}
            fallbackPercent={pct}
            status={dl.status}
          />
          <span className="detail-caption">
            {torrent
              ? "BitTorrent transfer verified piece by piece."
              : "Each block is the byte range one connection is filling."}
          </span>
        </div>

        <div className="detail-section">
          <span className="detail-label">SPEED · LAST 60 S</span>
          <SpeedSparkline samples={metrics?.speed_history ?? []} />
          <span className="detail-speed-summary">
            {formatSpeed(currentSpeed)} now · {formatSpeed(peakSpeed)} peak
          </span>
        </div>

        <dl className="detail-kv">
          <dt>Source</dt>
          <dd className="detail-mono" title={dl.url}>
            {dl.url}
          </dd>

          <dt>Save to</dt>
          <dd className="detail-mono" title={savePath}>
            {dl.dir}
            {dl.file_missing ? " (missing on disk)" : ""}
          </dd>

          <dt>Queue</dt>
          <dd>{queueName}</dd>

          <dt>Category</dt>
          <dd>{CATEGORY_LABELS[dl.category]}</dd>

          <dt>Checksum</dt>
          <dd className="detail-mono">
            {dl.checksum_actual ?? dl.checksum_expected ?? "None set"}
          </dd>
        </dl>
      </div>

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
          Open folder
        </button>
        <button type="button" className="btn" onClick={() => void copyUrl()}>
          Copy URL
        </button>
      </div>
    </aside>
  );
}
