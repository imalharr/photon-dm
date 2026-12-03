import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../api/tauri";
import { DetailPanel } from "../components/DetailPanel";
import { useAppStore } from "../store/useAppStore";
import type { DownloadRecord } from "../types";

const {
  getTorrentDetailsMock,
  setTorrentFilesMock,
  setTorrentOptionsMock,
  stopSeedingMock,
} = vi.hoisted(() => ({
  getTorrentDetailsMock: vi.fn(),
  setTorrentFilesMock: vi.fn(),
  setTorrentOptionsMock: vi.fn(),
  stopSeedingMock: vi.fn(),
}));

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    pauseDownload: vi.fn().mockResolvedValue(undefined),
    resumeDownload: vi.fn().mockResolvedValue(undefined),
    openFile: vi.fn().mockResolvedValue(undefined),
    openFolder: vi.fn().mockResolvedValue(undefined),
    streamTorrentVideo: vi.fn().mockResolvedValue({ url: "", filename: "", size: 0 }),
    setGlobalSpeedLimit: vi.fn().mockResolvedValue(undefined),
    getTorrentDetails: getTorrentDetailsMock,
    setTorrentFiles: setTorrentFilesMock,
    setTorrentOptions: setTorrentOptionsMock,
    stopSeeding: stopSeedingMock,
  },
}));

function makeDownload(overrides: Partial<DownloadRecord> = {}): DownloadRecord {
  return {
    id: "dl-1",
    url: "https://example.com/distro.iso",
    final_url: null,
    filename: "distro.iso",
    dir: "/home/user/Downloads",
    size: 100 * 1024 * 1024,
    bytes_done: 50 * 1024 * 1024,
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

function createMemoryStorage(): Storage {
  const store = new Map<string, string>();
  return {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      return store.get(key) ?? null;
    },
    key(index: number) {
      return Array.from(store.keys())[index] ?? null;
    },
    removeItem(key: string) {
      store.delete(key);
    },
    setItem(key: string, value: string) {
      store.set(key, String(value));
    },
  };
}

describe("DetailPanel SpeedCurve, tray resizing, and copy link", () => {
  beforeEach(() => {
    Object.defineProperty(window, "localStorage", {
      configurable: true,
      value: createMemoryStorage(),
    });
    Object.defineProperty(window, "innerHeight", {
      configurable: true,
      writable: true,
      value: 900,
    });
    useAppStore.setState({
      downloads: [makeDownload()],
      selectedIds: ["dl-1"],
      lastSelectedId: "dl-1",
      consoleCollapsed: false,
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
      metricsById: {
        "dl-1": {
          speed_bps: 1024 * 1024,
          active_connections: 4,
          segments: [],
          speed_history: [256 * 1024, 512 * 1024, 1024 * 1024],
        },
      },
      settings: null,
      bandwidthYield: null,
      toasts: [],
      errorBanner: null,
    });
  });

  afterEach(() => {
    vi.clearAllMocks();
    getTorrentDetailsMock.mockReset();
    setTorrentFilesMock.mockReset();
    setTorrentOptionsMock.mockReset();
    stopSeedingMock.mockReset();
  });

  it("handles 0 and 1 speed samples gracefully without gradient or hover readout", () => {
    useAppStore.setState({
      metricsById: {
        "dl-1": {
          speed_bps: 0,
          active_connections: 0,
          segments: [],
          speed_history: [],
        },
      },
    });

    const { container, rerender } = render(<DetailPanel />);
    expect(screen.getByLabelText("Live speed graph")).toBeInTheDocument();
    expect(container.querySelector("linearGradient")).toBeNull();
    expect(container.querySelector(".speed-curve-dot")).toBeNull();
    expect(screen.queryByTestId("speed-hover-readout")).toBeNull();

    act(() => {
      useAppStore.setState({
        metricsById: {
          "dl-1": {
            speed_bps: 512 * 1024,
            active_connections: 1,
            segments: [],
            speed_history: [512 * 1024],
          },
        },
      });
    });
    rerender(<DetailPanel />);
    expect(container.querySelector("linearGradient")).toBeNull();
    expect(container.querySelector(".speed-curve-dot")).toBeNull();
  });

  it("renders SpeedCurve gradient, area path, leading dot, and pointer hover readout", () => {
    const { container } = render(<DetailPanel />);

    expect(container.querySelector("linearGradient")).not.toBeNull();
    expect(container.querySelector("svg.tray-svg path")).not.toBeNull();
    expect(container.querySelector(".speed-curve-dot")).not.toBeNull();

    const wrap = container.querySelector(".speed-curve-wrap")!;
    // setup.ts mocks getBoundingClientRect() width = 1000, left = 0
    fireEvent(wrap, new MouseEvent("pointermove", { clientX: 500, bubbles: true }));

    expect(container.querySelector(".speed-curve-hover-dot")).not.toBeNull();
    const readout = screen.getByTestId("speed-hover-readout");
    expect(readout).toHaveTextContent("512 KiB/s");
    expect(readout).toHaveTextContent("1s ago");

    fireEvent(wrap, new MouseEvent("pointermove", { clientX: 1000, bubbles: true }));
    expect(screen.getByTestId("speed-hover-readout")).toHaveTextContent("1.00 MiB/s");
    expect(screen.getByTestId("speed-hover-readout")).toHaveTextContent("now");

    fireEvent.mouseLeave(wrap);
    expect(screen.queryByTestId("speed-hover-readout")).toBeNull();
    expect(container.querySelector(".speed-curve-hover-dot")).toBeNull();
  });

  it("resizes console tray via keyboard ArrowUp/ArrowDown and pointer drag with clamping and localStorage persistence", () => {
    render(<DetailPanel />);

    const tray = screen.getByLabelText("Download inspector");
    const handle = screen.getByRole("separator", { name: "Resize console tray" });

    expect(tray).toHaveStyle({ height: "272px" });
    expect(handle).toHaveAttribute("aria-valuenow", "272");

    fireEvent.keyDown(handle, { key: "ArrowUp" });
    expect(tray).toHaveStyle({ height: "288px" });
    expect(window.localStorage.getItem("photon.consoleHeight")).toBe("288");

    fireEvent.keyDown(handle, { key: "ArrowDown" });
    expect(tray).toHaveStyle({ height: "272px" });
    expect(window.localStorage.getItem("photon.consoleHeight")).toBe("272");

    // Pointer drag up by 80px -> 272 + 80 = 352
    fireEvent(
      handle,
      new MouseEvent("pointerdown", { button: 0, clientY: 500, bubbles: true }),
    );
    fireEvent(window, new MouseEvent("pointermove", { clientY: 420 }));
    expect(tray).toHaveStyle({ height: "352px" });
    fireEvent(window, new MouseEvent("pointerup"));
    expect(window.localStorage.getItem("photon.consoleHeight")).toBe("352");

    // Drag past lower bound -> clamped to 180
    fireEvent(
      handle,
      new MouseEvent("pointerdown", { button: 0, clientY: 400, bubbles: true }),
    );
    fireEvent(window, new MouseEvent("pointermove", { clientY: 900 }));
    expect(tray).toHaveStyle({ height: "180px" });
    fireEvent(window, new MouseEvent("pointerup"));
    expect(window.localStorage.getItem("photon.consoleHeight")).toBe("180");

    // Drag past upper bound -> clamped to 520 (since innerHeight * 0.65 = 585 > 520)
    fireEvent(
      handle,
      new MouseEvent("pointerdown", { button: 0, clientY: 800, bubbles: true }),
    );
    fireEvent(window, new MouseEvent("pointermove", { clientY: 100 }));
    expect(tray).toHaveStyle({ height: "520px" });
    fireEvent(window, new MouseEvent("pointerup"));
    expect(window.localStorage.getItem("photon.consoleHeight")).toBe("520");
  });

  it("emits Link copied to clipboard success toast on Copy link click", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    render(<DetailPanel />);
    fireEvent.click(screen.getByRole("button", { name: "Copy link" }));

    expect(writeText).toHaveBeenCalledWith("https://example.com/distro.iso");
    await waitFor(() => {
      expect(useAppStore.getState().toasts).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            kind: "success",
            message: "Link copied to clipboard",
          }),
        ]),
      );
    });
  });

  it("renders torrent upload stats, files checklist, options, and Stop seeding action", async () => {
    const user = userEvent.setup();
    const torrentDl = makeDownload({
      id: "dl-tor",
      url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Multi",
      filename: "Multi",
      size: 4096,
      bytes_done: 4096,
      status: "seeding",
      uploaded_bytes: 2048,
      torrent_only_files: [0, 1],
      torrent_upload_limit: null,
      torrent_seed_policy: { mode: "ratio", value: 1.5 },
    });

    getTorrentDetailsMock.mockResolvedValue({
      id: "dl-tor",
      info_hash: "0123456789abcdef0123456789abcdef01234567",
      files: [
        { file_id: 0, path: "a.bin", size: 2048, bytes_done: 2048, selected: true },
        { file_id: 1, path: "b.bin", size: 2048, bytes_done: 2048, selected: true },
      ],
      uploaded_bytes: 2048,
      upload_speed_bps: 512 * 1024,
      seed_ratio: 0.5,
      upload_limit_bps: null,
      seed_policy: { mode: "ratio", value: 1.5 },
      effective_seed_ratio: 1.5,
      seeding: true,
    });
    setTorrentFilesMock.mockResolvedValue({ ...torrentDl, torrent_only_files: [0] });
    setTorrentOptionsMock.mockResolvedValue({
      ...torrentDl,
      torrent_upload_limit: 512 * 1024,
    });
    stopSeedingMock.mockResolvedValue(undefined);

    useAppStore.setState({
      downloads: [torrentDl],
      selectedIds: ["dl-tor"],
      lastSelectedId: "dl-tor",
      metricsById: {
        "dl-tor": {
          speed_bps: 0,
          active_connections: 3,
          segments: [],
          speed_history: [0, 0],
          upload_speed_bps: 512 * 1024,
          uploaded_bytes: 2048,
        },
      },
    });

    render(<DetailPanel />);

    expect(await screen.findByLabelText("Torrent files")).toBeInTheDocument();
    expect(screen.getByText(/512 KiB\/s · 2\.00 KiB · 0\.50x \/ 1\.50x/i)).toBeInTheDocument();

    // Unchecking one of two files invokes setTorrentFiles([0])
    await user.click(screen.getByLabelText(/b\.bin/i));
    await waitFor(() => {
      expect(setTorrentFilesMock).toHaveBeenCalledWith("dl-tor", [0]);
    });

    // Attempting to uncheck the last remaining file is blocked with toast
    setTorrentFilesMock.mockClear();
    await user.click(screen.getByLabelText(/a\.bin/i));
    expect(setTorrentFilesMock).not.toHaveBeenCalled();
    expect(useAppStore.getState().toasts).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          kind: "error",
          message: "At least one file must remain selected",
        }),
      ]),
    );

    // Changing upload cap invokes setTorrentOptions
    await user.selectOptions(
      screen.getByLabelText("Torrent upload cap"),
      String(512 * 1024),
    );
    await waitFor(() => {
      expect(setTorrentOptionsMock).toHaveBeenCalledWith({
        id: "dl-tor",
        upload_limit: 512 * 1024,
        seed_policy: { mode: "ratio", value: 1.5 },
      });
    });

    // Stop seeding invokes stopSeeding
    await user.click(screen.getByRole("button", { name: "Stop seeding" }));
    expect(stopSeedingMock).toHaveBeenCalledWith("dl-tor");

    // Pause transfer is also enabled for seeding
    await user.click(screen.getByRole("button", { name: "Pause transfer" }));
    expect(api.pauseDownload).toHaveBeenCalledWith("dl-tor");
  });
});
