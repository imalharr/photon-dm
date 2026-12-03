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
import type { DownloadRecord, SortColumn } from "../types";
import { matchesFilter } from "../utils/filters";
import {
  canStreamTorrentVideo,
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

const ROW_HEIGHT = 74;

function sourceHost(dl: DownloadRecord): string {
  if (isTorrentDownload(dl)) return "BitTorrent swarm";
  try {
    return new URL(dl.final_url ?? dl.url).hostname;
  } catch {
    return dl.url;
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
  const openAddDialog = useAppStore((s) => s.openAddDialog);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);
  const pushToast = useAppStore((s) => s.pushToast);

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
    const maxY = Math.max(8, window.innerHeight - 340);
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

  const renderSortIcon = (col: SortColumn) => {
    if (sortColumn !== col) return null;
    return sortDirection === "asc" ? (
      <ArrowUp size={11} aria-hidden="true" />
    ) : (
      <ArrowDown size={11} aria-hidden="true" />
    );
  };

  return (
    <div className="ledger-wrap">
      {rows.length > 0 && (
        <div className="ledger-head" role="row">
          <button
            type="button"
            className="ledger-sort-btn"
            onClick={() => toggleSort("name")}
          >
            <span>Name</span>
            {renderSortIcon("name")}
          </button>
          <button
            type="button"
            className="ledger-sort-btn col-r"
            onClick={() => toggleSort("size")}
          >
            <span>Size</span>
            {renderSortIcon("size")}
          </button>
          <button
            type="button"
            className="ledger-sort-btn col-r"
            onClick={() => toggleSort("speed")}
          >
            <span>Speed</span>
            {renderSortIcon("speed")}
          </button>
          <button
            type="button"
            className="ledger-sort-btn col-r"
            onClick={() => toggleSort("status")}
          >
            <span>Status</span>
            {renderSortIcon("status")}
          </button>
          <button
            type="button"
            className="ledger-sort-btn col-r"
            onClick={() => toggleSort("progress")}
          >
            <span>Progress</span>
            {renderSortIcon("progress")}
          </button>
        </div>
      )}

      <div
        ref={scrollContainerRef}
        className="ledger-body"
        role="grid"
        aria-label="Downloads list"
      >
        {rows.length === 0 ? (
          <div className="empty-state">
            <h2 className="empty-state-title">No downloads yet</h2>
            <p className="empty-state-copy">
              Add a link, drop a .torrent file onto this window, or let the browser
              extension send transfers here.
            </p>
            <div className="empty-state-actions">
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => openAddDialog("")}
              >
                Add download
              </button>
            </div>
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
              const speed = metrics?.speed_bps ?? 0;
              const uploadSpeed = metrics?.upload_speed_bps ?? 0;
              const uploadedBytes = metrics?.uploaded_bytes ?? dl.uploaded_bytes ?? 0;
              const downloadedBasis = Math.max(dl.size ?? 0, dl.bytes_done, 1);
              const seedRatio = uploadedBytes / downloadedBasis;
              const conns = metrics?.active_connections ?? 0;
              const torrent = isTorrentDownload(dl);
              const qName = queueNameById.get(dl.queue_id) ?? "Default";
              const isFinished =
                dl.status === "completed" ||
                dl.status === "verified" ||
                dl.status === "checksum_mismatch" ||
                dl.status === "seeding";
              const isOk = dl.status === "completed" || dl.status === "verified";
              const isErr =
                dl.status === "failed" ||
                dl.status === "checksum_mismatch" ||
                dl.status === "auth_required";
              const eta = formatEta(dl.bytes_done, dl.size, speed);

              const statusDisplay =
                dl.status === "downloading" && eta !== "--"
                  ? `${eta} left`
                  : statusLabel(dl.status);
              const canPause =
                dl.status === "downloading" ||
                dl.status === "probing" ||
                dl.status === "queued" ||
                dl.status === "seeding";
              const canResume =
                dl.status === "paused" ||
                dl.status === "failed" ||
                dl.status === "auth_required";
              const rateDisplay =
                dl.status === "seeding"
                  ? uploadSpeed > 0
                    ? `↑ ${formatSpeed(uploadSpeed)}`
                    : "—"
                  : speed > 0
                    ? formatSpeed(speed)
                    : "—";
              const rateActive =
                dl.status === "seeding" ? uploadSpeed > 0 : speed > 0;

              return (
                <div
                  key={dl.id}
                  role="row"
                  aria-selected={isSelected}
                  tabIndex={0}
                  className={`ledger-row ${isSelected ? "selected" : ""}`}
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
                    if (e.target !== e.currentTarget) return;
                    if (e.key === "Enter") {
                      e.preventDefault();
                      e.stopPropagation();
                      selectRow(dl.id, visibleIds, {
                        shift: e.shiftKey,
                        ctrl: e.ctrlKey || e.metaKey,
                      });
                    } else if (
                      e.key === " " &&
                      (!isSelected || e.shiftKey || e.ctrlKey || e.metaKey)
                    ) {
                      e.preventDefault();
                      e.stopPropagation();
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
                  <div className="ledger-grid">
                    <div className="ledger-name-col">
                      <div className="ledger-name-top">
                        <div className="row-name" title={name}>
                          {name}
                        </div>
                        <div className="row-actions">
                          {canPause && (
                            <button
                              type="button"
                              className="row-action-btn"
                              aria-label={`Pause ${name}`}
                              title="Pause"
                              onMouseDown={(e) => e.stopPropagation()}
                              onClick={(e) => {
                                e.stopPropagation();
                                void runAction(() => api.pauseDownload(dl.id));
                              }}
                              onKeyDown={(e) => e.stopPropagation()}
                            >
                              <Pause size={13} aria-hidden="true" />
                            </button>
                          )}
                          {canResume && (
                            <button
                              type="button"
                              className="row-action-btn"
                              aria-label={`Resume ${name}`}
                              title="Resume"
                              onMouseDown={(e) => e.stopPropagation()}
                              onClick={(e) => {
                                e.stopPropagation();
                                void runAction(() => api.resumeDownload(dl.id));
                              }}
                              onKeyDown={(e) => e.stopPropagation()}
                            >
                              <Play size={13} aria-hidden="true" />
                            </button>
                          )}
                          <button
                            type="button"
                            className="row-action-btn"
                            aria-label={`Open folder for ${name}`}
                            title="Open folder"
                            onMouseDown={(e) => e.stopPropagation()}
                            onClick={(e) => {
                              e.stopPropagation();
                              void runAction(() => api.openFolder(dl.dir));
                            }}
                            onKeyDown={(e) => e.stopPropagation()}
                          >
                            <FolderOpen size={13} aria-hidden="true" />
                          </button>
                          <button
                            type="button"
                            className="row-action-btn danger"
                            aria-label={`Remove ${name}`}
                            title="Remove"
                            onMouseDown={(e) => e.stopPropagation()}
                            onClick={(e) => {
                              e.stopPropagation();
                              void runAction(() => api.removeDownload(dl.id, false));
                            }}
                            onKeyDown={(e) => e.stopPropagation()}
                          >
                            <Trash2 size={13} aria-hidden="true" />
                          </button>
                        </div>
                      </div>
                      <div className="row-sub">
                        <span>{sourceHost(dl)}</span>
                        {dl.error ? (
                          <span className="row-sub-err" title={dl.error}>
                            {dl.error}
                          </span>
                        ) : (
                          <>
                            {dl.status === "seeding" && (
                              <span className="mono row-sub-seeding">
                                Seeding · ↑{" "}
                                {uploadSpeed > 0 ? formatSpeed(uploadSpeed) : "0 B/s"} ·{" "}
                                {seedRatio.toFixed(2)}x
                              </span>
                            )}
                            {conns > 0 && (
                              <span className="mono">
                                {conns}{" "}
                                {torrent
                                  ? conns === 1
                                    ? "peer"
                                    : "peers"
                                  : conns === 1
                                    ? "connection"
                                    : "connections"}
                              </span>
                            )}
                            {isOk && dl.finished_at ? (
                              <span className="mono">
                                {formatTimestamp(dl.finished_at)}
                              </span>
                            ) : (
                              <span>{qName} queue</span>
                            )}
                          </>
                        )}
                      </div>
                    </div>

                    <span className="row-size mono col-r">
                      {formatBytes(dl.size)}
                    </span>

                    <span
                      className={`row-rate mono col-r ${!rateActive ? "idle" : ""}`}
                    >
                      {rateDisplay}
                    </span>

                    <span
                      className={`row-status col-r ${isOk ? "ok" : isErr ? "err" : ""}`}
                    >
                      {statusDisplay}
                    </span>

                    <span className="row-pct mono col-r">
                      {pct.toFixed(0)}%
                    </span>
                  </div>

                  <div className="row-line" aria-hidden="true">
                    <i
                      className={isOk ? "ok" : isErr ? "err" : ""}
                      style={{
                        transform: `scaleX(${Math.max(0, Math.min(1, (isErr ? 100 : pct) / 100))})`,
                      }}
                    />
                  </div>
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
          {canStreamTorrentVideo(contextMenu.record) && (
              <button
                type="button"
                role="menuitem"
                className="context-menu-item"
                onClick={() => {
                  const id = contextMenu.record.id;
                  setContextMenu(null);
                  void runAction(async () => {
                    await api.streamTorrentVideo(id);
                  });
                }}
              >
                <Play size={13} aria-hidden="true" />
                Stream video
              </button>
            )}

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
              const count = contextTargets.length;
              const urls = contextTargets.map((d) => d.url).join("\n");
              setContextMenu(null);
              void navigator.clipboard
                .writeText(urls)
                .then(() => {
                  pushToast({
                    kind: "success",
                    message:
                      count > 1
                        ? `Copied ${count} URLs to clipboard`
                        : "URL copied to clipboard",
                  });
                })
                .catch((err) => {
                  pushToast({
                    kind: "error",
                    message:
                      err instanceof Error
                        ? err.message
                        : "Failed to copy URL to clipboard",
                  });
                });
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
                    t.status === "queued" ||
                    t.status === "seeding"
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

          {contextMenu.record.status === "seeding" &&
            typeof api.stopSeeding === "function" && (
              <button
                type="button"
                role="menuitem"
                className="context-menu-item"
                onClick={() => {
                  const id = contextMenu.record.id;
                  setContextMenu(null);
                  void runAction(() => api.stopSeeding(id));
                }}
              >
                <Pause size={13} aria-hidden="true" />
                Stop seeding
              </button>
            )}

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
