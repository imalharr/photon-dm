export type DownloadState =
  | "queued"
  | "probing"
  | "downloading"
  | "paused"
  | "completed"
  | "verified"
  | "checksum_mismatch"
  | "cancelled"
  | "failed"
  | "auth_required";

export type Category =
  | "video"
  | "audio"
  | "documents"
  | "archives"
  | "programs"
  | "disk_images"
  | "other";

export const ALL_CATEGORIES: readonly Category[] = [
  "video",
  "audio",
  "documents",
  "archives",
  "programs",
  "disk_images",
  "other",
] as const;

export const CATEGORY_LABELS: Record<Category, string> = {
  video: "Video",
  audio: "Audio",
  documents: "Documents",
  archives: "Archives",
  programs: "Programs",
  disk_images: "Disk Images",
  other: "Other",
};

export interface DownloadRecord {
  id: string;
  url: string;
  final_url: string | null;
  filename: string | null;
  dir: string;
  size: number | null;
  bytes_done: number;
  status: DownloadState;
  error: string | null;
  created_at: number;
  finished_at: number | null;
  queue_id: string;
  category: Category;
  referrer: string | null;
  had_cookies: boolean;
  headers: [string, string][];
  user_agent: string | null;
  checksum_expected: string | null;
  checksum_actual: string | null;
  priority: number;
  position: number;
  file_missing: boolean;
}

export interface SegmentSnapshot {
  id: number;
  start: number;
  end: number | null;
  bytes_done: number;
  state: string;
}

export interface ProgressSnapshot {
  id: string;
  bytes_done: number;
  total: number | null;
  speed_bps: number;
  active_connections: number;
  status: DownloadState;
  segments: SegmentSnapshot[];
}

export type PostAction =
  | { type: "none" }
  | { type: "notify" }
  | { type: "run_command"; command: string }
  | { type: "suspend" }
  | { type: "power_off" };

export interface QueueSchedule {
  id: string;
  queue_id: string;
  enabled: boolean;
  days_mask: number;
  start_minute: number;
  stop_minute: number;
}

export interface QueueRecord {
  id: string;
  name: string;
  max_concurrent: number;
  speed_limit: number;
  post_action: PostAction;
  is_default: boolean;
  created_at: number;
  schedule: QueueSchedule | null;
}

export type ThemeMode = "dark" | "light" | "system";

export interface AppSettings {
  default_download_dir: string;
  global_speed_limit: number;
  default_max_connections: number;
  auto_resume_on_startup: boolean;
  keep_cookies_for_resume: boolean;
  allow_power_actions: boolean;
  auto_unpack?: boolean;
  delete_archive_after_unpack?: boolean;
  category_dirs: Record<Category, string>;
  start_minimized_to_tray: boolean;
  close_to_tray: boolean;
  notifications_enabled: boolean;
  theme: ThemeMode;
  clipboard_watcher: boolean;
  language: string;
}

export interface ProbeInfo {
  url: string;
  final_url: string;
  filename: string;
  size: number | null;
  resumable: boolean;
  content_type: string | null;
  category: Category;
}

export interface ProbeUrlOutcome {
  url: string;
  info: ProbeInfo | null;
  error: string | null;
}

export interface AddDownloadInput {
  url: string;
  dir?: string | null;
  filename_hint?: string | null;
  size_hint?: number | null;
  queue_id?: string | null;
  category?: Category | null;
  headers?: [string, string][];
  checksum_expected?: string | null;
  max_connections?: number | null;
  start_paused?: boolean;
}

export interface HostLimitItem {
  host: string;
  max_connections: number;
}

export interface DiskSpaceInfo {
  checked_path: string;
  available_bytes: number;
  total_bytes: number;
}

export interface TorrentStreamInfo {
  url: string;
  filename: string;
  size: number;
}

export type CoreEvent =
  | { event: "download_added"; download: DownloadRecord }
  | { event: "download_updated"; download: DownloadRecord }
  | { event: "download_removed"; id: string }
  | { event: "queue_updated"; queue: QueueRecord }
  | { event: "queue_removed"; id: string }
  | { event: "queue_completed"; queue_id: string; action: PostAction }
  | { event: "settings_updated"; settings: Record<string, unknown> }
  | { event: "focus_requested" };

export interface CoreEventBatch {
  progress: ProgressSnapshot[];
  events: CoreEvent[];
  resync?: boolean;
}

export type SidebarFilter =
  | { kind: "status"; value: "all" | "downloading" | "queued" | "completed" | "failed" }
  | { kind: "queue"; queueId: string }
  | { kind: "category"; category: Category };

export type SortColumn =
  | "name"
  | "size"
  | "progress"
  | "speed"
  | "eta"
  | "status"
  | "added";

export type SortDirection = "asc" | "desc";

export interface LiveTransferMetrics {
  speed_bps: number;
  active_connections: number;
  segments: SegmentSnapshot[];
  speed_history: number[];
}
