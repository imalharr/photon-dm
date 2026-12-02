import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Sidebar } from "../components/Sidebar";
import { Toolbar } from "../components/Toolbar";
import { useAppStore } from "../store/useAppStore";
import type { QueueRecord } from "../types";

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    pickTorrentFiles: vi.fn().mockResolvedValue([]),
    readUrlsFromFile: vi.fn().mockResolvedValue([]),
    pauseDownload: vi.fn().mockResolvedValue(undefined),
    resumeDownload: vi.fn().mockResolvedValue(undefined),
    removeDownload: vi.fn().mockResolvedValue(undefined),
  },
}));

const QUEUES: QueueRecord[] = [
  {
    id: "q1",
    name: "Night",
    max_concurrent: 2,
    speed_limit: 0,
    post_action: { type: "none" },
    is_default: false,
    created_at: 1,
    schedule: null,
  },
];

describe("Toolbar & Sidebar filter chips and search clear", () => {
  beforeEach(() => {
    useAppStore.setState({
      activeView: "downloads",
      sidebarOpen: false,
      filter: { kind: "status", value: "all" },
      searchQuery: "",
      downloads: [],
      queues: QUEUES,
      selectedIds: [],
      settings: null,
      toasts: [],
      errorBanner: null,
    });
  });

  it("renders active filter chip in Toolbar for status, queue, and category filters and clears on click", async () => {
    const user = userEvent.setup();
    render(<Toolbar />);

    expect(screen.queryByRole("button", { name: /Clear .* filter/i })).toBeNull();

    act(() => {
      useAppStore.setState({ filter: { kind: "status", value: "downloading" } });
    });
    expect(screen.getByText("Downloading")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Clear Downloading filter" }),
    ).toBeInTheDocument();

    act(() => {
      useAppStore.setState({ filter: { kind: "queue", queueId: "q1" } });
    });
    expect(screen.getByText("Queue: Night")).toBeInTheDocument();

    act(() => {
      useAppStore.setState({ filter: { kind: "category", category: "video" } });
    });
    expect(screen.getByText("Category: Video")).toBeInTheDocument();

    // Hides when sidebar is open
    act(() => {
      useAppStore.setState({ sidebarOpen: true });
    });
    expect(screen.queryByRole("button", { name: /Clear .* filter/i })).toBeNull();

    // Shows again when sidebar closes, and clicking clears filter to default
    act(() => {
      useAppStore.setState({ sidebarOpen: false });
    });
    await user.click(
      screen.getByRole("button", { name: "Clear Category: Video filter" }),
    );
    expect(useAppStore.getState().filter).toEqual({ kind: "status", value: "all" });
    expect(screen.queryByRole("button", { name: /Clear .* filter/i })).toBeNull();
  });

  it("renders Clear button in Sidebar when non-default filter is active and resets filter on click", async () => {
    const user = userEvent.setup();
    useAppStore.setState({ sidebarOpen: true });
    render(<Sidebar />);

    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();

    act(() => {
      useAppStore.setState({ filter: { kind: "status", value: "failed" } });
    });
    const clearBtn = screen.getByRole("button", { name: "Clear" });
    expect(clearBtn).toBeInTheDocument();

    await user.click(clearBtn);
    expect(useAppStore.getState().filter).toEqual({ kind: "status", value: "all" });
    expect(screen.queryByRole("button", { name: "Clear" })).toBeNull();
  });

  it("toggles search clear button, focuses input on clear, and handles Escape key", async () => {
    const user = userEvent.setup();
    render(<Toolbar />);

    const input = screen.getByLabelText("Search downloads") as HTMLInputElement;
    expect(screen.queryByRole("button", { name: "Clear search" })).toBeNull();

    await user.type(input, "ubuntu");
    expect(useAppStore.getState().searchQuery).toBe("ubuntu");
    const clearSearchBtn = screen.getByRole("button", { name: "Clear search" });
    expect(clearSearchBtn).toBeInTheDocument();

    await user.click(clearSearchBtn);
    expect(useAppStore.getState().searchQuery).toBe("");
    expect(input).toHaveFocus();
    expect(screen.queryByRole("button", { name: "Clear search" })).toBeNull();

    // Escape clears non-empty search without blurring
    await user.type(input, "arch");
    expect(useAppStore.getState().searchQuery).toBe("arch");
    fireEvent.keyDown(input, { key: "Escape" });
    expect(useAppStore.getState().searchQuery).toBe("");
    expect(input).toHaveFocus();

    // Escape blurs when search is already empty
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input).not.toHaveFocus();
  });
});
