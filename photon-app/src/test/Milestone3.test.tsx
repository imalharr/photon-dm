import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AddDownloadDialog } from "../components/AddDownloadDialog";
import { DetailPanel } from "../components/DetailPanel";
import { DownloadsTable } from "../components/DownloadsTable";
import { RoutingRulesSection } from "../components/RoutingRulesSection";
import { SettingsView } from "../components/SettingsView";
import { useAppStore } from "../store/useAppStore";
import type { AppSettings, DownloadRecord, RoutingRule } from "../types";
import { matchesStatusBucket } from "../utils/filters";
import { canStreamTorrentVideo, isTorrentInput, statusLabel } from "../utils/format";

const {
  addDownloadsMock,
  probeTorrentMock,
  getTorrentDetailsMock,
  setTorrentOptionsMock,
  setTorrentFilesMock,
  stopSeedingMock,
  listRoutingRulesMock,
  createRoutingRuleMock,
  updateRoutingRuleMock,
  deleteRoutingRuleMock,
  updateSettingsMock,
  pauseDownloadMock,
} = vi.hoisted(() => ({
  addDownloadsMock: vi.fn(),
  probeTorrentMock: vi.fn(),
  getTorrentDetailsMock: vi.fn(),
  setTorrentOptionsMock: vi.fn(),
  setTorrentFilesMock: vi.fn(),
  stopSeedingMock: vi.fn(),
  listRoutingRulesMock: vi.fn(),
  createRoutingRuleMock: vi.fn(),
  updateRoutingRuleMock: vi.fn(),
  deleteRoutingRuleMock: vi.fn(),
  updateSettingsMock: vi.fn(),
  pauseDownloadMock: vi.fn(),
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
    addDownloads: addDownloadsMock,
    probeUrls: vi.fn().mockResolvedValue([]),
    probeMediaUrl: vi.fn(),
    probeTorrent: probeTorrentMock,
    getTorrentDetails: getTorrentDetailsMock,
    setTorrentOptions: setTorrentOptionsMock,
    setTorrentFiles: setTorrentFilesMock,
    stopSeeding: stopSeedingMock,
    listRoutingRules: listRoutingRulesMock,
    createRoutingRule: createRoutingRuleMock,
    updateRoutingRule: updateRoutingRuleMock,
    deleteRoutingRule: deleteRoutingRuleMock,
    updateSettings: updateSettingsMock,
    clearHostLimits: vi.fn().mockResolvedValue(undefined),
    pickDirectory: vi.fn().mockResolvedValue(null),
    pickTorrentFiles: vi.fn().mockResolvedValue([]),
    pickExecutable: vi.fn().mockResolvedValue(null),
    checkDiskSpace: vi.fn().mockResolvedValue(null),
    pauseDownload: pauseDownloadMock,
    resumeDownload: vi.fn().mockResolvedValue(undefined),
    removeDownload: vi.fn().mockResolvedValue(undefined),
    openFile: vi.fn().mockResolvedValue(undefined),
    openFolder: vi.fn().mockResolvedValue(undefined),
    retryDownload: vi.fn().mockResolvedValue(undefined),
    moveDownloadToQueue: vi.fn().mockResolvedValue(undefined),
    streamTorrentVideo: vi.fn().mockResolvedValue({ url: "", filename: "", size: 0 }),
    setGlobalSpeedLimit: vi.fn().mockResolvedValue(undefined),
  },
}));

const BASE_SETTINGS: AppSettings = {
  default_download_dir: "/home/user/Downloads",
  global_speed_limit: 0,
  default_max_connections: 8,
  auto_resume_on_startup: false,
  keep_cookies_for_resume: false,
  allow_power_actions: false,
  torrent_global_upload_limit: 0,
  torrent_default_seed_ratio: 0,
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

function makeDownload(overrides: Partial<DownloadRecord> = {}): DownloadRecord {
  return {
    id: "dl-1",
    url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Ubuntu",
    final_url: null,
    filename: "Ubuntu.mkv",
    dir: "/home/user/Downloads/Torrents",
    size: 4096,
    bytes_done: 4096,
    status: "seeding",
    error: null,
    created_at: 1700000000,
    finished_at: 1700000060,
    queue_id: "default",
    category: "video",
    referrer: null,
    had_cookies: false,
    headers: [],
    user_agent: null,
    checksum_expected: null,
    checksum_actual: null,
    priority: 0,
    position: 0,
    file_missing: false,
    uploaded_bytes: 2048,
    ...overrides,
  };
}

describe("Milestone 3 UI integration", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    listRoutingRulesMock.mockResolvedValue([]);
    updateSettingsMock.mockImplementation(async (s: AppSettings) => s);
    pauseDownloadMock.mockResolvedValue(undefined);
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
        {
          id: "q-bulk",
          name: "Bulk",
          max_concurrent: 2,
          speed_limit: 0,
          post_action: { type: "none" },
          is_default: false,
          created_at: 2,
          schedule: null,
        },
      ],
      routingRules: [],
      settings: BASE_SETTINGS,
      hostLimits: [],
      bandwidthYield: null,
      ytdlpStatus: null,
      selectedIds: [],
      lastSelectedId: null,
      addDialogOpen: false,
      addDialogInitialUrls: "",
      consoleCollapsed: false,
      filter: { kind: "status", value: "all" },
      searchQuery: "",
      sortColumn: "name",
      sortDirection: "asc",
      toasts: [],
      errorBanner: null,
    });
  });

  it("handles seeding state across format/filter helpers and DownloadsTable inline upload readout", async () => {
    const user = userEvent.setup();
    const seedingTor = makeDownload();

    expect(statusLabel("seeding")).toBe("Seeding");
    expect(matchesStatusBucket(seedingTor, "downloading")).toBe(true);
    expect(canStreamTorrentVideo(seedingTor)).toBe(true);
    expect(isTorrentInput("https://cdn.example.com/distro.torrent?token=abc")).toBe(true);
    expect(isTorrentInput("https://cdn.example.com/distro.iso")).toBe(false);

    useAppStore.setState({
      downloads: [seedingTor],
      metricsById: {
        "dl-1": {
          speed_bps: 0,
          active_connections: 4,
          segments: [],
          speed_history: [0],
          upload_speed_bps: 512 * 1024,
          uploaded_bytes: 2048,
        },
      },
    });

    render(<DownloadsTable />);

    expect(screen.getByText(/Seeding · ↑ 512 KiB\/s · 0\.50x/i)).toBeInTheDocument();
    expect(screen.getByText("↑ 512 KiB/s")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Pause Ubuntu.mkv" }));
    expect(pauseDownloadMock).toHaveBeenCalledWith("dl-1");
  });

  it("mounts Smart routing rules section inside SettingsView", async () => {
    render(<SettingsView />);
    expect(
      await screen.findByRole("region", { name: "Smart routing rules" }),
    ).toBeInTheDocument();
  });

  it("creates, edits, toggles, and deletes smart routing rules", async () => {
    const user = userEvent.setup();
    const createdRule: RoutingRule = {
      id: "rule-1",
      name: "Ubuntu ISOs",
      enabled: true,
      priority: 10,
      domain_pattern: "releases.ubuntu.com",
      filename_pattern: "*.iso",
      target_dir: "/home/user/ISOs",
      target_queue_id: "q-bulk",
      speed_limit_bps: 2 * 1024 * 1024,
      created_at: 100,
    };
    createRoutingRuleMock.mockResolvedValue(createdRule);
    updateRoutingRuleMock.mockImplementation(async (id, input) => ({
      ...createdRule,
      id,
      ...input,
    }));
    deleteRoutingRuleMock.mockResolvedValue(undefined);

    render(<RoutingRulesSection />);

    expect(screen.getByText(/No routing rules configured/i)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /Add rule/i }));

    // Empty submit shows validation error
    await user.click(screen.getByRole("button", { name: /Create rule/i }));
    expect(screen.getByText(/Rule name is required/i)).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Rule name"), {
      target: { value: "Ubuntu ISOs" },
    });
    fireEvent.change(screen.getByLabelText(/Priority/i), {
      target: { value: "10" },
    });
    fireEvent.change(screen.getByLabelText("Domain pattern"), {
      target: { value: "releases.ubuntu.com" },
    });
    fireEvent.change(screen.getByLabelText("Filename pattern"), {
      target: { value: "*.iso" },
    });
    fireEvent.change(screen.getByLabelText(/Target folder/i), {
      target: { value: "/home/user/ISOs" },
    });
    await user.selectOptions(screen.getByLabelText(/Target queue/i), "q-bulk");
    await user.click(screen.getByRole("button", { name: /Create rule/i }));

    await waitFor(() => {
      expect(createRoutingRuleMock).toHaveBeenCalledWith(
        expect.objectContaining({
          name: "Ubuntu ISOs",
          enabled: true,
          priority: 10,
          domain_pattern: "releases.ubuntu.com",
          filename_pattern: "*.iso",
          target_dir: "/home/user/ISOs",
          target_queue_id: "q-bulk",
        }),
      );
    });

    expect(await screen.findByText("Ubuntu ISOs")).toBeInTheDocument();

    // Toggle rule disabled
    const rowToggle = screen.getByRole("switch", { name: "Enable Ubuntu ISOs" });
    await user.click(rowToggle);
    await waitFor(() => {
      expect(updateRoutingRuleMock).toHaveBeenCalledWith(
        "rule-1",
        expect.objectContaining({ enabled: false }),
      );
    });

    // Edit rule
    await user.click(screen.getByRole("button", { name: "Edit rule Ubuntu ISOs" }));
    fireEvent.change(screen.getByLabelText("Rule name"), {
      target: { value: "Linux ISOs" },
    });
    await user.click(screen.getByRole("button", { name: "Save rule" }));

    await waitFor(() => {
      expect(updateRoutingRuleMock).toHaveBeenLastCalledWith(
        "rule-1",
        expect.objectContaining({ name: "Linux ISOs" }),
      );
    });
    expect(await screen.findByText("Linux ISOs")).toBeInTheDocument();

    // Delete rule
    await user.click(screen.getByRole("button", { name: "Delete rule Linux ISOs" }));
    await waitFor(() => {
      expect(deleteRoutingRuleMock).toHaveBeenCalledWith("rule-1");
    });
    expect(screen.queryByText("Linux ISOs")).toBeNull();
  }, 15000);

  it("auto-previews dropped local .torrent and submits custom upload cap and seed ratio", async () => {
    const user = userEvent.setup();
    const torrentPath = "/tmp/arch.torrent";
    probeTorrentMock.mockResolvedValue({
      source: torrentPath,
      info_hash: "fedcba9876543210fedcba9876543210fedcba98",
      name: "Arch Linux",
      total_size: 2048,
      files: [{ file_id: 0, path: "arch.iso", size: 2048 }],
    });
    addDownloadsMock.mockResolvedValue([]);

    useAppStore.setState({
      addDialogOpen: true,
      addDialogInitialUrls: torrentPath,
    });

    render(<AddDownloadDialog />);

    await waitFor(() => {
      expect(probeTorrentMock).toHaveBeenCalledWith(torrentPath);
    });
    expect(await screen.findByText("Arch Linux")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Torrent upload cap"), "custom");
    const customCap = screen.getByLabelText(/Custom torrent upload cap/i);
    await user.clear(customCap);
    await user.type(customCap, "256");

    await user.selectOptions(screen.getByLabelText("Seeding ratio"), "custom");
    const customRatio = screen.getByLabelText(/Custom seeding ratio/i);
    await user.clear(customRatio);
    await user.type(customRatio, "2.5");

    await user.click(screen.getByRole("button", { name: /Start download/i }));

    await waitFor(() => expect(addDownloadsMock).toHaveBeenCalledTimes(1));
    const submitted = addDownloadsMock.mock.calls[0]?.[0];
    expect(submitted[0]).toMatchObject({
      url: torrentPath,
      torrent_only_files: null,
      torrent_upload_limit: 256 * 1024,
      torrent_seed_policy: { mode: "ratio", value: 2.5 },
    });
  });

  it("supports custom seed ratio application in DetailPanel", async () => {
    const user = userEvent.setup();
    const dl = makeDownload({ status: "downloading" });
    getTorrentDetailsMock.mockResolvedValue({
      id: dl.id,
      info_hash: "0123456789abcdef0123456789abcdef01234567",
      files: [{ file_id: 0, path: "Ubuntu.mkv", size: 4096, bytes_done: 2048, selected: true }],
      uploaded_bytes: 0,
      upload_speed_bps: 0,
      seed_ratio: 0,
      upload_limit_bps: null,
      seed_policy: { mode: "default" },
      effective_seed_ratio: 0,
      seeding: false,
    });
    setTorrentOptionsMock.mockResolvedValue({
      ...dl,
      torrent_seed_policy: { mode: "ratio", value: 3.2 },
    });

    useAppStore.setState({
      downloads: [dl],
      selectedIds: [dl.id],
      lastSelectedId: dl.id,
      consoleCollapsed: false,
    });

    render(<DetailPanel />);

    await screen.findByLabelText("Torrent files");
    await user.selectOptions(screen.getByLabelText("Torrent seed ratio"), "custom");
    const input = screen.getByLabelText("Custom torrent seed ratio");
    await user.clear(input);
    await user.type(input, "3.2");
    await user.click(screen.getByRole("button", { name: "Apply" }));

    await waitFor(() => {
      expect(setTorrentOptionsMock).toHaveBeenCalledWith({
        id: dl.id,
        upload_limit: null,
        seed_policy: { mode: "ratio", value: 3.2 },
      });
    });
  });
});
