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
  const sidebarOpen = useAppStore((s) => s.sidebarOpen);
  const setFilter = useAppStore((s) => s.setFilter);
  const closeSidebar = useAppStore((s) => s.closeSidebar);

  const statusItems: {
    value: "all" | "downloading" | "queued" | "completed" | "failed";
    label: string;
  }[] = [
    { value: "all", label: "All downloads" },
    { value: "downloading", label: "Downloading" },
    { value: "queued", label: "Queued" },
    { value: "completed", label: "Completed" },
    { value: "failed", label: "Failed" },
  ];

  const pickFilter = (next: Parameters<typeof setFilter>[0]) => {
    setFilter(next);
    closeSidebar();
  };

  return (
    <>
      {sidebarOpen && (
        <div
          className="drawer-backdrop"
          onClick={closeSidebar}
          aria-hidden="true"
        />
      )}
      <aside
        className={`sidebar-drawer ${sidebarOpen ? "open" : ""}`}
        aria-label="Filters"
        aria-hidden={!sidebarOpen}
      >
        <div className="drawer-group">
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
                className={`drawer-item ${isActive ? "active" : ""}`}
                onClick={() => pickFilter({ kind: "status", value: item.value })}
              >
                <span className="drawer-item-label">{item.label}</span>
                <span className="drawer-count">{count}</span>
              </button>
            );
          })}
        </div>

        <div className="drawer-group">
          <div className="drawer-label">Queues</div>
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
                className={`drawer-item ${isActive ? "active" : ""}`}
                onClick={() => pickFilter({ kind: "queue", queueId: q.id })}
                title={q.name}
              >
                <span className="drawer-item-label">{q.name}</span>
                <span className="drawer-count">{count}</span>
              </button>
            );
          })}
        </div>

        <div className="drawer-group">
          <div className="drawer-label">Categories</div>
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
                className={`drawer-item ${isActive ? "active" : ""}`}
                onClick={() => pickFilter({ kind: "category", category: cat })}
              >
                <span className="drawer-item-label">{CATEGORY_LABELS[cat]}</span>
                <span className="drawer-count">{count}</span>
              </button>
            );
          })}
        </div>
      </aside>
    </>
  );
}
