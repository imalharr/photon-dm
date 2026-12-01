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
  sidebarOpen: boolean;
  consoleCollapsed: boolean;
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
  toggleSidebar: () => void;
  closeSidebar: () => void;
  toggleConsole: () => void;
  setConsoleCollapsed: (collapsed: boolean) => void;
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
  sidebarOpen: false,
  consoleCollapsed: false,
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
      let filter = state.filter;
      let settings = state.settings;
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

      // Apply progress snapshots first so discrete state transitions in the same
      // batch (completed, paused, failed, removed) always take precedence.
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
            if (filter.kind === "queue" && filter.queueId === ev.id) {
              filter = { kind: "status", value: "all" };
            }
            break;
          }
          case "settings_updated": {
            if (settings) {
              const s = ev.settings;
              settings = {
                ...settings,
                global_speed_limit:
                  typeof s.global_speed_limit === "number"
                    ? s.global_speed_limit
                    : settings.global_speed_limit,
                default_max_connections:
                  typeof s.default_max_connections === "number"
                    ? s.default_max_connections
                    : settings.default_max_connections,
                auto_resume_on_startup:
                  typeof s.auto_resume_on_startup === "boolean"
                    ? s.auto_resume_on_startup
                    : settings.auto_resume_on_startup,
                keep_cookies_for_resume:
                  typeof s.keep_cookies_for_resume === "boolean"
                    ? s.keep_cookies_for_resume
                    : settings.keep_cookies_for_resume,
                allow_power_actions:
                  typeof s.allow_power_actions === "boolean"
                    ? s.allow_power_actions
                    : settings.allow_power_actions,
              };
            }
            break;
          }
          default:
            break;
        }
      }

      return { downloads, queues, metricsById, selectedIds, filter, settings };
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
        consoleCollapsed: false,
      };
    }),

  setSelectedIds: (selectedIds) =>
    set({ selectedIds, lastSelectedId: selectedIds[selectedIds.length - 1] ?? null }),

  clearSelection: () => set({ selectedIds: [], lastSelectedId: null }),

  openAddDialog: (initialUrls = "") =>
    set({ addDialogOpen: true, addDialogInitialUrls: initialUrls }),

  closeAddDialog: () =>
    set({ addDialogOpen: false, addDialogInitialUrls: "" }),

  toggleSidebar: () => set((s) => ({ sidebarOpen: !s.sidebarOpen })),

  closeSidebar: () => set({ sidebarOpen: false }),

  toggleConsole: () => set((s) => ({ consoleCollapsed: !s.consoleCollapsed })),

  setConsoleCollapsed: (consoleCollapsed) => set({ consoleCollapsed }),

  setSettings: (settings) => set({ settings }),

  setErrorBanner: (errorBanner) => set({ errorBanner }),
}));
