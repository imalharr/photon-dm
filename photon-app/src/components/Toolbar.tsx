import { Pause, Play, Plus, Search, Trash2, X } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";

const SPEED_PRESETS: { label: string; bytesPerSec: number }[] = [
  { label: "Unlimited", bytesPerSec: 0 },
  { label: "256 KiB/s", bytesPerSec: 256 * 1024 },
  { label: "512 KiB/s", bytesPerSec: 512 * 1024 },
  { label: "1 MiB/s", bytesPerSec: 1024 * 1024 },
  { label: "2 MiB/s", bytesPerSec: 2 * 1024 * 1024 },
  { label: "5 MiB/s", bytesPerSec: 5 * 1024 * 1024 },
  { label: "10 MiB/s", bytesPerSec: 10 * 1024 * 1024 },
  { label: "25 MiB/s", bytesPerSec: 25 * 1024 * 1024 },
  { label: "50 MiB/s", bytesPerSec: 50 * 1024 * 1024 },
];

export function Toolbar() {
  const selectedIds = useAppStore((s) => s.selectedIds);
  const downloads = useAppStore((s) => s.downloads);
  const settings = useAppStore((s) => s.settings);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const setSearchQuery = useAppStore((s) => s.setSearchQuery);
  const openAddDialog = useAppStore((s) => s.openAddDialog);
  const setSettings = useAppStore((s) => s.setSettings);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);

  const selectedRecords = downloads.filter((d) => selectedIds.includes(d.id));
  const hasSelection = selectedRecords.length > 0;

  const canPause = selectedRecords.some(
    (d) => d.status === "downloading" || d.status === "probing" || d.status === "queued",
  );
  const canResume = selectedRecords.some(
    (d) =>
      d.status === "paused" || d.status === "failed" || d.status === "auth_required",
  );
  const canCancel = selectedRecords.some(
    (d) =>
      d.status === "downloading" ||
      d.status === "probing" ||
      d.status === "queued" ||
      d.status === "paused",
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

  const currentLimit = settings?.global_speed_limit ?? 0;
  const hasPresetMatch = SPEED_PRESETS.some((p) => p.bytesPerSec === currentLimit);

  const handleSpeedLimitChange = async (value: string) => {
    const bps = Number(value);
    if (!Number.isFinite(bps) || bps < 0) return;
    try {
      await api.setGlobalSpeedLimit(bps);
      if (settings) {
        setSettings({ ...settings, global_speed_limit: bps });
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  return (
    <header className="toolbar" role="toolbar" aria-label="Download actions">
      <span className="wordmark">Photon</span>
      <div className="toolbar-divider" />

      <div className="toolbar-group">
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => openAddDialog("")}
        >
          <Plus size={14} aria-hidden="true" />
          Add
        </button>

        <button
          type="button"
          className="btn"
          disabled={!canPause}
          onClick={() =>
            void runOnSelected(
              (id) => api.pauseDownload(id),
              (s) => s === "downloading" || s === "probing" || s === "queued",
            )
          }
          title="Pause selected"
        >
          <Pause size={14} aria-hidden="true" />
          Pause
        </button>

        <button
          type="button"
          className="btn"
          disabled={!canResume}
          onClick={() =>
            void runOnSelected(
              (id) => api.resumeDownload(id),
              (s) => s === "paused" || s === "failed" || s === "auth_required",
            )
          }
          title="Resume selected"
        >
          <Play size={14} aria-hidden="true" />
          Resume
        </button>

        <button
          type="button"
          className="btn"
          disabled={!canCancel}
          onClick={() =>
            void runOnSelected(
              (id) => api.cancelDownload(id),
              (s) =>
                s === "downloading" ||
                s === "probing" ||
                s === "queued" ||
                s === "paused",
            )
          }
          title="Cancel selected"
        >
          <X size={14} aria-hidden="true" />
          Cancel
        </button>

        <button
          type="button"
          className="btn btn-danger"
          disabled={!hasSelection}
          onClick={() => void runOnSelected((id) => api.removeDownload(id, false))}
          title="Remove selected from list"
        >
          <Trash2 size={14} aria-hidden="true" />
          Remove
        </button>
      </div>

      <div className="toolbar-spacer" />

      <label className="speed-control">
        <span>Speed cap</span>
        <select
          aria-label="Global speed limit"
          value={String(currentLimit)}
          onChange={(e) => void handleSpeedLimitChange(e.target.value)}
        >
          {!hasPresetMatch && (
            <option value={String(currentLimit)}>
              {Math.round(currentLimit / 1024)} KiB/s
            </option>
          )}
          {SPEED_PRESETS.map((p) => (
            <option key={p.bytesPerSec} value={String(p.bytesPerSec)}>
              {p.label}
            </option>
          ))}
        </select>
      </label>

      <div className="search-box">
        <Search size={14} aria-hidden="true" />
        <input
          type="text"
          aria-label="Search downloads"
          placeholder="Filter by name or URL"
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
        />
      </div>
    </header>
  );
}
