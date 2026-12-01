import { ChevronDown, ChevronUp } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import type { SegmentSnapshot } from "../types";
import {
  displayName,
  formatBytes,
  formatSpeed,
  fullSavePath,
  isTorrentDownload,
  progressPercent,
  statusLabel,
} from "../utils/format";

const SPEED_PRESETS: { label: string; bytesPerSec: number }[] = [
  { label: "Unlimited", bytesPerSec: 0 },
  { label: "512 KiB/s", bytesPerSec: 512 * 1024 },
  { label: "1 MiB/s", bytesPerSec: 1024 * 1024 },
  { label: "2 MiB/s", bytesPerSec: 2 * 1024 * 1024 },
  { label: "5 MiB/s", bytesPerSec: 5 * 1024 * 1024 },
  { label: "10 MiB/s", bytesPerSec: 10 * 1024 * 1024 },
  { label: "25 MiB/s", bytesPerSec: 25 * 1024 * 1024 },
  { label: "50 MiB/s", bytesPerSec: 50 * 1024 * 1024 },
];

function SpeedCurve({ samples }: { samples: number[] }) {
  const width = 540;
  const height = 112;
  const pad = 6;

  if (samples.length < 2) {
    return (
      <svg
        className="tray-svg"
        viewBox={`0 0 ${width} ${height}`}
        preserveAspectRatio="none"
        aria-label="Live speed graph"
      >
        <line
          x1={0}
          y1={height - 1}
          x2={width}
          y2={height - 1}
          stroke="var(--border-subtle)"
          strokeWidth="1"
        />
      </svg>
    );
  }

  const maxVal = Math.max(1, ...samples);
  const stepX = width / (samples.length - 1);
  const points = samples
    .map((v, i) => {
      const x = i * stepX;
      const y = height - pad - (v / maxVal) * (height - pad * 2);
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");

  return (
    <svg
      className="tray-svg"
      viewBox={`0 0 ${width} ${height}`}
      preserveAspectRatio="none"
      aria-label="Live speed graph"
    >
      <line
        x1={0}
        y1={height - 1}
        x2={width}
        y2={height - 1}
        stroke="var(--border-subtle)"
        strokeWidth="1"
      />
      <line
        x1={0}
        y1={Math.round(height / 2)}
        x2={width}
        y2={Math.round(height / 2)}
        stroke="var(--border-subtle)"
        strokeWidth="1"
        strokeDasharray="3 4"
      />
      <polyline
        fill="none"
        stroke="var(--accent)"
        strokeWidth="1.8"
        strokeLinejoin="round"
        strokeLinecap="round"
        points={points}
      />
    </svg>
  );
}

function SegmentedStatusBar({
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
  const isErr = status === "failed" || status === "checksum_mismatch";

  if (segments.length > 0) {
    const total =
      totalSize && totalSize > 0
        ? totalSize
        : segments.reduce(
            (acc, s) => acc + (s.end !== null ? s.end - s.start + 1 : 1),
            0,
          );
    return (
      <div className="seg-bar-flex" aria-label="Per-segment progress map">
        {segments.map((seg) => {
          const segLen =
            seg.end !== null ? Math.max(1, seg.end - seg.start + 1) : 1;
          const pct = Math.min(100, (seg.bytes_done / segLen) * 100);
          const flexGrow = total > 0 ? segLen / total : 1 / segments.length;
          return (
            <div
              key={seg.id}
              className="seg-cell"
              style={{ flexGrow }}
              title={`Segment ${seg.id + 1}: ${formatBytes(seg.bytes_done)} / ${formatBytes(segLen)}`}
            >
              <i
                className={isOk ? "ok" : isErr ? "err" : ""}
                style={{ width: `${pct}%` }}
              />
            </div>
          );
        })}
      </div>
    );
  }

  const slotCount = 16;
  const filledUnits = (fallbackPercent / 100) * slotCount;
  return (
    <div className="seg-bar-grid" aria-label="Segment progress map">
      {Array.from({ length: slotCount }, (_, i) => {
        const slotFill = Math.max(0, Math.min(1, filledUnits - i)) * 100;
        return (
          <div key={i} className="seg-cell">
            <i
              className={isOk ? "ok" : isErr ? "err" : ""}
              style={{ width: `${slotFill}%` }}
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
  const settings = useAppStore((s) => s.settings);
  const consoleCollapsed = useAppStore((s) => s.consoleCollapsed);
  const toggleConsole = useAppStore((s) => s.toggleConsole);
  const setSettings = useAppStore((s) => s.setSettings);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);

  const selectedId = selectedIds.length === 1 ? selectedIds[0] : null;
  const dl = selectedId ? downloads.find((d) => d.id === selectedId) : undefined;

  const activeDownloads = downloads.filter(
    (d) => d.status === "downloading" || d.status === "probing",
  );
  const totalSpeed = activeDownloads.reduce(
    (sum, d) => sum + (metricsById[d.id]?.speed_bps ?? 0),
    0,
  );
  const currentLimit = settings?.global_speed_limit ?? 0;
  const hasPresetMatch = SPEED_PRESETS.some((p) => p.bytesPerSec === currentLimit);

  const handleSpeedLimitChange = async (value: string) => {
    const bps = Number(value);
    if (!Number.isFinite(bps) || bps < 0) return;
    try {
      await api.setGlobalSpeedLimit(bps);
      if (settings) {
        setSettings({ ...settings, global_speed_limit: bps });
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  if (!dl || consoleCollapsed) {
    return (
      <footer className="console-slim" aria-label="Transfer status bar">
        <div className="console-slim-left">
          <span className="mono">
            {activeDownloads.length} active
          </span>
          <span className="console-slim-sep">/</span>
          <span className="mono">
            {totalSpeed > 0 ? formatSpeed(totalSpeed) : "Idle"}
          </span>
          {dl && (
            <button
              type="button"
              className="btn-inline"
              onClick={toggleConsole}
            >
              <ChevronUp size={13} aria-hidden="true" />
              Show inspector ({displayName(dl)})
            </button>
          )}
        </div>

        <label className="tray-cap-inline">
          <span>Speed cap</span>
          <select
            aria-label="Global speed limit"
            value={String(currentLimit)}
            onChange={(e) => void handleSpeedLimitChange(e.target.value)}
          >
            {!hasPresetMatch && (
              <option value={String(currentLimit)}>
                {Math.round(currentLimit / 1024)} KiB/s
              </option>
            )}
            {SPEED_PRESETS.map((p) => (
              <option key={p.bytesPerSec} value={String(p.bytesPerSec)}>
                {p.label}
              </option>
            ))}
          </select>
        </label>
      </footer>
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
  const isOk = dl.status === "completed" || dl.status === "verified";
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
    <footer className="console-tray" aria-label="Download inspector">
      <div className="tray-left">
        <div className="tray-title-row">
          <h2 className="tray-title" title={displayName(dl)}>
            {displayName(dl)}
          </h2>
          <button
            type="button"
            className="btn-icon-quiet"
            onClick={toggleConsole}
            title="Collapse console"
            aria-label="Collapse console"
          >
            <ChevronDown size={14} aria-hidden="true" />
          </button>
        </div>

        <div className={`tray-subtitle mono ${isOk ? "ok" : ""}`}>
          {statusLabel(dl.status)}, {pct.toFixed(1)}% — {formatBytes(dl.bytes_done)}{" "}
          {dl.size !== null ? `of ${formatBytes(dl.size)}` : ""}
        </div>

        <dl className="tray-kv">
          <dt>Source</dt>
          <dd className="mono" title={dl.url}>
            {dl.url}
          </dd>

          <dt>Save to</dt>
          <dd className="mono" title={savePath}>
            {dl.dir}
            {dl.file_missing ? " (missing on disk)" : ""}
          </dd>

          <dt>Queue</dt>
          <dd>{queueName}</dd>

          <dt>Checksum</dt>
          <dd className="mono">
            {dl.checksum_actual ?? dl.checksum_expected ?? "None set"}
          </dd>
        </dl>
      </div>

      <div className="tray-center">
        <div>
          <div className="tray-graph-head">
            <span>Speed, last 60 seconds</span>
            <span className="tray-graph-peak mono">
              {currentSpeed > 0 ? formatSpeed(currentSpeed) : "Idle"} now /{" "}
              {peakSpeed > 0 ? formatSpeed(peakSpeed) : "—"} peak
            </span>
          </div>
          <SpeedCurve samples={metrics?.speed_history ?? []} />
        </div>

        <div className="seg-bar-wrap">
          <div className="seg-bar-head">
            <span>
              {torrent
                ? `Torrent piece map (${connCount} ${connCount === 1 ? "peer" : "peers"})`
                : `Connection segments (${connCount} active)`}
            </span>
            <span className="mono">
              {(metrics?.segments.length ?? 0) > 0
                ? `${metrics?.segments.length} lanes`
                : "16 lanes"}
            </span>
          </div>
          <SegmentedStatusBar
            segments={metrics?.segments ?? []}
            totalSize={dl.size}
            fallbackPercent={pct}
            status={dl.status}
          />
        </div>
      </div>

      <div className="tray-actions">
        <div className="tray-btn-stack">
          {(dl.status === "downloading" ||
            dl.status === "probing" ||
            dl.status === "queued") && (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() =>
                void api.pauseDownload(dl.id).catch((e) => setErrorBanner(String(e)))
              }
            >
              Pause transfer
            </button>
          )}
          {(dl.status === "paused" ||
            dl.status === "failed" ||
            dl.status === "auth_required") && (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() =>
                void api.resumeDownload(dl.id).catch((e) => setErrorBanner(String(e)))
              }
            >
              Resume transfer
            </button>
          )}
          {isFinished && !dl.file_missing && (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() =>
                void api.openFile(savePath).catch((e) => setErrorBanner(String(e)))
              }
            >
              Open file
            </button>
          )}
          {torrent && (dl.status === "downloading" || dl.status === "completed") && (
            <button
              type="button"
              className="btn"
              onClick={() =>
                void api
                  .streamTorrentVideo(dl.id)
                  .catch((e) => setErrorBanner(String(e)))
              }
            >
              Stream video
            </button>
          )}
          <div className="tray-btn-row">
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
              Copy link
            </button>
          </div>
        </div>

        <label className="tray-cap">
          <span>Speed cap</span>
          <select
            aria-label="Global speed limit"
            value={String(currentLimit)}
            onChange={(e) => void handleSpeedLimitChange(e.target.value)}
          >
            {!hasPresetMatch && (
              <option value={String(currentLimit)}>
                {Math.round(currentLimit / 1024)} KiB/s
              </option>
            )}
            {SPEED_PRESETS.map((p) => (
              <option key={p.bytesPerSec} value={String(p.bytesPerSec)}>
                {p.label}
              </option>
            ))}
          </select>
        </label>
      </div>
    </footer>
  );
}
