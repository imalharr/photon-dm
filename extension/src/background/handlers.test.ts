import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  ALT_BYPASS_SESSION_KEY,
  NATIVE_HOST_NAME,
  STORAGE_KEY,
} from "../shared/constants.js";
import type { ExtensionSettings, HostResponse } from "../shared/types.js";
import {
  handleContextMenuClick,
  handleDownloadItem,
  MENU_DOWNLOAD_LINK,
  MENU_DOWNLOAD_SELECTION,
  queryPopupStatus,
  recordAltClick,
  registerListeners,
  resetAltBypassMemoryForTests,
} from "./handlers.js";

interface MockEnv {
  localStore: Record<string, unknown>;
  sessionStore: Record<string, unknown>;
  nativeResponder: ReturnType<typeof vi.fn>;
  cancelDownload: ReturnType<typeof vi.fn>;
  eraseDownload: ReturnType<typeof vi.fn>;
  cookiesGetAll: ReturnType<typeof vi.fn>;
  executeScript: ReturnType<typeof vi.fn>;
  onDeterminingFilenameListeners: Array<
    (item: unknown, suggest: (s?: { filename?: string }) => void) => boolean | void
  >;
  onCreatedListeners: Array<(item: unknown) => void>;
}

function installMockChrome(options?: {
  includeDeterminingFilename?: boolean;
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
      onMessage: { addListener: vi.fn() },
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
      create: vi.fn(),
      onClicked: { addListener: vi.fn() },
    },
    scripting: {
      executeScript,
    },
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
});
