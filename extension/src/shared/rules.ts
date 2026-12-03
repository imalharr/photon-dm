import type {
  DownloadCandidate,
  ExtensionSettings,
  LinkCategory,
  PageLinkItem,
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

const VIDEO_EXTENSIONS = new Set([
  "mp4",
  "mkv",
  "webm",
  "avi",
  "mov",
  "m4v",
  "flv",
  "wmv",
  "ts",
  "m3u8",
  "mpd",
  "ogv",
]);

const AUDIO_EXTENSIONS = new Set([
  "mp3",
  "flac",
  "wav",
  "aac",
  "ogg",
  "opus",
  "m4a",
  "wma",
  "alac",
]);

const ARCHIVE_EXTENSIONS = new Set([
  "zip",
  "tar",
  "gz",
  "bz2",
  "xz",
  "zst",
  "7z",
  "rar",
  "tgz",
  "tbz2",
  "txz",
  "iso",
  "img",
  "dmg",
  "deb",
  "rpm",
  "appimage",
  "apk",
  "exe",
  "msi",
]);

const DOCUMENT_EXTENSIONS = new Set([
  "pdf",
  "epub",
  "mobi",
  "djvu",
  "doc",
  "docx",
  "xls",
  "xlsx",
  "ppt",
  "pptx",
  "odt",
  "ods",
  "odp",
  "csv",
  "txt",
  "md",
  "rtf",
]);

const TORRENT_EXTENSIONS = new Set(["torrent"]);

export type DetectedLinkCategory =
  | "video"
  | "audio"
  | "archives"
  | "documents"
  | "torrents"
  | "other";

export function getLinkCategory(item: PageLinkItem): DetectedLinkCategory {
  if (isMagnetUrl(item.url)) {
    return "torrents";
  }
  const ext = extractExtension(item.filenameHint, item.url);
  if (ext) {
    if (TORRENT_EXTENSIONS.has(ext)) {
      return "torrents";
    }
    if (VIDEO_EXTENSIONS.has(ext)) {
      return "video";
    }
    if (AUDIO_EXTENSIONS.has(ext)) {
      return "audio";
    }
    if (ARCHIVE_EXTENSIONS.has(ext)) {
      return "archives";
    }
    if (DOCUMENT_EXTENSIONS.has(ext)) {
      return "documents";
    }
  }
  if (item.tag === "audio") {
    return "audio";
  }
  if (item.tag === "video" || item.tag === "source") {
    return "video";
  }
  return "other";
}

export function isLinkPreselected(
  item: PageLinkItem,
  settings: ExtensionSettings,
): boolean {
  if (
    isMagnetUrl(item.url) ||
    item.tag === "video" ||
    item.tag === "audio" ||
    item.tag === "source"
  ) {
    return true;
  }

  const ext = extractExtension(item.filenameHint, item.url);
  const includedExts = new Set(
    settings.includedExtensions
      .map(normalizeExtension)
      .filter((e) => e.length > 0),
  );
  if (includedExts.size > 0) {
    return Boolean(ext && includedExts.has(ext));
  }

  return getLinkCategory(item) !== "other";
}

function normalizePageLinkUrl(rawUrl: string): string | null {
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    return null;
  }
  if (isMagnetUrl(trimmed)) {
    return trimmed;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return null;
    }
    parsed.hash = "";
    return parsed.toString();
  } catch {
    return null;
  }
}

function globMatchCi(pattern: string, text: string): boolean {
  const p = pattern.toLowerCase();
  const t = text.toLowerCase();
  let pi = 0;
  let ti = 0;
  let starIdx = -1;
  let matchIdx = 0;

  while (ti < t.length) {
    if (pi < p.length && (p[pi] === "?" || p[pi] === t[ti])) {
      pi += 1;
      ti += 1;
    } else if (pi < p.length && p[pi] === "*") {
      starIdx = pi;
      matchIdx = ti;
      pi += 1;
    } else if (starIdx !== -1) {
      pi = starIdx + 1;
      matchIdx += 1;
      ti = matchIdx;
    } else {
      return false;
    }
  }

  while (pi < p.length && p[pi] === "*") {
    pi += 1;
  }

  return pi === p.length;
}

function matchesFilterText(item: PageLinkItem, rawQuery: string): boolean {
  const query = rawQuery.trim().toLowerCase();
  if (!query) {
    return true;
  }
  const candidates = [item.url, item.text, item.filenameHint ?? ""];
  if (query.includes("*") || query.includes("?")) {
    const pattern = query.startsWith("*") ? query : `*${query}*`;
    return candidates.some((c) => globMatchCi(pattern, c));
  }
  return candidates.some((c) => c.toLowerCase().includes(query));
}

export interface ExtractPageLinksOptions {
  filterText?: string;
  categoryFilter?: LinkCategory;
  ignoreIncludedExtensions?: boolean;
}

export function extractAndFilterPageLinks(
  items: PageLinkItem[],
  settings: ExtensionSettings,
  options?: ExtractPageLinksOptions,
): PageLinkItem[] {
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

  const categoryFilter = options?.categoryFilter ?? "all";
  const filterText = options?.filterText ?? "";
  const ignoreIncluded = options?.ignoreIncludedExtensions === true;

  const result: PageLinkItem[] = [];

  for (const rawItem of items) {
    const normalizedUrl = normalizePageLinkUrl(rawItem.url);
    if (!normalizedUrl || seen.has(normalizedUrl)) {
      continue;
    }

    const magnet = isMagnetUrl(normalizedUrl);
    if (!magnet) {
      const hostname = extractHostname(normalizedUrl);
      if (!hostname) {
        continue;
      }
      if (excludedDomains.some((pattern) => domainMatches(hostname, pattern))) {
        continue;
      }
      const ext = extractExtension(rawItem.filenameHint, normalizedUrl);
      if (ext && excludedExts.has(ext)) {
        continue;
      }
      if (!ignoreIncluded && includedExts.size > 0 && (!ext || !includedExts.has(ext))) {
        continue;
      }
    }

    const normalizedItem: PageLinkItem = {
      ...rawItem,
      url: normalizedUrl,
      text: rawItem.text.trim(),
    };

    if (
      categoryFilter !== "all" &&
      getLinkCategory(normalizedItem) !== categoryFilter
    ) {
      continue;
    }

    if (filterText.trim().length > 0 && !matchesFilterText(normalizedItem, filterText)) {
      continue;
    }

    seen.add(normalizedUrl);
    result.push(normalizedItem);
  }

  return result;
}
