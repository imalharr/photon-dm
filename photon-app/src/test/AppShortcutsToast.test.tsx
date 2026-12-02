import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { api } from "../api/tauri";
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

describe("App desktop shortcuts and ToastStack shell wiring", () => {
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
      sortColumn: "added",
      sortDirection: "desc",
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

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("focuses search input on / and closes sidebar, without hijacking typing inside inputs", async () => {
    const user = userEvent.setup();
    useAppStore.setState({ sidebarOpen: true });
    render(<App />);

    fireEvent.keyDown(document.body, { key: "/" });
    const searchInput = document.getElementById(
      "downloads-search-input",
    ) as HTMLInputElement;
    expect(searchInput).toHaveFocus();
    expect(useAppStore.getState().sidebarOpen).toBe(false);

    // Typing "/" inside an input must not be prevented/hijacked
    await user.type(searchInput, "iso/2026");
    expect(useAppStore.getState().searchQuery).toBe("iso/2026");
  });

  it("handles Ctrl+F / Cmd+F across views and Ctrl+N to open Add Download dialog", async () => {
    useAppStore.setState({ activeView: "settings" });
    render(<App />);

    expect(document.getElementById("downloads-search-input")).toBeNull();

    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    expect(useAppStore.getState().activeView).toBe("downloads");

    await waitFor(() => {
      expect(document.getElementById("downloads-search-input")).toHaveFocus();
    });

    // Cmd+F also works from queues view
    act(() => {
      useAppStore.getState().setActiveView("queues");
    });
    fireEvent.keyDown(window, { key: "f", metaKey: true });
    await waitFor(() => {
      expect(useAppStore.getState().activeView).toBe("downloads");
      expect(document.getElementById("downloads-search-input")).toHaveFocus();
    });

    // Ctrl+N opens AddDownloadDialog
    fireEvent.keyDown(window, { key: "n", ctrlKey: true });
    expect(useAppStore.getState().addDialogOpen).toBe(true);
    expect(
      screen.getByRole("dialog", { name: /Add download/i }),
    ).toBeInTheDocument();
  });

  it("toggles pause/resume with Space on selected rows unless blocked by interactive target, sidebar, or dialog", async () => {
    render(<App />);

    // Select active download -> Space pauses it
    act(() => {
      useAppStore.setState({ selectedIds: ["dl-1"] });
    });
    fireEvent.keyDown(document.body, { key: " " });
    await waitFor(() => {
      expect(api.pauseDownload).toHaveBeenCalledWith("dl-1");
    });

    // Select paused download -> Space resumes it
    act(() => {
      useAppStore.setState({ selectedIds: ["dl-2"] });
    });
    fireEvent.keyDown(document.body, { key: " " });
    await waitFor(() => {
      expect(api.resumeDownload).toHaveBeenCalledWith("dl-2");
    });

    vi.clearAllMocks();

    // Ignored when target is an interactive button/input/switch
    const addBtn = screen.getByRole("button", { name: "Add download" });
    fireEvent.keyDown(addBtn, { key: " " });
    const searchInput = document.getElementById("downloads-search-input")!;
    fireEvent.keyDown(searchInput, { key: " " });
    expect(api.pauseDownload).not.toHaveBeenCalled();
    expect(api.resumeDownload).not.toHaveBeenCalled();

    // Ignored when sidebarOpen is true
    act(() => {
      useAppStore.setState({ sidebarOpen: true, selectedIds: ["dl-1"] });
    });
    fireEvent.keyDown(document.body, { key: " " });
    expect(api.pauseDownload).not.toHaveBeenCalled();

    // Ignored when addDialogOpen is true
    act(() => {
      useAppStore.setState({
        sidebarOpen: false,
        addDialogOpen: true,
        selectedIds: ["dl-1"],
      });
    });
    fireEvent.keyDown(document.body, { key: " " });
    expect(api.pauseDownload).not.toHaveBeenCalled();
  });

  it("renders bottom-right ToastStack without .error-banner and dismisses toasts cleanly", async () => {
    const user = userEvent.setup();
    const { container } = render(<App />);

    act(() => {
      useAppStore.getState().setErrorBanner("Connection timed out");
      useAppStore.getState().pushToast({
        kind: "success",
        message: "Queue created",
        durationMs: 0,
      });
    });

    expect(container.querySelector(".error-banner")).toBeNull();
    const stack = container.querySelector(".toast-stack");
    expect(stack).not.toBeNull();
    expect(stack?.querySelector(".toast-item.toast-error")).toHaveTextContent(
      "Connection timed out",
    );
    expect(stack?.querySelector(".toast-item.toast-success")).toHaveTextContent(
      "Queue created",
    );

    const dismissButtons = screen.getAllByRole("button", {
      name: "Dismiss notification",
    });
    expect(dismissButtons).toHaveLength(2);
    await user.click(dismissButtons[0]!);

    expect(screen.queryByText("Connection timed out")).toBeNull();
    expect(screen.getByText("Queue created")).toBeInTheDocument();
  });
});
