import { useEffect, useState } from "react";
import { FolderOpen, Pencil, Plus, Trash2 } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import type { RoutingRule, RoutingRuleInput } from "../types";
import { formatSpeed } from "../utils/format";
import {
  CAP_SPEED_PRESETS,
  inferSpeedInput,
  speedInputToBps,
  type SpeedInputState,
} from "../utils/speed";
import { SpeedLimitField } from "./SpeedLimitField";
import { ToggleSwitch } from "./ToggleSwitch";

interface RuleFormState {
  name: string;
  enabled: boolean;
  priority: string;
  domainPattern: string;
  filenamePattern: string;
  targetDir: string;
  targetQueueId: string;
  speedBps: number;
  speedInput: SpeedInputState;
}

function emptyFormState(): RuleFormState {
  return {
    name: "",
    enabled: true,
    priority: "0",
    domainPattern: "",
    filenamePattern: "",
    targetDir: "",
    targetQueueId: "",
    speedBps: 0,
    speedInput: { value: 0, unit: "kib" },
  };
}

function formFromRule(rule: RoutingRule): RuleFormState {
  const bps = rule.speed_limit_bps ?? 0;
  return {
    name: rule.name,
    enabled: rule.enabled,
    priority: String(rule.priority),
    domainPattern: rule.domain_pattern ?? "",
    filenamePattern: rule.filename_pattern ?? "",
    targetDir: rule.target_dir ?? "",
    targetQueueId: rule.target_queue_id ?? "",
    speedBps: bps,
    speedInput: inferSpeedInput(bps),
  };
}

function ruleToInput(rule: RoutingRule, enabledOverride?: boolean): RoutingRuleInput {
  return {
    name: rule.name,
    enabled: enabledOverride ?? rule.enabled,
    priority: rule.priority,
    domain_pattern: rule.domain_pattern,
    filename_pattern: rule.filename_pattern,
    target_dir: rule.target_dir,
    target_queue_id: rule.target_queue_id,
    speed_limit_bps: rule.speed_limit_bps,
  };
}

export function RoutingRulesSection() {
  const routingRules = useAppStore((s) => s.routingRules);
  const queues = useAppStore((s) => s.queues);
  const settings = useAppStore((s) => s.settings);
  const upsertRoutingRule = useAppStore((s) => s.upsertRoutingRule);
  const removeRoutingRuleLocal = useAppStore((s) => s.removeRoutingRuleLocal);
  const pushToast = useAppStore((s) => s.pushToast);

  const [editorOpen, setEditorOpen] = useState(false);
  const [editingRuleId, setEditingRuleId] = useState<string | null>(null);
  const [form, setForm] = useState<RuleFormState>(() => emptyFormState());
  const [formError, setFormError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (typeof api.listRoutingRules !== "function") return;
    let cancelled = false;
    void api
      .listRoutingRules()
      .then((rules) => {
        if (cancelled) return;
        for (const r of rules) {
          upsertRoutingRule(r);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [upsertRoutingRule]);

  const openCreate = () => {
    setEditingRuleId(null);
    setForm(emptyFormState());
    setFormError(null);
    setEditorOpen(true);
  };

  const openEdit = (rule: RoutingRule) => {
    setEditingRuleId(rule.id);
    setForm(formFromRule(rule));
    setFormError(null);
    setEditorOpen(true);
  };

  const closeEditor = () => {
    setEditorOpen(false);
    setEditingRuleId(null);
    setFormError(null);
  };

  const handleBrowseDir = async () => {
    const picked = await api.pickDirectory(
      form.targetDir.trim() || settings?.default_download_dir || undefined,
    );
    if (picked) {
      setForm((prev) => ({ ...prev, targetDir: picked }));
    }
  };

  const handleSave = async () => {
    const name = form.name.trim();
    if (!name) {
      setFormError("Rule name is required.");
      return;
    }
    if (name.length > 128) {
      setFormError("Rule name must be 128 characters or fewer.");
      return;
    }
    const domain = form.domainPattern.trim() || null;
    const filename = form.filenamePattern.trim() || null;
    if (!domain && !filename) {
      setFormError("Provide a domain pattern, a filename pattern, or both.");
      return;
    }
    if (filename && (filename.includes("/") || filename.includes("\\"))) {
      setFormError("Filename pattern cannot contain path separators.");
      return;
    }

    const targetDir = form.targetDir.trim() || null;
    const targetQueueId = form.targetQueueId || null;
    const speedLimitBps =
      Number.isFinite(form.speedBps) && form.speedBps > 0
        ? Math.round(form.speedBps)
        : null;
    if (!targetDir && !targetQueueId && !speedLimitBps) {
      setFormError("Choose at least one action (folder, queue, or speed cap).");
      return;
    }

    const rawPriority = Number(form.priority);
    const priority = Number.isFinite(rawPriority) ? Math.trunc(rawPriority) : 0;

    const input: RoutingRuleInput = {
      name,
      enabled: form.enabled,
      priority,
      domain_pattern: domain,
      filename_pattern: filename,
      target_dir: targetDir,
      target_queue_id: targetQueueId,
      speed_limit_bps: speedLimitBps,
    };

    setFormError(null);
    setSubmitting(true);
    try {
      const saved = editingRuleId
        ? await api.updateRoutingRule(editingRuleId, input)
        : await api.createRoutingRule(input);
      upsertRoutingRule(saved);
      closeEditor();
      pushToast({
        kind: "success",
        message: editingRuleId ? "Routing rule updated" : "Routing rule created",
      });
    } catch (err) {
      setFormError(String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const handleToggleRule = async (rule: RoutingRule, nextEnabled: boolean) => {
    if (typeof api.updateRoutingRule !== "function") return;
    try {
      const updated = await api.updateRoutingRule(
        rule.id,
        ruleToInput(rule, nextEnabled),
      );
      upsertRoutingRule(updated);
    } catch (err) {
      pushToast({ kind: "error", message: String(err) });
    }
  };

  const handleDeleteRule = async (rule: RoutingRule) => {
    if (typeof api.deleteRoutingRule !== "function") return;
    try {
      await api.deleteRoutingRule(rule.id);
      removeRoutingRuleLocal(rule.id);
      if (editingRuleId === rule.id) {
        closeEditor();
      }
      pushToast({ kind: "success", message: `Deleted rule "${rule.name}"` });
    } catch (err) {
      pushToast({ kind: "error", message: String(err) });
    }
  };

  const queueNameById = new Map(queues.map((q) => [q.id, q.name]));

  return (
    <section className="settings-section" aria-label="Smart routing rules">
      <div className="settings-inline-status">
        <div>
          <h2>Smart routing rules</h2>
          <p className="settings-hint">
            Automatically route matching downloads by domain or filename pattern.
          </p>
        </div>
        <button
          type="button"
          className="btn"
          onClick={openCreate}
        >
          <Plus size={13} aria-hidden="true" />
          Add rule
        </button>
      </div>

      {routingRules.length === 0 ? (
        <div className="rules-empty-hint">
          No routing rules configured. Add a rule to route matching URLs or filenames
          to a folder, queue, or speed cap.
        </div>
      ) : (
        <div className="rules-list">
          {routingRules.map((rule) => {
            const matchers: string[] = [];
            if (rule.domain_pattern) matchers.push(`domain: ${rule.domain_pattern}`);
            if (rule.filename_pattern) matchers.push(`file: ${rule.filename_pattern}`);

            const actions: string[] = [];
            if (rule.target_dir) actions.push(`Folder: ${rule.target_dir}`);
            if (rule.target_queue_id) {
              actions.push(
                `Queue: ${queueNameById.get(rule.target_queue_id) ?? rule.target_queue_id}`,
              );
            }
            if (rule.speed_limit_bps && rule.speed_limit_bps > 0) {
              actions.push(`Cap: ${formatSpeed(rule.speed_limit_bps)}`);
            }

            return (
              <div
                key={rule.id}
                className={`rule-row ${rule.enabled ? "" : "disabled"}`}
              >
                <div className="rule-row-main">
                  <div className="rule-row-title-line">
                    <span className="rule-row-name">{rule.name}</span>
                    <span className="rule-priority-badge mono">
                      P{rule.priority}
                    </span>
                  </div>
                  <div className="rule-row-meta mono">
                    <span>{matchers.join(" · ")}</span>
                    <span>→ {actions.join(" · ")}</span>
                  </div>
                </div>
                <div className="rule-row-actions">
                  <ToggleSwitch
                    id={`rule-toggle-${rule.id}`}
                    label={`Enable ${rule.name}`}
                    checked={rule.enabled}
                    onChange={(checked) => void handleToggleRule(rule, checked)}
                  />
                  <button
                    type="button"
                    className="btn btn-compact"
                    aria-label={`Edit rule ${rule.name}`}
                    onClick={() => openEdit(rule)}
                  >
                    <Pencil size={12} aria-hidden="true" />
                    Edit
                  </button>
                  <button
                    type="button"
                    className="btn btn-compact btn-danger"
                    aria-label={`Delete rule ${rule.name}`}
                    onClick={() => void handleDeleteRule(rule)}
                  >
                    <Trash2 size={12} aria-hidden="true" />
                    Delete
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {editorOpen && (
        <div
          className="rule-editor-card"
          role="region"
          aria-label={editingRuleId ? "Edit routing rule" : "New routing rule"}
        >
          <div className="rule-editor-head">
            <h3>{editingRuleId ? "Edit routing rule" : "New routing rule"}</h3>
          </div>

          {formError && <div className="detail-error">{formError}</div>}

          <div className="form-row">
            <div className="form-field">
              <label htmlFor="rule-name">Rule name</label>
              <input
                id="rule-name"
                type="text"
                placeholder="Linux ISOs"
                value={form.name}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, name: e.target.value }))
                }
              />
            </div>

            <div className="form-field">
              <label htmlFor="rule-priority">Priority (higher runs first)</label>
              <input
                id="rule-priority"
                type="number"
                value={form.priority}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, priority: e.target.value }))
                }
              />
            </div>
          </div>

          <div className="form-row">
            <div className="form-field">
              <label htmlFor="rule-domain">Domain pattern</label>
              <input
                id="rule-domain"
                type="text"
                className="mono"
                placeholder="github.com or *.cdn.example.org"
                value={form.domainPattern}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, domainPattern: e.target.value }))
                }
              />
            </div>

            <div className="form-field">
              <label htmlFor="rule-filename">Filename pattern</label>
              <input
                id="rule-filename"
                type="text"
                className="mono"
                placeholder="*.iso or ubuntu-*.tar.*"
                value={form.filenamePattern}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, filenamePattern: e.target.value }))
                }
              />
            </div>
          </div>

          <div className="form-field">
            <label htmlFor="rule-target-dir">Target folder (optional)</label>
            <div className="input-with-btn">
              <input
                id="rule-target-dir"
                type="text"
                placeholder="/home/user/Downloads/ISOs"
                value={form.targetDir}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, targetDir: e.target.value }))
                }
              />
              <button
                type="button"
                className="btn"
                onClick={() => void handleBrowseDir()}
              >
                <FolderOpen size={13} aria-hidden="true" />
                Browse
              </button>
            </div>
          </div>

          <div className="form-row">
            <div className="form-field">
              <label htmlFor="rule-target-queue">Target queue (optional)</label>
              <select
                id="rule-target-queue"
                value={form.targetQueueId}
                onChange={(e) =>
                  setForm((prev) => ({ ...prev, targetQueueId: e.target.value }))
                }
              >
                <option value="">Keep default</option>
                {queues.map((q) => (
                  <option key={q.id} value={q.id}>
                    {q.name}
                  </option>
                ))}
              </select>
            </div>

            <div className="form-field">
              <SpeedLimitField
                id="rule-speed-cap"
                label="Speed cap override (0 = none)"
                unitAriaLabel="Speed unit for rule cap"
                bytesPerSec={form.speedBps}
                unit={form.speedInput.unit}
                value={form.speedInput.value}
                minBps={0}
                presets={CAP_SPEED_PRESETS}
                onValueChange={(nextValue, nextBps) =>
                  setForm((prev) => ({
                    ...prev,
                    speedBps: nextBps,
                    speedInput: { ...prev.speedInput, value: nextValue },
                  }))
                }
                onUnitChange={(nextUnit, nextValue) =>
                  setForm((prev) => ({
                    ...prev,
                    speedBps: speedInputToBps(nextValue, nextUnit, 0),
                    speedInput: { value: nextValue, unit: nextUnit },
                  }))
                }
                onPresetSelect={(nextValue, nextUnit, nextBps) =>
                  setForm((prev) => ({
                    ...prev,
                    speedBps: nextBps,
                    speedInput: { value: nextValue, unit: nextUnit },
                  }))
                }
              />
            </div>
          </div>

          <ToggleSwitch
            id="rule-enabled"
            label="Rule enabled"
            checked={form.enabled}
            onChange={(checked) =>
              setForm((prev) => ({ ...prev, enabled: checked }))
            }
          />

          <div className="rule-editor-actions">
            <button type="button" className="btn" onClick={closeEditor}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={submitting}
              onClick={() => void handleSave()}
            >
              {submitting
                ? "Saving..."
                : editingRuleId
                  ? "Save rule"
                  : "Create rule"}
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
