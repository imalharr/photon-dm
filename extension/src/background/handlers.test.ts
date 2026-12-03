import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  ALT_BYPASS_SESSION_KEY,
  NATIVE_HOST_NAME,
  STORAGE_KEY,
} from "../shared/constants.js";
import type { ExtensionSettings, HostResponse } from "../shared/types.js";
import {
  BADGE_ALARM_NAME,
  handleContextMenuClick,
  handleDownloadItem,
  inspectActiveTab,
  MENU_DOWNLOAD_LINK,
  MENU_DOWNLOAD_SELECTION,
  MENU_GRAB_MEDIA,
  MENU_GRAB_PAGE_LINKS,
  queryPopupStatus,
  recordAltClick,
  refreshActiveBadge,
  registerListeners,
  resetAltBypassMemoryForTests,
  sendBatchToHost,
  setupContextMenus,
} from "./handlers.js";

interface MockEnv {
  localStore: Record<string, unknown>;
  sessionStore: Record<string, unknown>;
  nativeResponder: ReturnType<typeof vi.fn>;
  cancelDownload: ReturnType<typeof vi.fn>;
  eraseDownload: ReturnType<typeof vi.fn>;
  cookiesGetAll: ReturnType<typeof vi.fn>;
  executeScript: ReturnType<typeof vi.fn>;
  setBadgeText: ReturnType<typeof vi.fn>;
  setBadgeBackgroundColor: ReturnType<typeof vi.fn>;
  alarmCreate: ReturnType<typeof vi.fn>;
  alarmListeners: Array<(alarm: { name: string }) => void>;
  messageListeners: Array<
    (
      msg: unknown,
      sender: unknown,
      sendResponse: (resp?: unknown) => void,
    ) => boolean | Promise<unknown> | void
  >;
  contextMenusCreate: ReturnType<typeof vi.fn>;
  tabsQuery: ReturnType<typeof vi.fn>;
  onDeterminingFilenameListeners: Array<
    (item: unknown, suggest: (s?: { filename?: string }) => void) => boolean | void
  >;
  onCreatedListeners: Array<(item: unknown) => void>;
}

function installMockChrome(options?: {
  includeDeterminingFilename?: boolean;
  includeActionAndAlarms?: boolean;
  initialSettings?: Partial<ExtensionSettings>;
}): MockEnv {
  const localStore: Record<string, unknown> = {};
  if (options?.initialSettings) {
    localStore[STORAGE_KEY] = options.initialSettings;
  }
  const sessionStore: Record<string, unknown> = {};

  const nativeResponder = vi.fn(
    async (_hostName: string, _message: unknown): Promise<HostResponse> => ({
      ok: true,
      id: "dl-1",
      app_running: true,
    }),
  );
  const cancelDownload = vi.fn();
  const eraseDownload = vi.fn();
  const cookiesGetAll = vi.fn((_details: { url: string }) => [
    { name: "sid", value: "abc123" },
  ]);
  const executeScript = vi.fn(async () => [
    {
      result: [
        "https://cdn.example.com/a.iso",
        "https://cdn.example.com/page.html",
        "https://cdn.example.com/a.iso",
        "mailto:test@example.com",
        "https://cdn.example.com/b.tar.xz",
      ],
    },
  ]);
  const setBadgeText = vi.fn();
  const setBadgeBackgroundColor = vi.fn();
  const alarmCreate = vi.fn();
  const alarmListeners: MockEnv["alarmListeners"] = [];
  const messageListeners: MockEnv["messageListeners"] = [];
  const contextMenusCreate = vi.fn();
  const tabsQuery = vi.fn(async () => [
    { id: 10, url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ", title: "Demo" },
  ]);

  const onDeterminingFilenameListeners: MockEnv["onDeterminingFilenameListeners"] =
    [];
  const onCreatedListeners: MockEnv["onCreatedListeners"] = [];

  const mockChrome = {
    runtime: {
      lastError: undefined as { message?: string } | undefined,
      sendNativeMessage: (
        hostName: string,
        message: unknown,
        cb?: (resp: unknown) => void,
      ) => {
        Promise.resolve(nativeResponder(hostName, message)).then(
          (res) => {
            mockChrome.runtime.lastError = undefined;
            cb?.(res);
          },
          (err: Error) => {
            mockChrome.runtime.lastError = { message: err.message };
            cb?.(undefined);
            mockChrome.runtime.lastError = undefined;
          },
        );
      },
      sendMessage: vi.fn(),
      openOptionsPage: vi.fn(),
      onMessage: {
        addListener: (fn: MockEnv["messageListeners"][number]) => {
          messageListeners.push(fn);
        },
      },
      onInstalled: { addListener: vi.fn() },
      onStartup: { addListener: vi.fn() },
    },
    storage: {
      local: {
        get: (key: string, cb?: (items: Record<string, unknown>) => void) => {
          cb?.({ [key]: localStore[key] });
        },
        set: (items: Record<string, unknown>, cb?: () => void) => {
          Object.assign(localStore, items);
          cb?.();
        },
      },
      session: {
        get: (key: string, cb?: (items: Record<string, unknown>) => void) => {
          cb?.({ [key]: sessionStore[key] });
        },
        set: (items: Record<string, unknown>, cb?: () => void) => {
          Object.assign(sessionStore, items);
          cb?.();
        },
      },
    },
    cookies: {
      getAll: (
        details: { url: string },
        cb?: (cookies: Array<{ name: string; value: string }>) => void,
      ) => {
        cb?.(cookiesGetAll(details));
      },
    },
    downloads: {
      onCreated: {
        addListener: (fn: (item: unknown) => void) => {
          onCreatedListeners.push(fn);
        },
      },
      ...(options?.includeDeterminingFilename !== false
        ? {
            onDeterminingFilename: {
              addListener: (
                fn: (
                  item: unknown,
                  suggest: (s?: { filename?: string }) => void,
                ) => boolean | void,
              ) => {
                onDeterminingFilenameListeners.push(fn);
              },
            },
          }
        : {}),
      cancel: (id: number, cb?: () => void) => {
        cancelDownload(id);
        cb?.();
      },
      erase: (query: { id: number }, cb?: (ids: number[]) => void) => {
        eraseDownload(query.id);
        cb?.([query.id]);
      },
    },
    contextMenus: {
      removeAll: (cb?: () => void) => cb?.(),
      create: contextMenusCreate,
      onClicked: { addListener: vi.fn() },
    },
    scripting: {
      executeScript,
    },
    tabs: {
      query: (
        _queryInfo: { active?: boolean; currentWindow?: boolean },
        cb?: (tabs: Array<{ id?: number; url?: string; title?: string }>) => void,
      ) => {
        Promise.resolve(tabsQuery()).then((tabs) => cb?.(tabs));
      },
    },
    ...(options?.includeActionAndAlarms
      ? {
          action: {
            setBadgeText: (
              details: { text: string },
              cb?: () => void,
            ) => {
              setBadgeText(details);
              cb?.();
            },
            setBadgeBackgroundColor: (
              details: { color: string },
              cb?: () => void,
            ) => {
              setBadgeBackgroundColor(details);
              cb?.();
            },
          },
          alarms: {
            create: alarmCreate,
            onAlarm: {
              addListener: (fn: (alarm: { name: string }) => void) => {
                alarmListeners.push(fn);
              },
            },
          },
        }
      : {}),
  };

  (globalThis as unknown as { chrome?: unknown; browser?: unknown }).browser =
    undefined;
  (globalThis as unknown as { chrome?: unknown }).chrome = mockChrome;

  return {
    localStore,
    sessionStore,
    nativeResponder,
    cancelDownload,
    eraseDownload,
    cookiesGetAll,
    executeScript,
    setBadgeText,
    setBadgeBackgroundColor,
    alarmCreate,
    alarmListeners,
    messageListeners,
    contextMenusCreate,
    tabsQuery,
    onDeterminingFilenameListeners,
    onCreatedListeners,
  };
}

beforeEach(() => {
  resetAltBypassMemoryForTests();
});

afterEach(() => {
  delete (globalThis as unknown as { chrome?: unknown }).chrome;
  delete (globalThis as unknown as { browser?: unknown }).browser;
  vi.restoreAllMocks();
});

describe("handleDownloadItem", () => {
  it("forwards cookies and metadata to host, then cancels and erases browser download", async () => {
    const env = installMockChrome();

    const handled = await handleDownloadItem({
      id: 42,
      url: "https://mirror.example.org/redirect",
      finalUrl: "https://cdn.example.org/linux.iso",
      referrer: "https://example.org/downloads",
      filename: "/home/user/Downloads/linux.iso",
      totalBytes: 50 * 1024 * 1024,
      mime: "application/x-iso9660-image",
    });

    expect(handled).toBe(true);
    expect(env.nativeResponder).toHaveBeenCalledTimes(1);
    expect(env.nativeResponder).toHaveBeenCalledWith(
      NATIVE_HOST_NAME,
      expect.objectContaining({
        type: "add",
        url: "https://cdn.example.org/linux.iso",
        referrer: "https://example.org/downloads",
        cookies: "sid=abc123",
        filename: "linux.iso",
        size: 50 * 1024 * 1024,
        mime: "application/x-iso9660-image",
      }),
    );
    expect(env.cancelDownload).toHaveBeenCalledWith(42);
    expect(env.eraseDownload).toHaveBeenCalledWith(42);
  });

  it("does NOT cancel or erase browser download when native host rejects or is missing", async () => {
    const env = installMockChrome();
    env.nativeResponder.mockRejectedValueOnce(
      new Error("Specified native messaging host not found."),
    );

    const handled = await handleDownloadItem({
      id: 99,
      url: "https://cdn.example.org/big.tar.zst",
      totalBytes: 20 * 1024 * 1024,
    });

    expect(handled).toBe(false);
    expect(env.cancelDownload).not.toHaveBeenCalled();
    expect(env.eraseDownload).not.toHaveBeenCalled();
  });

  it("does NOT cancel or erase when native host returns ok: false", async () => {
    const env = installMockChrome();
    env.nativeResponder.mockResolvedValueOnce({
      ok: false,
      error: "photon-app failed to start",
    });

    const handled = await handleDownloadItem({
      id: 100,
      url: "https://cdn.example.org/big.zip",
      totalBytes: 15 * 1024 * 1024,
    });

    expect(handled).toBe(false);
    expect(env.cancelDownload).not.toHaveBeenCalled();
    expect(env.eraseDownload).not.toHaveBeenCalled();
  });

  it("preserves Alt bypass across simulated service worker restart via storage.session", async () => {
    const env = installMockChrome();
    const now = Date.now();
    await recordAltClick(now);
    expect(env.sessionStore[ALT_BYPASS_SESSION_KEY]).toBe(now);

    // Simulate MV3 service worker restart clearing in-memory state.
    resetAltBypassMemoryForTests();

    const handled = await handleDownloadItem({
      id: 77,
      url: "https://cdn.example.org/ubuntu.iso",
      totalBytes: 4 * 1024 * 1024 * 1024,
    });

    expect(handled).toBe(false);
    expect(env.nativeResponder).not.toHaveBeenCalled();
    expect(env.cancelDownload).not.toHaveBeenCalled();
  });

  it("calls suggest() safely in Chrome onDeterminingFilename even if suggest throws after cancel", async () => {
    const env = installMockChrome({ includeDeterminingFilename: true });
    registerListeners();
    expect(env.onDeterminingFilenameListeners).toHaveLength(1);

    const suggest = vi.fn(() => {
      throw new Error("Download already cancelled");
    });

    const asyncReturn = env.onDeterminingFilenameListeners[0](
      {
        id: 55,
        url: "https://cdn.example.org/archive.7z",
        totalBytes: 10 * 1024 * 1024,
      },
      suggest,
    );
    expect(asyncReturn).toBe(true);

    await vi.waitFor(() => {
      expect(suggest).toHaveBeenCalledTimes(1);
    });
    expect(env.cancelDownload).toHaveBeenCalledWith(55);
    expect(env.eraseDownload).toHaveBeenCalledWith(55);
  });
});

describe("handleContextMenuClick", () => {
  it("sends single link and filters batch selection links", async () => {
    const env = installMockChrome();

    await handleContextMenuClick(
      {
        menuItemId: MENU_DOWNLOAD_LINK,
        linkUrl: "https://example.org/file.bin",
        pageUrl: "https://example.org/index.html",
      },
      { id: 1, url: "https://example.org/index.html" },
    );

    expect(env.nativeResponder).toHaveBeenCalledTimes(1);
    expect(env.nativeResponder).toHaveBeenLastCalledWith(
      NATIVE_HOST_NAME,
      expect.objectContaining({
        type: "add",
        url: "https://example.org/file.bin",
        referrer: "https://example.org/index.html",
      }),
    );

    env.nativeResponder.mockClear();

    await handleContextMenuClick(
      {
        menuItemId: MENU_DOWNLOAD_SELECTION,
        pageUrl: "https://cdn.example.com/releases",
      },
      { id: 2, url: "https://cdn.example.com/releases" },
    );

    // Filtered out .html, duplicate a.iso, and mailto:
    expect(env.nativeResponder).toHaveBeenCalledTimes(2);
    expect(env.nativeResponder.mock.calls[0][1]).toMatchObject({
      url: "https://cdn.example.com/a.iso",
    });
    expect(env.nativeResponder.mock.calls[1][1]).toMatchObject({
      url: "https://cdn.example.com/b.tar.xz",
    });
  });

  it("handles restricted tab scripting failures without throwing", async () => {
    const env = installMockChrome();
    env.executeScript.mockRejectedValueOnce(
      new Error("Cannot access a chrome:// URL"),
    );

    await expect(
      handleContextMenuClick(
        { menuItemId: MENU_DOWNLOAD_SELECTION },
        { id: 3, url: "chrome://extensions" },
      ),
    ).resolves.toBeUndefined();
    expect(env.nativeResponder).not.toHaveBeenCalled();
  });
});

describe("queryPopupStatus", () => {
  it("reports connected and running, stopped, and unreachable states", async () => {
    const env = installMockChrome();

    env.nativeResponder.mockResolvedValueOnce({
      ok: true,
      version: "0.1.0",
      app_running: true,
    });
    expect(await queryPopupStatus()).toEqual({
      enabled: true,
      hostConnected: true,
      hostVersion: "0.1.0",
      appRunning: true,
    });

    env.nativeResponder.mockResolvedValueOnce({
      ok: true,
      version: "0.1.0",
      app_running: false,
    });
    expect(await queryPopupStatus()).toEqual({
      enabled: true,
      hostConnected: true,
      hostVersion: "0.1.0",
      appRunning: false,
    });

    env.nativeResponder.mockRejectedValueOnce(new Error("Host not installed"));
    expect(await queryPopupStatus()).toEqual({
      enabled: true,
      hostConnected: false,
      appRunning: false,
      error: "Host not installed",
    });
  });

  it("propagates activeCount, queuedCount, and ytdlpAvailable when status is supported", async () => {
    const env = installMockChrome({ includeActionAndAlarms: true });
    env.nativeResponder.mockImplementation(
      async (_host: string, msg: unknown): Promise<HostResponse> => {
        const type = (msg as { type: string }).type;
        if (type === "hello") {
          return { ok: true, version: "0.4.0", app_running: true };
        }
        return {
          ok: true,
          app_running: true,
          active_count: 3,
          queued_count: 2,
          ytdlp_available: true,
        };
      },
    );

    expect(await queryPopupStatus()).toEqual({
      enabled: true,
      hostConnected: true,
      hostVersion: "0.4.0",
      appRunning: true,
      activeCount: 3,
      queuedCount: 2,
      ytdlpAvailable: true,
    });
    expect(env.setBadgeText).toHaveBeenCalledWith({ text: "3" });
  });
});

describe("Extension v2 features (media grab, batch grabber, live badge)", () => {
  it("registers all four context menus including media grab and page links", async () => {
    const env = installMockChrome();
    await setupContextMenus();

    const createdIds = env.contextMenusCreate.mock.calls.map(
      (call) => (call[0] as { id: string }).id,
    );
    expect(createdIds).toEqual([
      MENU_DOWNLOAD_LINK,
      MENU_DOWNLOAD_SELECTION,
      MENU_GRAB_MEDIA,
      MENU_GRAB_PAGE_LINKS,
    ]);
  });

  it("handles MENU_GRAB_MEDIA by sending ytdlp_format and refreshing badge", async () => {
    const env = installMockChrome({ includeActionAndAlarms: true });
    env.nativeResponder.mockImplementation(
      async (_host: string, msg: unknown): Promise<HostResponse> => {
        const type = (msg as { type: string }).type;
        if (type === "status") {
          return { ok: true, app_running: true, active_count: 1, queued_count: 0 };
        }
        return { ok: true, id: "dl-yt", app_running: true };
      },
    );

    await handleContextMenuClick(
      {
        menuItemId: MENU_GRAB_MEDIA,
        pageUrl: "https://www.youtube.com/watch?v=abc123",
      },
      { id: 10, url: "https://www.youtube.com/watch?v=abc123" },
    );

    expect(env.nativeResponder).toHaveBeenNthCalledWith(
      1,
      NATIVE_HOST_NAME,
      expect.objectContaining({
        type: "add",
        url: "https://www.youtube.com/watch?v=abc123",
        ytdlp_format: "bestvideo+bestaudio/best",
      }),
    );
    expect(env.setBadgeText).toHaveBeenCalledWith({ text: "1" });
  });

  it("handles MENU_GRAB_PAGE_LINKS via inspectActivePage and add_batch", async () => {
    const env = installMockChrome({ includeActionAndAlarms: true });
    env.executeScript.mockResolvedValueOnce([
      {
        result: {
          hasVideoElement: false,
          links: [
            { url: "https://cdn.example.com/a.iso", text: "A", tag: "a" },
            { url: "https://cdn.example.com/index.html", text: "Home", tag: "a" },
            { url: "https://cdn.example.com/b.zip", text: "B", tag: "a" },
          ],
        },
      },
    ]);
    env.nativeResponder.mockImplementation(
      async (_host: string, msg: unknown): Promise<HostResponse> => {
        const type = (msg as { type: string }).type;
        if (type === "add_batch") {
          return { ok: true, added_count: 2, ids: ["1", "2"] };
        }
        return { ok: true, app_running: true, active_count: 2, queued_count: 0 };
      },
    );

    await handleContextMenuClick(
      { menuItemId: MENU_GRAB_PAGE_LINKS, pageUrl: "https://cdn.example.com/" },
      { id: 5, url: "https://cdn.example.com/" },
    );

    expect(env.nativeResponder).toHaveBeenNthCalledWith(
      1,
      NATIVE_HOST_NAME,
      expect.objectContaining({
        type: "add_batch",
        items: [
          expect.objectContaining({ url: "https://cdn.example.com/a.iso" }),
          expect.objectContaining({ url: "https://cdn.example.com/b.zip" }),
        ],
      }),
    );
    expect(env.cookiesGetAll).toHaveBeenCalledTimes(1);
    expect(env.setBadgeText).toHaveBeenCalledWith({ text: "2" });
  });

  it("falls back to individual add requests when older host rejects add_batch", async () => {
    const env = installMockChrome();
    env.nativeResponder
      .mockResolvedValueOnce({
        ok: false,
        error: "invalid JSON request: unknown variant `add_batch`",
      })
      .mockResolvedValueOnce({ ok: true, id: "1" })
      .mockResolvedValueOnce({ ok: true, id: "2" });

    const res = await sendBatchToHost([
      { url: "https://cdn.example.com/a.iso" },
      { url: "https://cdn.example.com/b.zip" },
    ]);

    expect(res).toEqual({ ok: true, addedCount: 2 });
    expect(env.nativeResponder).toHaveBeenCalledTimes(3);
    expect(env.nativeResponder.mock.calls[1][1]).toMatchObject({
      type: "add",
      url: "https://cdn.example.com/a.iso",
    });
    expect(env.nativeResponder.mock.calls[2][1]).toMatchObject({
      type: "add",
      url: "https://cdn.example.com/b.zip",
    });
  });

  it("updates badge text with 99+ cap and clears on 0, stopped, or error", async () => {
    const env = installMockChrome({ includeActionAndAlarms: true });

    env.nativeResponder.mockResolvedValueOnce({
      ok: true,
      app_running: true,
      active_count: 145,
      queued_count: 5,
    });
    expect(await refreshActiveBadge()).toBe(145);
    expect(env.setBadgeBackgroundColor).toHaveBeenCalledWith({
      color: "#e5a93c",
    });
    expect(env.setBadgeText).toHaveBeenLastCalledWith({ text: "99+" });

    env.nativeResponder.mockResolvedValueOnce({
      ok: true,
      app_running: true,
      active_count: 0,
      queued_count: 0,
    });
    expect(await refreshActiveBadge()).toBe(0);
    expect(env.setBadgeText).toHaveBeenLastCalledWith({ text: "" });

    env.nativeResponder.mockResolvedValueOnce({
      ok: true,
      app_running: false,
      active_count: 4,
    });
    expect(await refreshActiveBadge()).toBe(0);
    expect(env.setBadgeText).toHaveBeenLastCalledWith({ text: "" });

    env.nativeResponder.mockRejectedValueOnce(new Error("Host disconnected"));
    expect(await refreshActiveBadge()).toBe(0);
    expect(env.setBadgeText).toHaveBeenLastCalledWith({ text: "" });
  });

  it("registers badge alarm polling and handles inspect_active_tab, grab_media, and send_batch messages", async () => {
    const env = installMockChrome({ includeActionAndAlarms: true });
    env.executeScript.mockResolvedValueOnce([
      {
        result: {
          hasVideoElement: true,
          links: [
            { url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ", text: "Watch", tag: "a" },
            { url: "https://cdn.example.com/video.mp4", text: "MP4", tag: "video" },
          ],
        },
      },
    ]);

    registerListeners();
    expect(env.alarmCreate).toHaveBeenCalledWith(BADGE_ALARM_NAME, {
      periodInMinutes: 0.5,
    });
    expect(env.alarmListeners).toHaveLength(1);

    const inspection = await inspectActiveTab();
    expect(inspection.isVideoPage).toBe(true);
    expect(inspection.siteLabel).toBe("YouTube");
    expect(inspection.preselectedUrls).toContain(
      "https://cdn.example.com/video.mp4",
    );

    env.nativeResponder.mockImplementation(
      async (_host: string, msg: unknown): Promise<HostResponse> => {
        const type = (msg as { type: string }).type;
        if (type === "status") {
          return { ok: true, app_running: true, active_count: 2 };
        }
        if (type === "add_batch") {
          return { ok: true, added_count: 1 };
        }
        return { ok: true, id: "dl-1" };
      },
    );

    const listener = env.messageListeners[0];
    const grabResp = await new Promise((resolve) => {
      listener(
        {
          type: "grab_media",
          url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
          ytdlpFormat: "bestaudio/best",
        },
        {},
        resolve,
      );
    });
    expect(grabResp).toEqual({ ok: true });

    const batchResp = await new Promise((resolve) => {
      listener(
        {
          type: "send_batch",
          items: [{ url: "https://cdn.example.com/video.mp4" }],
        },
        {},
        resolve,
      );
    });
    expect(batchResp).toEqual({ ok: true, addedCount: 1 });
  });
});
