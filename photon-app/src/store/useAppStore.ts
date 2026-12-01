import { create } from "zustand";
import { api } from "../api/tauri";
import type {
  AppSettings,
  CoreEventBatch,
  DownloadRecord,
  HostLimitItem,
  LiveTransferMetrics,
  QueueRecord,
  SidebarFilter,
  SortColumn,
  SortDirection,
} from "../types";

const MAX_SPEED_SAMPLES = 60;

export type ActiveView = "downloads" | "queues" | "settings";

interface AppStoreState {
  downloads: DownloadRecord[];
  metricsById: Record<string, LiveTransferMetrics>;
  queues: QueueRecord[];
  settings: AppSettings | null;
  hostLimits: HostLimitItem[];
  activeView: ActiveView;
  filter: SidebarFilter;
  searchQuery: string;
  sortColumn: SortColumn;
  sortDirection: SortDirection;
  selectedIds: string[];
  lastSelectedId: string | null;
  addDialogOpen: boolean;
  addDialogInitialUrls: string;
  errorBanner: string | null;

  refreshAll: () => Promise<void>;
  refreshHostLimits: () => Promise<void>;
  applyEventBatch: (batch: CoreEventBatch) => void;
  setActiveView: (view: ActiveView) => void;
  setFilter: (filter: SidebarFilter) => void;
  setSearchQuery: (query: string) => void;
  toggleSort: (col: SortColumn) => void;
  selectRow: (id: string, visibleIds: string[], opts: { shift: boolean; ctrl: boolean }) => void;
  setSelectedIds: (ids: string[]) => void;
  clearSelection: () => void;
  openAddDialog: (initialUrls?: string) => void;
  closeAddDialog: () => void;
  setSettings: (settings: AppSettings) => void;
  setErrorBanner: (msg: string | null) => void;
}

export const useAppStore = create<AppStoreState>((set) => ({
  downloads: [],
  metricsById: {},
  queues: [],
  settings: null,
  hostLimits: [],
  activeView: "downloads",
  filter: { kind: "status", value: "all" },
  searchQuery: "",
  sortColumn: "added",
  sortDirection: "desc",
  selectedIds: [],
  lastSelectedId: null,
  addDialogOpen: false,
  addDialogInitialUrls: "",
  errorBanner: null,

  refreshAll: async () => {
    try {
      const [downloads, queues, settings, hostLimits] = await Promise.all([
        api.listDownloads(),
        api.listQueues(),
        api.getSettings(),
        api.listHostLimits(),
      ]);
      set({ downloads, queues, settings, hostLimits, errorBanner: null });
    } catch (err) {
      set({ errorBanner: String(err) });
    }
  },

  refreshHostLimits: async () => {
    try {
      const hostLimits = await api.listHostLimits();
      set({ hostLimits });
    } catch (err) {
      set({ errorBanner: String(err) });
    }
  },

  applyEventBatch: (batch) => {
    set((state) => {
      let downloads = state.downloads;
      let queues = state.queues;
      let metricsById = state.metricsById;
      let selectedIds = state.selectedIds;
      let downloadsCloned = false;
      let queuesCloned = false;
      let metricsCloned = false;

      const ensureDownloads = () => {
        if (!downloadsCloned) {
          downloads = [...downloads];
          downloadsCloned = true;
        }
      };
      const ensureQueues = () => {
        if (!queuesCloned) {
          queues = [...queues];
          queuesCloned = true;
        }
      };
      const ensureMetrics = () => {
        if (!metricsCloned) {
          metricsById = { ...metricsById };
          metricsCloned = true;
        }
      };

      for (const ev of batch.events) {
        switch (ev.event) {
          case "download_added": {
            ensureDownloads();
            const idx = downloads.findIndex((d) => d.id === ev.download.id);
            if (idx >= 0) {
              downloads[idx] = ev.download;
            } else {
              downloads.unshift(ev.download);
            }
            break;
          }
          case "download_updated": {
            ensureDownloads();
            const idx = downloads.findIndex((d) => d.id === ev.download.id);
            if (idx >= 0) {
              downloads[idx] = ev.download;
            } else {
              downloads.unshift(ev.download);
            }
            if (
              ev.download.status !== "downloading" &&
              ev.download.status !== "probing" &&
              metricsById[ev.download.id]
            ) {
              ensureMetrics();
              const prev = metricsById[ev.download.id]!;
              metricsById[ev.download.id] = {
                ...prev,
                speed_bps: 0,
                active_connections: 0,
              };
            }
            break;
          }
          case "download_removed": {
            ensureDownloads();
            downloads = downloads.filter((d) => d.id !== ev.id);
            if (selectedIds.includes(ev.id)) {
              selectedIds = selectedIds.filter((id) => id !== ev.id);
            }
            if (metricsById[ev.id]) {
              ensureMetrics();
              delete metricsById[ev.id];
            }
            break;
          }
          case "queue_updated": {
            ensureQueues();
            const idx = queues.findIndex((q) => q.id === ev.queue.id);
            if (idx >= 0) {
              queues[idx] = ev.queue;
            } else {
              queues.push(ev.queue);
            }
            break;
          }
          case "queue_removed": {
            ensureQueues();
            queues = queues.filter((q) => q.id !== ev.id);
            break;
          }
          default:
            break;
        }
      }

      if (batch.progress.length > 0) {
        ensureDownloads();
        ensureMetrics();
        const byId = new Map<string, number>();
        for (let i = 0; i < downloads.length; i += 1) {
          const d = downloads[i];
          if (d) byId.set(d.id, i);
        }

        for (const snap of batch.progress) {
          const idx = byId.get(snap.id);
          if (idx !== undefined) {
            const existing = downloads[idx];
            if (existing) {
              downloads[idx] = {
                ...existing,
                bytes_done: snap.bytes_done,
                size: snap.total ?? existing.size,
                status: snap.status,
              };
            }
          }
          const prev = metricsById[snap.id];
          const history = prev ? [...prev.speed_history, snap.speed_bps] : [snap.speed_bps];
          if (history.length > MAX_SPEED_SAMPLES) {
            history.splice(0, history.length - MAX_SPEED_SAMPLES);
          }
          metricsById[snap.id] = {
            speed_bps: snap.speed_bps,
            active_connections: snap.active_connections,
            segments: snap.segments,
            speed_history: history,
          };
        }
      }

      return { downloads, queues, metricsById, selectedIds };
    });
  },

  setActiveView: (activeView) => set({ activeView }),

  setFilter: (filter) => set({ filter, activeView: "downloads" }),

  setSearchQuery: (searchQuery) => set({ searchQuery }),

  toggleSort: (col) =>
    set((state) => {
      if (state.sortColumn === col) {
        return {
          sortDirection: state.sortDirection === "asc" ? "desc" : "asc",
        };
      }
      return { sortColumn: col, sortDirection: col === "added" ? "desc" : "asc" };
    }),

  selectRow: (id, visibleIds, opts) =>
    set((state) => {
      if (opts.shift && state.lastSelectedId) {
        const startIdx = visibleIds.indexOf(state.lastSelectedId);
        const endIdx = visibleIds.indexOf(id);
        if (startIdx >= 0 && endIdx >= 0) {
          const lo = Math.min(startIdx, endIdx);
          const hi = Math.max(startIdx, endIdx);
          return {
            selectedIds: visibleIds.slice(lo, hi + 1),
          };
        }
      }
      if (opts.ctrl) {
        const exists = state.selectedIds.includes(id);
        const next = exists
          ? state.selectedIds.filter((x) => x !== id)
          : [...state.selectedIds, id];
        return {
          selectedIds: next,
          lastSelectedId: id,
        };
      }
      return {
        selectedIds: [id],
        lastSelectedId: id,
      };
    }),

  setSelectedIds: (selectedIds) =>
    set({ selectedIds, lastSelectedId: selectedIds[selectedIds.length - 1] ?? null }),

  clearSelection: () => set({ selectedIds: [], lastSelectedId: null }),

  openAddDialog: (initialUrls = "") =>
    set({ addDialogOpen: true, addDialogInitialUrls: initialUrls }),

  closeAddDialog: () =>
    set({ addDialogOpen: false, addDialogInitialUrls: "" }),

  setSettings: (settings) => set({ settings }),

  setErrorBanner: (errorBanner) => set({ errorBanner }),
}));
