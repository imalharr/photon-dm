import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DetailPanel } from "../components/DetailPanel";
import { useAppStore } from "../store/useAppStore";
import type { DownloadRecord } from "../types";

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    pauseDownload: vi.fn().mockResolvedValue(undefined),
    resumeDownload: vi.fn().mockResolvedValue(undefined),
    openFile: vi.fn().mockResolvedValue(undefined),
    openFolder: vi.fn().mockResolvedValue(undefined),
    streamTorrentVideo: vi.fn().mockResolvedValue({ url: "", filename: "", size: 0 }),
    setGlobalSpeedLimit: vi.fn().mockResolvedValue(undefined),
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
    vi.restoreAllMocks();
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
});
