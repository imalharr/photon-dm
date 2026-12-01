import { SlidersHorizontal, Settings as SettingsIcon } from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import { ALL_CATEGORIES, CATEGORY_LABELS, type DownloadRecord } from "../types";

function matchesStatusBucket(
  dl: DownloadRecord,
  bucket: "all" | "downloading" | "queued" | "completed" | "failed",
): boolean {
  switch (bucket) {
    case "all":
      return true;
    case "downloading":
      return dl.status === "downloading" || dl.status === "probing";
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

export function Sidebar() {
  const downloads = useAppStore((s) => s.downloads);
  const queues = useAppStore((s) => s.queues);
  const filter = useAppStore((s) => s.filter);
  const activeView = useAppStore((s) => s.activeView);
  const setFilter = useAppStore((s) => s.setFilter);
  const setActiveView = useAppStore((s) => s.setActiveView);

  const statusItems: {
    value: "all" | "downloading" | "queued" | "completed" | "failed";
    label: string;
  }[] = [
    { value: "all", label: "All" },
    { value: "downloading", label: "Downloading" },
    { value: "queued", label: "Queued" },
    { value: "completed", label: "Completed" },
    { value: "failed", label: "Failed" },
  ];

  return (
    <aside className="sidebar" aria-label="Filters and navigation">
      <div className="sidebar-section">
        {statusItems.map((item) => {
          const count = downloads.filter((d) =>
            matchesStatusBucket(d, item.value),
          ).length;
          const isActive =
            activeView === "downloads" &&
            filter.kind === "status" &&
            filter.value === item.value;
          return (
            <button
              key={item.value}
              type="button"
              className={`sidebar-item ${isActive ? "active" : ""}`}
              onClick={() => setFilter({ kind: "status", value: item.value })}
            >
              <span className="sidebar-item-label">{item.label}</span>
              <span className="sidebar-count">{count}</span>
            </button>
          );
        })}
      </div>

      <div className="sidebar-section">
        <div className="sidebar-heading">
          <span>Queues</span>
          <button
            type="button"
            className="btn btn-ghost"
            style={{ height: 22, padding: "0 4px" }}
            onClick={() => setActiveView("queues")}
            title="Manage queues"
            aria-label="Manage queues"
          >
            <SlidersHorizontal size={12} aria-hidden="true" />
          </button>
        </div>
        {queues.map((q) => {
          const count = downloads.filter((d) => d.queue_id === q.id).length;
          const isActive =
            activeView === "downloads" &&
            filter.kind === "queue" &&
            filter.queueId === q.id;
          return (
            <button
              key={q.id}
              type="button"
              className={`sidebar-item ${isActive ? "active" : ""}`}
              onClick={() => setFilter({ kind: "queue", queueId: q.id })}
              title={q.name}
            >
              <span className="sidebar-item-label">{q.name}</span>
              <span className="sidebar-count">{count}</span>
            </button>
          );
        })}
      </div>

      <div className="sidebar-section">
        <div className="sidebar-heading">
          <span>Categories</span>
        </div>
        {ALL_CATEGORIES.map((cat) => {
          const count = downloads.filter((d) => d.category === cat).length;
          const isActive =
            activeView === "downloads" &&
            filter.kind === "category" &&
            filter.category === cat;
          return (
            <button
              key={cat}
              type="button"
              className={`sidebar-item ${isActive ? "active" : ""}`}
              onClick={() => setFilter({ kind: "category", category: cat })}
            >
              <span className="sidebar-item-label">{CATEGORY_LABELS[cat]}</span>
              <span className="sidebar-count">{count}</span>
            </button>
          );
        })}
      </div>

      <div className="sidebar-footer">
        <button
          type="button"
          className={`sidebar-item ${activeView === "queues" ? "active" : ""}`}
          onClick={() => setActiveView("queues")}
        >
          <span className="sidebar-item-label">Queue Manager</span>
          <SlidersHorizontal size={13} aria-hidden="true" />
        </button>
        <button
          type="button"
          className={`sidebar-item ${activeView === "settings" ? "active" : ""}`}
          onClick={() => setActiveView("settings")}
        >
          <span className="sidebar-item-label">Settings</span>
          <SettingsIcon size={13} aria-hidden="true" />
        </button>
      </div>
    </aside>
  );
}
