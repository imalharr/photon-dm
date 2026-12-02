import { useEffect, useId, useRef, useState } from "react";
import { ChevronDown, ChevronUp } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import type { SegmentSnapshot } from "../types";
import {
  canStreamTorrentVideo,
  displayName,
  formatBytes,
  formatSpeed,
  fullSavePath,
  isTorrentDownload,
  progressPercent,
  statusLabel,
} from "../utils/format";

const TRAY_HEIGHT_STORAGE_KEY = "photon.consoleHeight";
const DEFAULT_TRAY_HEIGHT = 272;
const MIN_TRAY_HEIGHT = 180;
const MAX_TRAY_HEIGHT = 520;

function readInitialTrayHeight(): number {
  try {
    const raw = window.localStorage.getItem(TRAY_HEIGHT_STORAGE_KEY);
    if (raw !== null) {
      const parsed = Number(raw);
      if (Number.isFinite(parsed)) {
        return Math.max(MIN_TRAY_HEIGHT, Math.min(MAX_TRAY_HEIGHT, Math.round(parsed)));
      }
    }
  } catch {
    // Ignore storage access errors
  }
  return DEFAULT_TRAY_HEIGHT;
}

function saveTrayHeight(height: number): void {
  try {
    window.localStorage.setItem(TRAY_HEIGHT_STORAGE_KEY, String(height));
  } catch {
    // Ignore storage access errors
  }
}

function getMaxTrayHeight(): number {
  if (
    typeof window === "undefined" ||
    !Number.isFinite(window.innerHeight) ||
    window.innerHeight <= 0
  ) {
    return MAX_TRAY_HEIGHT;
  }
  return Math.max(
    MIN_TRAY_HEIGHT,
    Math.min(MAX_TRAY_HEIGHT, Math.floor(window.innerHeight * 0.65)),
  );
}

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
  const gradId = useId();
  const wrapRef = useRef<HTMLDivElement>(null);
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);
  const width = 540;
  const height = 112;
  const pad = 6;

  if (samples.length < 2) {
    return (
      <div className="speed-curve-wrap">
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
      </div>
    );
  }

  const maxVal = Math.max(1, ...samples);
  const stepX = width / (samples.length - 1);
  const coords = samples.map((v, i) => {
    const safeV = Number.isFinite(v) && v > 0 ? v : 0;
    const x = i * stepX;
    const y = height - pad - (safeV / maxVal) * (height - pad * 2);
    return { x, y, v: safeV };
  });
  const points = coords.map((c) => `${c.x.toFixed(1)},${c.y.toFixed(1)}`).join(" ");
  const first = coords[0]!;
  const last = coords[coords.length - 1]!;
  const baselineY = height - 1;
  const areaPath = [
    `M ${first.x.toFixed(1)} ${baselineY}`,
    ...coords.map((c) => `L ${c.x.toFixed(1)} ${c.y.toFixed(1)}`),
    `L ${last.x.toFixed(1)} ${baselineY}`,
    "Z",
  ].join(" ");

  const activeHoverIndex =
    hoverIndex !== null && hoverIndex >= 0 && hoverIndex < coords.length
      ? hoverIndex
      : null;
  const hovered = activeHoverIndex !== null ? coords[activeHoverIndex] : null;

  const updateHoverFromClientX = (clientX: number) => {
    const el = wrapRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0) return;
    const ratio = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
    const idx = Math.round(ratio * (samples.length - 1));
    setHoverIndex(idx);
  };

  return (
    <div
      ref={wrapRef}
      className="speed-curve-wrap"
      onMouseMove={(e) => updateHoverFromClientX(e.clientX)}
      onPointerMove={(e) => updateHoverFromClientX(e.clientX)}
      onMouseLeave={() => setHoverIndex(null)}
      onPointerLeave={() => setHoverIndex(null)}
    >
      <svg
        className="tray-svg"
        viewBox={`0 0 ${width} ${height}`}
        preserveAspectRatio="none"
        aria-label="Live speed graph"
      >
        <defs>
          <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="var(--accent)" stopOpacity={0.24} />
            <stop offset="100%" stopColor="var(--accent)" stopOpacity={0} />
          </linearGradient>
        </defs>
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
        <path d={areaPath} fill={`url(#${gradId})`} />
        <polyline
          fill="none"
          stroke="var(--accent)"
          strokeWidth="1.8"
          strokeLinejoin="round"
          strokeLinecap="round"
          points={points}
        />
        {hovered && (
          <line
            x1={hovered.x}
            y1={0}
            x2={hovered.x}
            y2={baselineY}
            stroke="var(--text-muted)"
            strokeWidth="1"
            strokeDasharray="2 2"
          />
        )}
      </svg>

      <span
        className="speed-curve-dot"
        aria-hidden="true"
        style={{
          left: `${(last.x / width) * 100}%`,
          top: `${(last.y / height) * 100}%`,
        }}
      />

      {hovered && activeHoverIndex !== null && (
        <>
          <span
            className="speed-curve-hover-dot"
            aria-hidden="true"
            style={{
              left: `${(hovered.x / width) * 100}%`,
              top: `${(hovered.y / height) * 100}%`,
            }}
          />
          <div
            className="speed-curve-tooltip mono"
            data-testid="speed-hover-readout"
            style={{
              left: `${Math.max(12, Math.min(88, (hovered.x / width) * 100))}%`,
            }}
          >
            <span>{hovered.v > 0 ? formatSpeed(hovered.v) : "0 B/s"}</span>
            <span>
              {activeHoverIndex === samples.length - 1
                ? "now"
                : `${samples.length - 1 - activeHoverIndex}s ago`}
            </span>
          </div>
        </>
      )}
    </div>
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
                style={{ transform: `scaleX(${pct / 100})` }}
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
              style={{ transform: `scaleX(${slotFill / 100})` }}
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
  const bandwidthYield = useAppStore((s) => s.bandwidthYield);
  const consoleCollapsed = useAppStore((s) => s.consoleCollapsed);
  const toggleConsole = useAppStore((s) => s.toggleConsole);
  const setSettings = useAppStore((s) => s.setSettings);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);
  const pushToast = useAppStore((s) => s.pushToast);

  const [trayHeight, setTrayHeight] = useState<number>(() => readInitialTrayHeight());
  const trayHeightRef = useRef(trayHeight);
  trayHeightRef.current = trayHeight;
  const dragCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  const handleResizePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (typeof e.button === "number" && e.button !== 0) return;
    e.preventDefault();
    dragCleanupRef.current?.();

    const startY = e.clientY;
    const startHeight = trayHeightRef.current;

    const onMove = (moveEvent: PointerEvent) => {
      const delta = startY - moveEvent.clientY;
      const next = Math.max(
        MIN_TRAY_HEIGHT,
        Math.min(getMaxTrayHeight(), Math.round(startHeight + delta)),
      );
      trayHeightRef.current = next;
      setTrayHeight(next);
    };

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onEnd);
      window.removeEventListener("pointercancel", onEnd);
      dragCleanupRef.current = null;
    };

    const onEnd = () => {
      cleanup();
      saveTrayHeight(trayHeightRef.current);
    };

    dragCleanupRef.current = cleanup;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onEnd);
    window.addEventListener("pointercancel", onEnd);
  };

  const handleResizeKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "ArrowUp") {
      e.preventDefault();
      const next = Math.min(getMaxTrayHeight(), trayHeightRef.current + 16);
      trayHeightRef.current = next;
      setTrayHeight(next);
      saveTrayHeight(next);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      const next = Math.max(MIN_TRAY_HEIGHT, trayHeightRef.current - 16);
      trayHeightRef.current = next;
      setTrayHeight(next);
      saveTrayHeight(next);
    }
  };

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
          {bandwidthYield?.active && (
            <span
              className="yield-indicator"
              title={`Bandwidth yield active because ${bandwidthYield.trigger?.process_name ?? "foreground activity"} is running`}
            >
              <span>Yield active</span>
              <span className="mono">
                {formatSpeed(bandwidthYield.effective_limit_bps)}
              </span>
              {bandwidthYield.trigger && (
                <span className="yield-proc">{bandwidthYield.trigger.process_name}</span>
              )}
            </span>
          )}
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
      pushToast({ kind: "success", message: "Link copied to clipboard" });
    } catch (err) {
      pushToast({
        kind: "error",
        message:
          err instanceof Error ? err.message : "Failed to copy link to clipboard",
      });
    }
  };

  return (
    <footer
      className="console-tray"
      aria-label="Download inspector"
      style={{ height: `${trayHeight}px` }}
    >
      <div
        className="tray-resize-handle"
        role="separator"
        aria-orientation="horizontal"
        aria-label="Resize console tray"
        aria-valuemin={MIN_TRAY_HEIGHT}
        aria-valuemax={MAX_TRAY_HEIGHT}
        aria-valuenow={trayHeight}
        tabIndex={0}
        onPointerDown={handleResizePointerDown}
        onKeyDown={handleResizeKeyDown}
      >
        <span className="tray-resize-grip" aria-hidden="true" />
      </div>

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

          {dl.mirror_urls && dl.mirror_urls.length > 0 && (
            <>
              <dt>Mirrors</dt>
              <dd className="mono" title={dl.mirror_urls.join("\n")}>
                {dl.mirror_urls.length} alternate{" "}
                {dl.mirror_urls.length === 1 ? "mirror" : "mirrors"}
              </dd>
            </>
          )}

          {dl.ytdlp_format && (
            <>
              <dt>Media</dt>
              <dd className="mono" title={dl.ytdlp_format}>
                yt-dlp ({dl.ytdlp_format})
              </dd>
            </>
          )}
        </dl>
      </div>

      <div className="tray-center">
        <div className="tray-graph-box">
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
          {canStreamTorrentVideo(dl) && (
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

        {bandwidthYield?.active && (
          <div
            className="yield-indicator yield-indicator-block"
            title={`Saved speed cap (${bandwidthYield.saved_limit_bps > 0 ? formatSpeed(bandwidthYield.saved_limit_bps) : "unlimited"}) will restore automatically`}
          >
            <span>Yield active</span>
            <span className="mono">
              {formatSpeed(bandwidthYield.effective_limit_bps)}
            </span>
            {bandwidthYield.trigger && (
              <span className="yield-proc">{bandwidthYield.trigger.process_name}</span>
            )}
          </div>
        )}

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
