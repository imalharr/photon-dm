import {
  type BrowserDownloadItem,
  type BrowserTab,
  type ContextMenuClickInfo,
  getBrowserApi,
} from "../shared/browserApi.js";
import {
  ALT_BYPASS_WINDOW_MS,
  NATIVE_HOST_NAME,
} from "../shared/constants.js";
import { buildAddMessage, buildHelloMessage } from "../shared/messages.js";
import { filterBatchLinks, isHttpUrl, shouldInterceptDownload } from "../shared/rules.js";
import { loadSettings, saveSettings } from "../shared/storage.js";
import type { PopupStatus, RuntimeMessage } from "../shared/types.js";

const MENU_DOWNLOAD_LINK = "photon-download-link";
const MENU_DOWNLOAD_SELECTION = "photon-download-selection";

let lastAltClickTimestamp = 0;

function isAltBypassActive(now = Date.now()): boolean {
  return (
    lastAltClickTimestamp > 0 &&
    now - lastAltClickTimestamp <= ALT_BYPASS_WINDOW_MS
  );
}

async function sendUrlToHost(params: {
  url: string;
  referrer?: string;
  filename?: string;
  size?: number;
  mime?: string;
}): Promise<boolean> {
  const api = getBrowserApi();
  const cookies = await api.getCookiesForUrl(params.url);
  const msg = buildAddMessage({
    url: params.url,
    referrer: params.referrer,
    cookies,
    userAgent: navigator.userAgent,
    filename: params.filename,
    size: params.size,
    mime: params.mime,
  });

  try {
    const resp = await api.sendNativeMessage(NATIVE_HOST_NAME, msg);
    return Boolean(resp && resp.ok === true);
  } catch {
    return false;
  }
}

async function handleDownloadItem(item: BrowserDownloadItem): Promise<boolean> {
  const settings = await loadSettings();
  const effectiveUrl = item.finalUrl || item.url;
  const rawSize =
    typeof item.totalBytes === "number" && item.totalBytes >= 0
      ? item.totalBytes
      : typeof item.fileSize === "number" && item.fileSize >= 0
        ? item.fileSize
        : undefined;

  const decision = shouldInterceptDownload(
    {
      url: effectiveUrl,
      filename: item.filename,
      size: rawSize,
      mime: item.mime,
      referrer: item.referrer,
      altHeld: isAltBypassActive(),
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

  return true;
}

async function setupContextMenus(): Promise<void> {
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
}

async function handleContextMenuClick(
  info: ContextMenuClickInfo,
  tab?: BrowserTab,
): Promise<void> {
  if (info.menuItemId === MENU_DOWNLOAD_LINK) {
    if (info.linkUrl && isHttpUrl(info.linkUrl)) {
      await sendUrlToHost({
        url: info.linkUrl,
        referrer: info.pageUrl || tab?.url,
      });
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
  }
}

async function queryPopupStatus(): Promise<PopupStatus> {
  const api = getBrowserApi();
  const settings = await loadSettings();

  try {
    const resp = await api.sendNativeMessage(
      NATIVE_HOST_NAME,
      buildHelloMessage(),
    );
    if (resp && resp.ok) {
      return {
        enabled: settings.enabled,
        hostConnected: true,
        hostVersion: resp.version,
        appRunning: Boolean(resp.app_running),
      };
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

function registerListeners(): void {
  const api = getBrowserApi();

  api.raw.runtime.onInstalled.addListener(() => {
    void setupContextMenus();
  });

  api.raw.runtime.onStartup.addListener(() => {
    void setupContextMenus();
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
          suggest();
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
      lastAltClickTimestamp =
        typeof msg.timestamp === "number" ? msg.timestamp : Date.now();
      sendResponse({ ok: true });
      return undefined;
    }

    if (msg.type === "get_status") {
      void queryPopupStatus().then(sendResponse);
      return true;
    }

    if (msg.type === "set_enabled") {
      void loadSettings()
        .then((current) => saveSettings({ ...current, enabled: msg.enabled }))
        .then(() => queryPopupStatus())
        .then(sendResponse);
      return true;
    }

    return undefined;
  });
}

registerListeners();
