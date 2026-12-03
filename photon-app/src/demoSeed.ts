import { isTauriRuntime } from "./api/tauri";
import { useAppStore } from "./store/useAppStore";
import type { AppSettings, DownloadRecord, QueueRecord } from "./types";

export function maybeSeedDemoState() {
  if (isTauriRuntime() || typeof window === "undefined") return;
  const params = new URLSearchParams(window.location.search);
  const demo = params.get("demo");
  if (!demo) return;

  const now = Math.floor(Date.now() / 1000);

  const settings: AppSettings = {
    default_download_dir: "/home/malhar/Downloads",
    global_speed_limit: 0,
    default_max_connections: 16,
    auto_resume_on_startup: true,
    keep_cookies_for_resume: true,
    allow_power_actions: false,
    auto_unpack: true,
    delete_archive_after_unpack: false,
    bandwidth_yield_enabled: true,
    bandwidth_yield_limit_bps: 2 * 1024 * 1024,
    bandwidth_yield_processes: ["cs2", "obs", "discord"],
    ytdlp_path: "/usr/bin/yt-dlp",
    category_dirs: {
      video: "/home/malhar/Downloads/Video",
      audio: "/home/malhar/Downloads/Audio",
      documents: "/home/malhar/Downloads/Documents",
      archives: "/home/malhar/Downloads/Archives",
      programs: "/home/malhar/Downloads/Programs",
      disk_images: "/home/malhar/Downloads/ISOs",
      other: "/home/malhar/Downloads",
    },
    start_minimized_to_tray: false,
    close_to_tray: true,
    notifications_enabled: true,
    theme: "dark",
    clipboard_watcher: true,
    language: "en",
  };

  const queues: QueueRecord[] = [
    {
      id: "default",
      name: "Default",
      max_concurrent: 4,
      speed_limit: 0,
      post_action: { type: "none" },
      is_default: true,
      created_at: now - 86400,
      schedule: null,
    },
    {
      id: "overnight",
      name: "Overnight Bulk",
      max_concurrent: 6,
      speed_limit: 25 * 1024 * 1024,
      post_action: { type: "notify" },
      is_default: false,
      created_at: now - 43200,
      schedule: {
        id: "sched-overnight",
        queue_id: "overnight",
        enabled: true,
        days_mask: 0b0111_1111,
        start_minute: 23 * 60,
        stop_minute: 6 * 60,
      },
    },
    {
      id: "media",
      name: "4K Media",
      max_concurrent: 2,
      speed_limit: 15 * 1024 * 1024,
      post_action: { type: "notify" },
      is_default: false,
      created_at: now - 21600,
      schedule: {
        id: "sched-media",
        queue_id: "media",
        enabled: true,
        days_mask: 0b0011_1111,
        start_minute: 0,
        stop_minute: 23 * 60 + 59,
      },
    },
  ];

  const baseRecord = {
    referrer: null,
    had_cookies: false,
    user_agent: null,
    checksum_expected: null,
    checksum_actual: null,
    mime_type: null,
    updated_at: now,
    priority: 0,
    position: 0,
  };

  const downloads: DownloadRecord[] = [
    {
      ...baseRecord,
      id: "dl-1",
      url: "https://geo.mirror.pkgbuild.com/iso/2026.12.01/archlinux-2026.12.01-x86_64.iso",
      final_url: null,
      filename: "archlinux-2026.12.01-x86_64.iso",
      dir: "/home/malhar/Downloads/ISOs",
      size: 1_248_000_000,
      bytes_done: 892_400_000,
      status: "downloading",
      category: "disk_images",
      queue_id: "default",
      mirror_urls: [
        "https://mirror.rackspace.com/archlinux/iso/2026.12.01/archlinux-2026.12.01-x86_64.iso",
        "https://mirrors.kernel.org/archlinux/iso/2026.12.01/archlinux-2026.12.01-x86_64.iso",
      ],
      headers: [],
      error: null,
      created_at: now - 140,
      finished_at: null,
      file_missing: false,
    },
    {
      ...baseRecord,
      id: "dl-2",
      url: "magnet:?xt=urn:btih:8a7f9c2e1b4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f&dn=Big.Buck.Bunny.4K.HDR.2160p.mkv",
      final_url: null,
      filename: "Big.Buck.Bunny.4K.HDR.2160p.mkv",
      dir: "/home/malhar/Downloads/Torrents/Big.Buck.Bunny.4K.HDR.2160p",
      size: 4_820_000_000,
      bytes_done: 2_310_000_000,
      status: "downloading",
      category: "video",
      queue_id: "media",
      headers: [],
      error: null,
      created_at: now - 320,
      finished_at: null,
      file_missing: false,
    },
    {
      ...baseRecord,
      id: "dl-3",
      url: "https://www.youtube.com/watch?v=photon-rust-engine-deep-dive",
      final_url: null,
      filename: "Rust Systems Architecture Deep Dive (2160p60).mp4",
      dir: "/home/malhar/Downloads/Video",
      size: 642_000_000,
      bytes_done: 642_000_000,
      status: "completed",
      category: "video",
      queue_id: "default",
      headers: [],
      error: null,
      created_at: now - 1800,
      finished_at: now - 620,
      file_missing: false,
    },
    {
      ...baseRecord,
      id: "dl-4",
      url: "https://download.blender.org/release/Blender4.4/blender-4.4.0-linux-x64.tar.xz",
      final_url: null,
      filename: "blender-4.4.0-linux-x64.tar.xz",
      dir: "/home/malhar/Downloads/Archives",
      size: 384_500_000,
      bytes_done: 384_500_000,
      status: "verified",
      category: "archives",
      queue_id: "default",
      headers: [],
      error: null,
      created_at: now - 3600,
      finished_at: now - 2900,
      file_missing: false,
    },
    {
      ...baseRecord,
      id: "dl-5",
      url: "https://releases.ubuntu.com/26.04/ubuntu-26.04-desktop-amd64.iso",
      final_url: null,
      filename: "ubuntu-26.04-desktop-amd64.iso",
      dir: "/home/malhar/Downloads/ISOs",
      size: 5_900_000_000,
      bytes_done: 1_180_000_000,
      status: "paused",
      category: "disk_images",
      queue_id: "overnight",
      headers: [],
      error: null,
      created_at: now - 7200,
      finished_at: null,
      file_missing: false,
    },
  ];

  const speedCurve = [
    18, 26, 34, 41, 49, 53, 58, 61, 59, 64, 67, 65, 70, 74, 72, 76, 79, 82, 80,
    84, 86, 85, 88, 91, 89, 92, 94, 91, 95, 93,
  ].map((m) => m * 1024 * 1024);

  const segments = Array.from({ length: 16 }, (_, idx) => {
    const segSize = Math.floor(1_248_000_000 / 16);
    const bytes_done =
      idx < 10
        ? segSize
        : idx < 14
          ? Math.floor(segSize * (0.45 + (idx - 10) * 0.12))
          : Math.floor(segSize * 0.28);
    return {
      id: idx,
      start: idx * segSize,
      end: (idx + 1) * segSize - 1,
      bytes_done,
      state: idx < 10 ? ("completed" as const) : ("active" as const),
    };
  });

  useAppStore.setState({
    settings,
    queues,
    downloads,
    selectedIds: ["dl-1"],
    activeView:
      demo === "queues"
        ? "queues"
        : demo === "settings"
          ? "settings"
          : "downloads",
    addDialogOpen: demo === "add",
    ytdlpStatus: {
      available: true,
      version: "2026.11.18",
      resolved_path: "/usr/bin/yt-dlp",
    },
    bandwidthYield: {
      active: false,
      enabled: true,
      trigger: null,
      effective_limit_bps: 0,
      saved_limit_bps: 0,
    },
    metricsById: {
      "dl-1": {
        speed_bps: 93.4 * 1024 * 1024,
        active_connections: 16,
        segments,
        speed_history: speedCurve,
      },
      "dl-2": {
        speed_bps: 38.2 * 1024 * 1024,
        active_connections: 48,
        segments: [],
        speed_history: speedCurve.map((v) => v * 0.42),
      },
    },
  });
}
