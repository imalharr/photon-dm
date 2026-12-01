import { beforeEach, describe, expect, it } from "vitest";
import { useAppStore } from "../store/useAppStore";
import type { AppSettings, DownloadRecord } from "../types";

function sampleDownload(overrides: Partial<DownloadRecord> = {}): DownloadRecord {
  return {
    id: "dl-1",
    url: "https://example.com/file.bin",
    final_url: null,
    filename: "file.bin",
    dir: "/home/user/Downloads",
    size: 1000,
    bytes_done: 500,
    status: "downloading",
    error: null,
    created_at: 1700000000,
    finished_at: null,
    queue_id: "q1",
    category: "other",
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

const SAMPLE_SETTINGS: AppSettings = {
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

describe("useAppStore.applyEventBatch", () => {
  beforeEach(() => {
    useAppStore.setState({
      downloads: [sampleDownload()],
      metricsById: {},
      queues: [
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
      ],
      settings: SAMPLE_SETTINGS,
      filter: { kind: "queue", queueId: "q1" },
      selectedIds: ["dl-1"],
    });
  });

  it("lets discrete completed event win over progress snapshot in the same batch", () => {
    const completed = sampleDownload({
      bytes_done: 1000,
      status: "completed",
      finished_at: 1700000010,
    });

    useAppStore.getState().applyEventBatch({
      progress: [
        {
          id: "dl-1",
          bytes_done: 950,
          total: 1000,
          speed_bps: 5000,
          active_connections: 4,
          status: "downloading",
          segments: [],
        },
      ],
      events: [{ event: "download_updated", download: completed }],
    });

    const state = useAppStore.getState();
    expect(state.downloads[0]?.status).toBe("completed");
    expect(state.downloads[0]?.bytes_done).toBe(1000);
    expect(state.metricsById["dl-1"]?.speed_bps).toBe(0);
    expect(state.metricsById["dl-1"]?.active_connections).toBe(0);
  });

  it("removes download and metrics cleanly even when progress is in the same batch", () => {
    useAppStore.getState().applyEventBatch({
      progress: [
        {
          id: "dl-1",
          bytes_done: 700,
          total: 1000,
          speed_bps: 2000,
          active_connections: 2,
          status: "downloading",
          segments: [],
        },
      ],
      events: [{ event: "download_removed", id: "dl-1" }],
    });

    const state = useAppStore.getState();
    expect(state.downloads).toHaveLength(0);
    expect(state.metricsById["dl-1"]).toBeUndefined();
    expect(state.selectedIds).toEqual([]);
  });

  it("resets active queue filter on queue_removed and merges settings_updated", () => {
    useAppStore.getState().applyEventBatch({
      progress: [],
      events: [
        { event: "queue_removed", id: "q1" },
        {
          event: "settings_updated",
          settings: { global_speed_limit: 1_048_576, default_max_connections: 12 },
        },
      ],
    });

    const state = useAppStore.getState();
    expect(state.filter).toEqual({ kind: "status", value: "all" });
    expect(state.settings?.global_speed_limit).toBe(1_048_576);
    expect(state.settings?.default_max_connections).toBe(12);
  });
});
