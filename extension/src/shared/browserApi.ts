import type {
  CookieEntry,
  HostMessage,
  HostResponse,
  PageInspectionResult,
  PageLinkItem,
} from "./types.js";

export interface BrowserDownloadItem {
  id: number;
  url: string;
  finalUrl?: string;
  referrer?: string;
  filename?: string;
  totalBytes?: number;
  fileSize?: number;
  mime?: string;
}

export interface ContextMenuClickInfo {
  menuItemId: string | number;
  linkUrl?: string;
  pageUrl?: string;
  srcUrl?: string;
  mediaType?: string;
  selectionText?: string;
}

export interface BrowserTab {
  id?: number;
  url?: string;
  title?: string;
}

interface EventSource<T extends (...args: never[]) => unknown> {
  addListener(callback: T): void;
}

interface RawBrowserNamespace {
  runtime: {
    lastError?: { message?: string };
    sendNativeMessage(
      application: string,
      message: unknown,
      callback?: (response: unknown) => void,
    ): Promise<unknown> | void;
    sendMessage(
      message: unknown,
      callback?: (response: unknown) => void,
    ): Promise<unknown> | void;
    openOptionsPage(callback?: () => void): Promise<void> | void;
    onMessage: EventSource<
      (
        message: unknown,
        sender: unknown,
        sendResponse: (response?: unknown) => void,
      ) => boolean | Promise<unknown> | void
    >;
    onInstalled: EventSource<() => void>;
    onStartup: EventSource<() => void>;
  };
  storage: {
    local: {
      get(
        keys: string | string[],
        callback?: (items: Record<string, unknown>) => void,
      ): Promise<Record<string, unknown>> | void;
      set(
        items: Record<string, unknown>,
        callback?: () => void,
      ): Promise<void> | void;
    };
    session?: {
      get(
        keys: string | string[],
        callback?: (items: Record<string, unknown>) => void,
      ): Promise<Record<string, unknown>> | void;
      set(
        items: Record<string, unknown>,
        callback?: () => void,
      ): Promise<void> | void;
    };
  };
  cookies?: {
    getAll(
      details: { url: string },
      callback?: (cookies: CookieEntry[]) => void,
    ): Promise<CookieEntry[]> | void;
  };
  downloads: {
    onCreated: EventSource<(item: BrowserDownloadItem) => void>;
    onDeterminingFilename?: EventSource<
      (
        item: BrowserDownloadItem,
        suggest: (suggestion?: { filename?: string }) => void,
      ) => boolean | void
    >;
    cancel(downloadId: number, callback?: () => void): Promise<void> | void;
    erase(
      query: { id: number },
      callback?: (erasedIds: number[]) => void,
    ): Promise<number[]> | void;
  };
  contextMenus?: {
    removeAll(callback?: () => void): Promise<void> | void;
    create(
      createProperties: {
        id: string;
        title: string;
        contexts: string[];
      },
      callback?: () => void,
    ): void;
    onClicked: EventSource<
      (info: ContextMenuClickInfo, tab?: BrowserTab) => void
    >;
  };
  scripting?: {
    executeScript<T>(injection: {
      target: { tabId: number };
      func: () => T;
    }): Promise<Array<{ result?: T }>>;
  };
  action?: {
    setBadgeText(
      details: { text: string; tabId?: number },
      callback?: () => void,
    ): Promise<void> | void;
    setBadgeBackgroundColor(
      details: { color: string; tabId?: number },
      callback?: () => void,
    ): Promise<void> | void;
  };
  alarms?: {
    create(
      name: string,
      alarmInfo: { delayInMinutes?: number; periodInMinutes?: number },
    ): void;
    onAlarm: EventSource<(alarm: { name: string }) => void>;
  };
  tabs?: {
    query(
      queryInfo: { active?: boolean; currentWindow?: boolean },
      callback?: (tabs: BrowserTab[]) => void,
    ): Promise<BrowserTab[]> | void;
  };
}

function getRawApi(): { api: RawBrowserNamespace; isPromiseBased: boolean } {
  const g = globalThis as unknown as {
    browser?: RawBrowserNamespace;
    chrome?: RawBrowserNamespace;
  };
  if (g.browser && g.browser.runtime) {
    return { api: g.browser, isPromiseBased: true };
  }
  if (g.chrome && g.chrome.runtime) {
    return { api: g.chrome, isPromiseBased: false };
  }
  throw new Error("WebExtension API is not available in this environment");
}

function wrapAsync<T>(
  isPromiseBased: boolean,
  api: RawBrowserNamespace,
  invoke: (cb?: (result: T) => void) => Promise<T> | void,
): Promise<T> {
  if (isPromiseBased) {
    return Promise.resolve(invoke() as Promise<T>);
  }
  return new Promise<T>((resolve, reject) => {
    try {
      const maybePromise = invoke((result: T) => {
        const err = api.runtime.lastError;
        if (err) {
          reject(new Error(err.message ?? "Extension API error"));
        } else {
          resolve(result);
        }
      });
      if (maybePromise && typeof (maybePromise as Promise<T>).then === "function") {
        (maybePromise as Promise<T>).then(resolve, reject);
      }
    } catch (err) {
      reject(err instanceof Error ? err : new Error(String(err)));
    }
  });
}

export function getBrowserApi() {
  const { api, isPromiseBased } = getRawApi();

  return {
    raw: api,

    sendNativeMessage(
      hostName: string,
      message: HostMessage,
    ): Promise<HostResponse> {
      return wrapAsync<unknown>(isPromiseBased, api, (cb) =>
        api.runtime.sendNativeMessage(hostName, message, cb),
      ).then((res) => res as HostResponse);
    },

    sendRuntimeMessage<T>(message: unknown): Promise<T> {
      return wrapAsync<unknown>(isPromiseBased, api, (cb) =>
        api.runtime.sendMessage(message, cb),
      ).then((res) => res as T);
    },

    openOptionsPage(): Promise<void> {
      return wrapAsync<void>(isPromiseBased, api, (cb) =>
        api.runtime.openOptionsPage(cb),
      );
    },

    storageGet(key: string): Promise<Record<string, unknown>> {
      return wrapAsync<Record<string, unknown>>(isPromiseBased, api, (cb) =>
        api.storage.local.get(key, cb),
      );
    },

    storageSet(items: Record<string, unknown>): Promise<void> {
      return wrapAsync<void>(isPromiseBased, api, (cb) =>
        api.storage.local.set(items, cb),
      );
    },

    async sessionStorageGet(key: string): Promise<Record<string, unknown>> {
      if (!api.storage.session) {
        return {};
      }
      try {
        const result = await wrapAsync<Record<string, unknown>>(
          isPromiseBased,
          api,
          (cb) => api.storage.session!.get(key, cb),
        );
        return result && typeof result === "object" ? result : {};
      } catch {
        return {};
      }
    },

    async sessionStorageSet(items: Record<string, unknown>): Promise<void> {
      if (!api.storage.session) {
        return;
      }
      try {
        await wrapAsync<void>(isPromiseBased, api, (cb) =>
          api.storage.session!.set(items, cb),
        );
      } catch {
        // Ignore session storage errors; in-memory fallback remains active.
      }
    },

    async getCookiesForUrl(url: string): Promise<CookieEntry[]> {
      if (!api.cookies) {
        return [];
      }
      try {
        const cookies = await wrapAsync<CookieEntry[]>(
          isPromiseBased,
          api,
          (cb) => api.cookies!.getAll({ url }, cb),
        );
        return Array.isArray(cookies) ? cookies : [];
      } catch {
        return [];
      }
    },

    cancelDownload(id: number): Promise<void> {
      return wrapAsync<void>(isPromiseBased, api, (cb) =>
        api.downloads.cancel(id, cb),
      );
    },

    eraseDownload(id: number): Promise<number[]> {
      return wrapAsync<number[]>(isPromiseBased, api, (cb) =>
        api.downloads.erase({ id }, cb),
      );
    },

    removeAllContextMenus(): Promise<void> {
      if (!api.contextMenus) {
        return Promise.resolve();
      }
      return wrapAsync<void>(isPromiseBased, api, (cb) =>
        api.contextMenus!.removeAll(cb),
      );
    },

    async collectSelectionLinks(tabId: number): Promise<string[]> {
      if (!api.scripting) {
        return [];
      }
      try {
        const results = await api.scripting.executeScript({
          target: { tabId },
          func: () => {
            const sel = window.getSelection();
            if (!sel || sel.rangeCount === 0) {
              return [] as string[];
            }
            const links: string[] = [];
            const anchors = document.querySelectorAll<HTMLAnchorElement>("a[href]");
            for (const anchor of anchors) {
              if (sel.containsNode(anchor, true) && anchor.href) {
                links.push(anchor.href);
              }
            }
            return links;
          },
        });
        const first = results[0]?.result;
        return Array.isArray(first) ? first : [];
      } catch {
        // Restricted pages (browser internal pages, extension stores, PDF viewers) block scripting.
        return [];
      }
    },

    async inspectActivePage(tabId: number): Promise<PageInspectionResult> {
      if (!api.scripting) {
        return { hasVideoElement: false, links: [] };
      }
      try {
        const results = await api.scripting.executeScript({
          target: { tabId },
          func: (): PageInspectionResult => {
            const mediaEls = document.querySelectorAll("video, audio");
            let hasVideoElement = false;
            for (const el of mediaEls) {
              const media = el as HTMLMediaElement;
              if (
                media.currentSrc ||
                media.getAttribute("src") ||
                media.querySelector("source[src]") ||
                media.readyState > 0 ||
                (media.tagName.toLowerCase() === "video" &&
                  (media.clientWidth > 0 || media.clientHeight > 0))
              ) {
                hasVideoElement = true;
                break;
              }
            }

            const links: PageLinkItem[] = [];
            const MAX_ITEMS = 1000;

            const anchors = document.querySelectorAll<HTMLAnchorElement>("a[href]");
            for (const anchor of anchors) {
              if (links.length >= MAX_ITEMS) {
                break;
              }
              if (!anchor.href) {
                continue;
              }
              const text = (
                anchor.textContent ||
                anchor.title ||
                anchor.getAttribute("aria-label") ||
                ""
              )
                .replace(/\s+/g, " ")
                .trim()
                .slice(0, 140);
              const downloadAttr = anchor.getAttribute("download")?.trim();
              links.push({
                url: anchor.href,
                text,
                tag: "a",
                ...(downloadAttr ? { filenameHint: downloadAttr } : {}),
              });
            }

            const mediaWithSrc = document.querySelectorAll<HTMLMediaElement>(
              "video[src], audio[src]",
            );
            for (const media of mediaWithSrc) {
              if (links.length >= MAX_ITEMS) {
                break;
              }
              if (!media.src) {
                continue;
              }
              const tag =
                media.tagName.toLowerCase() === "audio" ? "audio" : "video";
              links.push({
                url: media.src,
                text: (media.getAttribute("title") || tag).trim(),
                tag,
              });
            }

            const sources = document.querySelectorAll<HTMLSourceElement>(
              "video source[src], audio source[src]",
            );
            for (const source of sources) {
              if (links.length >= MAX_ITEMS) {
                break;
              }
              if (!source.src) {
                continue;
              }
              links.push({
                url: source.src,
                text: (source.getAttribute("type") || "media source").trim(),
                tag: "source",
              });
            }

            return { hasVideoElement, links };
          },
        });
        const first = results[0]?.result;
        if (
          first &&
          typeof first === "object" &&
          typeof first.hasVideoElement === "boolean" &&
          Array.isArray(first.links)
        ) {
          return first;
        }
        return { hasVideoElement: false, links: [] };
      } catch {
        return { hasVideoElement: false, links: [] };
      }
    },

    async getActiveTab(): Promise<BrowserTab | null> {
      if (!api.tabs?.query) {
        return null;
      }
      try {
        const tabs = await wrapAsync<BrowserTab[]>(isPromiseBased, api, (cb) =>
          api.tabs!.query({ active: true, currentWindow: true }, cb),
        );
        return Array.isArray(tabs) && tabs.length > 0 ? tabs[0] : null;
      } catch {
        return null;
      }
    },

    async setBadgeText(text: string): Promise<void> {
      if (!api.action?.setBadgeText) {
        return;
      }
      try {
        await wrapAsync<void>(isPromiseBased, api, (cb) =>
          api.action!.setBadgeText({ text }, cb),
        );
      } catch {
        // Ignore badge failures in restricted environments.
      }
    },

    async setBadgeBackgroundColor(color: string): Promise<void> {
      if (!api.action?.setBadgeBackgroundColor) {
        return;
      }
      try {
        await wrapAsync<void>(isPromiseBased, api, (cb) =>
          api.action!.setBadgeBackgroundColor({ color }, cb),
        );
      } catch {
        // Ignore badge failures in restricted environments.
      }
    },

    createAlarm(name: string, periodInMinutes: number): void {
      if (!api.alarms?.create) {
        return;
      }
      try {
        api.alarms.create(name, { periodInMinutes });
      } catch {
        // Ignore alarm registration failures in test/restricted environments.
      }
    },
  };
}
