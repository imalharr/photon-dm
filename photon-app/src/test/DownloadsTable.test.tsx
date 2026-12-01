import { render, screen, fireEvent } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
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
    });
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
});
