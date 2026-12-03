import { useCallback, useEffect, useRef, useState } from "react";
import { ChevronRight, FolderOpen, RefreshCw, Trash2 } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import {
  ALL_CATEGORIES,
  CATEGORY_LABELS,
  type AppSettings,
  type Category,
  type ThemeMode,
} from "../types";
import { formatSpeed } from "../utils/format";
import {
  CAP_SPEED_PRESETS,
  YIELD_SPEED_PRESETS,
  inferSpeedInput,
  speedInputToBps,
  type SpeedInputState,
} from "../utils/speed";
import { RoutingRulesSection } from "./RoutingRulesSection";
import { SpeedLimitField } from "./SpeedLimitField";
import { ToggleSwitch } from "./ToggleSwitch";

const MIN_YIELD_BPS = 64 * 1024;
const DEFAULT_YIELD_BPS = 1_048_576;

function inferSeedRatioState(ratio: number | null | undefined): {
  preset: string;
  custom: string;
} {
  if (ratio === null) {
    return { preset: "unlimited", custom: "1.5" };
  }
  if (ratio === undefined || !Number.isFinite(ratio) || ratio <= 0) {
    return { preset: "0", custom: "1.5" };
  }
  if (ratio === 1) return { preset: "1.0", custom: "1.0" };
  if (ratio === 1.5) return { preset: "1.5", custom: "1.5" };
  if (ratio === 2) return { preset: "2.0", custom: "2.0" };
  return { preset: "custom", custom: String(ratio) };
}

function seedRatioFromPreset(preset: string, customRaw: string): number | null {
  if (preset === "unlimited") return null;
  if (preset === "0") return 0;
  if (preset === "1.0") return 1.0;
  if (preset === "1.5") return 1.5;
  if (preset === "2.0") return 2.0;
  const parsed = Number(customRaw);
  if (!Number.isFinite(parsed) || parsed < 0) return 0;
  return parsed;
}

export function SettingsView() {
  const settings = useAppStore((s) => s.settings);
  const hostLimits = useAppStore((s) => s.hostLimits);
  const bandwidthYield = useAppStore((s) => s.bandwidthYield);
  const ytdlpStatus = useAppStore((s) => s.ytdlpStatus);
  const setSettings = useAppStore((s) => s.setSettings);
  const refreshHostLimits = useAppStore((s) => s.refreshHostLimits);
  const refreshYtdlpStatus = useAppStore((s) => s.refreshYtdlpStatus);
  const pushToast = useAppStore((s) => s.pushToast);

  const [draft, setDraft] = useState<AppSettings | null>(settings);
  const [speedInput, setSpeedInput] = useState<SpeedInputState>(() =>
    settings
      ? inferSpeedInput(settings.global_speed_limit)
      : { value: 0, unit: "kib" },
  );
  const [globalSpeedBps, setGlobalSpeedBps] = useState<number>(
    settings ? settings.global_speed_limit : 0,
  );
  const [yieldInput, setYieldInput] = useState<SpeedInputState>(() =>
    settings
      ? inferSpeedInput(settings.bandwidth_yield_limit_bps ?? DEFAULT_YIELD_BPS)
      : { value: 1024, unit: "kib" },
  );
  const [yieldSpeedBps, setYieldSpeedBps] = useState<number>(
    settings ? (settings.bandwidth_yield_limit_bps ?? DEFAULT_YIELD_BPS) : DEFAULT_YIELD_BPS,
  );
  const [yieldProcessesText, setYieldProcessesText] = useState(
    settings ? (settings.bandwidth_yield_processes ?? []).join(", ") : "",
  );
  const [torrentUploadInput, setTorrentUploadInput] = useState<SpeedInputState>(() =>
    settings
      ? inferSpeedInput(settings.torrent_global_upload_limit ?? 0)
      : { value: 0, unit: "kib" },
  );
  const [torrentUploadBps, setTorrentUploadBps] = useState<number>(
    settings ? (settings.torrent_global_upload_limit ?? 0) : 0,
  );
  const initialSeedState = inferSeedRatioState(
    settings ? settings.torrent_default_seed_ratio : 0,
  );
  const [seedRatioPreset, setSeedRatioPreset] = useState(initialSeedState.preset);
  const [seedRatioCustom, setSeedRatioCustom] = useState(initialSeedState.custom);
  const [defaultSeedRatio, setDefaultSeedRatio] = useState<number | null>(
    settings && settings.torrent_default_seed_ratio !== undefined
      ? settings.torrent_default_seed_ratio
      : 0,
  );
  const [categoriesOpen, setCategoriesOpen] = useState(false);
  const [checkingYtdlp, setCheckingYtdlp] = useState(false);
  const [saving, setSaving] = useState(false);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const initializedRef = useRef(Boolean(settings));
  const debounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const savedFadeRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const latestRef = useRef({
    draft,
    globalSpeedBps,
    yieldSpeedBps,
    yieldProcessesText,
    torrentUploadBps,
    defaultSeedRatio,
  });
  latestRef.current = {
    draft,
    globalSpeedBps,
    yieldSpeedBps,
    yieldProcessesText,
    torrentUploadBps,
    defaultSeedRatio,
  };

  useEffect(() => {
    if (settings && !initializedRef.current) {
      initializedRef.current = true;
      setDraft(settings);
      setSpeedInput(inferSpeedInput(settings.global_speed_limit));
      setGlobalSpeedBps(settings.global_speed_limit);
      const rawYieldBps = settings.bandwidth_yield_limit_bps ?? DEFAULT_YIELD_BPS;
      setYieldInput(inferSpeedInput(rawYieldBps));
      setYieldSpeedBps(rawYieldBps);
      setYieldProcessesText((settings.bandwidth_yield_processes ?? []).join(", "));
      const rawTorrentUpload = settings.torrent_global_upload_limit ?? 0;
      setTorrentUploadInput(inferSpeedInput(rawTorrentUpload));
      setTorrentUploadBps(rawTorrentUpload);
      const nextSeed = inferSeedRatioState(settings.torrent_default_seed_ratio);
      setSeedRatioPreset(nextSeed.preset);
      setSeedRatioCustom(nextSeed.custom);
      setDefaultSeedRatio(
        settings.torrent_default_seed_ratio !== undefined
          ? settings.torrent_default_seed_ratio
          : 0,
      );
    }
  }, [settings]);

  useEffect(() => {
    void refreshYtdlpStatus();
  }, [refreshYtdlpStatus]);

  useEffect(() => {
    return () => {
      if (debounceRef.current) clearTimeout(debounceRef.current);
      if (savedFadeRef.current) clearTimeout(savedFadeRef.current);
    };
  }, []);

  const persistNow = useCallback(
    async (
      nextDraft: AppSettings,
      nextGlobalBps: number,
      nextYieldBps: number,
      nextYieldProcs: string,
      shouldRefreshYtdlp = false,
      nextTorrentUploadBps = latestRef.current.torrentUploadBps,
      nextDefaultSeedRatio = latestRef.current.defaultSeedRatio,
    ) => {
      if (debounceRef.current) {
        clearTimeout(debounceRef.current);
        debounceRef.current = null;
      }
      setSaving(true);
      setErrorMsg(null);
      try {
        const safeConns = Number.isFinite(nextDraft.default_max_connections)
          ? Math.max(1, Math.min(32, Math.floor(nextDraft.default_max_connections)))
          : 8;
        const safeSpeed = Number.isFinite(nextGlobalBps)
          ? Math.max(0, Math.round(nextGlobalBps))
          : 0;
        const safeYieldBps = Number.isFinite(nextYieldBps)
          ? Math.max(MIN_YIELD_BPS, Math.round(nextYieldBps))
          : DEFAULT_YIELD_BPS;
        const safeTorrentUploadBps = Number.isFinite(nextTorrentUploadBps)
          ? Math.max(0, Math.round(nextTorrentUploadBps))
          : 0;
        const safeSeedRatio =
          nextDefaultSeedRatio === null
            ? null
            : Number.isFinite(nextDefaultSeedRatio) && nextDefaultSeedRatio >= 0
              ? nextDefaultSeedRatio
              : 0;
        const yieldProcesses = nextYieldProcs
          .split(",")
          .map((s) => s.trim())
          .filter((s) => s.length > 0);
        const ytdlpPath = nextDraft.ytdlp_path?.trim() || null;
        const payload: AppSettings = {
          ...nextDraft,
          default_max_connections: safeConns,
          global_speed_limit: safeSpeed,
          bandwidth_yield_limit_bps: safeYieldBps,
          bandwidth_yield_processes: yieldProcesses,
          ytdlp_path: ytdlpPath,
          torrent_global_upload_limit: safeTorrentUploadBps,
          torrent_default_seed_ratio: safeSeedRatio,
          language: "en",
        };
        const saved = await api.updateSettings(payload);
        setSettings(saved);
        if (shouldRefreshYtdlp) {
          void refreshYtdlpStatus();
        }
        setStatusMsg("Saved");
        if (savedFadeRef.current) clearTimeout(savedFadeRef.current);
        savedFadeRef.current = setTimeout(() => setStatusMsg(null), 1800);
      } catch (err) {
        const message = String(err);
        setErrorMsg(message);
        pushToast({ kind: "error", message });
      } finally {
        setSaving(false);
      }
    },
    [setSettings, refreshYtdlpStatus, pushToast],
  );

  const schedulePersist = useCallback(
    (
      nextDraft: AppSettings,
      nextGlobalBps: number,
      nextYieldBps: number,
      nextYieldProcs: string,
      shouldRefreshYtdlp = false,
      nextTorrentUploadBps = latestRef.current.torrentUploadBps,
      nextDefaultSeedRatio = latestRef.current.defaultSeedRatio,
    ) => {
      if (debounceRef.current) clearTimeout(debounceRef.current);
      debounceRef.current = setTimeout(() => {
        void persistNow(
          nextDraft,
          nextGlobalBps,
          nextYieldBps,
          nextYieldProcs,
          shouldRefreshYtdlp,
          nextTorrentUploadBps,
          nextDefaultSeedRatio,
        );
      }, 280);
    },
    [persistNow],
  );

  const flushPending = () => {
    if (!debounceRef.current || !latestRef.current.draft) return;
    const {
      draft: d,
      globalSpeedBps: gs,
      yieldSpeedBps: ys,
      yieldProcessesText: yp,
      torrentUploadBps: tu,
      defaultSeedRatio: sr,
    } = latestRef.current;
    void persistNow(d, gs, ys, yp, false, tu, sr);
  };

  if (!draft) {
    return (
      <div className="page-view">
        <div className="empty-state">Loading settings...</div>
      </div>
    );
  }

  const updateField = <K extends keyof AppSettings>(
    key: K,
    value: AppSettings[K],
    immediate = false,
    shouldRefreshYtdlp = false,
  ) => {
    const nextDraft = { ...draft, [key]: value };
    setDraft(nextDraft);
    latestRef.current = {
      ...latestRef.current,
      draft: nextDraft,
    };
    if (immediate) {
      void persistNow(
        nextDraft,
        globalSpeedBps,
        yieldSpeedBps,
        yieldProcessesText,
        shouldRefreshYtdlp,
      );
    } else {
      schedulePersist(
        nextDraft,
        globalSpeedBps,
        yieldSpeedBps,
        yieldProcessesText,
        shouldRefreshYtdlp,
      );
    }
  };

  const updateCategoryDir = (cat: Category, dir: string, immediate = false) => {
    const nextDraft: AppSettings = {
      ...draft,
      category_dirs: {
        ...draft.category_dirs,
        [cat]: dir,
      },
    };
    setDraft(nextDraft);
    latestRef.current = {
      ...latestRef.current,
      draft: nextDraft,
    };
    if (immediate) {
      void persistNow(nextDraft, globalSpeedBps, yieldSpeedBps, yieldProcessesText);
    } else {
      schedulePersist(nextDraft, globalSpeedBps, yieldSpeedBps, yieldProcessesText);
    }
  };

  const browseDefaultDir = async () => {
    const picked = await api.pickDirectory(draft.default_download_dir || undefined);
    if (picked) updateField("default_download_dir", picked, true);
  };

  const browseCategoryDir = async (cat: Category) => {
    const picked = await api.pickDirectory(draft.category_dirs[cat] || undefined);
    if (picked) updateCategoryDir(cat, picked, true);
  };

  const browseYtdlpBinary = async () => {
    if (typeof api.pickExecutable !== "function") return;
    const picked = await api.pickExecutable(draft.ytdlp_path || undefined);
    if (picked) updateField("ytdlp_path", picked, true, true);
  };

  const handleCheckYtdlp = async () => {
    setCheckingYtdlp(true);
    try {
      await refreshYtdlpStatus();
    } finally {
      setCheckingYtdlp(false);
    }
  };

  const handleClearLimits = async () => {
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      await api.clearHostLimits();
      await refreshHostLimits();
      setStatusMsg("Learned host limits cleared");
      pushToast({ kind: "success", message: "Learned host limits cleared" });
      if (savedFadeRef.current) clearTimeout(savedFadeRef.current);
      savedFadeRef.current = setTimeout(() => setStatusMsg(null), 2200);
    } catch (err) {
      const message = String(err);
      setErrorMsg(message);
      pushToast({ kind: "error", message });
    }
  };

  return (
    <div className="page-view settings-page">
      <div className="settings-shell">
        <div className="page-header">
          <div>
            <h1>Settings</h1>
            <p className="settings-subtitle">Changes apply immediately</p>
          </div>
          <span
            className={`settings-save-state ${errorMsg ? "err" : statusMsg ? "ok" : ""}`}
            aria-live="polite"
          >
            {saving ? "Saving..." : statusMsg ?? ""}
          </span>
        </div>

        {errorMsg && <div className="detail-error">{errorMsg}</div>}

        <section className="settings-section">
          <h2>General and network</h2>

          <div className="form-field">
            <label htmlFor="set-default-dir">Default download folder</label>
            <div className="input-with-btn">
              <input
                id="set-default-dir"
                type="text"
                value={draft.default_download_dir}
                onChange={(e) =>
                  updateField("default_download_dir", e.target.value, false)
                }
                onBlur={flushPending}
              />
              <button
                type="button"
                className="btn"
                onClick={() => void browseDefaultDir()}
              >
                <FolderOpen size={13} aria-hidden="true" />
                Browse
              </button>
            </div>
          </div>

          <div className="form-row">
            <div className="form-field">
              <label htmlFor="set-conns">Connections per download (1 to 32)</label>
              <input
                id="set-conns"
                type="number"
                min={1}
                max={32}
                value={draft.default_max_connections}
                onChange={(e) =>
                  updateField(
                    "default_max_connections",
                    Number(e.target.value),
                    false,
                  )
                }
                onBlur={flushPending}
              />
            </div>

            <div className="form-field">
              <SpeedLimitField
                id="set-speed"
                label="Global speed limit"
                unitAriaLabel="Speed unit for global limit"
                bytesPerSec={globalSpeedBps}
                unit={speedInput.unit}
                value={speedInput.value}
                minBps={0}
                presets={CAP_SPEED_PRESETS}
                onValueChange={(nextValue, nextBps) => {
                  setSpeedInput((prev) => ({ ...prev, value: nextValue }));
                  setGlobalSpeedBps(nextBps);
                  latestRef.current.globalSpeedBps = nextBps;
                  schedulePersist(draft, nextBps, yieldSpeedBps, yieldProcessesText);
                }}
                onUnitChange={(nextUnit, nextValue) => {
                  const nextBps = speedInputToBps(nextValue, nextUnit, 0);
                  setSpeedInput({ value: nextValue, unit: nextUnit });
                  setGlobalSpeedBps(nextBps);
                  latestRef.current.globalSpeedBps = nextBps;
                  void persistNow(draft, nextBps, yieldSpeedBps, yieldProcessesText);
                }}
                onPresetSelect={(nextValue, nextUnit, nextBps) => {
                  setSpeedInput({ value: nextValue, unit: nextUnit });
                  setGlobalSpeedBps(nextBps);
                  latestRef.current.globalSpeedBps = nextBps;
                  void persistNow(draft, nextBps, yieldSpeedBps, yieldProcessesText);
                }}
                onBlur={flushPending}
              />
            </div>
          </div>

          <div className="form-row">
            <div className="form-field">
              <label htmlFor="set-theme">Theme</label>
              <select
                id="set-theme"
                value={draft.theme}
                onChange={(e) =>
                  updateField("theme", e.target.value as ThemeMode, true)
                }
              >
                <option value="dark">Dark</option>
                <option value="light">Light</option>
                <option value="system">Follow system</option>
              </select>
            </div>

            <div className="form-field">
              <label htmlFor="set-lang">Language</label>
              <input id="set-lang" type="text" value="English" readOnly disabled />
            </div>
          </div>
        </section>

        <section className="settings-section">
          <h2>Behavior and tray</h2>

          <div className="settings-subgroup">
            <h3 className="settings-subgroup-title">Startup and window</h3>
            <ToggleSwitch
              id="set-auto-resume"
              label="Auto-resume active downloads on startup"
              checked={draft.auto_resume_on_startup}
              onChange={(checked) =>
                updateField("auto_resume_on_startup", checked, true)
              }
            />
            <ToggleSwitch
              id="set-start-minimized"
              label="Start minimized to system tray"
              checked={draft.start_minimized_to_tray}
              onChange={(checked) =>
                updateField("start_minimized_to_tray", checked, true)
              }
            />
            <ToggleSwitch
              id="set-close-to-tray"
              label="Close window to system tray instead of quitting"
              checked={draft.close_to_tray}
              onChange={(checked) => updateField("close_to_tray", checked, true)}
            />
          </div>

          <div className="settings-subgroup">
            <h3 className="settings-subgroup-title">Automation and notifications</h3>
            <ToggleSwitch
              id="set-notifications"
              label="Show desktop notifications on completion and failure"
              checked={draft.notifications_enabled}
              onChange={(checked) =>
                updateField("notifications_enabled", checked, true)
              }
            />
            <ToggleSwitch
              id="set-clipboard-watcher"
              label="Watch clipboard for URLs and open Add Download automatically"
              checked={draft.clipboard_watcher}
              onChange={(checked) => updateField("clipboard_watcher", checked, true)}
            />
            <ToggleSwitch
              id="set-auto-unpack"
              label="Auto-unpack completed archives (.zip, .tar.*, .7z, .rar) into a subfolder"
              checked={Boolean(draft.auto_unpack)}
              onChange={(next) => {
                const nextDraft: AppSettings = {
                  ...draft,
                  auto_unpack: next,
                  delete_archive_after_unpack: next
                    ? draft.delete_archive_after_unpack
                    : false,
                };
                setDraft(nextDraft);
                latestRef.current.draft = nextDraft;
                void persistNow(
                  nextDraft,
                  globalSpeedBps,
                  yieldSpeedBps,
                  yieldProcessesText,
                );
              }}
            />
            <ToggleSwitch
              id="set-delete-archive"
              label="Delete original archive file after successful extraction"
              checked={Boolean(draft.delete_archive_after_unpack)}
              disabled={!draft.auto_unpack}
              indented
              onChange={(checked) =>
                updateField("delete_archive_after_unpack", checked, true)
              }
            />
          </div>

          <div className="settings-subgroup">
            <h3 className="settings-subgroup-title">Privacy and power</h3>
            <ToggleSwitch
              id="set-keep-cookies"
              label="Keep browser cookies in database for resume across restarts"
              checked={draft.keep_cookies_for_resume}
              onChange={(checked) =>
                updateField("keep_cookies_for_resume", checked, true)
              }
            />
            <ToggleSwitch
              id="set-allow-power"
              label="Allow queue suspend and power-off post-completion actions"
              checked={draft.allow_power_actions}
              onChange={(checked) => updateField("allow_power_actions", checked, true)}
            />
          </div>
        </section>

        <section className="settings-section">
          <h2>Gaming and call bandwidth yield</h2>

          <ToggleSwitch
            id="set-bandwidth-yield"
            label="Automatically lower the global speed cap while a game or voice call is active"
            checked={Boolean(draft.bandwidth_yield_enabled)}
            onChange={(checked) =>
              updateField("bandwidth_yield_enabled", checked, true)
            }
          />

          <div className="form-row">
            <div className="form-field">
              <SpeedLimitField
                id="set-yield-cap"
                label="Yield speed cap"
                unitAriaLabel="Speed unit for yield cap"
                bytesPerSec={yieldSpeedBps}
                unit={yieldInput.unit}
                value={yieldInput.value}
                minBps={MIN_YIELD_BPS}
                disabled={!draft.bandwidth_yield_enabled}
                presets={YIELD_SPEED_PRESETS}
                onValueChange={(nextValue, nextBps) => {
                  setYieldInput((prev) => ({ ...prev, value: nextValue }));
                  setYieldSpeedBps(nextBps);
                  latestRef.current.yieldSpeedBps = nextBps;
                  schedulePersist(draft, globalSpeedBps, nextBps, yieldProcessesText);
                }}
                onUnitChange={(nextUnit, nextValue) => {
                  const nextBps = speedInputToBps(nextValue, nextUnit, MIN_YIELD_BPS);
                  setYieldInput({ value: nextValue, unit: nextUnit });
                  setYieldSpeedBps(nextBps);
                  latestRef.current.yieldSpeedBps = nextBps;
                  void persistNow(draft, globalSpeedBps, nextBps, yieldProcessesText);
                }}
                onPresetSelect={(nextValue, nextUnit, nextBps) => {
                  setYieldInput({ value: nextValue, unit: nextUnit });
                  setYieldSpeedBps(nextBps);
                  latestRef.current.yieldSpeedBps = nextBps;
                  void persistNow(draft, globalSpeedBps, nextBps, yieldProcessesText);
                }}
                onBlur={flushPending}
              />
            </div>

            <div className="form-field">
              <label htmlFor="set-yield-procs">
                Extra process names (comma-separated, optional)
              </label>
              <input
                id="set-yield-procs"
                type="text"
                placeholder="obs, blender"
                disabled={!draft.bandwidth_yield_enabled}
                value={yieldProcessesText}
                onChange={(e) => {
                  const next = e.target.value;
                  setYieldProcessesText(next);
                  latestRef.current.yieldProcessesText = next;
                  schedulePersist(draft, globalSpeedBps, yieldSpeedBps, next);
                }}
                onBlur={flushPending}
              />
            </div>
          </div>

          <div className="settings-hint">
            {bandwidthYield?.active
              ? `Currently yielding to ${formatSpeed(bandwidthYield.effective_limit_bps)} (${bandwidthYield.trigger?.process_name ?? "active process"}). Your saved speed cap will restore automatically.`
              : "Your saved global speed cap is never overwritten and restores automatically when the session ends."}
          </div>
        </section>

        <section className="settings-section">
          <h2>BitTorrent</h2>

          <div className="form-row">
            <div className="form-field">
              <SpeedLimitField
                id="set-torrent-upload"
                label="Global upload speed limit"
                unitAriaLabel="Speed unit for global upload limit"
                bytesPerSec={torrentUploadBps}
                unit={torrentUploadInput.unit}
                value={torrentUploadInput.value}
                minBps={0}
                presets={CAP_SPEED_PRESETS}
                onValueChange={(nextValue, nextBps) => {
                  setTorrentUploadInput((prev) => ({ ...prev, value: nextValue }));
                  setTorrentUploadBps(nextBps);
                  latestRef.current.torrentUploadBps = nextBps;
                  schedulePersist(
                    draft,
                    globalSpeedBps,
                    yieldSpeedBps,
                    yieldProcessesText,
                    false,
                    nextBps,
                    defaultSeedRatio,
                  );
                }}
                onUnitChange={(nextUnit, nextValue) => {
                  const nextBps = speedInputToBps(nextValue, nextUnit, 0);
                  setTorrentUploadInput({ value: nextValue, unit: nextUnit });
                  setTorrentUploadBps(nextBps);
                  latestRef.current.torrentUploadBps = nextBps;
                  void persistNow(
                    draft,
                    globalSpeedBps,
                    yieldSpeedBps,
                    yieldProcessesText,
                    false,
                    nextBps,
                    defaultSeedRatio,
                  );
                }}
                onPresetSelect={(nextValue, nextUnit, nextBps) => {
                  setTorrentUploadInput({ value: nextValue, unit: nextUnit });
                  setTorrentUploadBps(nextBps);
                  latestRef.current.torrentUploadBps = nextBps;
                  void persistNow(
                    draft,
                    globalSpeedBps,
                    yieldSpeedBps,
                    yieldProcessesText,
                    false,
                    nextBps,
                    defaultSeedRatio,
                  );
                }}
                onBlur={flushPending}
              />
            </div>

            <div className="form-field">
              <label htmlFor="set-torrent-seed-ratio">Default seeding ratio</label>
              <select
                id="set-torrent-seed-ratio"
                value={seedRatioPreset}
                onChange={(e) => {
                  const nextPreset = e.target.value;
                  setSeedRatioPreset(nextPreset);
                  if (nextPreset === "custom") {
                    const parsed = Number(seedRatioCustom);
                    const nextRatio =
                      Number.isFinite(parsed) && parsed >= 0 ? parsed : 1.5;
                    setDefaultSeedRatio(nextRatio);
                    latestRef.current.defaultSeedRatio = nextRatio;
                    void persistNow(
                      draft,
                      globalSpeedBps,
                      yieldSpeedBps,
                      yieldProcessesText,
                      false,
                      torrentUploadBps,
                      nextRatio,
                    );
                    return;
                  }
                  const nextRatio = seedRatioFromPreset(nextPreset, seedRatioCustom);
                  setDefaultSeedRatio(nextRatio);
                  latestRef.current.defaultSeedRatio = nextRatio;
                  void persistNow(
                    draft,
                    globalSpeedBps,
                    yieldSpeedBps,
                    yieldProcessesText,
                    false,
                    torrentUploadBps,
                    nextRatio,
                  );
                }}
              >
                <option value="0">0 (Stop on completion)</option>
                <option value="1.0">1.0</option>
                <option value="1.5">1.5</option>
                <option value="2.0">2.0</option>
                <option value="unlimited">Unlimited</option>
                <option value="custom">Custom</option>
              </select>
              {seedRatioPreset === "custom" && (
                <input
                  id="set-torrent-seed-custom"
                  aria-label="Custom default seeding ratio"
                  type="number"
                  min={0}
                  step="0.1"
                  value={seedRatioCustom}
                  onChange={(e) => {
                    const raw = e.target.value;
                    setSeedRatioCustom(raw);
                    const parsed = Number(raw);
                    if (!Number.isFinite(parsed) || parsed < 0) return;
                    setDefaultSeedRatio(parsed);
                    latestRef.current.defaultSeedRatio = parsed;
                    schedulePersist(
                      draft,
                      globalSpeedBps,
                      yieldSpeedBps,
                      yieldProcessesText,
                      false,
                      torrentUploadBps,
                      parsed,
                    );
                  }}
                  onBlur={flushPending}
                />
              )}
              <span className="settings-hint">
                Controls how long completed torrents seed by default.
              </span>
            </div>
          </div>
        </section>

        <RoutingRulesSection />

        <section className="settings-section">
          <h2>External media downloader (yt-dlp)</h2>

          <div className="settings-inline-status">
            <span className="settings-hint">
              {ytdlpStatus?.available
                ? `Detected ${ytdlpStatus.version ? `(${ytdlpStatus.version})` : ""} at ${ytdlpStatus.resolved_path ?? "PATH"}`
                : "yt-dlp not detected. Install yt-dlp on your system PATH or choose a binary path below."}
            </span>
            <button
              type="button"
              className="btn"
              disabled={checkingYtdlp}
              onClick={() => void handleCheckYtdlp()}
            >
              <RefreshCw size={12} aria-hidden="true" />
              {checkingYtdlp ? "Checking..." : "Check"}
            </button>
          </div>

          <div className="form-field">
            <label htmlFor="set-ytdlp-path">
              Custom yt-dlp binary path (leave empty to auto-detect on PATH)
            </label>
            <div className="input-with-btn">
              <input
                id="set-ytdlp-path"
                type="text"
                placeholder="/usr/bin/yt-dlp"
                value={draft.ytdlp_path ?? ""}
                onChange={(e) =>
                  updateField("ytdlp_path", e.target.value, false, true)
                }
                onBlur={flushPending}
              />
              <button
                type="button"
                className="btn"
                onClick={() => void browseYtdlpBinary()}
              >
                <FolderOpen size={13} aria-hidden="true" />
                Browse
              </button>
            </div>
          </div>
        </section>

        <section className="settings-section">
          <button
            type="button"
            className="collapsible-section-toggle"
            aria-expanded={categoriesOpen}
            onClick={() => setCategoriesOpen((open) => !open)}
          >
            <span className="add-advanced-left">
              <ChevronRight
                size={14}
                aria-hidden="true"
                className={
                  categoriesOpen
                    ? "collapsible-section-chevron open"
                    : "collapsible-section-chevron"
                }
              />
              <span>Category folders</span>
            </span>
            {!categoriesOpen && (
              <span className="collapsible-section-hint">
                {ALL_CATEGORIES.length} categories
              </span>
            )}
          </button>

          {categoriesOpen && (
            <div className="collapsible-section-body">
              {ALL_CATEGORIES.map((cat) => (
                <div className="form-field" key={cat}>
                  <label htmlFor={`cat-dir-${cat}`}>{CATEGORY_LABELS[cat]}</label>
                  <div className="input-with-btn">
                    <input
                      id={`cat-dir-${cat}`}
                      type="text"
                      value={draft.category_dirs[cat] ?? ""}
                      onChange={(e) => updateCategoryDir(cat, e.target.value, false)}
                      onBlur={flushPending}
                    />
                    <button
                      type="button"
                      className="btn"
                      onClick={() => void browseCategoryDir(cat)}
                    >
                      <FolderOpen size={13} aria-hidden="true" />
                      Browse
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>

        <section className="settings-section">
          <h2>Learned host connection limits</h2>
          <div className="settings-inline-status">
            <span className="settings-hint">
              {hostLimits.length === 0
                ? "No per-host limits recorded."
                : `${hostLimits.length} host limit${hostLimits.length === 1 ? "" : "s"} recorded.`}
            </span>
            <button
              type="button"
              className="btn btn-danger"
              onClick={() => void handleClearLimits()}
            >
              <Trash2 size={13} aria-hidden="true" />
              Clear learned host limits
            </button>
          </div>
          {hostLimits.length > 0 && (
            <table className="probe-table">
              <thead>
                <tr>
                  <th>Host</th>
                  <th>Max connections</th>
                </tr>
              </thead>
              <tbody>
                {hostLimits.map((item) => (
                  <tr key={item.host}>
                    <td className="td-mono">{item.host}</td>
                    <td className="td-mono">{item.max_connections}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </section>
      </div>
    </div>
  );
}
