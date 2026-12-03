import { create } from "zustand";
import { api } from "../api/tauri";
import type {
  AppSettings,
  BandwidthYieldStatus,
  CoreEventBatch,
  DownloadRecord,
  HostLimitItem,
  LiveTransferMetrics,
  QueueRecord,
  RoutingRule,
  SidebarFilter,
  SortColumn,
  SortDirection,
  ToastItem,
  ToastKind,
  YtdlpStatus,
} from "../types";

const MAX_SPEED_SAMPLES = 60;
const MAX_TOASTS = 4;
let toastCounter = 0;

function nextToastId(): string {
  toastCounter += 1;
  return `toast-${toastCounter}-${Date.now()}`;
}

function sortRoutingRules(rules: RoutingRule[]): RoutingRule[] {
  return [...rules].sort((a, b) => {
    if (b.priority !== a.priority) return b.priority - a.priority;
    if (a.created_at !== b.created_at) return a.created_at - b.created_at;
    return a.id.localeCompare(b.id);
  });
}

export type ActiveView = "downloads" | "queues" | "settings";

interface AppStoreState {
  downloads: DownloadRecord[];
  metricsById: Record<string, LiveTransferMetrics>;
  queues: QueueRecord[];
  routingRules: RoutingRule[];
  settings: AppSettings | null;
  hostLimits: HostLimitItem[];
  bandwidthYield: BandwidthYieldStatus | null;
  ytdlpStatus: YtdlpStatus | null;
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
  toasts: ToastItem[];

  refreshAll: () => Promise<void>;
  refreshHostLimits: () => Promise<void>;
  refreshYtdlpStatus: () => Promise<void>;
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
  pushToast: (input: { kind: ToastKind; message: string; durationMs?: number }) => string;
  dismissToast: (id: string) => void;
  clearToasts: () => void;
  upsertQueue: (queue: QueueRecord) => void;
  removeQueueLocal: (id: string) => void;
  upsertRoutingRule: (rule: RoutingRule) => void;
  removeRoutingRuleLocal: (id: string) => void;
}

export const useAppStore = create<AppStoreState>((set, get) => ({
  downloads: [],
  metricsById: {},
  queues: [],
  routingRules: [],
  settings: null,
  hostLimits: [],
  bandwidthYield: null,
  ytdlpStatus: null,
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
  toasts: [],

  refreshAll: async () => {
    try {
      const [downloads, queues, settings, hostLimits, bandwidthYield, routingRules] =
        await Promise.all([
          api.listDownloads(),
          api.listQueues(),
          api.getSettings(),
          api.listHostLimits(),
          typeof api.getBandwidthYieldStatus === "function"
            ? api.getBandwidthYieldStatus().catch(() => null)
            : Promise.resolve(null),
          typeof api.listRoutingRules === "function"
            ? api.listRoutingRules().catch(() => [])
            : Promise.resolve([]),
        ]);
      set({
        downloads,
        queues,
        routingRules: sortRoutingRules(routingRules),
        settings,
        hostLimits,
        bandwidthYield,
        errorBanner: null,
      });
    } catch (err) {
      get().setErrorBanner(String(err));
    }
  },

  refreshHostLimits: async () => {
    try {
      const hostLimits = await api.listHostLimits();
      set({ hostLimits });
    } catch (err) {
      get().setErrorBanner(String(err));
    }
  },

  refreshYtdlpStatus: async () => {
    if (typeof api.detectYtdlp !== "function") return;
    try {
      const ytdlpStatus = await api.detectYtdlp();
      set({ ytdlpStatus });
    } catch {
      set({ ytdlpStatus: { available: false, resolved_path: null, version: null } });
    }
  },

  applyEventBatch: (batch) => {
    set((state) => {
      let downloads = state.downloads;
      let queues = state.queues;
      let routingRules = state.routingRules;
      let metricsById = state.metricsById;
      let selectedIds = state.selectedIds;
      let filter = state.filter;
      let settings = state.settings;
      let bandwidthYield = state.bandwidthYield;
      let downloadsCloned = false;
      let queuesCloned = false;
      let rulesCloned = false;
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
      const ensureRules = () => {
        if (!rulesCloned) {
          routingRules = [...routingRules];
          rulesCloned = true;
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
                uploaded_bytes: snap.uploaded_bytes ?? existing.uploaded_bytes,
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
            upload_speed_bps: snap.upload_speed_bps ?? prev?.upload_speed_bps ?? 0,
            uploaded_bytes: snap.uploaded_bytes ?? prev?.uploaded_bytes ?? 0,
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
              ev.download.status !== "seeding" &&
              metricsById[ev.download.id]
            ) {
              ensureMetrics();
              const prev = metricsById[ev.download.id]!;
              metricsById[ev.download.id] = {
                ...prev,
                speed_bps: 0,
                upload_speed_bps: 0,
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
                torrent_global_upload_limit:
                  typeof s.torrent_global_upload_limit === "number"
                    ? s.torrent_global_upload_limit
                    : settings.torrent_global_upload_limit,
                torrent_default_seed_ratio:
                  s.torrent_default_seed_ratio === null ||
                  typeof s.torrent_default_seed_ratio === "number"
                    ? s.torrent_default_seed_ratio
                    : settings.torrent_default_seed_ratio,
              };
            }
            break;
          }
          case "bandwidth_yield_changed": {
            bandwidthYield = ev.status;
            break;
          }
          case "routing_rule_updated": {
            ensureRules();
            const idx = routingRules.findIndex((r) => r.id === ev.rule.id);
            if (idx >= 0) {
              routingRules[idx] = ev.rule;
            } else {
              routingRules.push(ev.rule);
            }
            routingRules = sortRoutingRules(routingRules);
            break;
          }
          case "routing_rule_removed": {
            ensureRules();
            routingRules = routingRules.filter((r) => r.id !== ev.id);
            break;
          }
          default:
            break;
        }
      }

      return {
        downloads,
        queues,
        routingRules,
        metricsById,
        selectedIds,
        filter,
        settings,
        bandwidthYield,
      };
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

  setErrorBanner: (errorBanner) => {
    set({ errorBanner });
    if (errorBanner && errorBanner.trim().length > 0) {
      get().pushToast({ kind: "error", message: errorBanner });
    }
  },

  pushToast: ({ kind, message, durationMs }) => {
    const id = nextToastId();
    const resolvedDuration =
      durationMs !== undefined ? durationMs : kind === "error" ? 5500 : 3200;
    const item: ToastItem = {
      id,
      kind,
      message,
      durationMs: resolvedDuration,
    };

    set((state) => {
      const latest = state.toasts[state.toasts.length - 1];
      if (latest && latest.kind === kind && latest.message === message) {
        return {
          toasts: [...state.toasts.slice(0, -1), item],
        };
      }
      const next = [...state.toasts, item];
      if (next.length > MAX_TOASTS) {
        return { toasts: next.slice(next.length - MAX_TOASTS) };
      }
      return { toasts: next };
    });

    return id;
  },

  dismissToast: (id) =>
    set((state) => ({
      toasts: state.toasts.filter((t) => t.id !== id),
    })),

  clearToasts: () => set({ toasts: [] }),

  upsertQueue: (queue) =>
    set((state) => {
      const idx = state.queues.findIndex((q) => q.id === queue.id);
      if (idx >= 0) {
        const next = [...state.queues];
        next[idx] = queue;
        return { queues: next };
      }
      return { queues: [...state.queues, queue] };
    }),

  removeQueueLocal: (id) =>
    set((state) => ({
      queues: state.queues.filter((q) => q.id !== id),
      filter:
        state.filter.kind === "queue" && state.filter.queueId === id
          ? { kind: "status", value: "all" }
          : state.filter,
    })),

  upsertRoutingRule: (rule) =>
    set((state) => {
      const idx = state.routingRules.findIndex((r) => r.id === rule.id);
      if (idx >= 0) {
        const next = [...state.routingRules];
        next[idx] = rule;
        return { routingRules: sortRoutingRules(next) };
      }
      return { routingRules: sortRoutingRules([...state.routingRules, rule]) };
    }),

  removeRoutingRuleLocal: (id) =>
    set((state) => ({
      routingRules: state.routingRules.filter((r) => r.id !== id),
    })),
}));
