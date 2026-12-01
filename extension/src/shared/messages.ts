import type {
  CookieEntry,
  HostAddMessage,
  HostHelloMessage,
  HostPingMessage,
} from "./types.js";

export function buildHelloMessage(): HostHelloMessage {
  return { type: "hello" };
}

export function buildPingMessage(): HostPingMessage {
  return { type: "ping" };
}

export function formatCookieHeader(cookies: CookieEntry[]): string | undefined {
  const parts: string[] = [];
  for (const cookie of cookies) {
    const name = cookie.name.trim();
    if (!name) {
      continue;
    }
    parts.push(`${name}=${cookie.value}`);
  }
  return parts.length > 0 ? parts.join("; ") : undefined;
}

export function sanitizeFilenameHint(raw?: string): string | undefined {
  if (!raw) {
    return undefined;
  }
  const base = raw.replace(/\\/g, "/").split("/").pop()?.trim();
  if (!base || base === "." || base === "..") {
    return undefined;
  }
  return base;
}

export interface BuildAddInput {
  url: string;
  referrer?: string;
  cookies?: CookieEntry[];
  userAgent?: string;
  filename?: string;
  size?: number;
  mime?: string;
}

export function buildAddMessage(input: BuildAddInput): HostAddMessage {
  const msg: HostAddMessage = {
    type: "add",
    url: input.url.trim(),
  };

  if (input.referrer && input.referrer.trim().length > 0) {
    msg.referrer = input.referrer.trim();
  }

  if (input.cookies && input.cookies.length > 0) {
    const header = formatCookieHeader(input.cookies);
    if (header) {
      msg.cookies = header;
    }
  }

  if (input.userAgent && input.userAgent.trim().length > 0) {
    msg.user_agent = input.userAgent.trim();
  }

  const filename = sanitizeFilenameHint(input.filename);
  if (filename) {
    msg.filename = filename;
  }

  if (
    typeof input.size === "number" &&
    Number.isFinite(input.size) &&
    input.size >= 0
  ) {
    msg.size = Math.floor(input.size);
  }

  if (input.mime && input.mime.trim().length > 0) {
    msg.mime = input.mime.trim();
  }

  return msg;
}
