import type { DownloadRecord, DownloadState } from "../types";

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) {
    return "--";
  }
  if (bytes === 0) return "0 B";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = bytes;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  const digits = idx === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${units[idx] ?? "B"}`;
}

export function formatSpeed(bps: number | null | undefined): string {
  if (!bps || !Number.isFinite(bps) || bps <= 0) {
    return "--";
  }
  return `${formatBytes(bps)}/s`;
}

export function formatEta(
  bytesDone: number,
  total: number | null,
  speedBps: number,
): string {
  if (!total || total <= 0 || speedBps <= 0 || bytesDone >= total) {
    return "--";
  }
  const remainingSec = Math.ceil((total - bytesDone) / speedBps);
  if (!Number.isFinite(remainingSec) || remainingSec < 0) return "--";
  if (remainingSec < 60) return `${remainingSec}s`;
  const mins = Math.floor(remainingSec / 60);
  const secs = remainingSec % 60;
  if (mins < 60) return `${mins}m ${secs}s`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  return `${hours}h ${remMins}m`;
}

export function formatTimestamp(unixSeconds: number): string {
  if (!unixSeconds || !Number.isFinite(unixSeconds)) return "--";
  const date = new Date(unixSeconds * 1000);
  return date.toLocaleString(undefined, {
    month: "short",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

export function displayName(dl: DownloadRecord): string {
  if (dl.filename && dl.filename.trim().length > 0) {
    return dl.filename;
  }
  try {
    const parsed = new URL(dl.final_url ?? dl.url);
    const parts = parsed.pathname.split("/").filter(Boolean);
    const last = parts[parts.length - 1];
    if (last) return decodeURIComponent(last);
  } catch {
    // Fall back to raw URL
  }
  return dl.url;
}

export function fullSavePath(dl: DownloadRecord): string {
  const name = displayName(dl);
  const dir = dl.dir.replace(/\/+$/, "");
  return `${dir}/${name}`;
}

export function progressPercent(dl: DownloadRecord): number {
  if (
    dl.status === "completed" ||
    dl.status === "verified" ||
    dl.status === "seeding"
  ) {
    return 100;
  }
  if (!dl.size || dl.size <= 0) {
    return 0;
  }
  return Math.min(100, Math.max(0, (dl.bytes_done / dl.size) * 100));
}

export function statusLabel(status: DownloadState): string {
  switch (status) {
    case "queued":
      return "Queued";
    case "probing":
      return "Probing";
    case "downloading":
      return "Downloading";
    case "seeding":
      return "Seeding";
    case "paused":
      return "Paused";
    case "completed":
      return "Completed";
    case "verified":
      return "Verified";
    case "checksum_mismatch":
      return "Checksum mismatch";
    case "cancelled":
      return "Cancelled";
    case "failed":
      return "Failed";
    case "auth_required":
      return "Auth required";
  }
}

const VIDEO_EXTENSIONS =
  /\.(mp4|mkv|webm|avi|mov|m4v|wmv|flv|ts|m2ts|mpg|mpeg|ogv)(?:$|[?#])/i;

export function isTorrentInput(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) return false;
  const lower = trimmed.toLowerCase();
  if (lower.startsWith("magnet:")) return true;
  if (!trimmed.includes("://") && /\.torrent$/i.test(trimmed)) return true;
  try {
    const parsed = new URL(trimmed);
    if (
      (parsed.protocol === "http:" ||
        parsed.protocol === "https:" ||
        parsed.protocol === "file:") &&
      /\.torrent$/i.test(parsed.pathname)
    ) {
      return true;
    }
  } catch {
    // Ignore parse errors
  }
  return false;
}

export function isTorrentDownload(dl: DownloadRecord): boolean {
  if (isTorrentInput(dl.url)) {
    return true;
  }
  return Boolean(dl.filename && dl.filename.toLowerCase().endsWith(".torrent"));
}

export function isVideoDownload(dl: DownloadRecord): boolean {
  if (dl.category === "video") return true;
  if (dl.filename && VIDEO_EXTENSIONS.test(dl.filename.trim())) return true;
  if (dl.final_url && VIDEO_EXTENSIONS.test(dl.final_url.trim())) return true;
  return VIDEO_EXTENSIONS.test(dl.url.trim());
}

export function canStreamTorrentVideo(dl: DownloadRecord): boolean {
  return (
    isTorrentDownload(dl) &&
    isVideoDownload(dl) &&
    (dl.status === "downloading" ||
      dl.status === "seeding" ||
      dl.status === "completed")
  );
}

export function parseUrlLines(raw: string): { valid: string[]; invalid: string[] } {
  const valid: string[] = [];
  const invalid: string[] = [];
  const seen = new Set<string>();

  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    if (/^magnet:/i.test(trimmed)) {
      if (!seen.has(trimmed)) {
        seen.add(trimmed);
        valid.push(trimmed);
      }
      continue;
    }
    if (!trimmed.includes("://") && /\.torrent$/i.test(trimmed)) {
      if (!seen.has(trimmed)) {
        seen.add(trimmed);
        valid.push(trimmed);
      }
      continue;
    }
    try {
      const parsed = new URL(trimmed);
      if (
        parsed.protocol === "http:" ||
        parsed.protocol === "https:" ||
        (parsed.protocol === "file:" && /\.torrent$/i.test(parsed.pathname))
      ) {
        const normalized = parsed.toString();
        if (!seen.has(normalized)) {
          seen.add(normalized);
          valid.push(normalized);
        }
      } else {
        invalid.push(trimmed);
      }
    } catch {
      invalid.push(trimmed);
    }
  }
  return { valid, invalid };
}

export function parseHeaderLines(raw: string): [string, string][] {
  const headers: [string, string][] = [];
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const idx = trimmed.indexOf(":");
    if (idx <= 0) continue;
    const name = trimmed.slice(0, idx).trim();
    const value = trimmed.slice(idx + 1).trim();
    if (name && value) {
      headers.push([name, value]);
    }
  }
  return headers;
}

export function formatMinutesToHHMM(minutes: number): string {
  const clamped = Math.max(0, Math.min(1440, Math.floor(minutes)));
  const h = Math.floor(clamped / 60);
  const m = clamped % 60;
  return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}`;
}

export function parseHHMMToMinutes(hhmm: string): number {
  const parts = hhmm.split(":");
  const h = Number(parts[0] ?? 0);
  const m = Number(parts[1] ?? 0);
  if (!Number.isFinite(h) || !Number.isFinite(m)) return 0;
  return Math.max(0, Math.min(1440, h * 60 + m));
}
