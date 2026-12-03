import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type {
  AddDownloadInput,
  AppSettings,
  BandwidthYieldStatus,
  CoreEventBatch,
  DiskSpaceInfo,
  DownloadRecord,
  HostLimitItem,
  MediaProbeInfo,
  PostAction,
  ProbeUrlOutcome,
  QueueRecord,
  RoutingRule,
  RoutingRuleInput,
  TorrentDetails,
  TorrentMetadataPreview,
  TorrentOptionsInput,
  TorrentStreamInfo,
  YtdlpStatus,
} from "../types";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export const api = {
  listDownloads: () => invoke<DownloadRecord[]>("list_downloads", { filter: null }),

  addDownloads: (items: AddDownloadInput[]) =>
    invoke<DownloadRecord[]>("add_downloads", { items }),

  probeUrls: (urls: string[], headers: [string, string][] = []) =>
    invoke<ProbeUrlOutcome[]>("probe_urls", { urls, headers }),

  pauseDownload: (id: string) => invoke<void>("pause_download", { id }),
  resumeDownload: (id: string) => invoke<void>("resume_download", { id }),
  cancelDownload: (id: string) => invoke<void>("cancel_download", { id }),
  retryDownload: (id: string) => invoke<void>("retry_download", { id }),
  removeDownload: (id: string, deleteFile: boolean) =>
    invoke<void>("remove_download", { id, deleteFile }),
  moveDownloadToQueue: (id: string, queueId: string) =>
    invoke<void>("move_download_to_queue", { id, queueId }),
  pauseAll: () => invoke<number>("pause_all"),
  resumeAll: () => invoke<number>("resume_all"),

  setGlobalSpeedLimit: (bytesPerSec: number) =>
    invoke<void>("set_global_speed_limit", { bytesPerSec }),
  setDownloadSpeedLimit: (id: string, bytesPerSec: number) =>
    invoke<void>("set_download_speed_limit", { id, bytesPerSec }),

  listQueues: () => invoke<QueueRecord[]>("list_queues"),
  createQueue: (input: {
    name: string;
    max_concurrent: number;
    speed_limit: number;
    post_action: PostAction;
  }) => invoke<QueueRecord>("create_queue", { input }),
  updateQueue: (input: {
    id: string;
    name?: string;
    max_concurrent?: number;
    speed_limit?: number;
    post_action?: PostAction;
  }) => invoke<QueueRecord>("update_queue", { input }),
  deleteQueue: (id: string) => invoke<void>("delete_queue", { id }),
  setQueueSchedule: (input: {
    queue_id: string;
    enabled: boolean;
    days_mask: number;
    start_minute: number;
    stop_minute: number;
  }) => invoke<QueueRecord>("set_queue_schedule", { input }),
  clearQueueSchedule: (queueId: string) =>
    invoke<QueueRecord>("clear_queue_schedule", { queueId }),

  getSettings: () => invoke<AppSettings>("get_settings"),
  updateSettings: (settings: AppSettings) =>
    invoke<AppSettings>("update_settings", { settings }),
  clearHostLimits: () => invoke<void>("clear_host_limits"),
  listHostLimits: () => invoke<HostLimitItem[]>("list_host_limits"),

  openFile: (path: string) => invoke<void>("open_file", { path }),
  openFolder: (path: string) => invoke<void>("open_folder", { path }),
  readUrlsFromFile: (path: string) =>
    invoke<string[]>("read_urls_from_file", { path }),
  checkDiskSpace: (path: string) =>
    invoke<DiskSpaceInfo>("check_disk_space", { path }),
  streamTorrentVideo: (id: string) =>
    invoke<TorrentStreamInfo>("stream_torrent_video", { id }),
  getBandwidthYieldStatus: () =>
    invoke<BandwidthYieldStatus>("get_bandwidth_yield_status"),
  detectYtdlp: () => invoke<YtdlpStatus>("detect_ytdlp"),
  probeMediaUrl: (url: string) => invoke<MediaProbeInfo>("probe_media_url", { url }),

  probeTorrent: (source: string) =>
    invoke<TorrentMetadataPreview>("probe_torrent", { source }),
  getTorrentDetails: (id: string) =>
    invoke<TorrentDetails>("get_torrent_details", { id }),
  setTorrentFiles: (id: string, onlyFiles: number[]) =>
    invoke<DownloadRecord>("set_torrent_files", { id, onlyFiles }),
  setTorrentOptions: (input: TorrentOptionsInput) =>
    invoke<DownloadRecord>("set_torrent_options", { input }),
  stopSeeding: (id: string) => invoke<void>("stop_seeding", { id }),

  listRoutingRules: () => invoke<RoutingRule[]>("list_routing_rules"),
  createRoutingRule: (input: RoutingRuleInput) =>
    invoke<RoutingRule>("create_routing_rule", { input }),
  updateRoutingRule: (id: string, input: RoutingRuleInput) =>
    invoke<RoutingRule>("update_routing_rule", { id, input }),
  deleteRoutingRule: (id: string) =>
    invoke<void>("delete_routing_rule", { id }),

  pickExecutable: async (defaultPath?: string): Promise<string | null> => {
    if (!isTauriRuntime()) return null;
    const selected = await openDialog({
      directory: false,
      multiple: false,
      defaultPath,
    });
    return typeof selected === "string" ? selected : null;
  },

  pickDirectory: async (defaultPath?: string): Promise<string | null> => {
    if (!isTauriRuntime()) return null;
    const selected = await openDialog({
      directory: true,
      multiple: false,
      defaultPath,
    });
    return typeof selected === "string" ? selected : null;
  },

  pickTorrentFiles: async (defaultPath?: string): Promise<string[]> => {
    if (!isTauriRuntime()) return [];
    const selected = await openDialog({
      directory: false,
      multiple: true,
      defaultPath,
      filters: [
        { name: "Torrents and URL lists", extensions: ["torrent", "txt"] },
        { name: "Torrent files", extensions: ["torrent"] },
      ],
    });
    if (Array.isArray(selected)) {
      return selected.filter((item): item is string => typeof item === "string");
    }
    return typeof selected === "string" ? [selected] : [];
  },

  listenCoreEvents: (cb: (batch: CoreEventBatch) => void): Promise<UnlistenFn> =>
    listen<CoreEventBatch>("photon://events", (ev) => cb(ev.payload)),

  listenClipboardUrl: (cb: (url: string) => void): Promise<UnlistenFn> =>
    listen<string>("photon://clipboard-url", (ev) => cb(ev.payload)),
};
