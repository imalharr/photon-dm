import { useCallback, useEffect, useMemo, useState } from "react";
import { ChevronRight, FileUp, Film, FolderOpen, RefreshCw, X } from "lucide-react";
import { api, isTauriRuntime } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import {
  ALL_CATEGORIES,
  CATEGORY_LABELS,
  type AddDownloadInput,
  type Category,
  type DiskSpaceInfo,
  type MediaProbeInfo,
  type ProbeUrlOutcome,
  type SeedRatioPolicy,
  type TorrentMetadataPreview,
} from "../types";
import {
  formatBytes,
  isTorrentInput,
  parseHeaderLines,
  parseUrlLines,
} from "../utils/format";

function isLocalTorrentPath(source: string): boolean {
  const trimmed = source.trim();
  if (!trimmed) return false;
  if (/^file:\/\//i.test(trimmed) && /\.torrent$/i.test(trimmed)) return true;
  return !trimmed.includes("://") && /\.torrent$/i.test(trimmed);
}

function buildSeedPolicy(preset: string, customRaw: string): SeedRatioPolicy {
  switch (preset) {
    case "disabled":
      return { mode: "disabled" };
    case "unlimited":
      return { mode: "unlimited" };
    case "1.0":
      return { mode: "ratio", value: 1.0 };
    case "1.5":
      return { mode: "ratio", value: 1.5 };
    case "2.0":
      return { mode: "ratio", value: 2.0 };
    case "custom": {
      const parsed = Number(customRaw);
      if (!Number.isFinite(parsed) || parsed < 0) {
        return { mode: "default" };
      }
      if (parsed === 0) {
        return { mode: "disabled" };
      }
      return { mode: "ratio", value: parsed };
    }
    default:
      return { mode: "default" };
  }
}

function resolveUploadLimit(preset: string, customKibRaw: string): number | null {
  if (preset === "default") return null;
  if (preset === "unlimited") return 0;
  if (preset === "custom") {
    const parsed = Number(customKibRaw);
    if (!Number.isFinite(parsed) || parsed <= 0) return null;
    return Math.round(parsed * 1024);
  }
  const bps = Number(preset);
  return Number.isFinite(bps) && bps > 0 ? bps : null;
}

function formatDuration(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rem = s % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(rem).padStart(2, "0")}`;
  return `${m}:${String(rem).padStart(2, "0")}`;
}

export function AddDownloadDialog() {
  const isOpen = useAppStore((s) => s.addDialogOpen);
  const initialUrls = useAppStore((s) => s.addDialogInitialUrls);
  const closeAddDialog = useAppStore((s) => s.closeAddDialog);
  const queues = useAppStore((s) => s.queues);
  const settings = useAppStore((s) => s.settings);
  const refreshAll = useAppStore((s) => s.refreshAll);

  const [urlsText, setUrlsText] = useState("");
  const [folder, setFolder] = useState("");
  const [queueId, setQueueId] = useState("");
  const [category, setCategory] = useState<Category | "auto">("auto");
  const [connections, setConnections] = useState(8);
  const [headersText, setHeadersText] = useState("");
  const [mirrorsText, setMirrorsText] = useState("");
  const [checksum, setChecksum] = useState("");
  const [startPaused, setStartPaused] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);

  const [probing, setProbing] = useState(false);
  const [probeResults, setProbeResults] = useState<ProbeUrlOutcome[]>([]);
  const [probingMedia, setProbingMedia] = useState(false);
  const [mediaProbe, setMediaProbe] = useState<MediaProbeInfo | null>(null);
  const [selectedMediaFormat, setSelectedMediaFormat] = useState("");
  const [probingTorrent, setProbingTorrent] = useState(false);
  const [torrentPreview, setTorrentPreview] = useState<TorrentMetadataPreview | null>(null);
  const [torrentPreviewSource, setTorrentPreviewSource] = useState<string | null>(null);
  const [selectedFileIds, setSelectedFileIds] = useState<number[]>([]);
  const [torrentUploadPreset, setTorrentUploadPreset] = useState("default");
  const [torrentUploadCustomKib, setTorrentUploadCustomKib] = useState("512");
  const [seedRatioPreset, setSeedRatioPreset] = useState("default");
  const [seedRatioCustom, setSeedRatioCustom] = useState("1.5");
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

  const runTorrentPreview = useCallback(async (source: string) => {
    if (typeof api.probeTorrent !== "function") return;
    setFormError(null);
    setProbingTorrent(true);
    try {
      const preview = await api.probeTorrent(source);
      setTorrentPreview(preview);
      setTorrentPreviewSource(source);
      setSelectedFileIds(preview.files.map((f) => f.file_id));
    } catch (err) {
      setTorrentPreview(null);
      setTorrentPreviewSource(null);
      setSelectedFileIds([]);
      setFormError(String(err));
    } finally {
      setProbingTorrent(false);
    }
  }, []);

  useEffect(() => {
    if (!isOpen) return;
    const { settings: currentSettings } = useAppStore.getState();
    setUrlsText(initialUrls);
    setFolder("");
    setQueueId("");
    setCategory("auto");
    setConnections(currentSettings?.default_max_connections ?? 8);
    setHeadersText("");
    setMirrorsText("");
    setChecksum("");
    setStartPaused(false);
    setAdvancedOpen(false);
    setProbeResults([]);
    setMediaProbe(null);
    setSelectedMediaFormat("");
    setTorrentPreview(null);
    setTorrentPreviewSource(null);
    setSelectedFileIds([]);
    setTorrentUploadPreset("default");
    setTorrentUploadCustomKib("512");
    setSeedRatioPreset("default");
    setSeedRatioCustom("1.5");
    setFormError(null);

    const initialParsed = parseUrlLines(initialUrls);
    const single = initialParsed.valid.length === 1 ? initialParsed.valid[0] : null;
    if (single && isLocalTorrentPath(single)) {
      void runTorrentPreview(single);
    }
  }, [isOpen, initialUrls, runTorrentPreview]);

  const parsed = useMemo(() => parseUrlLines(urlsText), [urlsText]);
  const parsedMirrors = useMemo(() => parseUrlLines(mirrorsText), [mirrorsText]);
  const singleHttpUrl =
    parsed.valid.length === 1 && /^https?:\/\//i.test(parsed.valid[0] ?? "")
      ? parsed.valid[0]!
      : null;
  const singleTorrentSource =
    parsed.valid.length === 1 && isTorrentInput(parsed.valid[0] ?? "")
      ? parsed.valid[0]!
      : null;
  const activeTorrentPreview =
    torrentPreview &&
    singleTorrentSource &&
    (torrentPreviewSource === singleTorrentSource ||
      torrentPreview.source === singleTorrentSource)
      ? torrentPreview
      : null;
  const selectedFileSet = useMemo(() => new Set(selectedFileIds), [selectedFileIds]);
  const selectedTorrentBytes = useMemo(() => {
    if (!activeTorrentPreview) return 0;
    return activeTorrentPreview.files.reduce(
      (sum, f) => (selectedFileSet.has(f.file_id) ? sum + f.size : sum),
      0,
    );
  }, [activeTorrentPreview, selectedFileSet]);
  const emptyTorrentSelection =
    activeTorrentPreview !== null &&
    activeTorrentPreview.files.length > 0 &&
    selectedFileIds.length === 0;

  const advancedCount =
    (parsedMirrors.valid.length > 0 ? 1 : 0) +
    (headersText.trim() ? 1 : 0) +
    (checksum.trim() ? 1 : 0);

  if (!isOpen) return null;

  const handleProbeMedia = async () => {
    if (!singleHttpUrl) {
      setFormError("Enter a single HTTP or HTTPS media URL to probe with yt-dlp.");
      return;
    }
    setFormError(null);
    setProbingMedia(true);
    try {
      const info = await api.probeMediaUrl(singleHttpUrl);
      setMediaProbe(info);
      setSelectedMediaFormat(info.formats[0]?.format_id ?? "bestvideo+bestaudio/best");
    } catch (err) {
      setMediaProbe(null);
      setSelectedMediaFormat("");
      setFormError(String(err));
    } finally {
      setProbingMedia(false);
    }
  };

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
    const existing = urlsText.trim();
    const joined = picked.join("\n");
    const nextUrls = existing ? `${existing}\n${joined}` : joined;
    setUrlsText(nextUrls);

    const nextParsed = parseUrlLines(nextUrls);
    if (
      nextParsed.valid.length === 1 &&
      isLocalTorrentPath(nextParsed.valid[0] ?? "")
    ) {
      await runTorrentPreview(nextParsed.valid[0]!);
    }
  };

  const toggleTorrentFile = (fileId: number) => {
    setSelectedFileIds((prev) =>
      prev.includes(fileId)
        ? prev.filter((id) => id !== fileId)
        : [...prev, fileId].sort((a, b) => a - b),
    );
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (parsed.valid.length === 0) {
      setFormError(
        "Enter an HTTP/HTTPS URL, magnet link, or import a .torrent file.",
      );
      return;
    }
    if (emptyTorrentSelection) {
      setFormError("Select at least one file to download");
      return;
    }
    if (
      singleTorrentSource &&
      seedRatioPreset === "custom" &&
      (!Number.isFinite(Number(seedRatioCustom)) || Number(seedRatioCustom) < 0)
    ) {
      setFormError("Custom seeding ratio must be a non-negative number.");
      return;
    }
    setFormError(null);
    setSubmitting(true);
    try {
      const headers = parseHeaderLines(headersText);
      const probeMap = new Map(probeResults.map((r) => [r.url, r.info]));
      const activeMediaProbe =
        mediaProbe && singleHttpUrl && mediaProbe.url === singleHttpUrl
          ? mediaProbe
          : null;
      const mirrorUrls =
        singleHttpUrl && !activeMediaProbe
          ? parsedMirrors.valid.filter((u) => /^https?:\/\//i.test(u) && u !== singleHttpUrl)
          : [];
      const allPreviewFilesSelected =
        activeTorrentPreview !== null &&
        selectedFileIds.length === activeTorrentPreview.files.length;
      const torrentOnlyFiles =
        activeTorrentPreview && !allPreviewFilesSelected
          ? [...selectedFileIds].sort((a, b) => a - b)
          : null;
      const torrentUploadLimit = singleTorrentSource
        ? resolveUploadLimit(torrentUploadPreset, torrentUploadCustomKib)
        : null;
      const torrentSeedPolicy = singleTorrentSource
        ? buildSeedPolicy(seedRatioPreset, seedRatioCustom)
        : null;

      const items: AddDownloadInput[] = parsed.valid.map((url) => {
        const info = probeMap.get(url);
        const isTorrent = isTorrentInput(url);
        return {
          url,
          dir: folder.trim() || null,
          filename_hint:
            activeMediaProbe?.title ??
            (activeTorrentPreview && url === singleTorrentSource
              ? activeTorrentPreview.name
              : info?.filename) ??
            null,
          size_hint: activeMediaProbe
            ? null
            : activeTorrentPreview && url === singleTorrentSource
              ? selectedTorrentBytes
              : (info?.size ?? null),
          queue_id: queueId || null,
          category: category === "auto" ? (info?.category ?? null) : category,
          headers,
          checksum_expected:
            parsed.valid.length === 1 && checksum.trim() && !activeMediaProbe
              ? checksum.trim()
              : null,
          max_connections: Number.isFinite(connections)
            ? Math.max(1, Math.min(32, Math.floor(connections)))
            : (settings?.default_max_connections ?? 8),
          start_paused: startPaused,
          mirror_urls: mirrorUrls.length > 0 ? mirrorUrls : undefined,
          ytdlp_format: activeMediaProbe
            ? selectedMediaFormat || "bestvideo+bestaudio/best"
            : null,
          torrent_only_files: isTorrent ? torrentOnlyFiles : undefined,
          torrent_upload_limit: isTorrent ? torrentUploadLimit : undefined,
          torrent_seed_policy: isTorrent ? torrentSeedPolicy : undefined,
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

  const totalNeeded = activeTorrentPreview
    ? selectedTorrentBytes
    : probeResults.reduce((sum, r) => sum + (r.info?.size ?? 0), 0);
  const lowSpace =
    diskInfo !== null && totalNeeded > 0 && totalNeeded > diskInfo.available_bytes;

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-labelledby="add-download-title"
      onClick={closeAddDialog}
    >
      <form
        className="modal add-modal"
        onClick={(e) => e.stopPropagation()}
        onSubmit={(e) => void handleSubmit(e)}
      >
        <div className="modal-header">
          <div className="modal-title-group">
            <h2 id="add-download-title">Add download</h2>
            <span className="modal-subtitle">
              HTTP, magnet, .torrent, or media URL
            </span>
          </div>
          <button
            type="button"
            className="btn-icon-quiet"
            onClick={closeAddDialog}
            aria-label="Close dialog"
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>

        <div className="modal-body add-modal-body">
          {formError && <div className="detail-error">{formError}</div>}

          <div className="add-source-block">
            <label className="sr-label" htmlFor="add-urls">
              URLs (one per line)
            </label>
            <textarea
              id="add-urls"
              className="add-url-input mono"
              rows={3}
              placeholder="Paste one or more URLs, magnet links, or import a .torrent file"
              value={urlsText}
              onChange={(e) => setUrlsText(e.target.value)}
              autoFocus
            />
            <div className="add-source-bar">
              <span className="add-source-count mono">
                {parsed.valid.length} valid URL{parsed.valid.length === 1 ? "" : "s"}
                {parsed.invalid.length > 0
                  ? `, ${parsed.invalid.length} ignored`
                  : ""}
              </span>
              <div className="add-source-actions">
                <button
                  type="button"
                  className="btn btn-compact"
                  onClick={() => void handlePickTorrents()}
                >
                  <FileUp size={12} aria-hidden="true" />
                  Import file
                </button>
                <button
                  type="button"
                  className="btn btn-compact"
                  disabled={probing || parsed.valid.length === 0}
                  onClick={() => void handleProbe()}
                >
                  <RefreshCw size={12} aria-hidden="true" />
                  {probing ? "Probing..." : "Probe URLs"}
                </button>
                {singleTorrentSource && (
                  <button
                    type="button"
                    className="btn btn-compact"
                    disabled={probingTorrent}
                    onClick={() => void runTorrentPreview(singleTorrentSource)}
                  >
                    <RefreshCw size={12} aria-hidden="true" />
                    {probingTorrent ? "Previewing..." : "Preview torrent"}
                  </button>
                )}
                {singleHttpUrl && !singleTorrentSource && (
                  <button
                    type="button"
                    className="btn btn-compact"
                    disabled={probingMedia}
                    onClick={() => void handleProbeMedia()}
                  >
                    <Film size={12} aria-hidden="true" />
                    {probingMedia ? "Probing..." : "Probe media (yt-dlp)"}
                  </button>
                )}
              </div>
            </div>
          </div>

          {activeTorrentPreview && (
            <div className="torrent-preview-box" aria-label="Torrent metadata preview">
              <div className="torrent-preview-head">
                <div className="torrent-preview-meta">
                  <div className="torrent-preview-title" title={activeTorrentPreview.name}>
                    {activeTorrentPreview.name}
                  </div>
                  <div className="torrent-preview-sub mono">
                    {activeTorrentPreview.info_hash.slice(0, 12)} ·{" "}
                    {formatBytes(activeTorrentPreview.total_size)} ·{" "}
                    {selectedFileIds.length} of {activeTorrentPreview.files.length} files
                    selected ({formatBytes(selectedTorrentBytes)})
                  </div>
                </div>
                <div className="torrent-preview-actions">
                  <button
                    type="button"
                    className="btn btn-compact"
                    onClick={() =>
                      setSelectedFileIds(
                        activeTorrentPreview.files.map((f) => f.file_id),
                      )
                    }
                  >
                    Select all
                  </button>
                  <button
                    type="button"
                    className="btn btn-compact"
                    onClick={() => setSelectedFileIds([])}
                  >
                    Deselect all
                  </button>
                </div>
              </div>

              <div className="torrent-preview-files">
                {activeTorrentPreview.files.map((file) => {
                  const checked = selectedFileSet.has(file.file_id);
                  return (
                    <label key={file.file_id} className="torrent-file-row">
                      <input
                        type="checkbox"
                        checked={checked}
                        onChange={() => toggleTorrentFile(file.file_id)}
                      />
                      <span className="torrent-file-path mono" title={file.path}>
                        {file.path}
                      </span>
                      <span className="torrent-file-size mono">
                        {formatBytes(file.size)}
                      </span>
                    </label>
                  );
                })}
              </div>

              {emptyTorrentSelection && (
                <div className="detail-error">
                  Select at least one file to download
                </div>
              )}
            </div>
          )}

          {mediaProbe && singleHttpUrl && mediaProbe.url === singleHttpUrl && (
            <div className="media-probe-box" aria-label="Probed media formats">
              <div className="media-probe-head">
                <div className="media-probe-meta">
                  <div className="media-probe-title" title={mediaProbe.title}>
                    {mediaProbe.title}
                  </div>
                  <div className="media-probe-sub">
                    {mediaProbe.uploader ?? "External media via yt-dlp"}
                    {mediaProbe.duration_secs !== null
                      ? ` (${formatDuration(mediaProbe.duration_secs)})`
                      : ""}
                  </div>
                </div>
                <button
                  type="button"
                  className="btn btn-ghost btn-compact"
                  onClick={() => {
                    setMediaProbe(null);
                    setSelectedMediaFormat("");
                  }}
                >
                  Direct HTTP
                </button>
              </div>
              <div className="form-field">
                <label htmlFor="add-media-format">Media quality format</label>
                <select
                  id="add-media-format"
                  value={selectedMediaFormat}
                  onChange={(e) => setSelectedMediaFormat(e.target.value)}
                >
                  {mediaProbe.formats.map((fmt) => (
                    <option key={fmt.format_id} value={fmt.format_id}>
                      {fmt.label}
                      {fmt.filesize ? ` (${formatBytes(fmt.filesize)})` : ""}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          )}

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
                        <span className="text-err">{item.error}</span>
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

          <div className="add-section">
            <div className="form-field">
              <div className="field-label-row">
                <label htmlFor="add-folder">Save folder</label>
                {diskInfo && (
                  <span className={`disk-preflight-inline mono ${lowSpace ? "warn" : ""}`}>
                    {lowSpace
                      ? `Need ${formatBytes(totalNeeded)}, ${formatBytes(diskInfo.available_bytes)} free`
                      : `${formatBytes(diskInfo.available_bytes)} free`}
                  </span>
                )}
              </div>
              <div className="input-with-btn">
                <input
                  id="add-folder"
                  type="text"
                  placeholder="Default folder (auto by type, torrents in Downloads/Torrents)"
                  value={folder}
                  onChange={(e) => setFolder(e.target.value)}
                />
                <button type="button" className="btn" onClick={() => void handleBrowse()}>
                  <FolderOpen size={13} aria-hidden="true" />
                  Browse
                </button>
              </div>
            </div>

            <div className="form-row-3">
              <div className="form-field">
                <label htmlFor="add-queue">Queue</label>
                <select
                  id="add-queue"
                  value={queueId}
                  onChange={(e) => setQueueId(e.target.value)}
                >
                  <option value="">Auto (rules / Default)</option>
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
                <label htmlFor="add-connections">Connections</label>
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
            {singleTorrentSource && (
              <div className="form-row">
                <div className="form-field">
                  <label htmlFor="add-torrent-upload-cap">Torrent upload cap</label>
                  <select
                    id="add-torrent-upload-cap"
                    value={torrentUploadPreset}
                    onChange={(e) => setTorrentUploadPreset(e.target.value)}
                  >
                    <option value="default">Global default</option>
                    <option value="unlimited">Unlimited</option>
                    <option value={String(256 * 1024)}>256 KiB/s</option>
                    <option value={String(512 * 1024)}>512 KiB/s</option>
                    <option value={String(1024 * 1024)}>1 MiB/s</option>
                    <option value={String(5 * 1024 * 1024)}>5 MiB/s</option>
                    <option value="custom">Custom (KiB/s)</option>
                  </select>
                  {torrentUploadPreset === "custom" && (
                    <input
                      id="add-torrent-upload-custom"
                      aria-label="Custom torrent upload cap (KiB/s)"
                      type="number"
                      min={1}
                      value={torrentUploadCustomKib}
                      onChange={(e) => setTorrentUploadCustomKib(e.target.value)}
                    />
                  )}
                </div>

                <div className="form-field">
                  <label htmlFor="add-torrent-seed-ratio">Seeding ratio</label>
                  <select
                    id="add-torrent-seed-ratio"
                    value={seedRatioPreset}
                    onChange={(e) => setSeedRatioPreset(e.target.value)}
                  >
                    <option value="default">Follow global default</option>
                    <option value="disabled">0 (Stop after download)</option>
                    <option value="unlimited">Unlimited</option>
                    <option value="1.0">1.0</option>
                    <option value="1.5">1.5</option>
                    <option value="2.0">2.0</option>
                    <option value="custom">Custom</option>
                  </select>
                  {seedRatioPreset === "custom" && (
                    <input
                      id="add-torrent-seed-custom"
                      aria-label="Custom seeding ratio"
                      type="number"
                      min={0}
                      step="0.1"
                      value={seedRatioCustom}
                      onChange={(e) => setSeedRatioCustom(e.target.value)}
                    />
                  )}
                </div>
              </div>
            )}
          </div>

          <div className="add-advanced">
            <button
              type="button"
              className="add-advanced-toggle"
              aria-expanded={advancedOpen}
              onClick={() => setAdvancedOpen((prev) => !prev)}
            >
              <span className="add-advanced-left">
                <ChevronRight
                  size={14}
                  className={`add-advanced-chevron ${advancedOpen ? "open" : ""}`}
                  aria-hidden="true"
                />
                <span>Advanced options</span>
              </span>
              <span className="add-advanced-hint">
                {advancedCount > 0
                  ? `${advancedCount} configured`
                  : "Mirrors, headers, checksum"}
              </span>
            </button>

            {advancedOpen && (
              <div className="add-advanced-panel">
                {singleHttpUrl && !(mediaProbe && mediaProbe.url === singleHttpUrl) && (
                  <div className="form-field">
                    <label htmlFor="add-mirrors">
                      Optional alternate mirror URLs (one per line)
                    </label>
                    <textarea
                      id="add-mirrors"
                      className="mono"
                      rows={2}
                      placeholder="https://mirror2.example.com/file.tar.xz"
                      value={mirrorsText}
                      onChange={(e) => setMirrorsText(e.target.value)}
                    />
                  </div>
                )}

                <div className="form-field">
                  <label htmlFor="add-headers">
                    Optional HTTP headers (Name: Value per line)
                  </label>
                  <textarea
                    id="add-headers"
                    className="mono"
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
                    className="mono"
                    type="text"
                    placeholder="sha256:..."
                    disabled={parsed.valid.length > 1}
                    value={checksum}
                    onChange={(e) => setChecksum(e.target.value)}
                  />
                </div>
              </div>
            )}
          </div>
        </div>

        <div className="modal-footer add-modal-footer">
          <label className="checkbox-row add-paused-toggle">
            <input
              type="checkbox"
              checked={startPaused}
              onChange={(e) => setStartPaused(e.target.checked)}
            />
            <span>Add paused</span>
          </label>
          <div className="modal-footer-actions">
            <button type="button" className="btn" onClick={closeAddDialog}>
              Cancel
            </button>
            <button
              type="submit"
              className="btn btn-primary"
              disabled={submitting || parsed.valid.length === 0 || emptyTorrentSelection}
            >
              {submitting
                ? "Adding..."
                : startPaused
                  ? "Add paused"
                  : "Start download"}
            </button>
          </div>
        </div>
      </form>
    </div>
  );
}
