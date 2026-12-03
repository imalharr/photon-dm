import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AddDownloadDialog } from "../components/AddDownloadDialog";
import { useAppStore } from "../store/useAppStore";

const mockProbeUrls = vi.fn();
const mockProbeTorrent = vi.fn();
const mockAddDownloads = vi.fn();
const mockListDownloads = vi.fn().mockResolvedValue([]);
const mockListQueues = vi.fn().mockResolvedValue([]);
const mockGetSettings = vi.fn().mockResolvedValue(null);
const mockListHostLimits = vi.fn().mockResolvedValue([]);
const mockPickTorrentFiles = vi.fn().mockResolvedValue([]);

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    probeUrls: (...args: unknown[]) => mockProbeUrls(...args),
    probeTorrent: (...args: unknown[]) => mockProbeTorrent(...args),
    addDownloads: (...args: unknown[]) => mockAddDownloads(...args),
    listDownloads: () => mockListDownloads(),
    listQueues: () => mockListQueues(),
    getSettings: () => mockGetSettings(),
    listHostLimits: () => mockListHostLimits(),
    pickDirectory: vi.fn().mockResolvedValue(null),
    pickTorrentFiles: (...args: unknown[]) => mockPickTorrentFiles(...args),
    checkDiskSpace: vi.fn().mockResolvedValue(null),
  },
}));

describe("AddDownloadDialog", () => {
  beforeEach(() => {
    mockProbeUrls.mockReset();
    mockProbeTorrent.mockReset();
    mockPickTorrentFiles.mockReset();
    mockPickTorrentFiles.mockResolvedValue([]);
    mockAddDownloads.mockReset();
    mockAddDownloads.mockResolvedValue([]);
    useAppStore.setState({
      addDialogOpen: true,
      addDialogInitialUrls: "",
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
      settings: {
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
      },
    });
  });

  it("parses multi-line URLs, probes metadata, and submits paused downloads", async () => {
    const user = userEvent.setup();
    mockProbeUrls.mockResolvedValue([
      {
        url: "https://example.com/a.iso",
        info: {
          url: "https://example.com/a.iso",
          final_url: "https://example.com/a.iso",
          filename: "linux.iso",
          size: 1024 * 1024 * 50,
          resumable: true,
          content_type: "application/x-iso9660-image",
          category: "disk_images",
        },
        error: null,
      },
      {
        url: "http://example.org/b.tar.xz",
        info: {
          url: "http://example.org/b.tar.xz",
          final_url: "http://example.org/b.tar.xz",
          filename: "b.tar.xz",
          size: 4096,
          resumable: false,
          content_type: "application/x-xz",
          category: "archives",
        },
        error: null,
      },
    ]);

    render(<AddDownloadDialog />);

    const textarea = screen.getByLabelText(/URLs \(one per line\)/i);
    await user.type(
      textarea,
      "# comment\nhttps://example.com/a.iso\ninvalid-line\nhttps://example.com/a.iso\nhttp://example.org/b.tar.xz",
    );

    expect(screen.getByText(/2 valid URLs, 1 ignored/i)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /Probe URLs/i }));

    await waitFor(() => {
      expect(screen.getByText("linux.iso")).toBeInTheDocument();
      expect(screen.getByText("Yes")).toBeInTheDocument();
      expect(screen.getByText("No")).toBeInTheDocument();
    });

    await user.click(screen.getByLabelText(/Add paused/i));
    await user.click(screen.getByRole("button", { name: /Add Paused/i }));

    await waitFor(() => {
      expect(mockAddDownloads).toHaveBeenCalledTimes(1);
    });

    const submitted = mockAddDownloads.mock.calls[0]?.[0] as Array<{
      url: string;
      dir: string | null;
      filename_hint: string;
      start_paused: boolean;
    }>;
    expect(submitted).toHaveLength(2);
    expect(submitted[0]?.url).toBe("https://example.com/a.iso");
    expect(submitted[0]?.dir).toBeNull();
    expect(submitted[0]?.filename_hint).toBe("linux.iso");
    expect(submitted[0]?.start_paused).toBe(true);
    expect(submitted[1]?.url).toBe("http://example.org/b.tar.xz");
    expect(submitted[1]?.dir).toBeNull();
    expect(submitted[1]?.start_paused).toBe(true);
  });

  it("preserves user input when queues update in the background", async () => {
    const user = userEvent.setup();
    render(<AddDownloadDialog />);

    const textarea = screen.getByLabelText(/URLs \(one per line\)/i);
    await user.type(textarea, "https://example.com/keep-me.bin");

    act(() => {
      useAppStore.setState({
        queues: [
          {
            id: "default",
            name: "Default",
            max_concurrent: 4,
            speed_limit: 0,
            post_action: { type: "none" },
            is_default: true,
            created_at: 1,
            schedule: null,
          },
        ],
      });
    });

    expect(textarea).toHaveValue("https://example.com/keep-me.bin");
  });

  it("previews torrent metadata, enforces non-empty file selection, and submits selective files and torrent options", async () => {
    const user = userEvent.setup();
    const magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Multi";
    mockProbeTorrent.mockResolvedValue({
      source: magnet,
      info_hash: "0123456789abcdef0123456789abcdef01234567",
      name: "Linux Bundle",
      total_size: 3072,
      files: [
        { file_id: 0, path: "iso/ubuntu.iso", size: 2048 },
        { file_id: 1, path: "README.txt", size: 1024 },
      ],
    });

    render(<AddDownloadDialog />);
    const textarea = screen.getByLabelText(/URLs \(one per line\)/i);
    await user.type(textarea, magnet);

    await user.click(screen.getByRole("button", { name: /Preview torrent/i }));
    expect(await screen.findByText("Linux Bundle")).toBeInTheDocument();
    expect(screen.getByText(/2 of 2 files selected/i)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /Deselect all/i }));
    expect(
      screen.getByText("Select at least one file to download"),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Start download/i })).toBeDisabled();

    await user.click(screen.getByLabelText(/iso\/ubuntu\.iso/i));
    expect(screen.getByText(/1 of 2 files selected/i)).toBeInTheDocument();

    await user.selectOptions(
      screen.getByLabelText(/Torrent upload cap/i),
      String(512 * 1024),
    );
    await user.selectOptions(screen.getByLabelText(/Seeding ratio/i), "1.5");
    await user.click(screen.getByRole("button", { name: /Start download/i }));

    await waitFor(() => expect(mockAddDownloads).toHaveBeenCalledTimes(1));
    const submitted = mockAddDownloads.mock.calls[0]?.[0];
    expect(submitted[0]).toMatchObject({
      url: magnet,
      queue_id: null,
      torrent_only_files: [0],
      torrent_upload_limit: 512 * 1024,
      torrent_seed_policy: { mode: "ratio", value: 1.5 },
    });
  });

  it("auto-previews a single imported local .torrent file", async () => {
    const user = userEvent.setup();
    const torrentPath = "/tmp/ubuntu.torrent";
    mockPickTorrentFiles.mockResolvedValue([torrentPath]);
    mockProbeTorrent.mockResolvedValue({
      source: torrentPath,
      info_hash: "abcdef0123456789abcdef0123456789abcdef01",
      name: "Ubuntu Torrent",
      total_size: 4096,
      files: [{ file_id: 0, path: "ubuntu.iso", size: 4096 }],
    });

    render(<AddDownloadDialog />);
    await user.click(screen.getByRole("button", { name: /Import file/i }));

    await waitFor(() => {
      expect(mockProbeTorrent).toHaveBeenCalledWith(torrentPath);
    });
    expect(await screen.findByText("Ubuntu Torrent")).toBeInTheDocument();
  });
});
