import type {
  BatchAddItem,
  CookieEntry,
  HostAddBatchMessage,
  HostAddMessage,
  HostHelloMessage,
  HostPingMessage,
  HostStatusMessage,
} from "./types.js";

export function buildHelloMessage(): HostHelloMessage {
  return { type: "hello" };
}

export function buildPingMessage(): HostPingMessage {
  return { type: "ping" };
}

export function buildStatusMessage(): HostStatusMessage {
  return { type: "status" };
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
  ytdlpFormat?: string;
}

export function buildBatchAddItem(input: BuildAddInput): BatchAddItem {
  const item: BatchAddItem = {
    url: input.url.trim(),
  };

  if (input.referrer && input.referrer.trim().length > 0) {
    item.referrer = input.referrer.trim();
  }

  if (input.cookies && input.cookies.length > 0) {
    const header = formatCookieHeader(input.cookies);
    if (header) {
      item.cookies = header;
    }
  }

  if (input.userAgent && input.userAgent.trim().length > 0) {
    item.user_agent = input.userAgent.trim();
  }

  const filename = sanitizeFilenameHint(input.filename);
  if (filename) {
    item.filename = filename;
  }

  if (
    typeof input.size === "number" &&
    Number.isFinite(input.size) &&
    input.size >= 0
  ) {
    item.size = Math.floor(input.size);
  }

  if (input.mime && input.mime.trim().length > 0) {
    item.mime = input.mime.trim();
  }

  if (input.ytdlpFormat && input.ytdlpFormat.trim().length > 0) {
    item.ytdlp_format = input.ytdlpFormat.trim();
  }

  return item;
}

export function buildAddMessage(input: BuildAddInput): HostAddMessage {
  return {
    type: "add",
    ...buildBatchAddItem(input),
  };
}

export function buildAddBatchMessage(
  items: BuildAddInput[],
): HostAddBatchMessage {
  return {
    type: "add_batch",
    items: items
      .filter((item) => item.url.trim().length > 0)
      .map((item) => buildBatchAddItem(item)),
  };
}
