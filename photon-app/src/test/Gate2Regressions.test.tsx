import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { api } from "../api/tauri";
import { SettingsView } from "../components/SettingsView";
import { useAppStore } from "../store/useAppStore";
import type { AppSettings, DownloadRecord } from "../types";

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn().mockResolvedValue(() => {}),
  }),
}));

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    listDownloads: vi.fn().mockResolvedValue([]),
    listQueues: vi.fn().mockResolvedValue([]),
    getSettings: vi.fn().mockResolvedValue(null),
    listHostLimits: vi.fn().mockResolvedValue([]),
    getBandwidthYieldStatus: vi.fn().mockResolvedValue(null),
    detectYtdlp: vi.fn().mockResolvedValue({
      available: false,
      resolved_path: null,
      version: null,
    }),
    pauseDownload: vi.fn().mockResolvedValue(undefined),
    resumeDownload: vi.fn().mockResolvedValue(undefined),
    removeDownload: vi.fn().mockResolvedValue(undefined),
    openFile: vi.fn().mockResolvedValue(undefined),
    openFolder: vi.fn().mockResolvedValue(undefined),
    retryDownload: vi.fn().mockResolvedValue(undefined),
    moveDownloadToQueue: vi.fn().mockResolvedValue(undefined),
    setGlobalSpeedLimit: vi.fn().mockResolvedValue(undefined),
    pickTorrentFiles: vi.fn().mockResolvedValue([]),
    pickDirectory: vi.fn().mockResolvedValue(null),
    pickExecutable: vi.fn().mockResolvedValue(null),
    readUrlsFromFile: vi.fn().mockResolvedValue([]),
    updateSettings: vi.fn().mockImplementation((s: AppSettings) => Promise.resolve(s)),
    clearHostLimits: vi.fn().mockResolvedValue(undefined),
    listenCoreEvents: vi.fn().mockResolvedValue(() => {}),
    listenClipboardUrl: vi.fn().mockResolvedValue(() => {}),
  },
}));

const BASE_SETTINGS: AppSettings = {
  default_download_dir: "/home/user/Downloads",
  global_speed_limit: 0,
  default_max_connections: 8,
  auto_resume_on_startup: false,
  keep_cookies_for_resume: false,
  allow_power_actions: false,
  bandwidth_yield_enabled: true,
  bandwidth_yield_limit_bps: 1024 * 1024,
  bandwidth_yield_processes: [],
  category_dirs: {
    video: "/home/user/Downloads/Video",
    audio: "/home/user/Downloads/Audio",
    documents: "/home/user/Downloads/Documents",
    archives: "/home/user/Downloads/Archives",
    programs: "/home/user/Downloads/Programs",
    disk_images: "/home/user/Downloads/Disk Images",
    other: "/home/user/Downloads",
  },
  start_minimized_to_tray: false,
  close_to_tray: true,
  notifications_enabled: true,
  theme: "dark",
  clipboard_watcher: false,
  language: "en",
};

function makeDownload(overrides: Partial<DownloadRecord> & { id: string }): DownloadRecord {
  return {
    url: `https://example.com/${overrides.id}.iso`,
    final_url: null,
    filename: `${overrides.id}.iso`,
    dir: "/home/user/Downloads",
    size: 1024 * 1024,
    bytes_done: 512 * 1024,
    status: "downloading",
    error: null,
    created_at: 1700000000,
    finished_at: null,
    queue_id: "default",
    category: "disk_images",
    referrer: null,
    had_cookies: false,
    headers: [],
    user_agent: null,
    checksum_expected: null,
    checksum_actual: null,
    priority: 0,
    position: 0,
    file_missing: false,
    ...overrides,
  };
}

describe("Gate 2 regressions", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useAppStore.setState({
      downloads: [
        makeDownload({ id: "dl-1", filename: "ubuntu.iso", status: "downloading" }),
        makeDownload({ id: "dl-2", filename: "debian.iso", status: "paused" }),
      ],
      metricsById: {},
      queues: [
        {
          id: "default",
          name: "Default",
          max_concurrent: 3,
          speed_limit: 0,
          post_action: { type: "none" },
          is_default: true,
          created_at: 1,
          schedule: null,
        },
      ],
      settings: BASE_SETTINGS,
      hostLimits: [],
      bandwidthYield: null,
      ytdlpStatus: null,
      activeView: "downloads",
      filter: { kind: "status", value: "all" },
      searchQuery: "",
      sortColumn: "name",
      sortDirection: "asc",
      selectedIds: [],
      lastSelectedId: null,
      addDialogOpen: false,
      addDialogInitialUrls: "",
      sidebarOpen: false,
      consoleCollapsed: false,
      errorBanner: null,
      toasts: [],
    });
  });

  it("pressing Space on an unselected row selects it without immediately pausing/resuming it", () => {
    render(<App />);
    const rows = screen.getAllByRole("row").slice(1);
    const ubuntuRow = rows[1]!; // debian.iso, ubuntu.iso sorted asc
    ubuntuRow.focus();

    // First Space on an unselected row should only select it
    fireEvent.keyDown(ubuntuRow, { key: " ", bubbles: true });
    expect(useAppStore.getState().selectedIds).toEqual(["dl-1"]);
    expect(api.pauseDownload).not.toHaveBeenCalled();

    // Second Space on the now-selected row toggles pause
    fireEvent.keyDown(ubuntuRow, { key: " ", bubbles: true });
    expect(api.pauseDownload).toHaveBeenCalledWith("dl-1");
  });

  it("clamps SpeedLimitField display value on blur to match persisted minBps/non-negative cap", async () => {
    const user = userEvent.setup();
    render(<SettingsView />);

    const yieldInput = screen.getByLabelText("Yield speed cap") as HTMLInputElement;
    await user.clear(yieldInput);
    fireEvent.blur(yieldInput);
    await waitFor(() => {
      expect(api.updateSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ bandwidth_yield_limit_bps: 64 * 1024 }),
      );
    });
    expect(yieldInput.value).toBe("64");

    const globalInput = screen.getByLabelText("Global speed limit") as HTMLInputElement;
    await user.clear(globalInput);
    await user.type(globalInput, "-5");
    fireEvent.blur(globalInput);
    await waitFor(() => {
      expect(api.updateSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ global_speed_limit: 0 }),
      );
    });
    expect(globalInput.value).toBe("0");
  });
});
