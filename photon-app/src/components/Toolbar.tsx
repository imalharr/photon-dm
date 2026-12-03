import { useRef } from "react";
import { X } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import { formatFilterLabel, isDefaultFilter } from "../utils/filters";

export function Toolbar() {
  const activeView = useAppStore((s) => s.activeView);
  const setActiveView = useAppStore((s) => s.setActiveView);
  const sidebarOpen = useAppStore((s) => s.sidebarOpen);
  const toggleSidebar = useAppStore((s) => s.toggleSidebar);
  const closeSidebar = useAppStore((s) => s.closeSidebar);
  const selectedIds = useAppStore((s) => s.selectedIds);
  const downloads = useAppStore((s) => s.downloads);
  const queues = useAppStore((s) => s.queues);
  const filter = useAppStore((s) => s.filter);
  const setFilter = useAppStore((s) => s.setFilter);
  const settings = useAppStore((s) => s.settings);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const setSearchQuery = useAppStore((s) => s.setSearchQuery);
  const openAddDialog = useAppStore((s) => s.openAddDialog);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);

  const searchInputRef = useRef<HTMLInputElement>(null);

  const showFilterChip =
    activeView === "downloads" && !sidebarOpen && !isDefaultFilter(filter);
  const activeFilterLabel = showFilterChip ? formatFilterLabel(filter, queues) : "";

  const selectedRecords = downloads.filter((d) => selectedIds.includes(d.id));
  const hasSelection = selectedRecords.length > 0;

  const canPause = selectedRecords.some(
    (d) =>
      d.status === "downloading" ||
      d.status === "probing" ||
      d.status === "queued" ||
      d.status === "seeding",
  );
  const canResume = selectedRecords.some(
    (d) =>
      d.status === "paused" || d.status === "failed" || d.status === "auth_required",
  );

  const runOnSelected = async (
    action: (id: string) => Promise<void>,
    predicate?: (status: string) => boolean,
  ) => {
    const targets = predicate
      ? selectedRecords.filter((d) => predicate(d.status))
      : selectedRecords;
    const errors: string[] = [];
    for (const dl of targets) {
      try {
        await action(dl.id);
      } catch (err) {
        errors.push(String(err));
      }
    }
    if (errors.length > 0) {
      setErrorBanner(errors[0] ?? "Action failed");
    }
  };

  const handleImportFile = async () => {
    try {
      const picked = await api.pickTorrentFiles(
        settings?.default_download_dir || undefined,
      );
      if (picked.length === 0) return;
      const collected: string[] = [];
      for (const path of picked) {
        if (/\.torrent$/i.test(path)) {
          collected.push(path);
        } else {
          try {
            const urls = await api.readUrlsFromFile(path);
            collected.push(...urls);
          } catch {
            // Ignore unreadable file
          }
        }
      }
      if (collected.length > 0) {
        openAddDialog(collected.join("\n"));
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  return (
    <header className="toolbar" role="toolbar" aria-label="Download actions">
      <div className="header-left">
        <button
          type="button"
          className="sidebar-toggle"
          aria-label="Toggle filter sidebar"
          aria-expanded={sidebarOpen}
          title="Filter sidebar ([)"
          onClick={toggleSidebar}
        >
          <svg
            width="16"
            height="16"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.75"
            strokeLinecap="round"
            aria-hidden="true"
          >
            <rect x="3" y="4" width="18" height="16" rx="2" />
            <line x1="9" y1="4" x2="9" y2="20" />
          </svg>
        </button>

        <div className="brand">
          <svg
            width="18"
            height="18"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            aria-hidden="true"
          >
            <path d="M2 12h7l5-6h8M9 12h13M9 12l5 6h8" />
          </svg>
          <span className="wordmark">Photon</span>
        </div>

        <nav className="top-nav" aria-label="Primary views">
          <button
            type="button"
            className={activeView === "downloads" ? "active" : ""}
            onClick={() => setActiveView("downloads")}
          >
            Downloads
          </button>
          <button
            type="button"
            className={activeView === "queues" ? "active" : ""}
            onClick={() => {
              closeSidebar();
              setActiveView("queues");
            }}
          >
            Queues
          </button>
          <button
            type="button"
            className={activeView === "settings" ? "active" : ""}
            onClick={() => {
              closeSidebar();
              setActiveView("settings");
            }}
          >
            Settings
          </button>
        </nav>

        {showFilterChip && (
          <div className="active-filter-chip">
            <span className="active-filter-chip-label">{activeFilterLabel}</span>
            <button
              type="button"
              className="active-filter-clear"
              aria-label={`Clear ${activeFilterLabel} filter`}
              title="Clear filter"
              onClick={() => setFilter({ kind: "status", value: "all" })}
            >
              <X size={12} aria-hidden="true" />
            </button>
          </div>
        )}

        {activeView === "downloads" && hasSelection && (
          <div className="toolbar-selection-actions">
            {canPause && (
              <button
                type="button"
                className="btn"
                onClick={() =>
                  void runOnSelected(
                    (id) => api.pauseDownload(id),
                    (s) =>
                      s === "downloading" ||
                      s === "probing" ||
                      s === "queued" ||
                      s === "seeding",
                  )
                }
              >
                Pause
              </button>
            )}
            {canResume && (
              <button
                type="button"
                className="btn"
                onClick={() =>
                  void runOnSelected(
                    (id) => api.resumeDownload(id),
                    (s) =>
                      s === "paused" || s === "failed" || s === "auth_required",
                  )
                }
              >
                Resume
              </button>
            )}
            <button
              type="button"
              className="btn btn-danger"
              onClick={() =>
                void runOnSelected((id) => api.removeDownload(id, false))
              }
            >
              Remove
            </button>
          </div>
        )}
      </div>

      <div className="header-right">
        {activeView === "downloads" && (
          <div className="search-field">
            <input
              id="downloads-search-input"
              ref={searchInputRef}
              type="text"
              className="search-input"
              aria-label="Search downloads"
              placeholder="Filter by name or source"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  if (searchQuery.length > 0) {
                    e.preventDefault();
                    e.stopPropagation();
                    setSearchQuery("");
                  } else {
                    e.currentTarget.blur();
                  }
                }
              }}
            />
            {searchQuery.length > 0 && (
              <button
                type="button"
                className="search-clear-btn"
                aria-label="Clear search"
                title="Clear search"
                onClick={() => {
                  setSearchQuery("");
                  searchInputRef.current?.focus();
                }}
              >
                <X size={12} aria-hidden="true" />
              </button>
            )}
          </div>
        )}
        <button
          type="button"
          className="btn"
          title="Import .torrent or URL list file"
          onClick={() => void handleImportFile()}
        >
          Import file
        </button>
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => openAddDialog("")}
        >
          Add download
        </button>
      </div>
    </header>
  );
}
