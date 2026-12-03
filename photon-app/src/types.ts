export type DownloadState =
  | "queued"
  | "probing"
  | "downloading"
  | "seeding"
  | "paused"
  | "completed"
  | "verified"
  | "checksum_mismatch"
  | "cancelled"
  | "failed"
  | "auth_required";

export type SeedRatioPolicy =
  | { mode: "default" }
  | { mode: "disabled" }
  | { mode: "unlimited" }
  | { mode: "ratio"; value: number };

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
  mirror_urls?: string[];
  ytdlp_format?: string | null;
  torrent_only_files?: number[] | null;
  torrent_upload_limit?: number | null;
  torrent_seed_policy?: SeedRatioPolicy;
  uploaded_bytes?: number;
  speed_limit?: number | null;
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
  upload_speed_bps?: number;
  uploaded_bytes?: number;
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
  bandwidth_yield_enabled?: boolean;
  bandwidth_yield_limit_bps?: number;
  bandwidth_yield_processes?: string[];
  ytdlp_path?: string | null;
  torrent_global_upload_limit?: number;
  torrent_default_seed_ratio?: number | null;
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
  mirror_urls?: string[];
  ytdlp_format?: string | null;
  torrent_only_files?: number[] | null;
  torrent_upload_limit?: number | null;
  torrent_seed_policy?: SeedRatioPolicy | null;
  speed_limit?: number | null;
}

export interface TorrentFileEntry {
  file_id: number;
  path: string;
  size: number;
}

export interface TorrentMetadataPreview {
  source: string;
  info_hash: string;
  name: string;
  total_size: number;
  files: TorrentFileEntry[];
}

export interface TorrentFileProgress {
  file_id: number;
  path: string;
  size: number;
  bytes_done: number;
  selected: boolean;
}

export interface TorrentDetails {
  id: string;
  info_hash: string | null;
  files: TorrentFileProgress[];
  uploaded_bytes: number;
  upload_speed_bps: number;
  seed_ratio: number;
  upload_limit_bps: number | null;
  seed_policy: SeedRatioPolicy;
  effective_seed_ratio: number | null;
  seeding: boolean;
}

export interface TorrentOptionsInput {
  id: string;
  upload_limit: number | null;
  seed_policy: SeedRatioPolicy;
}

export interface RoutingRule {
  id: string;
  name: string;
  enabled: boolean;
  priority: number;
  domain_pattern: string | null;
  filename_pattern: string | null;
  target_dir: string | null;
  target_queue_id: string | null;
  speed_limit_bps: number | null;
  created_at: number;
}

export interface RoutingRuleInput {
  name: string;
  enabled: boolean;
  priority: number;
  domain_pattern: string | null;
  filename_pattern: string | null;
  target_dir: string | null;
  target_queue_id: string | null;
  speed_limit_bps: number | null;
}

export type YieldTriggerKind = "game" | "voice_call" | "custom";

export interface YieldTrigger {
  kind: YieldTriggerKind;
  process_name: string;
}

export interface BandwidthYieldStatus {
  active: boolean;
  enabled: boolean;
  trigger: YieldTrigger | null;
  effective_limit_bps: number;
  saved_limit_bps: number;
}

export interface YtdlpStatus {
  available: boolean;
  resolved_path: string | null;
  version: string | null;
}

export interface MediaFormat {
  format_id: string;
  label: string;
  ext: string;
  resolution: string | null;
  filesize: number | null;
  audio_only: boolean;
}

export interface MediaProbeInfo {
  url: string;
  title: string;
  uploader: string | null;
  duration_secs: number | null;
  formats: MediaFormat[];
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
  | { event: "bandwidth_yield_changed"; status: BandwidthYieldStatus }
  | { event: "routing_rule_updated"; rule: RoutingRule }
  | { event: "routing_rule_removed"; id: string }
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
  upload_speed_bps?: number;
  uploaded_bytes?: number;
}

export type ToastKind = "error" | "success" | "info";

export interface ToastItem {
  id: string;
  kind: ToastKind;
  message: string;
  durationMs: number;
}

export type SpeedUnit = "kib" | "mib";
