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
import type { DownloadRecord, SidebarFilter, SortColumn } from "../types";
import {
  displayName,
  formatBytes,
  formatEta,
  formatSpeed,
  formatTimestamp,
  fullSavePath,
  progressPercent,
  statusLabel,
} from "../utils/format";

interface ColumnDef {
  id: SortColumn;
  label: string;
  defaultWidth: number;
  minWidth: number;
}

const COLUMNS: ColumnDef[] = [
  { id: "name", label: "Name", defaultWidth: 280, minWidth: 140 },
  { id: "size", label: "Size", defaultWidth: 96, minWidth: 72 },
  { id: "progress", label: "Progress", defaultWidth: 168, minWidth: 120 },
  { id: "speed", label: "Speed", defaultWidth: 104, minWidth: 80 },
  { id: "eta", label: "ETA", defaultWidth: 80, minWidth: 64 },
  { id: "status", label: "Status", defaultWidth: 116, minWidth: 88 },
  { id: "added", label: "Added", defaultWidth: 128, minWidth: 100 },
];

const ROW_HEIGHT = 34;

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
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);

  const [colWidths, setColWidths] = useState<Record<SortColumn, number>>(() => {
    const init = {} as Record<SortColumn, number>;
    for (const col of COLUMNS) {
      init[col.id] = col.defaultWidth;
    }
    return init;
  });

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
    const sorted = [...filtered].sort((a, b) => {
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
            if (!d.size || spd <= 0 || d.bytes_done >= d.size) return Number.MAX_SAFE_INTEGER;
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
    return sorted;
  }, [downloads, filter, searchQuery, sortColumn, sortDirection, metricsById]);

  const visibleIds = useMemo(() => rows.map((r) => r.id), [rows]);

  const rowVirtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollContainerRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
    initialRect: { width: 1000, height: 600 },
  });

  const totalTableWidth = COLUMNS.reduce((sum, col) => sum + colWidths[col.id], 0);

  const startResize = (col: ColumnDef, startX: number) => {
    const startWidth = colWidths[col.id];
    const onMove = (e: MouseEvent) => {
      const next = Math.max(col.minWidth, startWidth + (e.clientX - startX));
      setColWidths((prev) => ({ ...prev, [col.id]: next }));
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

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

  return (
    <div className="table-pane">
      <div className="table-scroll-x">
        <div
          className="table-header"
          role="row"
          style={{ minWidth: totalTableWidth }}
        >
          {COLUMNS.map((col) => {
            const isSorted = sortColumn === col.id;
            return (
              <div
                key={col.id}
                className="th-cell"
                role="columnheader"
                aria-sort={
                  isSorted
                    ? sortDirection === "asc"
                      ? "ascending"
                      : "descending"
                    : "none"
                }
                style={{ width: colWidths[col.id] }}
              >
                <button
                  type="button"
                  className="th-sort-btn"
                  onClick={() => toggleSort(col.id)}
                >
                  <span>{col.label}</span>
                  {isSorted &&
                    (sortDirection === "asc" ? (
                      <ArrowUp size={12} aria-hidden="true" />
                    ) : (
                      <ArrowDown size={12} aria-hidden="true" />
                    ))}
                </button>
                <div
                  className="col-resizer"
                  role="separator"
                  aria-orientation="vertical"
                  aria-label={`Resize ${col.label} column`}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    startResize(col, e.clientX);
                  }}
                />
              </div>
            );
          })}
        </div>

        <div
          ref={scrollContainerRef}
          className="table-body-scroll"
          role="grid"
          aria-label="Downloads list"
          style={{ minWidth: totalTableWidth }}
        >
          {rows.length === 0 ? (
            <div className="empty-state">
              <span>No downloads match the current view.</span>
              <span>Click Add or drop a URL onto the window to start.</span>
            </div>
          ) : (
            <div
              style={{
                height: rowVirtualizer.getTotalSize(),
                minWidth: totalTableWidth,
                position: "relative",
              }}
            >
              {rowVirtualizer.getVirtualItems().map((vRow) => {
                const dl = rows[vRow.index];
                if (!dl) return null;
                const isSelected = selectedIds.includes(dl.id);
                const name = displayName(dl);
                const pct = progressPercent(dl);
                const speed = metricsById[dl.id]?.speed_bps ?? 0;
                const eta = formatEta(dl.bytes_done, dl.size, speed);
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
                    className={`table-row ${isSelected ? "selected" : ""}`}
                    style={{
                      transform: `translateY(${vRow.start}px)`,
                      width: totalTableWidth,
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
                    <div
                      className="td-cell"
                      style={{ width: colWidths.name }}
                      title={name}
                    >
                      {name}
                    </div>
                    <div
                      className="td-cell td-mono"
                      style={{ width: colWidths.size }}
                      title={dl.size !== null ? `${dl.size} bytes` : "Unknown size"}
                    >
                      {formatBytes(dl.size)}
                    </div>
                    <div
                      className="td-cell"
                      style={{ width: colWidths.progress }}
                    >
                      <div className="progress-cell">
                        <div className="progress-track">
                          <div
                            className={`progress-fill status-${dl.status}`}
                            style={{ width: `${pct}%` }}
                          />
                        </div>
                        <span className="progress-pct">{pct.toFixed(0)}%</span>
                      </div>
                    </div>
                    <div
                      className="td-cell td-mono"
                      style={{ width: colWidths.speed }}
                    >
                      {formatSpeed(speed)}
                    </div>
                    <div
                      className="td-cell td-mono"
                      style={{ width: colWidths.eta }}
                    >
                      {eta}
                    </div>
                    <div
                      className="td-cell"
                      style={{ width: colWidths.status }}
                      title={dl.error ?? statusLabel(dl.status)}
                    >
                      <span className={`status-text status-${dl.status}`}>
                        {statusLabel(dl.status)}
                      </span>
                    </div>
                    <div
                      className="td-cell td-mono"
                      style={{ width: colWidths.added }}
                    >
                      {formatTimestamp(dl.created_at)}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {contextMenu && (
        <div
          className="context-menu"
          role="menu"
          style={{ left: contextMenu.x, top: contextMenu.y }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            className="context-menu-item"
            disabled={
              contextTargets.length !== 1 ||
              contextMenu.record.file_missing ||
              !(
                contextMenu.record.status === "completed" ||
                contextMenu.record.status === "verified" ||
                contextMenu.record.status === "checksum_mismatch"
              )
            }
            onClick={() => {
              const p = fullSavePath(contextMenu.record);
              setContextMenu(null);
              void runAction(() => api.openFile(p));
            }}
          >
            <ExternalLink size={13} aria-hidden="true" />
            Open file
          </button>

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
