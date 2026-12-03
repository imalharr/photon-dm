import {
  type BrowserDownloadItem,
  type BrowserTab,
  type ContextMenuClickInfo,
  getBrowserApi,
} from "../shared/browserApi.js";
import {
  ALT_BYPASS_SESSION_KEY,
  ALT_BYPASS_WINDOW_MS,
  BADGE_ALARM_NAME,
  BADGE_BACKGROUND_COLOR,
  BADGE_POLL_PERIOD_MINUTES,
  NATIVE_HOST_NAME,
} from "../shared/constants.js";
import { DEFAULT_YTDLP_FORMAT, detectVideoPage } from "../shared/media.js";
import {
  type BuildAddInput,
  buildAddBatchMessage,
  buildAddMessage,
  buildHelloMessage,
  buildStatusMessage,
} from "../shared/messages.js";
import {
  extractAndFilterPageLinks,
  filterBatchLinks,
  isHttpUrl,
  isLinkPreselected,
  isMagnetUrl,
  shouldInterceptDownload,
} from "../shared/rules.js";
import { loadSettings, saveSettings } from "../shared/storage.js";
import type {
  ActiveTabInspection,
  CookieEntry,
  GrabMediaResponse,
  PopupStatus,
  RuntimeMessage,
  SendBatchItemInput,
  SendBatchResponse,
} from "../shared/types.js";

export const MENU_DOWNLOAD_LINK = "photon-download-link";
export const MENU_DOWNLOAD_SELECTION = "photon-download-selection";
export const MENU_GRAB_MEDIA = "photon-grab-media";
export const MENU_GRAB_PAGE_LINKS = "photon-grab-page-links";

export { BADGE_ALARM_NAME };

let lastAltClickTimestamp = 0;

export function resetAltBypassMemoryForTests(): void {
  lastAltClickTimestamp = 0;
}

export async function recordAltClick(timestamp = Date.now()): Promise<void> {
  lastAltClickTimestamp = timestamp;
  const api = getBrowserApi();
  await api.sessionStorageSet({ [ALT_BYPASS_SESSION_KEY]: timestamp });
}

export async function isAltBypassActive(now = Date.now()): Promise<boolean> {
  let effectiveTimestamp = lastAltClickTimestamp;

  if (effectiveTimestamp === 0 || now - effectiveTimestamp > ALT_BYPASS_WINDOW_MS) {
    const api = getBrowserApi();
    const sessionData = await api.sessionStorageGet(ALT_BYPASS_SESSION_KEY);
    const stored = sessionData[ALT_BYPASS_SESSION_KEY];
    if (typeof stored === "number" && Number.isFinite(stored) && stored > effectiveTimestamp) {
      effectiveTimestamp = stored;
      lastAltClickTimestamp = stored;
    }
  }

  return (
    effectiveTimestamp > 0 &&
    now - effectiveTimestamp >= 0 &&
    now - effectiveTimestamp <= ALT_BYPASS_WINDOW_MS
  );
}

async function applyActiveBadge(count: number): Promise<void> {
  const api = getBrowserApi();
  if (count > 0) {
    const text = count > 99 ? "99+" : String(count);
    await api.setBadgeBackgroundColor(BADGE_BACKGROUND_COLOR);
    await api.setBadgeText(text);
  } else {
    await api.setBadgeText("");
  }
}

export async function refreshActiveBadge(): Promise<number> {
  const api = getBrowserApi();
  try {
    const resp = await api.sendNativeMessage(
      NATIVE_HOST_NAME,
      buildStatusMessage(),
    );
    if (
      resp &&
      resp.ok &&
      resp.app_running &&
      typeof resp.active_count === "number" &&
      resp.active_count > 0
    ) {
      await applyActiveBadge(resp.active_count);
      return resp.active_count;
    }
    await applyActiveBadge(0);
    return 0;
  } catch {
    await applyActiveBadge(0);
    return 0;
  }
}

export async function sendUrlToHostDetailed(params: {
  url: string;
  referrer?: string;
  filename?: string;
  size?: number;
  mime?: string;
  ytdlpFormat?: string;
}): Promise<{ ok: boolean; error?: string }> {
  const api = getBrowserApi();
  const cookies = await api.getCookiesForUrl(params.url);
  const userAgent =
    typeof navigator !== "undefined" && typeof navigator.userAgent === "string"
      ? navigator.userAgent
      : undefined;
  const msg = buildAddMessage({
    url: params.url,
    referrer: params.referrer,
    cookies,
    userAgent,
    filename: params.filename,
    size: params.size,
    mime: params.mime,
    ytdlpFormat: params.ytdlpFormat,
  });

  try {
    const resp = await api.sendNativeMessage(NATIVE_HOST_NAME, msg);
    if (resp && resp.ok === true) {
      return { ok: true };
    }
    return {
      ok: false,
      error: resp?.error ?? "Native host rejected the download request",
    };
  } catch (err) {
    return {
      ok: false,
      error:
        err instanceof Error
          ? err.message
          : "Native host is not installed or unreachable",
    };
  }
}

export async function sendUrlToHost(params: {
  url: string;
  referrer?: string;
  filename?: string;
  size?: number;
  mime?: string;
  ytdlpFormat?: string;
}): Promise<boolean> {
  const res = await sendUrlToHostDetailed(params);
  return res.ok;
}

export async function sendBatchToHost(
  items: SendBatchItemInput[],
): Promise<SendBatchResponse> {
  const validInputs = items.filter(
    (item) => isHttpUrl(item.url) || isMagnetUrl(item.url),
  );
  if (validInputs.length === 0) {
    return {
      ok: false,
      addedCount: 0,
      error: "No valid HTTP(S) or magnet links selected.",
    };
  }

  const api = getBrowserApi();
  const userAgent =
    typeof navigator !== "undefined" && typeof navigator.userAgent === "string"
      ? navigator.userAgent
      : undefined;

  const cookieCache = new Map<string, Promise<CookieEntry[]>>();
  const getCookiesCached = (url: string): Promise<CookieEntry[]> => {
    if (isMagnetUrl(url)) {
      return Promise.resolve([]);
    }
    let key = url;
    try {
      key = new URL(url).origin;
    } catch {
      key = url;
    }
    let cached = cookieCache.get(key);
    if (!cached) {
      cached = api.getCookiesForUrl(url);
      cookieCache.set(key, cached);
    }
    return cached;
  };

  const addInputs: BuildAddInput[] = await Promise.all(
    validInputs.map(async (item) => ({
      url: item.url,
      referrer: item.referrer,
      cookies: await getCookiesCached(item.url),
      userAgent,
      filename: item.filename,
    })),
  );

  const batchMsg = buildAddBatchMessage(addInputs);

  try {
    const resp = await api.sendNativeMessage(NATIVE_HOST_NAME, batchMsg);
    if (resp && resp.ok) {
      const addedCount =
        typeof resp.added_count === "number"
          ? resp.added_count
          : batchMsg.items.length;
      return { ok: true, addedCount };
    }

    const errText = resp?.error ?? "Native host rejected batch request";
    const looksLikeUnknownBatch =
      /unknown variant.*add_batch|unknown variant `add_batch`|add_batch.*not supported/i.test(
        errText,
      );

    if (!looksLikeUnknownBatch) {
      return { ok: false, addedCount: 0, error: errText };
    }
  } catch (err) {
    return {
      ok: false,
      addedCount: 0,
      error:
        err instanceof Error
          ? err.message
          : "Native host is not installed or unreachable",
    };
  }

  // Fallback for older photon-host binaries that do not understand `add_batch`.
  let addedCount = 0;
  let firstError: string | undefined;
  for (const input of addInputs) {
    try {
      const resp = await api.sendNativeMessage(
        NATIVE_HOST_NAME,
        buildAddMessage(input),
      );
      if (resp && resp.ok) {
        addedCount += 1;
      } else if (!firstError) {
        firstError = resp?.error ?? "Native host rejected download";
      }
    } catch (err) {
      if (!firstError) {
        firstError =
          err instanceof Error ? err.message : "Failed to send download";
      }
    }
  }

  if (addedCount > 0) {
    return { ok: true, addedCount };
  }
  return {
    ok: false,
    addedCount: 0,
    error: firstError ?? "Failed to queue links in Photon",
  };
}

export async function handleDownloadItem(
  item: BrowserDownloadItem,
): Promise<boolean> {
  const settings = await loadSettings();
  const effectiveUrl = item.finalUrl || item.url;
  const rawSize =
    typeof item.totalBytes === "number" && item.totalBytes >= 0
      ? item.totalBytes
      : typeof item.fileSize === "number" && item.fileSize >= 0
        ? item.fileSize
        : undefined;
  const altHeld = await isAltBypassActive();

  const decision = shouldInterceptDownload(
    {
      url: effectiveUrl,
      filename: item.filename,
      size: rawSize,
      mime: item.mime,
      referrer: item.referrer,
      altHeld,
    },
    settings,
  );

  if (!decision.intercept) {
    return false;
  }

  // Only cancel the browser's download after the native host acknowledges receipt.
  const accepted = await sendUrlToHost({
    url: effectiveUrl,
    referrer: item.referrer,
    filename: item.filename,
    size: rawSize,
    mime: item.mime,
  });

  if (!accepted) {
    return false;
  }

  const api = getBrowserApi();
  try {
    await api.cancelDownload(item.id);
  } catch {
    // Download may already have completed or been cancelled.
  }
  try {
    await api.eraseDownload(item.id);
  } catch {
    // Best-effort cleanup of the cancelled entry from browser history.
  }

  if (api.raw.action) {
    void refreshActiveBadge();
  }

  return true;
}

export async function setupContextMenus(): Promise<void> {
  const api = getBrowserApi();
  if (!api.raw.contextMenus) {
    return;
  }
  try {
    await api.removeAllContextMenus();
  } catch {
    // Continue creating menu items even if removeAll fails on first install.
  }

  api.raw.contextMenus.create({
    id: MENU_DOWNLOAD_LINK,
    title: "Download with Photon",
    contexts: ["link"],
  });

  api.raw.contextMenus.create({
    id: MENU_DOWNLOAD_SELECTION,
    title: "Download all links with Photon",
    contexts: ["selection"],
  });

  api.raw.contextMenus.create({
    id: MENU_GRAB_MEDIA,
    title: "Grab video with Photon (yt-dlp)",
    contexts: ["page", "video", "audio"],
  });

  api.raw.contextMenus.create({
    id: MENU_GRAB_PAGE_LINKS,
    title: "Download all page links with Photon",
    contexts: ["page"],
  });
}

export async function handleContextMenuClick(
  info: ContextMenuClickInfo,
  tab?: BrowserTab,
): Promise<void> {
  if (info.menuItemId === MENU_DOWNLOAD_LINK) {
    if (info.linkUrl && (isHttpUrl(info.linkUrl) || isMagnetUrl(info.linkUrl))) {
      const ok = await sendUrlToHost({
        url: info.linkUrl,
        referrer: info.pageUrl || tab?.url,
      });
      if (ok && getBrowserApi().raw.action) {
        await refreshActiveBadge();
      }
    }
    return;
  }

  if (info.menuItemId === MENU_DOWNLOAD_SELECTION && tab?.id !== undefined) {
    const api = getBrowserApi();
    const settings = await loadSettings();
    const rawLinks = await api.collectSelectionLinks(tab.id);
    const filtered = filterBatchLinks(rawLinks, settings);
    const referrer = info.pageUrl || tab.url;
    for (const url of filtered) {
      await sendUrlToHost({ url, referrer });
    }
    if (filtered.length > 0 && api.raw.action) {
      await refreshActiveBadge();
    }
    return;
  }

  if (info.menuItemId === MENU_GRAB_MEDIA) {
    const candidateUrl =
      (info.pageUrl && isHttpUrl(info.pageUrl) ? info.pageUrl : undefined) ||
      (tab?.url && isHttpUrl(tab.url) ? tab.url : undefined) ||
      (info.srcUrl && isHttpUrl(info.srcUrl) ? info.srcUrl : undefined) ||
      (info.linkUrl && isHttpUrl(info.linkUrl) ? info.linkUrl : undefined);
    if (candidateUrl) {
      const result = await sendUrlToHostDetailed({
        url: candidateUrl,
        referrer: info.pageUrl || tab?.url,
        ytdlpFormat: DEFAULT_YTDLP_FORMAT,
      });
      if (result.ok) {
        await refreshActiveBadge();
      }
    }
    return;
  }

  if (info.menuItemId === MENU_GRAB_PAGE_LINKS && tab?.id !== undefined) {
    const api = getBrowserApi();
    const settings = await loadSettings();
    const inspection = await api.inspectActivePage(tab.id);
    const filtered = filterBatchLinks(
      inspection.links.map((l) => l.url),
      settings,
    );
    if (filtered.length === 0) {
      return;
    }
    const referrer = info.pageUrl || tab.url;
    const result = await sendBatchToHost(
      filtered.map((url) => ({ url, referrer })),
    );
    if (result.ok) {
      await refreshActiveBadge();
    }
  }
}

export async function inspectActiveTab(): Promise<ActiveTabInspection> {
  const api = getBrowserApi();
  const tab = await api.getActiveTab();
  if (!tab || tab.id === undefined || !tab.url || !isHttpUrl(tab.url)) {
    return {
      tabUrl: tab?.url,
      tabTitle: tab?.title,
      isVideoPage: false,
      videoReason: "none",
      links: [],
      matchedUrls: [],
      preselectedUrls: [],
    };
  }

  const [settings, inspection] = await Promise.all([
    loadSettings(),
    api.inspectActivePage(tab.id),
  ]);

  const videoInfo = detectVideoPage(tab.url, inspection.hasVideoElement);
  const allValidLinks = extractAndFilterPageLinks(inspection.links, settings, {
    ignoreIncludedExtensions: true,
  });
  const ruleMatchedLinks = extractAndFilterPageLinks(inspection.links, settings);
  const matchedUrls = ruleMatchedLinks.map((item) => item.url);
  const preselectedUrls = ruleMatchedLinks
    .filter((item) => isLinkPreselected(item, settings))
    .map((item) => item.url);

  return {
    tabUrl: tab.url,
    tabTitle: tab.title,
    isVideoPage: videoInfo.isVideoPage,
    videoReason: videoInfo.reason,
    siteLabel: videoInfo.siteLabel,
    links: allValidLinks,
    matchedUrls,
    preselectedUrls,
  };
}

export async function queryPopupStatus(): Promise<PopupStatus> {
  const api = getBrowserApi();
  const settings = await loadSettings();

  try {
    const resp = await api.sendNativeMessage(
      NATIVE_HOST_NAME,
      buildHelloMessage(),
    );
    if (resp && resp.ok) {
      let appRunning = Boolean(resp.app_running);
      let activeCount: number | undefined;
      let queuedCount: number | undefined;
      let ytdlpAvailable: boolean | undefined;

      try {
        const statusResp = await api.sendNativeMessage(
          NATIVE_HOST_NAME,
          buildStatusMessage(),
        );
        if (
          statusResp &&
          statusResp.ok &&
          typeof statusResp.active_count === "number"
        ) {
          if (typeof statusResp.app_running === "boolean") {
            appRunning = statusResp.app_running;
          }
          activeCount = appRunning ? statusResp.active_count : 0;
          if (typeof statusResp.queued_count === "number") {
            queuedCount = appRunning ? statusResp.queued_count : 0;
          }
          if (typeof statusResp.ytdlp_available === "boolean") {
            ytdlpAvailable = statusResp.ytdlp_available;
          }
          if (api.raw.action) {
            await applyActiveBadge(activeCount);
          }
        }
      } catch {
        // Older host without `status` support; preserve hello response fields.
      }

      const result: PopupStatus = {
        enabled: settings.enabled,
        hostConnected: true,
        hostVersion: resp.version,
        appRunning,
      };
      if (activeCount !== undefined) {
        result.activeCount = activeCount;
      }
      if (queuedCount !== undefined) {
        result.queuedCount = queuedCount;
      }
      if (ytdlpAvailable !== undefined) {
        result.ytdlpAvailable = ytdlpAvailable;
      }
      return result;
    }
    return {
      enabled: settings.enabled,
      hostConnected: false,
      appRunning: false,
      error: resp?.error ?? "Native host returned an error",
    };
  } catch (err) {
    return {
      enabled: settings.enabled,
      hostConnected: false,
      appRunning: false,
      error:
        err instanceof Error
          ? err.message
          : "Native host is not installed or unreachable",
    };
  }
}

export function registerListeners(): void {
  const api = getBrowserApi();

  api.createAlarm(BADGE_ALARM_NAME, BADGE_POLL_PERIOD_MINUTES);

  api.raw.runtime.onInstalled.addListener(() => {
    void setupContextMenus();
    api.createAlarm(BADGE_ALARM_NAME, BADGE_POLL_PERIOD_MINUTES);
    void refreshActiveBadge();
  });

  api.raw.runtime.onStartup.addListener(() => {
    void setupContextMenus();
    api.createAlarm(BADGE_ALARM_NAME, BADGE_POLL_PERIOD_MINUTES);
    void refreshActiveBadge();
  });

  api.raw.alarms?.onAlarm.addListener((alarm) => {
    if (alarm.name === BADGE_ALARM_NAME) {
      void refreshActiveBadge();
    }
  });

  if (api.raw.contextMenus) {
    api.raw.contextMenus.onClicked.addListener((info, tab) => {
      void handleContextMenuClick(info, tab);
    });
  }

  // Chrome-family browsers provide onDeterminingFilename with final filename and MIME type.
  // Firefox does not expose onDeterminingFilename, so it falls back to onCreated.
  if (api.raw.downloads.onDeterminingFilename) {
    api.raw.downloads.onDeterminingFilename.addListener((item, suggest) => {
      void handleDownloadItem(item)
        .catch(() => false)
        .finally(() => {
          try {
            suggest();
          } catch {
            // Ignore errors if the download was already cancelled and erased.
          }
        });
      return true;
    });
  } else {
    api.raw.downloads.onCreated.addListener((item) => {
      void handleDownloadItem(item).catch(() => false);
    });
  }

  api.raw.runtime.onMessage.addListener((rawMsg, _sender, sendResponse) => {
    const msg = rawMsg as RuntimeMessage | undefined;
    if (!msg || typeof msg !== "object" || !("type" in msg)) {
      return undefined;
    }

    if (msg.type === "alt_click") {
      const ts = typeof msg.timestamp === "number" ? msg.timestamp : Date.now();
      void recordAltClick(ts)
        .then(() => sendResponse({ ok: true }))
        .catch(() => sendResponse({ ok: false }));
      return true;
    }

    if (msg.type === "magnet_click") {
      void loadSettings()
        .then(async (settings) => {
          if (!settings.enabled || !isMagnetUrl(msg.url)) {
            return false;
          }
          const ok = await sendUrlToHost({ url: msg.url, referrer: msg.referrer });
          if (ok && api.raw.action) {
            void refreshActiveBadge();
          }
          return ok;
        })
        .then((ok) => sendResponse({ ok }))
        .catch(() => sendResponse({ ok: false }));
      return true;
    }

    if (msg.type === "get_status") {
      void queryPopupStatus()
        .then(sendResponse)
        .catch((err) => {
          sendResponse({
            enabled: false,
            hostConnected: false,
            appRunning: false,
            error: err instanceof Error ? err.message : "Failed to load status",
          } satisfies PopupStatus);
        });
      return true;
    }

    if (msg.type === "set_enabled") {
      void loadSettings()
        .then((current) => saveSettings({ ...current, enabled: msg.enabled }))
        .then(() => queryPopupStatus())
        .then(sendResponse)
        .catch((err) => {
          sendResponse({
            enabled: msg.enabled,
            hostConnected: false,
            appRunning: false,
            error:
              err instanceof Error ? err.message : "Failed to update settings",
          } satisfies PopupStatus);
        });
      return true;
    }

    if (msg.type === "inspect_active_tab") {
      void inspectActiveTab()
        .then(sendResponse)
        .catch((err) => {
          sendResponse({
            isVideoPage: false,
            videoReason: "none",
            links: [],
            matchedUrls: [],
            preselectedUrls: [],
            error:
              err instanceof Error ? err.message : "Failed to inspect active tab",
          } satisfies ActiveTabInspection);
        });
      return true;
    }

    if (msg.type === "grab_media") {
      if (!isHttpUrl(msg.url)) {
        sendResponse({
          ok: false,
          error: "Only HTTP(S) page URLs can be sent to yt-dlp.",
        } satisfies GrabMediaResponse);
        return undefined;
      }

      void sendUrlToHostDetailed({
        url: msg.url,
        referrer: msg.referrer,
        filename: msg.filename,
        ytdlpFormat: msg.ytdlpFormat || DEFAULT_YTDLP_FORMAT,
      })
        .then(async (res) => {
          if (res.ok) {
            await refreshActiveBadge();
          }
          sendResponse(res satisfies GrabMediaResponse);
        })
        .catch((err) => {
          sendResponse({
            ok: false,
            error: err instanceof Error ? err.message : "Failed to grab media",
          } satisfies GrabMediaResponse);
        });
      return true;
    }

    if (msg.type === "send_batch") {
      void sendBatchToHost(Array.isArray(msg.items) ? msg.items : [])
        .then(async (res) => {
          if (res.ok) {
            await refreshActiveBadge();
          }
          sendResponse(res satisfies SendBatchResponse);
        })
        .catch((err) => {
          sendResponse({
            ok: false,
            addedCount: 0,
            error: err instanceof Error ? err.message : "Failed to send batch",
          } satisfies SendBatchResponse);
        });
      return true;
    }

    return undefined;
  });
}
