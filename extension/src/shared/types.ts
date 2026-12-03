export interface ExtensionSettings {
  enabled: boolean;
  minSizeBytes: number;
  includedExtensions: string[];
  excludedExtensions: string[];
  excludedDomains: string[];
}

export interface DownloadCandidate {
  url: string;
  filename?: string;
  size?: number;
  mime?: string;
  referrer?: string;
  altHeld?: boolean;
}

export type RuleReason =
  | "matched"
  | "disabled"
  | "alt_bypass"
  | "unsupported_scheme"
  | "excluded_domain"
  | "below_min_size"
  | "excluded_extension"
  | "not_in_included_extensions";

export interface RuleDecision {
  intercept: boolean;
  reason: RuleReason;
}

export interface CookieEntry {
  name: string;
  value: string;
}

export interface HostHelloMessage {
  type: "hello";
}

export interface HostPingMessage {
  type: "ping";
}

export interface HostStatusMessage {
  type: "status";
}

export interface HostAddMessage {
  type: "add";
  url: string;
  referrer?: string;
  cookies?: string;
  user_agent?: string;
  filename?: string;
  size?: number;
  mime?: string;
  ytdlp_format?: string;
}

export interface BatchAddItem {
  url: string;
  referrer?: string;
  cookies?: string;
  user_agent?: string;
  filename?: string;
  size?: number;
  mime?: string;
  ytdlp_format?: string;
}

export interface HostAddBatchMessage {
  type: "add_batch";
  items: BatchAddItem[];
}

export type HostMessage =
  | HostHelloMessage
  | HostPingMessage
  | HostStatusMessage
  | HostAddMessage
  | HostAddBatchMessage;

export interface HostResponse {
  ok: boolean;
  version?: string;
  protocol_version?: number;
  app_running?: boolean;
  id?: string;
  message?: string;
  error?: string;
  active_count?: number;
  queued_count?: number;
  ytdlp_available?: boolean;
  added_count?: number;
  ids?: string[];
}

export interface PopupStatus {
  enabled: boolean;
  hostConnected: boolean;
  hostVersion?: string;
  appRunning: boolean;
  activeCount?: number;
  queuedCount?: number;
  ytdlpAvailable?: boolean;
  error?: string;
}

export type PageLinkTag = "a" | "video" | "audio" | "source";

export interface PageLinkItem {
  url: string;
  text: string;
  tag: PageLinkTag;
  filenameHint?: string;
}

export interface PageInspectionResult {
  hasVideoElement: boolean;
  links: PageLinkItem[];
}

export type LinkCategory =
  | "all"
  | "video"
  | "audio"
  | "archives"
  | "documents"
  | "torrents";

export interface ActiveTabInspection {
  tabUrl?: string;
  tabTitle?: string;
  isVideoPage: boolean;
  videoReason: "url_pattern" | "video_element" | "none";
  siteLabel?: string;
  links: PageLinkItem[];
  matchedUrls: string[];
  preselectedUrls: string[];
  error?: string;
}

export interface GrabMediaResponse {
  ok: boolean;
  error?: string;
}

export interface SendBatchItemInput {
  url: string;
  referrer?: string;
  filename?: string;
}

export interface SendBatchResponse {
  ok: boolean;
  addedCount: number;
  error?: string;
}

export type RuntimeMessage =
  | { type: "get_status" }
  | { type: "set_enabled"; enabled: boolean }
  | { type: "alt_click"; timestamp: number }
  | { type: "magnet_click"; url: string; referrer?: string }
  | { type: "inspect_active_tab" }
  | {
      type: "grab_media";
      url: string;
      ytdlpFormat?: string;
      referrer?: string;
      filename?: string;
    }
  | { type: "send_batch"; items: SendBatchItemInput[] };
