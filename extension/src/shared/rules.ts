import type {
  DownloadCandidate,
  ExtensionSettings,
  RuleDecision,
} from "./types.js";

export function normalizeExtension(raw: string): string {
  return raw.trim().toLowerCase().replace(/^\.+/, "");
}

export function normalizeDomain(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/^https?:\/\//, "")
    .replace(/\/.*$/, "")
    .replace(/^\*\./, "")
    .replace(/^\.+/, "");
}

export function parseListInput(raw: string): string[] {
  return raw
    .split(/[\s,;]+/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

export function extractHostname(urlStr: string): string | null {
  try {
    const parsed = new URL(urlStr);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return null;
    }
    return parsed.hostname.toLowerCase();
  } catch {
    return null;
  }
}

export function isHttpUrl(urlStr: string): boolean {
  return extractHostname(urlStr) !== null;
}

export function isMagnetUrl(urlStr: string): boolean {
  return /^magnet:/i.test(urlStr.trim());
}

export function isTorrentCandidate(candidate: DownloadCandidate): boolean {
  if (isMagnetUrl(candidate.url)) {
    return true;
  }
  const ext = extractExtension(candidate.filename, candidate.url);
  if (ext === "torrent") {
    return true;
  }
  if (
    candidate.mime &&
    candidate.mime.split(";")[0]?.trim().toLowerCase() ===
      "application/x-bittorrent"
  ) {
    return true;
  }
  return false;
}

export function domainMatches(hostname: string, pattern: string): boolean {
  const host = hostname.trim().toLowerCase();
  const norm = normalizeDomain(pattern);
  if (!host || !norm) {
    return false;
  }
  return host === norm || host.endsWith(`.${norm}`);
}

export function extractExtension(
  filename?: string,
  urlStr?: string,
): string | null {
  const fromFilename = filename ? extensionFromPath(filename) : null;
  if (fromFilename) {
    return fromFilename;
  }
  if (!urlStr) {
    return null;
  }
  try {
    const parsed = new URL(urlStr);
    return extensionFromPath(parsed.pathname);
  } catch {
    return null;
  }
}

function extensionFromPath(pathStr: string): string | null {
  const base = pathStr.replace(/\\/g, "/").split("/").pop() ?? "";
  const trimmed = base.trim();
  if (!trimmed || trimmed.startsWith(".") && trimmed.indexOf(".", 1) === -1) {
    return null;
  }
  const dot = trimmed.lastIndexOf(".");
  if (dot <= 0 || dot === trimmed.length - 1) {
    return null;
  }
  const ext = trimmed.slice(dot + 1).toLowerCase();
  if (!/^[a-z0-9]{1,16}$/.test(ext)) {
    return null;
  }
  return ext;
}

export function shouldInterceptDownload(
  candidate: DownloadCandidate,
  settings: ExtensionSettings,
): RuleDecision {
  if (!settings.enabled) {
    return { intercept: false, reason: "disabled" };
  }

  if (candidate.altHeld) {
    return { intercept: false, reason: "alt_bypass" };
  }

  if (isMagnetUrl(candidate.url)) {
    return { intercept: true, reason: "matched" };
  }

  const hostname = extractHostname(candidate.url);
  if (!hostname) {
    return { intercept: false, reason: "unsupported_scheme" };
  }

  const excludedDomains = settings.excludedDomains
    .map(normalizeDomain)
    .filter((d) => d.length > 0);
  if (excludedDomains.some((pattern) => domainMatches(hostname, pattern))) {
    return { intercept: false, reason: "excluded_domain" };
  }

  const isTorrent = isTorrentCandidate(candidate);

  if (
    !isTorrent &&
    settings.minSizeBytes > 0 &&
    typeof candidate.size === "number" &&
    Number.isFinite(candidate.size) &&
    candidate.size >= 0 &&
    candidate.size < settings.minSizeBytes
  ) {
    return { intercept: false, reason: "below_min_size" };
  }

  const ext = extractExtension(candidate.filename, candidate.url);
  const excludedExts = new Set(
    settings.excludedExtensions
      .map(normalizeExtension)
      .filter((e) => e.length > 0),
  );
  if (ext && excludedExts.has(ext)) {
    return { intercept: false, reason: "excluded_extension" };
  }

  const includedExts = new Set(
    settings.includedExtensions
      .map(normalizeExtension)
      .filter((e) => e.length > 0),
  );
  if (includedExts.size > 0 && (!ext || !includedExts.has(ext))) {
    return { intercept: false, reason: "not_in_included_extensions" };
  }

  return { intercept: true, reason: "matched" };
}

/**
 * Filters a batch of page links (e.g. from "Download all links with Photon")
 * by HTTP(S) scheme, deduplication, excluded domains, and extension include/exclude rules.
 */
export function filterBatchLinks(
  urls: string[],
  settings: ExtensionSettings,
): string[] {
  const seen = new Set<string>();
  const excludedDomains = settings.excludedDomains
    .map(normalizeDomain)
    .filter((d) => d.length > 0);
  const excludedExts = new Set(
    settings.excludedExtensions
      .map(normalizeExtension)
      .filter((e) => e.length > 0),
  );
  const includedExts = new Set(
    settings.includedExtensions
      .map(normalizeExtension)
      .filter((e) => e.length > 0),
  );

  const result: string[] = [];
  for (const rawUrl of urls) {
    const trimmed = rawUrl.trim();
    if (!trimmed || seen.has(trimmed)) {
      continue;
    }
    if (isMagnetUrl(trimmed)) {
      seen.add(trimmed);
      result.push(trimmed);
      continue;
    }
    const hostname = extractHostname(trimmed);
    if (!hostname) {
      continue;
    }
    if (excludedDomains.some((pattern) => domainMatches(hostname, pattern))) {
      continue;
    }
    const ext = extractExtension(undefined, trimmed);
    if (ext && excludedExts.has(ext)) {
      continue;
    }
    if (includedExts.size > 0 && (!ext || !includedExts.has(ext))) {
      continue;
    }
    seen.add(trimmed);
    result.push(trimmed);
  }
  return result;
}
