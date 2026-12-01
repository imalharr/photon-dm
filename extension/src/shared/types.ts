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

export interface HostAddMessage {
  type: "add";
  url: string;
  referrer?: string;
  cookies?: string;
  user_agent?: string;
  filename?: string;
  size?: number;
  mime?: string;
}

export type HostMessage = HostHelloMessage | HostPingMessage | HostAddMessage;

export interface HostResponse {
  ok: boolean;
  version?: string;
  protocol_version?: number;
  app_running?: boolean;
  id?: string;
  message?: string;
  error?: string;
}

export interface PopupStatus {
  enabled: boolean;
  hostConnected: boolean;
  hostVersion?: string;
  appRunning: boolean;
  error?: string;
}

export type RuntimeMessage =
  | { type: "get_status" }
  | { type: "set_enabled"; enabled: boolean }
  | { type: "alt_click"; timestamp: number }
  | { type: "magnet_click"; url: string; referrer?: string };
