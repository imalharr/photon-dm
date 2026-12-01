import { useEffect, useState } from "react";
import { FolderOpen, Trash2 } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import {
  ALL_CATEGORIES,
  CATEGORY_LABELS,
  type AppSettings,
  type Category,
  type ThemeMode,
} from "../types";

export function SettingsView() {
  const settings = useAppStore((s) => s.settings);
  const hostLimits = useAppStore((s) => s.hostLimits);
  const setSettings = useAppStore((s) => s.setSettings);
  const refreshHostLimits = useAppStore((s) => s.refreshHostLimits);

  const [draft, setDraft] = useState<AppSettings | null>(settings);
  const [speedKib, setSpeedKib] = useState(0);
  const [saving, setSaving] = useState(false);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    if (settings) {
      setDraft(settings);
      setSpeedKib(Math.round(settings.global_speed_limit / 1024));
    }
  }, [settings]);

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
  ) => {
    setDraft((prev) => (prev ? { ...prev, [key]: value } : prev));
  };

  const updateCategoryDir = (cat: Category, dir: string) => {
    setDraft((prev) =>
      prev
        ? {
            ...prev,
            category_dirs: {
              ...prev.category_dirs,
              [cat]: dir,
            },
          }
        : prev,
    );
  };

  const browseDefaultDir = async () => {
    const picked = await api.pickDirectory(draft.default_download_dir || undefined);
    if (picked) updateField("default_download_dir", picked);
  };

  const browseCategoryDir = async (cat: Category) => {
    const picked = await api.pickDirectory(draft.category_dirs[cat] || undefined);
    if (picked) updateCategoryDir(cat, picked);
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      const safeConns = Number.isFinite(draft.default_max_connections)
        ? Math.max(1, Math.min(32, Math.floor(draft.default_max_connections)))
        : 8;
      const safeSpeed = Number.isFinite(speedKib)
        ? Math.max(0, Math.round(speedKib * 1024))
        : 0;
      const payload: AppSettings = {
        ...draft,
        default_max_connections: safeConns,
        global_speed_limit: safeSpeed,
        language: "en",
      };
      const saved = await api.updateSettings(payload);
      setSettings(saved);
      setStatusMsg("Settings saved.");
    } catch (err) {
      setErrorMsg(String(err));
    } finally {
      setSaving(false);
    }
  };

  const handleClearLimits = async () => {
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      await api.clearHostLimits();
      await refreshHostLimits();
      setStatusMsg("Learned host connection limits cleared.");
    } catch (err) {
      setErrorMsg(String(err));
    }
  };

  return (
    <form className="page-view" onSubmit={(e) => void handleSave(e)}>
      <div className="page-header">
        <h1>Settings</h1>
        <button type="submit" className="btn btn-primary" disabled={saving}>
          {saving ? "Saving..." : "Save Settings"}
        </button>
      </div>

      {errorMsg && <div className="detail-error">{errorMsg}</div>}
      {statusMsg && (
        <div style={{ color: "var(--status-ok)", fontSize: 12 }}>{statusMsg}</div>
      )}

      <section className="settings-section">
        <h2>General and Network</h2>

        <div className="form-field">
          <label htmlFor="set-default-dir">Default download folder</label>
          <div className="input-with-btn">
            <input
              id="set-default-dir"
              type="text"
              value={draft.default_download_dir}
              onChange={(e) => updateField("default_download_dir", e.target.value)}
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
                updateField("default_max_connections", Number(e.target.value))
              }
            />
          </div>

          <div className="form-field">
            <label htmlFor="set-speed">Global speed limit (KiB/s, 0 = unlimited)</label>
            <input
              id="set-speed"
              type="number"
              min={0}
              value={speedKib}
              onChange={(e) => setSpeedKib(Number(e.target.value))}
            />
          </div>
        </div>

        <div className="form-row">
          <div className="form-field">
            <label htmlFor="set-theme">Theme</label>
            <select
              id="set-theme"
              value={draft.theme}
              onChange={(e) => updateField("theme", e.target.value as ThemeMode)}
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
        <h2>Behavior and Tray</h2>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={draft.auto_resume_on_startup}
            onChange={(e) =>
              updateField("auto_resume_on_startup", e.target.checked)
            }
          />
          <span>Auto-resume active downloads on startup</span>
        </label>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={Boolean(draft.auto_unpack)}
            onChange={(e) => {
              const next = e.target.checked;
              updateField("auto_unpack", next);
              if (!next) {
                updateField("delete_archive_after_unpack", false);
              }
            }}
          />
          <span>Auto-unpack completed archives (.zip, .tar.*, .7z, .rar) into a subfolder</span>
        </label>

        <label className="checkbox-row" style={{ paddingLeft: 22 }}>
          <input
            type="checkbox"
            disabled={!draft.auto_unpack}
            checked={Boolean(draft.delete_archive_after_unpack)}
            onChange={(e) =>
              updateField("delete_archive_after_unpack", e.target.checked)
            }
          />
          <span>Delete original archive file after successful extraction</span>
        </label>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={draft.start_minimized_to_tray}
            onChange={(e) =>
              updateField("start_minimized_to_tray", e.target.checked)
            }
          />
          <span>Start minimized to system tray</span>
        </label>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={draft.close_to_tray}
            onChange={(e) => updateField("close_to_tray", e.target.checked)}
          />
          <span>Close window to system tray instead of quitting</span>
        </label>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={draft.notifications_enabled}
            onChange={(e) =>
              updateField("notifications_enabled", e.target.checked)
            }
          />
          <span>Show desktop notifications on completion and failure</span>
        </label>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={draft.clipboard_watcher}
            onChange={(e) => updateField("clipboard_watcher", e.target.checked)}
          />
          <span>Watch clipboard for URLs and open Add Download automatically</span>
        </label>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={draft.keep_cookies_for_resume}
            onChange={(e) =>
              updateField("keep_cookies_for_resume", e.target.checked)
            }
          />
          <span>Keep browser cookies in database for resume across restarts</span>
        </label>

        <label className="checkbox-row">
          <input
            type="checkbox"
            checked={draft.allow_power_actions}
            onChange={(e) => updateField("allow_power_actions", e.target.checked)}
          />
          <span>Allow queue suspend and power-off post-completion actions</span>
        </label>
      </section>

      <section className="settings-section">
        <h2>Category Folders</h2>
        {ALL_CATEGORIES.map((cat) => (
          <div className="form-field" key={cat}>
            <label htmlFor={`cat-dir-${cat}`}>{CATEGORY_LABELS[cat]}</label>
            <div className="input-with-btn">
              <input
                id={`cat-dir-${cat}`}
                type="text"
                value={draft.category_dirs[cat] ?? ""}
                onChange={(e) => updateCategoryDir(cat, e.target.value)}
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
      </section>

      <section className="settings-section">
        <h2>Learned Host Connection Limits</h2>
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
          }}
        >
          <span style={{ color: "var(--text-secondary)", fontSize: 12.5 }}>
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
    </form>
  );
}
