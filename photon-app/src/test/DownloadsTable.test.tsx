import { act, render, screen, fireEvent, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../api/tauri";
import { DownloadsTable } from "../components/DownloadsTable";
import { useAppStore } from "../store/useAppStore";
import type { DownloadRecord } from "../types";

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    openFile: vi.fn().mockResolvedValue(undefined),
    openFolder: vi.fn().mockResolvedValue(undefined),
    pauseDownload: vi.fn().mockResolvedValue(undefined),
    resumeDownload: vi.fn().mockResolvedValue(undefined),
    retryDownload: vi.fn().mockResolvedValue(undefined),
    removeDownload: vi.fn().mockResolvedValue(undefined),
    moveDownloadToQueue: vi.fn().mockResolvedValue(undefined),
  },
}));

function makeDownload(overrides: Partial<DownloadRecord> & { id: string }): DownloadRecord {
  return {
    url: `https://example.com/${overrides.id}.iso`,
    final_url: null,
    filename: `${overrides.id}.iso`,
    dir: "/home/user/Downloads",
    size: 10 * 1024 * 1024,
    bytes_done: 5 * 1024 * 1024,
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

describe("DownloadsTable", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useAppStore.setState({
      downloads: [
        makeDownload({ id: "b", filename: "beta.tar.xz", size: 2048, created_at: 100 }),
        makeDownload({ id: "a", filename: "alpha.iso", size: 4096, created_at: 200 }),
        makeDownload({ id: "c", filename: "gamma.pdf", size: 1024, created_at: 300, status: "completed", bytes_done: 1024 }),
      ],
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
      filter: { kind: "status", value: "all" },
      searchQuery: "",
      sortColumn: "name",
      sortDirection: "asc",
      selectedIds: [],
      lastSelectedId: null,
      metricsById: {},
      errorBanner: null,
      toasts: [],
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("renders rows sorted by name and toggles sort direction on header click", () => {
    render(<DownloadsTable />);

    const getRowNames = () =>
      screen
        .getAllByRole("row")
        .slice(1)
        .map((r) => r.textContent ?? "");

    expect(getRowNames()[0]).toContain("alpha.iso");
    expect(getRowNames()[1]).toContain("beta.tar.xz");
    expect(getRowNames()[2]).toContain("gamma.pdf");

    fireEvent.click(screen.getByRole("button", { name: "Name" }));
    expect(getRowNames()[0]).toContain("gamma.pdf");
    expect(getRowNames()[2]).toContain("alpha.iso");
  });

  it("supports Shift range selection and Ctrl toggle selection", () => {
    render(<DownloadsTable />);

    const rows = screen.getAllByRole("row").slice(1);
    fireEvent.click(rows[0]!);
    expect(useAppStore.getState().selectedIds).toEqual(["a"]);

    fireEvent.click(rows[2]!, { shiftKey: true });
    expect(useAppStore.getState().selectedIds).toEqual(["a", "b", "c"]);

    fireEvent.click(rows[1]!, { ctrlKey: true });
    expect(useAppStore.getState().selectedIds).toEqual(["a", "c"]);
  });

  it("opens context menu on right click with row actions", () => {
    render(<DownloadsTable />);

    const rows = screen.getAllByRole("row").slice(1);
    fireEvent.contextMenu(rows[0]!);

    expect(screen.getByRole("menu")).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Open folder" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Copy URL" })).toBeInTheDocument();
    expect(
      screen.getByRole("menuitem", { name: "Remove and delete file" }),
    ).toBeInTheDocument();
  });

  it("virtualizes 5,000 rows without rendering all rows to DOM", () => {
    const many: DownloadRecord[] = Array.from({ length: 5000 }, (_, i) =>
      makeDownload({
        id: `dl-${i}`,
        filename: `archive-${String(i).padStart(4, "0")}.tar.zst`,
        created_at: 1700000000 + i,
      }),
    );
    useAppStore.setState({ downloads: many });

    render(<DownloadsTable />);
    const renderedRows = screen.getAllByRole("row").slice(1);
    expect(renderedRows.length).toBeGreaterThan(0);
    expect(renderedRows.length).toBeLessThan(100);
  });

  it("renders inline row quick actions and calls APIs without changing row selection", () => {
    useAppStore.setState({
      downloads: [
        makeDownload({ id: "dl-active", filename: "active.iso", status: "downloading" }),
        makeDownload({ id: "dl-queued", filename: "queued.iso", status: "queued" }),
        makeDownload({ id: "dl-paused", filename: "paused.iso", status: "paused" }),
        makeDownload({ id: "dl-failed", filename: "failed.iso", status: "failed" }),
      ],
      selectedIds: ["dl-paused"],
      lastSelectedId: "dl-paused",
    });

    render(<DownloadsTable />);

    expect(screen.getByRole("button", { name: "Pause active.iso" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Resume active.iso" })).toBeNull();
    expect(screen.getByRole("button", { name: "Pause queued.iso" })).toBeInTheDocument();

    expect(screen.getByRole("button", { name: "Resume paused.iso" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pause paused.iso" })).toBeNull();
    expect(screen.getByRole("button", { name: "Resume failed.iso" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Pause active.iso" }));
    expect(api.pauseDownload).toHaveBeenCalledWith("dl-active");
    expect(useAppStore.getState().selectedIds).toEqual(["dl-paused"]);

    fireEvent.click(screen.getByRole("button", { name: "Resume failed.iso" }));
    expect(api.resumeDownload).toHaveBeenCalledWith("dl-failed");
    expect(useAppStore.getState().selectedIds).toEqual(["dl-paused"]);

    fireEvent.click(screen.getByRole("button", { name: "Open folder for active.iso" }));
    expect(api.openFolder).toHaveBeenCalledWith("/home/user/Downloads");
    expect(useAppStore.getState().selectedIds).toEqual(["dl-paused"]);

    fireEvent.click(screen.getByRole("button", { name: "Remove queued.iso" }));
    expect(api.removeDownload).toHaveBeenCalledWith("dl-queued", false);
    expect(useAppStore.getState().selectedIds).toEqual(["dl-paused"]);
  });

  it("handles Enter and Space on rows without collapsing existing multi-selection", () => {
    render(<DownloadsTable />);

    const rows = screen.getAllByRole("row").slice(1);
    fireEvent.keyDown(rows[0]!, { key: "Enter" });
    expect(useAppStore.getState().selectedIds).toEqual(["a"]);

    act(() => {
      useAppStore.setState({ selectedIds: ["a", "b"], lastSelectedId: "b" });
    });
    fireEvent.keyDown(rows[0]!, { key: " " });
    expect(useAppStore.getState().selectedIds).toEqual(["a", "b"]);

    fireEvent.keyDown(rows[2]!, { key: " " });
    expect(useAppStore.getState().selectedIds).toEqual(["c"]);
  });

  it("emits a success toast when Copy URL is clicked in context menu", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    render(<DownloadsTable />);
    const rows = screen.getAllByRole("row").slice(1);
    fireEvent.contextMenu(rows[0]!);
    fireEvent.click(screen.getByRole("menuitem", { name: "Copy URL" }));

    expect(writeText).toHaveBeenCalledWith("https://example.com/a.iso");
    await waitFor(() => {
      expect(useAppStore.getState().toasts).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            kind: "success",
            message: "URL copied to clipboard",
          }),
        ]),
      );
    });
  });
});
