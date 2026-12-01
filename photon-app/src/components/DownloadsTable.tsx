import { useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowDown,
  ArrowUp,
  Copy,
  ExternalLink,
  FolderOpen,
  Pause,
  Play,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import type {
  DownloadRecord,
  SegmentSnapshot,
  SidebarFilter,
  SortColumn,
} from "../types";
import {
  displayName,
  formatBytes,
  formatEta,
  formatSpeed,
  formatTimestamp,
  fullSavePath,
  isTorrentDownload,
  progressPercent,
  statusLabel,
} from "../utils/format";

const SORT_COLUMNS: { id: SortColumn; label: string }[] = [
  { id: "name", label: "Name" },
  { id: "size", label: "Size" },
  { id: "progress", label: "Progress" },
  { id: "speed", label: "Speed" },
  { id: "eta", label: "ETA" },
  { id: "status", label: "Status" },
  { id: "added", label: "Added" },
];

const ROW_HEIGHT = 76;

function matchesFilter(dl: DownloadRecord, filter: SidebarFilter): boolean {
  if (filter.kind === "queue") return dl.queue_id === filter.queueId;
  if (filter.kind === "category") return dl.category === filter.category;
  switch (filter.value) {
    case "all":
      return true;
    case "downloading":
      return dl.status === "downloading" || dl.status === "probing";
    case "queued":
      return dl.status === "queued" || dl.status === "paused";
    case "completed":
      return dl.status === "completed" || dl.status === "verified";
    case "failed":
      return (
        dl.status === "failed" ||
        dl.status === "checksum_mismatch" ||
        dl.status === "auth_required" ||
        dl.status === "cancelled"
      );
  }
}

function RowSegmentStrip({
  segments,
  totalSize,
  pct,
  status,
}: {
  segments: SegmentSnapshot[];
  totalSize: number | null;
  pct: number;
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
      <div className="row-seg-strip" aria-hidden="true">
        {segments.map((seg) => {
          const segLen =
            seg.end !== null ? Math.max(1, seg.end - seg.start + 1) : 1;
          const segPct = Math.min(100, (seg.bytes_done / segLen) * 100);
          const flexGrow = total > 0 ? segLen / total : 1 / segments.length;
          return (
            <div key={seg.id} className="row-seg-slot" style={{ flexGrow }}>
              <div
                className={`row-seg-fill ${isOk ? "is-ok" : isErr ? "is-err" : ""}`}
                style={{ width: `${segPct}%` }}
              />
            </div>
          );
        })}
      </div>
    );
  }

  const slotCount = 8;
  const filledUnits = (pct / 100) * slotCount;
  return (
    <div className="row-seg-strip" aria-hidden="true">
      {Array.from({ length: slotCount }, (_, i) => {
        const slotFill = Math.max(0, Math.min(1, filledUnits - i)) * 100;
        return (
          <div key={i} className="row-seg-slot" style={{ flex: 1 }}>
            <div
              className={`row-seg-fill ${isOk ? "is-ok" : isErr ? "is-err" : ""}`}
              style={{ width: `${slotFill}%` }}
            />
          </div>
        );
      })}
    </div>
  );
}

interface ContextMenuState {
  x: number;
  y: number;
  record: DownloadRecord;
}

export function DownloadsTable() {
  const downloads = useAppStore((s) => s.downloads);
  const metricsById = useAppStore((s) => s.metricsById);
  const queues = useAppStore((s) => s.queues);
  const filter = useAppStore((s) => s.filter);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const sortColumn = useAppStore((s) => s.sortColumn);
  const sortDirection = useAppStore((s) => s.sortDirection);
  const selectedIds = useAppStore((s) => s.selectedIds);
  const toggleSort = useAppStore((s) => s.toggleSort);
  const selectRow = useAppStore((s) => s.selectRow);
  const openAddDialog = useAppStore((s) => s.openAddDialog);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);

  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null);
  const scrollContainerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!contextMenu) return;
    const close = () => setContextMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setContextMenu(null);
    };
    window.addEventListener("click", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [contextMenu]);

  const rows = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const filtered = downloads.filter((dl) => {
      if (!matchesFilter(dl, filter)) return false;
      if (!q) return true;
      const name = displayName(dl).toLowerCase();
      return name.includes(q) || dl.url.toLowerCase().includes(q);
    });

    const dir = sortDirection === "asc" ? 1 : -1;
    return [...filtered].sort((a, b) => {
      switch (sortColumn) {
        case "name":
          return displayName(a).localeCompare(displayName(b)) * dir;
        case "size":
          return ((a.size ?? -1) - (b.size ?? -1)) * dir;
        case "progress":
          return (progressPercent(a) - progressPercent(b)) * dir;
        case "speed": {
          const sa = metricsById[a.id]?.speed_bps ?? 0;
          const sb = metricsById[b.id]?.speed_bps ?? 0;
          return (sa - sb) * dir;
        }
        case "eta": {
          const etaVal = (d: DownloadRecord) => {
            const spd = metricsById[d.id]?.speed_bps ?? 0;
            if (!d.size || spd <= 0 || d.bytes_done >= d.size)
              return Number.MAX_SAFE_INTEGER;
            return (d.size - d.bytes_done) / spd;
          };
          return (etaVal(a) - etaVal(b)) * dir;
        }
        case "status":
          return statusLabel(a.status).localeCompare(statusLabel(b.status)) * dir;
        case "added":
          return (a.created_at - b.created_at) * dir;
      }
    });
  }, [downloads, filter, searchQuery, sortColumn, sortDirection, metricsById]);

  const visibleIds = useMemo(() => rows.map((r) => r.id), [rows]);

  const rowVirtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollContainerRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
    initialRect: { width: 1000, height: 600 },
  });

  const runAction = async (fn: () => Promise<void>) => {
    try {
      await fn();
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const openContextMenu = (e: React.MouseEvent, record: DownloadRecord) => {
    e.preventDefault();
    if (!selectedIds.includes(record.id)) {
      selectRow(record.id, visibleIds, { shift: false, ctrl: false });
    }
    const maxX = Math.max(8, window.innerWidth - 210);
    const maxY = Math.max(8, window.innerHeight - 320);
    setContextMenu({
      x: Math.min(e.clientX, maxX),
      y: Math.min(e.clientY, maxY),
      record,
    });
  };

  const contextTargets = contextMenu
    ? selectedIds.includes(contextMenu.record.id)
      ? rows.filter((r) => selectedIds.includes(r.id))
      : [contextMenu.record]
    : [];

  const queueNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const q of queues) map.set(q.id, q.name);
    return map;
  }, [queues]);

  const buildMetaLine = (dl: DownloadRecord): string => {
    const metrics = metricsById[dl.id];
    const speed = metrics?.speed_bps ?? 0;
    const conns = metrics?.active_connections ?? 0;
    const torrent = isTorrentDownload(dl);
    const qName = queueNameById.get(dl.queue_id) ?? "Default";

    if (dl.status === "downloading" || dl.status === "probing") {
      const parts: string[] = [];
      if (dl.size !== null) {
        parts.push(`${formatBytes(dl.bytes_done)} of ${formatBytes(dl.size)}`);
      } else if (dl.bytes_done > 0) {
        parts.push(formatBytes(dl.bytes_done));
      } else {
        parts.push(torrent ? "Fetching torrent metadata..." : "Probing...");
      }
      if (speed > 0) parts.push(formatSpeed(speed));
      const eta = formatEta(dl.bytes_done, dl.size, speed);
      if (eta !== "--") parts.push(`${eta} left`);
      if (conns > 0) {
        parts.push(
          torrent
            ? `${conns} ${conns === 1 ? "peer" : "peers"}`
            : `${conns} ${conns === 1 ? "connection" : "connections"}`,
        );
      }
      if (torrent) parts.push("Torrent");
      return parts.join(" · ");
    }

    if (dl.status === "completed" || dl.status === "verified") {
      const parts: string[] = [formatBytes(dl.size ?? dl.bytes_done)];
      parts.push(dl.status === "verified" ? "Checksum verified" : "Completed");
      if (dl.finished_at) parts.push(`finished ${formatTimestamp(dl.finished_at)}`);
      if (dl.file_missing) parts.push("missing on disk");
      return parts.join(" · ");
    }

    if (dl.status === "failed" || dl.status === "checksum_mismatch") {
      const reason = dl.error ? `Failed: ${dl.error}` : statusLabel(dl.status);
      const sizeStr =
        dl.size !== null
          ? `${formatBytes(dl.bytes_done)} of ${formatBytes(dl.size)}`
          : formatBytes(dl.bytes_done);
      return `${reason} · ${sizeStr}`;
    }

    const parts: string[] = [`${qName} queue`];
    if (dl.size !== null) parts.push(formatBytes(dl.size));
    parts.push(statusLabel(dl.status));
    if (torrent) parts.push("Torrent");
    return parts.join(" · ");
  };

  return (
    <div className="table-pane">
      {rows.length > 0 && (
        <div className="sort-strip" role="row" aria-label="Sort downloads">
          <span className="sort-strip-label">Sort</span>
          {SORT_COLUMNS.map((col) => {
            const isSorted = sortColumn === col.id;
            return (
              <button
                key={col.id}
                type="button"
                className={`sort-pill ${isSorted ? "active" : ""}`}
                onClick={() => toggleSort(col.id)}
              >
                <span>{col.label}</span>
                {isSorted &&
                  (sortDirection === "asc" ? (
                    <ArrowUp size={11} aria-hidden="true" />
                  ) : (
                    <ArrowDown size={11} aria-hidden="true" />
                  ))}
              </button>
            );
          })}
        </div>
      )}

      <div
        ref={scrollContainerRef}
        className="table-body-scroll"
        role="grid"
        aria-label="Downloads list"
      >
        {rows.length === 0 ? (
          <div className="empty-state">
            <h2 className="empty-state-title">No downloads yet</h2>
            <p className="empty-state-copy">
              Click Add, drop a link or .torrent file onto this window, or let the
              browser extension send downloads here.
            </p>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => openAddDialog("")}
            >
              Add download
            </button>
          </div>
        ) : (
          <div
            style={{
              height: rowVirtualizer.getTotalSize(),
              width: "100%",
              position: "relative",
            }}
          >
            {rowVirtualizer.getVirtualItems().map((vRow) => {
              const dl = rows[vRow.index];
              if (!dl) return null;
              const isSelected = selectedIds.includes(dl.id);
              const name = displayName(dl);
              const pct = progressPercent(dl);
              const metrics = metricsById[dl.id];
              const isFinished =
                dl.status === "completed" ||
                dl.status === "verified" ||
                dl.status === "checksum_mismatch";

              return (
                <div
                  key={dl.id}
                  role="row"
                  aria-selected={isSelected}
                  tabIndex={0}
                  className={`dl-row ${isSelected ? "selected" : ""}`}
                  style={{
                    transform: `translateY(${vRow.start}px)`,
                    height: ROW_HEIGHT,
                  }}
                  onClick={(e) =>
                    selectRow(dl.id, visibleIds, {
                      shift: e.shiftKey,
                      ctrl: e.ctrlKey || e.metaKey,
                    })
                  }
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      selectRow(dl.id, visibleIds, {
                        shift: e.shiftKey,
                        ctrl: e.ctrlKey || e.metaKey,
                      });
                    }
                  }}
                  onDoubleClick={() => {
                    if (isFinished && !dl.file_missing) {
                      void runAction(() => api.openFile(fullSavePath(dl)));
                    }
                  }}
                  onContextMenu={(e) => openContextMenu(e, dl)}
                >
                  <div className="dl-row-top">
                    <span className="dl-row-name" title={name}>
                      {name}
                    </span>
                  </div>
                  <div className="dl-row-meta" title={buildMetaLine(dl)}>
                    {buildMetaLine(dl)}
                  </div>
                  <RowSegmentStrip
                    segments={metrics?.segments ?? []}
                    totalSize={dl.size}
                    pct={pct}
                    status={dl.status}
                  />
                </div>
              );
            })}
          </div>
        )}
      </div>

      {contextMenu && (
        <div
          className="context-menu"
          role="menu"
          style={{ left: contextMenu.x, top: contextMenu.y }}
          onClick={(e) => e.stopPropagation()}
        >
          {contextMenu.record.status === "completed" ||
          contextMenu.record.status === "verified" ? (
            <button
              type="button"
              role="menuitem"
              className="context-menu-item"
              onClick={() => {
                const target = contextMenu.record;
                setContextMenu(null);
                void runAction(() => api.openFile(fullSavePath(target)));
              }}
            >
              <ExternalLink size={13} aria-hidden="true" />
              Open file
            </button>
          ) : null}

          <button
            type="button"
            role="menuitem"
            className="context-menu-item"
            onClick={() => {
              const dir = contextMenu.record.dir;
              setContextMenu(null);
              void runAction(() => api.openFolder(dir));
            }}
          >
            <FolderOpen size={13} aria-hidden="true" />
            Open folder
          </button>

          <button
            type="button"
            role="menuitem"
            className="context-menu-item"
            onClick={() => {
              const urls = contextTargets.map((d) => d.url).join("\n");
              setContextMenu(null);
              void navigator.clipboard.writeText(urls).catch(() => {});
            }}
          >
            <Copy size={13} aria-hidden="true" />
            Copy URL
          </button>

          <div className="context-menu-sep" />

          <button
            type="button"
            role="menuitem"
            className="context-menu-item"
            onClick={() => {
              const targets = [...contextTargets];
              setContextMenu(null);
              void runAction(async () => {
                for (const t of targets) {
                  if (
                    t.status === "downloading" ||
                    t.status === "probing" ||
                    t.status === "queued"
                  ) {
                    await api.pauseDownload(t.id);
                  }
                }
              });
            }}
          >
            <Pause size={13} aria-hidden="true" />
            Pause
          </button>

          <button
            type="button"
            role="menuitem"
            className="context-menu-item"
            onClick={() => {
              const targets = [...contextTargets];
              setContextMenu(null);
              void runAction(async () => {
                for (const t of targets) {
                  if (
                    t.status === "paused" ||
                    t.status === "failed" ||
                    t.status === "auth_required"
                  ) {
                    await api.resumeDownload(t.id);
                  }
                }
              });
            }}
          >
            <Play size={13} aria-hidden="true" />
            Resume
          </button>

          <button
            type="button"
            role="menuitem"
            className="context-menu-item"
            onClick={() => {
              const targets = [...contextTargets];
              setContextMenu(null);
              void runAction(async () => {
                for (const t of targets) {
                  await api.retryDownload(t.id);
                }
              });
            }}
          >
            <RotateCcw size={13} aria-hidden="true" />
            Retry
          </button>

          {queues.length > 0 && (
            <>
              <div className="context-menu-sep" />
              <div className="context-menu-sublabel">Move to queue</div>
              {queues.map((q) => (
                <button
                  key={q.id}
                  type="button"
                  role="menuitem"
                  className="context-menu-item"
                  onClick={() => {
                    const targets = [...contextTargets];
                    setContextMenu(null);
                    void runAction(async () => {
                      for (const t of targets) {
                        await api.moveDownloadToQueue(t.id, q.id);
                      }
                    });
                  }}
                >
                  {q.name}
                </button>
              ))}
            </>
          )}

          <div className="context-menu-sep" />

          <button
            type="button"
            role="menuitem"
            className="context-menu-item danger"
            onClick={() => {
              const targets = [...contextTargets];
              setContextMenu(null);
              void runAction(async () => {
                for (const t of targets) {
                  await api.removeDownload(t.id, false);
                }
              });
            }}
          >
            <Trash2 size={13} aria-hidden="true" />
            Remove
          </button>

          <button
            type="button"
            role="menuitem"
            className="context-menu-item danger"
            onClick={() => {
              const targets = [...contextTargets];
              setContextMenu(null);
              void runAction(async () => {
                for (const t of targets) {
                  await api.removeDownload(t.id, true);
                }
              });
            }}
          >
            <Trash2 size={13} aria-hidden="true" />
            Remove and delete file
          </button>
        </div>
      )}
    </div>
  );
}
