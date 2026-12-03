import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import type { AppSettings, DownloadRecord, QueueRecord } from "../types";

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

function sampleQueue(overrides: Partial<QueueRecord> = {}): QueueRecord {
  return {
    id: "q-new",
    name: "Evening",
    max_concurrent: 3,
    speed_limit: 512 * 1024,
    post_action: { type: "none" },
    is_default: false,
    created_at: 10,
    schedule: null,
    ...overrides,
  };
}

describe("useAppStore toasts, errors, and queue mutations", () => {
  beforeEach(() => {
    useAppStore.setState({
      downloads: [],
      metricsById: {},
      queues: [
        sampleQueue({ id: "q1", name: "Night" }),
        sampleQueue({ id: "q2", name: "Day" }),
      ],
      settings: SAMPLE_SETTINGS,
      hostLimits: [],
      filter: { kind: "status", value: "all" },
      errorBanner: null,
      toasts: [],
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("pushToast applies default durations, respects explicit durationMs, and caps at 4 FIFO", () => {
    const store = useAppStore.getState();
    const id1 = store.pushToast({ kind: "error", message: "Err 1" });
    const id2 = store.pushToast({ kind: "success", message: "Ok 2" });
    const id3 = store.pushToast({ kind: "info", message: "Info 3" });
    const id4 = store.pushToast({ kind: "info", message: "Sticky 4", durationMs: 0 });

    let toasts = useAppStore.getState().toasts;
    expect(toasts).toHaveLength(4);
    expect(toasts.map((t) => t.id)).toEqual([id1, id2, id3, id4]);
    expect(toasts[0]?.durationMs).toBe(5500);
    expect(toasts[1]?.durationMs).toBe(3200);
    expect(toasts[2]?.durationMs).toBe(3200);
    expect(toasts[3]?.durationMs).toBe(0);

    const id5 = store.pushToast({ kind: "success", message: "Ok 5" });
    toasts = useAppStore.getState().toasts;
    expect(toasts).toHaveLength(4);
    expect(toasts.map((t) => t.id)).toEqual([id2, id3, id4, id5]);
  });

  it("pushToast deduplicates consecutive identical kind and message only", () => {
    const store = useAppStore.getState();
    const firstId = store.pushToast({ kind: "info", message: "Copied" });
    const dupId = store.pushToast({
      kind: "info",
      message: "Copied",
      durationMs: 1500,
    });

    expect(dupId).not.toBe(firstId);
    let toasts = useAppStore.getState().toasts;
    expect(toasts).toHaveLength(1);
    expect(toasts[0]?.id).toBe(dupId);
    expect(toasts[0]?.durationMs).toBe(1500);

    // Same message with different kind does NOT dedup
    store.pushToast({ kind: "success", message: "Copied" });
    // Same kind+message non-consecutively does NOT dedup
    store.pushToast({ kind: "info", message: "Copied" });
    toasts = useAppStore.getState().toasts;
    expect(toasts).toHaveLength(3);
  });

  it("dismissToast removes a single toast and clearToasts empties all", () => {
    const store = useAppStore.getState();
    const id1 = store.pushToast({ kind: "info", message: "One" });
    const id2 = store.pushToast({ kind: "success", message: "Two" });

    store.dismissToast(id1);
    expect(useAppStore.getState().toasts.map((t) => t.id)).toEqual([id2]);

    store.clearToasts();
    expect(useAppStore.getState().toasts).toEqual([]);
  });

  it("setErrorBanner pushes an error toast for non-empty messages and ignores null/blank", () => {
    const store = useAppStore.getState();
    store.setErrorBanner("Network unreachable");

    expect(useAppStore.getState().errorBanner).toBe("Network unreachable");
    expect(useAppStore.getState().toasts).toHaveLength(1);
    expect(useAppStore.getState().toasts[0]).toMatchObject({
      kind: "error",
      message: "Network unreachable",
      durationMs: 5500,
    });

    store.setErrorBanner(null);
    expect(useAppStore.getState().errorBanner).toBeNull();
    expect(useAppStore.getState().toasts).toHaveLength(1);

    store.setErrorBanner("   ");
    expect(useAppStore.getState().errorBanner).toBe("   ");
    expect(useAppStore.getState().toasts).toHaveLength(1);
  });

  it("propagates refreshAll and refreshHostLimits failures to errorBanner and toast", async () => {
    vi.spyOn(api, "listDownloads").mockRejectedValueOnce(
      new Error("Backend offline"),
    );
    vi.spyOn(api, "listQueues").mockResolvedValue([]);
    vi.spyOn(api, "getSettings").mockResolvedValue(SAMPLE_SETTINGS);
    vi.spyOn(api, "listHostLimits").mockResolvedValueOnce([]);
    vi.spyOn(api, "getBandwidthYieldStatus").mockResolvedValue({
      active: false,
      enabled: false,
      trigger: null,
      effective_limit_bps: 0,
      saved_limit_bps: 0,
    });

    await useAppStore.getState().refreshAll();

    expect(useAppStore.getState().errorBanner).toContain("Backend offline");
    expect(useAppStore.getState().toasts).toHaveLength(1);
    expect(useAppStore.getState().toasts[0]?.kind).toBe("error");
    expect(useAppStore.getState().toasts[0]?.message).toContain("Backend offline");

    vi.spyOn(api, "listHostLimits").mockRejectedValueOnce(
      new Error("Host limits unavailable"),
    );

    await useAppStore.getState().refreshHostLimits();

    expect(useAppStore.getState().errorBanner).toContain("Host limits unavailable");
    expect(useAppStore.getState().toasts).toHaveLength(2);
    expect(useAppStore.getState().toasts[1]?.kind).toBe("error");
    expect(useAppStore.getState().toasts[1]?.message).toContain(
      "Host limits unavailable",
    );
  });

  it("upsertQueue updates existing queue or appends new queue", () => {
    const store = useAppStore.getState();

    const updatedQ1 = sampleQueue({
      id: "q1",
      name: "Night Updated",
      max_concurrent: 6,
    });
    store.upsertQueue(updatedQ1);
    expect(useAppStore.getState().queues).toHaveLength(2);
    expect(useAppStore.getState().queues[0]?.name).toBe("Night Updated");
    expect(useAppStore.getState().queues[0]?.max_concurrent).toBe(6);

    const created = sampleQueue({ id: "q3", name: "Weekend" });
    store.upsertQueue(created);
    expect(useAppStore.getState().queues).toHaveLength(3);
    expect(useAppStore.getState().queues[2]?.id).toBe("q3");
  });

  it("removeQueueLocal removes queue and resets matching queue filter only", () => {
    useAppStore.setState({ filter: { kind: "queue", queueId: "q1" } });
    useAppStore.getState().removeQueueLocal("q1");

    expect(useAppStore.getState().queues.map((q) => q.id)).toEqual(["q2"]);
    expect(useAppStore.getState().filter).toEqual({ kind: "status", value: "all" });

    useAppStore.setState({ filter: { kind: "category", category: "video" } });
    useAppStore.getState().removeQueueLocal("q2");

    expect(useAppStore.getState().queues).toEqual([]);
    expect(useAppStore.getState().filter).toEqual({
      kind: "category",
      category: "video",
    });
  });

  it("handles seeding metrics, torrent settings_updated fields, and routing rule events", () => {
    const seedingDl = sampleDownload({
      id: "dl-seed",
      status: "seeding",
      size: 2000,
      bytes_done: 2000,
    });
    useAppStore.setState({
      downloads: [seedingDl],
      routingRules: [],
      settings: SAMPLE_SETTINGS,
    });

    useAppStore.getState().applyEventBatch({
      progress: [
        {
          id: "dl-seed",
          bytes_done: 2000,
          total: 2000,
          speed_bps: 0,
          active_connections: 3,
          status: "seeding",
          segments: [],
          upload_speed_bps: 256 * 1024,
          uploaded_bytes: 1024,
        },
      ],
      events: [
        {
          event: "download_updated",
          download: { ...seedingDl, uploaded_bytes: 1024 },
        },
        {
          event: "settings_updated",
          settings: {
            torrent_global_upload_limit: 512 * 1024,
            torrent_default_seed_ratio: null,
          },
        },
        {
          event: "routing_rule_updated",
          rule: {
            id: "r1",
            name: "Low",
            enabled: true,
            priority: 1,
            domain_pattern: "example.com",
            filename_pattern: null,
            target_dir: "/tmp/a",
            target_queue_id: null,
            speed_limit_bps: null,
            created_at: 10,
          },
        },
        {
          event: "routing_rule_updated",
          rule: {
            id: "r2",
            name: "High",
            enabled: true,
            priority: 10,
            domain_pattern: null,
            filename_pattern: "*.iso",
            target_dir: "/tmp/iso",
            target_queue_id: null,
            speed_limit_bps: null,
            created_at: 20,
          },
        },
      ],
    });

    let state = useAppStore.getState();
    expect(state.metricsById["dl-seed"]?.upload_speed_bps).toBe(256 * 1024);
    expect(state.metricsById["dl-seed"]?.uploaded_bytes).toBe(1024);
    expect(state.metricsById["dl-seed"]?.active_connections).toBe(3);
    expect(state.settings?.torrent_global_upload_limit).toBe(512 * 1024);
    expect(state.settings?.torrent_default_seed_ratio).toBeNull();
    expect(state.routingRules.map((r) => r.id)).toEqual(["r2", "r1"]);

    useAppStore.getState().applyEventBatch({
      progress: [],
      events: [{ event: "routing_rule_removed", id: "r2" }],
    });
    state = useAppStore.getState();
    expect(state.routingRules.map((r) => r.id)).toEqual(["r1"]);
  });
});
