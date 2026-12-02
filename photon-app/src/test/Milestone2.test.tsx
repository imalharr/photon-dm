import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AddDownloadDialog } from "../components/AddDownloadDialog";
import { DetailPanel } from "../components/DetailPanel";
import { SettingsView } from "../components/SettingsView";
import { useAppStore } from "../store/useAppStore";
import type { AppSettings, BandwidthYieldStatus } from "../types";

const {
  addDownloadsMock,
  probeMediaUrlMock,
  updateSettingsMock,
  detectYtdlpMock,
  listDownloadsMock,
  listQueuesMock,
  getSettingsMock,
  listHostLimitsMock,
  getBandwidthYieldStatusMock,
} = vi.hoisted(() => ({
  addDownloadsMock: vi.fn(),
  probeMediaUrlMock: vi.fn(),
  updateSettingsMock: vi.fn(),
  detectYtdlpMock: vi.fn(),
  listDownloadsMock: vi.fn(),
  listQueuesMock: vi.fn(),
  getSettingsMock: vi.fn(),
  listHostLimitsMock: vi.fn(),
  getBandwidthYieldStatusMock: vi.fn(),
}));

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    addDownloads: addDownloadsMock,
    probeUrls: vi.fn(),
    probeMediaUrl: probeMediaUrlMock,
    updateSettings: updateSettingsMock,
    detectYtdlp: detectYtdlpMock,
    clearHostLimits: vi.fn(),
    pickDirectory: vi.fn(),
    pickTorrentFiles: vi.fn(),
    pickExecutable: vi.fn(),
    listDownloads: listDownloadsMock,
    listQueues: listQueuesMock,
    getSettings: getSettingsMock,
    listHostLimits: listHostLimitsMock,
    getBandwidthYieldStatus: getBandwidthYieldStatusMock,
    setGlobalSpeedLimit: vi.fn(),
  },
}));

const BASE_SETTINGS: AppSettings = {
  default_download_dir: "/home/user/Downloads",
  global_speed_limit: 0,
  default_max_connections: 8,
  auto_resume_on_startup: false,
  keep_cookies_for_resume: false,
  allow_power_actions: false,
  auto_unpack: false,
  delete_archive_after_unpack: false,
  bandwidth_yield_enabled: false,
  bandwidth_yield_limit_bps: 1024 * 1024,
  bandwidth_yield_processes: [],
  ytdlp_path: null,
  category_dirs: {
    video: "/home/user/Downloads/Video",
    audio: "/home/user/Downloads/Audio",
    documents: "/home/user/Downloads/Documents",
    archives: "/home/user/Downloads/Archives",
    programs: "/home/user/Downloads/Programs",
    disk_images: "/home/user/Downloads/DiskImages",
    other: "/home/user/Downloads",
  },
  start_minimized_to_tray: false,
  close_to_tray: true,
  notifications_enabled: true,
  theme: "system",
  clipboard_watcher: false,
  language: "en",
};

describe("Milestone 2 UI controls", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    listDownloadsMock.mockResolvedValue([]);
    listQueuesMock.mockResolvedValue([]);
    getSettingsMock.mockResolvedValue(BASE_SETTINGS);
    listHostLimitsMock.mockResolvedValue([]);
    getBandwidthYieldStatusMock.mockResolvedValue(null);
    detectYtdlpMock.mockResolvedValue({
      available: true,
      resolved_path: "/usr/bin/yt-dlp",
      version: "2026.03.01",
    });

    useAppStore.setState({
      downloads: [],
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
      selectedIds: [],
      lastSelectedId: null,
      addDialogOpen: false,
      addDialogInitialUrls: "",
      consoleCollapsed: false,
      errorBanner: null,
    });
  });

  it("submits alternate mirror URLs from AddDownloadDialog", async () => {
    addDownloadsMock.mockResolvedValue([]);
    useAppStore.setState({ addDialogOpen: true });

    const user = userEvent.setup();
    render(<AddDownloadDialog />);

    await user.type(
      screen.getByLabelText(/URLs \(one per line\)/i),
      "https://primary.example/linux.iso",
    );
    await user.click(screen.getByRole("button", { name: /Advanced options/i }));
    await user.type(
      screen.getByLabelText(/Optional alternate mirror URLs/i),
      "https://mirror1.example/linux.iso\nhttps://mirror2.example/linux.iso",
    );
    await user.click(screen.getByRole("button", { name: /Start download/i }));

    await waitFor(() => expect(addDownloadsMock).toHaveBeenCalledTimes(1));
    const submitted = addDownloadsMock.mock.calls[0]?.[0];
    expect(submitted).toHaveLength(1);
    expect(submitted[0].mirror_urls).toEqual([
      "https://mirror1.example/linux.iso",
      "https://mirror2.example/linux.iso",
    ]);
  });

  it("probes media via yt-dlp and submits selected audio-only format", async () => {
    probeMediaUrlMock.mockResolvedValue({
      url: "https://example.com/watch?v=123",
      title: "Conference Talk",
      uploader: "Systems Channel",
      duration_secs: 615,
      formats: [
        {
          format_id: "bestvideo+bestaudio/best",
          label: "Best quality (video + audio)",
          ext: "auto",
          resolution: null,
          filesize: null,
          audio_only: false,
        },
        {
          format_id: "bestaudio/best",
          label: "Audio only (best)",
          ext: "audio",
          resolution: null,
          filesize: null,
          audio_only: true,
        },
      ],
    });
    addDownloadsMock.mockResolvedValue([]);
    useAppStore.setState({ addDialogOpen: true });

    const user = userEvent.setup();
    render(<AddDownloadDialog />);

    await user.type(
      screen.getByLabelText(/URLs \(one per line\)/i),
      "https://example.com/watch?v=123",
    );
    await user.click(screen.getByRole("button", { name: /Probe media \(yt-dlp\)/i }));

    expect(await screen.findByText("Conference Talk")).toBeInTheDocument();
    await user.selectOptions(
      screen.getByLabelText(/Media quality format/i),
      "bestaudio/best",
    );
    await user.click(screen.getByRole("button", { name: /Start Download/i }));

    await waitFor(() => expect(addDownloadsMock).toHaveBeenCalledTimes(1));
    const submitted = addDownloadsMock.mock.calls[0]?.[0];
    expect(submitted[0].ytdlp_format).toBe("bestaudio/best");
    expect(submitted[0].filename_hint).toBe("Conference Talk");
  });

  it("saves bandwidth yield and yt-dlp path settings", async () => {
    updateSettingsMock.mockImplementation(async (s: AppSettings) => s);

    const user = userEvent.setup();
    render(<SettingsView />);

    expect(await screen.findByText(/Detected \(2026\.03\.01\)/i)).toBeInTheDocument();

    await user.click(
      screen.getByLabelText(/Automatically lower the global speed cap/i),
    );
    const yieldCap = screen.getByLabelText(/Yield speed cap/i);
    await user.clear(yieldCap);
    await user.type(yieldCap, "512");

    const procs = screen.getByLabelText(/Extra process names/i);
    await user.type(procs, "obs, blender");

    const ytdlpPath = screen.getByLabelText(/Custom yt-dlp binary path/i);
    await user.type(ytdlpPath, "/opt/bin/yt-dlp");
    ytdlpPath.blur();

    await waitFor(() => {
      const lastCall =
        updateSettingsMock.mock.calls[updateSettingsMock.mock.calls.length - 1]?.[0] as
          | AppSettings
          | undefined;
      expect(lastCall?.bandwidth_yield_enabled).toBe(true);
      expect(lastCall?.bandwidth_yield_limit_bps).toBe(512 * 1024);
      expect(lastCall?.bandwidth_yield_processes).toEqual(["obs", "blender"]);
      expect(lastCall?.ytdlp_path).toBe("/opt/bin/yt-dlp");
    });
  });

  it("renders bandwidth yield indicator in the bottom console when active", () => {
    const activeYield: BandwidthYieldStatus = {
      active: true,
      enabled: true,
      trigger: { kind: "game", process_name: "cs2" },
      effective_limit_bps: 1024 * 1024,
      saved_limit_bps: 0,
    };
    useAppStore.setState({ bandwidthYield: activeYield });

    render(<DetailPanel />);
    expect(screen.getByText("Yield active")).toBeInTheDocument();
    expect(screen.getByText("cs2")).toBeInTheDocument();
  });
});
