import {
  CATEGORY_LABELS,
  type DownloadRecord,
  type QueueRecord,
  type SidebarFilter,
} from "../types";

export type StatusBucket = "all" | "downloading" | "queued" | "completed" | "failed";

export function matchesStatusBucket(
  dl: DownloadRecord,
  bucket: StatusBucket,
): boolean {
  switch (bucket) {
    case "all":
      return true;
    case "downloading":
      return (
        dl.status === "downloading" ||
        dl.status === "probing" ||
        dl.status === "seeding"
      );
    case "queued":
      return dl.status === "queued" || dl.status === "paused";
    case "completed":
      return dl.status === "completed" || dl.status === "verified";
    case "failed":
      return (
        dl.status === "failed" ||
        dl.status === "checksum_mismatch" ||
        dl.status === "auth_required" ||
        dl.status === "cancelled"
      );
  }
}

export function matchesFilter(dl: DownloadRecord, filter: SidebarFilter): boolean {
  if (filter.kind === "queue") return dl.queue_id === filter.queueId;
  if (filter.kind === "category") return dl.category === filter.category;
  return matchesStatusBucket(dl, filter.value);
}

export function isDefaultFilter(filter: SidebarFilter): boolean {
  return filter.kind === "status" && filter.value === "all";
}

export function formatFilterLabel(
  filter: SidebarFilter,
  queues: QueueRecord[],
): string {
  switch (filter.kind) {
    case "status":
      switch (filter.value) {
        case "all":
          return "All downloads";
        case "downloading":
          return "Downloading";
        case "queued":
          return "Queued";
        case "completed":
          return "Completed";
        case "failed":
          return "Failed";
      }
      break;
    case "queue": {
      const queue = queues.find((q) => q.id === filter.queueId);
      return `Queue: ${queue?.name ?? "Unknown"}`;
    }
    case "category":
      return `Category: ${CATEGORY_LABELS[filter.category]}`;
  }
}
