import { useEffect, useMemo, useState } from "react";
import { FileUp, FolderOpen, RefreshCw, X } from "lucide-react";
import { api, isTauriRuntime } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import {
  ALL_CATEGORIES,
  CATEGORY_LABELS,
  type AddDownloadInput,
  type Category,
  type DiskSpaceInfo,
  type ProbeUrlOutcome,
} from "../types";
import { formatBytes, parseHeaderLines, parseUrlLines } from "../utils/format";

export function AddDownloadDialog() {
  const isOpen = useAppStore((s) => s.addDialogOpen);
  const initialUrls = useAppStore((s) => s.addDialogInitialUrls);
  const closeAddDialog = useAppStore((s) => s.closeAddDialog);
  const queues = useAppStore((s) => s.queues);
  const settings = useAppStore((s) => s.settings);
  const refreshAll = useAppStore((s) => s.refreshAll);

  const [urlsText, setUrlsText] = useState("");
  const [folder, setFolder] = useState("");
  const [queueId, setQueueId] = useState("default");
  const [category, setCategory] = useState<Category | "auto">("auto");
  const [connections, setConnections] = useState(8);
  const [headersText, setHeadersText] = useState("");
  const [checksum, setChecksum] = useState("");
  const [startPaused, setStartPaused] = useState(false);

  const [probing, setProbing] = useState(false);
  const [probeResults, setProbeResults] = useState<ProbeUrlOutcome[]>([]);
  const [diskInfo, setDiskInfo] = useState<DiskSpaceInfo | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);

  useEffect(() => {
    if (!isOpen || !isTauriRuntime()) {
      setDiskInfo(null);
      return;
    }
    const targetDir = folder.trim() || settings?.default_download_dir || "";
    if (!targetDir) return;
    let cancelled = false;
    void api
      .checkDiskSpace(targetDir)
      .then((info) => {
        if (!cancelled) setDiskInfo(info);
      })
      .catch(() => {
        if (!cancelled) setDiskInfo(null);
      });
    return () => {
      cancelled = true;
    };
  }, [isOpen, folder, settings?.default_download_dir]);

  useEffect(() => {
    if (!isOpen) return;
    const { queues: currentQueues, settings: currentSettings } =
      useAppStore.getState();
    setUrlsText(initialUrls);
    setFolder("");
    setQueueId(currentQueues[0]?.id ?? "default");
    setCategory("auto");
    setConnections(currentSettings?.default_max_connections ?? 8);
    setHeadersText("");
    setChecksum("");
    setStartPaused(false);
    setProbeResults([]);
    setFormError(null);
  }, [isOpen, initialUrls]);

  const parsed = useMemo(() => parseUrlLines(urlsText), [urlsText]);

  if (!isOpen) return null;

  const handleProbe = async () => {
    if (parsed.valid.length === 0) {
      setFormError("Enter at least one valid HTTP or HTTPS URL before probing.");
      return;
    }
    setFormError(null);
    setProbing(true);
    try {
      const headers = parseHeaderLines(headersText);
      const outcomes = await api.probeUrls(parsed.valid, headers);
      setProbeResults(outcomes);
    } catch (err) {
      setFormError(String(err));
    } finally {
      setProbing(false);
    }
  };

  const handleBrowse = async () => {
    const picked = await api.pickDirectory(
      folder || settings?.default_download_dir || undefined,
    );
    if (picked) setFolder(picked);
  };

  const handlePickTorrents = async () => {
    const picked = await api.pickTorrentFiles(
      settings?.default_download_dir || undefined,
    );
    if (picked.length === 0) return;
    setFormError(null);
    setUrlsText((prev) => {
      const existing = prev.trim();
      const joined = picked.join("\n");
      return existing ? `${existing}\n${joined}` : joined;
    });
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (parsed.valid.length === 0) {
      setFormError(
        "Enter an HTTP/HTTPS URL, magnet link, or choose a .torrent file.",
      );
      return;
    }
    setFormError(null);
    setSubmitting(true);
    try {
      const headers = parseHeaderLines(headersText);
      const probeMap = new Map(probeResults.map((r) => [r.url, r.info]));
      const items: AddDownloadInput[] = parsed.valid.map((url) => {
        const info = probeMap.get(url);
        return {
          url,
          dir: folder.trim() || null,
          filename_hint: info?.filename ?? null,
          size_hint: info?.size ?? null,
          queue_id: queueId || null,
          category: category === "auto" ? (info?.category ?? null) : category,
          headers,
          checksum_expected:
            parsed.valid.length === 1 && checksum.trim() ? checksum.trim() : null,
          max_connections: Number.isFinite(connections)
            ? Math.max(1, Math.min(32, Math.floor(connections)))
            : (settings?.default_max_connections ?? 8),
          start_paused: startPaused,
        };
      });

      await api.addDownloads(items);
      await refreshAll();
      closeAddDialog();
    } catch (err) {
      setFormError(String(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="add-download-title"
      onClick={closeAddDialog}
    >
      <form
        className="modal"
        onClick={(e) => e.stopPropagation()}
        onSubmit={(e) => void handleSubmit(e)}
      >
        <div className="modal-header">
          <h2 id="add-download-title">Add Download</h2>
          <button
            type="button"
            className="btn btn-ghost"
            onClick={closeAddDialog}
            aria-label="Close dialog"
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>

        <div className="modal-body">
          {formError && <div className="detail-error">{formError}</div>}

          <div className="form-field">
            <label htmlFor="add-urls">
              URLs (one per line) — HTTP, magnet, or .torrent file
            </label>
            <textarea
              id="add-urls"
              rows={4}
              placeholder="https://example.com/file.tar.xz, magnet:?..., or click Choose .torrent file"
              value={urlsText}
              onChange={(e) => setUrlsText(e.target.value)}
              autoFocus
            />
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                fontSize: 12,
                color: "var(--text-secondary)",
              }}
            >
              <span>
                {parsed.valid.length} valid URL{parsed.valid.length === 1 ? "" : "s"}
                {parsed.invalid.length > 0
                  ? `, ${parsed.invalid.length} ignored`
                  : ""}
              </span>
              <div style={{ display: "flex", gap: 6 }}>
                <button
                  type="button"
                  className="btn"
                  onClick={() => void handlePickTorrents()}
                >
                  <FileUp size={12} aria-hidden="true" />
                  Import file
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={probing || parsed.valid.length === 0}
                  onClick={() => void handleProbe()}
                >
                  <RefreshCw size={12} aria-hidden="true" />
                  {probing ? "Probing..." : "Probe URLs"}
                </button>
              </div>
            </div>
          </div>

          {probeResults.length > 0 && (
            <table className="probe-table" aria-label="Probed URL metadata">
              <thead>
                <tr>
                  <th>Filename</th>
                  <th>Size</th>
                  <th>Resumable</th>
                </tr>
              </thead>
              <tbody>
                {probeResults.map((item) => (
                  <tr key={item.url}>
                    <td title={item.url}>
                      {item.info ? item.info.filename : item.url}
                    </td>
                    <td className="td-mono">
                      {item.info ? formatBytes(item.info.size) : "--"}
                    </td>
                    <td>
                      {item.error ? (
                        <span style={{ color: "var(--status-err)" }}>
                          {item.error}
                        </span>
                      ) : item.info?.resumable ? (
                        "Yes"
                      ) : (
                        "No"
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}

          <div className="form-field">
            <label htmlFor="add-folder">Save folder</label>
            <div className="input-with-btn">
              <input
                id="add-folder"
                type="text"
                placeholder="Use category default folder"
                value={folder}
                onChange={(e) => setFolder(e.target.value)}
              />
              <button type="button" className="btn" onClick={() => void handleBrowse()}>
                <FolderOpen size={13} aria-hidden="true" />
                Browse
              </button>
            </div>
            {diskInfo && (() => {
              const totalNeeded = probeResults.reduce(
                (sum, r) => sum + (r.info?.size ?? 0),
                0,
              );
              const lowSpace =
                totalNeeded > 0 && totalNeeded > diskInfo.available_bytes;
              return (
                <div
                  className={`disk-preflight mono ${lowSpace ? "warn" : ""}`}
                >
                  {lowSpace
                    ? `Insufficient disk space: need ${formatBytes(totalNeeded)}, only ${formatBytes(diskInfo.available_bytes)} free on destination drive`
                    : `${formatBytes(diskInfo.available_bytes)} free on destination drive`}
                </div>
              );
            })()}
          </div>

          <div className="form-row-3">
            <div className="form-field">
              <label htmlFor="add-queue">Queue</label>
              <select
                id="add-queue"
                value={queueId}
                onChange={(e) => setQueueId(e.target.value)}
              >
                {queues.map((q) => (
                  <option key={q.id} value={q.id}>
                    {q.name}
                  </option>
                ))}
              </select>
            </div>

            <div className="form-field">
              <label htmlFor="add-category">Category</label>
              <select
                id="add-category"
                value={category}
                onChange={(e) => setCategory(e.target.value as Category | "auto")}
              >
                <option value="auto">Auto-detect</option>
                {ALL_CATEGORIES.map((c) => (
                  <option key={c} value={c}>
                    {CATEGORY_LABELS[c]}
                  </option>
                ))}
              </select>
            </div>

            <div className="form-field">
              <label htmlFor="add-connections">Connections (1-32)</label>
              <input
                id="add-connections"
                type="number"
                min={1}
                max={32}
                value={connections}
                onChange={(e) => setConnections(Number(e.target.value))}
              />
            </div>
          </div>

          <div className="form-field">
            <label htmlFor="add-headers">Optional HTTP headers (Name: Value per line)</label>
            <textarea
              id="add-headers"
              rows={2}
              placeholder="Authorization: Bearer token"
              value={headersText}
              onChange={(e) => setHeadersText(e.target.value)}
            />
          </div>

          <div className="form-field">
            <label htmlFor="add-checksum">
              Optional checksum (sha256:hex, sha1:hex, or md5:hex)
            </label>
            <input
              id="add-checksum"
              type="text"
              placeholder="sha256:..."
              disabled={parsed.valid.length > 1}
              value={checksum}
              onChange={(e) => setChecksum(e.target.value)}
            />
          </div>

          <label className="checkbox-row">
            <input
              type="checkbox"
              checked={startPaused}
              onChange={(e) => setStartPaused(e.target.checked)}
            />
            <span>Add paused (do not start immediately)</span>
          </label>
        </div>

        <div className="modal-footer">
          <button type="button" className="btn" onClick={closeAddDialog}>
            Cancel
          </button>
          <button
            type="submit"
            className="btn btn-primary"
            disabled={submitting || parsed.valid.length === 0}
          >
            {submitting
              ? "Adding..."
              : startPaused
                ? "Add Paused"
                : "Start Download"}
          </button>
        </div>
      </form>
    </div>
  );
}
