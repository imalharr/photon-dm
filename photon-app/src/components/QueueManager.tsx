import { useCallback, useEffect, useRef, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import type { PostAction, QueueRecord } from "../types";
import { formatMinutesToHHMM, parseHHMMToMinutes } from "../utils/format";
import { evaluateScheduleStatus } from "../utils/schedule";
import {
  CAP_SPEED_PRESETS,
  inferSpeedInput,
  speedInputToBps,
  type SpeedInputState,
} from "../utils/speed";
import { SpeedLimitField } from "./SpeedLimitField";
import { ToggleSwitch } from "./ToggleSwitch";

const DAYS: { bit: number; label: string }[] = [
  { bit: 1 << 0, label: "Mon" },
  { bit: 1 << 1, label: "Tue" },
  { bit: 1 << 2, label: "Wed" },
  { bit: 1 << 3, label: "Thu" },
  { bit: 1 << 4, label: "Fri" },
  { bit: 1 << 5, label: "Sat" },
  { bit: 1 << 6, label: "Sun" },
];

interface QueueDraftSnapshot {
  queueId: string;
  isDefault: boolean;
  hasSchedule: boolean;
  fallbackMaxConcurrent: number;
  fallbackSpeedLimit: number;
  name: string;
  maxConcurrent: number;
  speedBps: number;
  postType: PostAction["type"];
  postCommand: string;
  schedEnabled: boolean;
  daysMask: number;
  startTime: string;
  stopTime: string;
}

function buildPostAction(
  postType: PostAction["type"],
  postCommand: string,
): PostAction {
  switch (postType) {
    case "notify":
      return { type: "notify" };
    case "run_command":
      return { type: "run_command", command: postCommand.trim() };
    case "suspend":
      return { type: "suspend" };
    case "power_off":
      return { type: "power_off" };
    default:
      return { type: "none" };
  }
}

export function QueueManager() {
  const queues = useAppStore((s) => s.queues);
  const upsertQueue = useAppStore((s) => s.upsertQueue);
  const removeQueueLocal = useAppStore((s) => s.removeQueueLocal);
  const pushToast = useAppStore((s) => s.pushToast);

  const [selectedId, setSelectedId] = useState<string>(queues[0]?.id ?? "default");
  const [newName, setNewName] = useState("");
  const [creating, setCreating] = useState(false);
  const [saving, setSaving] = useState(false);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [now, setNow] = useState<Date>(() => new Date());

  const selected: QueueRecord | undefined =
    queues.find((q) => q.id === selectedId) ?? queues[0];

  const [name, setName] = useState("");
  const [maxConcurrent, setMaxConcurrent] = useState(3);
  const [speedInput, setSpeedInput] = useState<SpeedInputState>({
    value: 0,
    unit: "kib",
  });
  const [speedBps, setSpeedBps] = useState(0);
  const [postType, setPostType] = useState<PostAction["type"]>("none");
  const [postCommand, setPostCommand] = useState("");

  const [schedEnabled, setSchedEnabled] = useState(false);
  const [daysMask, setDaysMask] = useState(0b0111_1111);
  const [startTime, setStartTime] = useState("23:00");
  const [stopTime, setStopTime] = useState("06:00");

  const mountedRef = useRef(true);
  const debounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const savedFadeRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const latestRef = useRef<QueueDraftSnapshot | null>(null);

  const selectedQueueId = selected?.id;

  useEffect(() => {
    const timer = setInterval(() => {
      setNow(new Date());
    }, 30_000);
    return () => clearInterval(timer);
  }, []);

  useEffect(() => {
    const current = useAppStore
      .getState()
      .queues.find((q) => q.id === selectedQueueId);
    if (!current) {
      latestRef.current = null;
      return;
    }

    const inferredSpeed = inferSpeedInput(current.speed_limit);
    const nextPostType = current.post_action.type;
    const nextPostCommand =
      current.post_action.type === "run_command" ? current.post_action.command : "";
    const nextSchedEnabled = current.schedule ? current.schedule.enabled : false;
    const nextDaysMask = current.schedule ? current.schedule.days_mask : 0b0111_1111;
    const nextStartTime = current.schedule
      ? formatMinutesToHHMM(current.schedule.start_minute)
      : "23:00";
    const nextStopTime = current.schedule
      ? formatMinutesToHHMM(current.schedule.stop_minute)
      : "06:00";

    setSelectedId(current.id);
    setName(current.name);
    setMaxConcurrent(current.max_concurrent);
    setSpeedInput(inferredSpeed);
    setSpeedBps(current.speed_limit);
    setPostType(nextPostType);
    setPostCommand(nextPostCommand);
    setSchedEnabled(nextSchedEnabled);
    setDaysMask(nextDaysMask);
    setStartTime(nextStartTime);
    setStopTime(nextStopTime);
    setErrorMsg(null);

    latestRef.current = {
      queueId: current.id,
      isDefault: current.is_default,
      hasSchedule: Boolean(current.schedule),
      fallbackMaxConcurrent: current.max_concurrent,
      fallbackSpeedLimit: current.speed_limit,
      name: current.name,
      maxConcurrent: current.max_concurrent,
      speedBps: current.speed_limit,
      postType: nextPostType,
      postCommand: nextPostCommand,
      schedEnabled: nextSchedEnabled,
      daysMask: nextDaysMask,
      startTime: nextStartTime,
      stopTime: nextStopTime,
    };
  }, [selectedQueueId]);

  const persistSnapshot = useCallback(
    async (snapshot: QueueDraftSnapshot) => {
      if (debounceRef.current) {
        clearTimeout(debounceRef.current);
        debounceRef.current = null;
      }
      if (mountedRef.current) {
        setSaving(true);
        setErrorMsg(null);
      }
      try {
        const safeConcurrent = Number.isFinite(snapshot.maxConcurrent)
          ? Math.max(1, Math.min(32, Math.floor(snapshot.maxConcurrent)))
          : snapshot.fallbackMaxConcurrent;
        const safeSpeed = Number.isFinite(snapshot.speedBps)
          ? Math.max(0, Math.round(snapshot.speedBps))
          : snapshot.fallbackSpeedLimit;
        const trimmedName = snapshot.name.trim();
        const nameArg =
          !snapshot.isDefault && trimmedName.length > 0 ? trimmedName : undefined;

        let latestRecord = await api.updateQueue({
          id: snapshot.queueId,
          name: nameArg,
          max_concurrent: safeConcurrent,
          speed_limit: safeSpeed,
          post_action: buildPostAction(snapshot.postType, snapshot.postCommand),
        });

        const storeQueue = useAppStore
          .getState()
          .queues.find((q) => q.id === snapshot.queueId);
        const currentlyHasSchedule =
          snapshot.hasSchedule || Boolean(storeQueue?.schedule);

        if (snapshot.schedEnabled) {
          latestRecord = await api.setQueueSchedule({
            queue_id: snapshot.queueId,
            enabled: true,
            days_mask: snapshot.daysMask,
            start_minute: parseHHMMToMinutes(snapshot.startTime),
            stop_minute: parseHHMMToMinutes(snapshot.stopTime),
          });
        } else if (currentlyHasSchedule) {
          latestRecord = await api.clearQueueSchedule(snapshot.queueId);
        }

        upsertQueue(latestRecord);
        if (latestRef.current?.queueId === latestRecord.id) {
          latestRef.current.hasSchedule = Boolean(latestRecord.schedule);
          latestRef.current.fallbackMaxConcurrent = latestRecord.max_concurrent;
          latestRef.current.fallbackSpeedLimit = latestRecord.speed_limit;
        }

        if (mountedRef.current) {
          setStatusMsg("Saved");
          if (savedFadeRef.current) clearTimeout(savedFadeRef.current);
          savedFadeRef.current = setTimeout(() => {
            if (mountedRef.current) setStatusMsg(null);
          }, 1800);
        }
      } catch (err) {
        const message = String(err);
        if (mountedRef.current) {
          setErrorMsg(message);
        }
        pushToast({ kind: "error", message });
      } finally {
        if (mountedRef.current) {
          setSaving(false);
        }
      }
    },
    [upsertQueue, pushToast],
  );

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (savedFadeRef.current) clearTimeout(savedFadeRef.current);
      if (debounceRef.current && latestRef.current) {
        void persistSnapshot(latestRef.current);
      } else if (debounceRef.current) {
        clearTimeout(debounceRef.current);
      }
    };
  }, [persistSnapshot]);

  const schedulePersist = useCallback(
    (snapshot: QueueDraftSnapshot) => {
      latestRef.current = snapshot;
      if (debounceRef.current) clearTimeout(debounceRef.current);
      debounceRef.current = setTimeout(() => {
        void persistSnapshot(snapshot);
      }, 280);
    },
    [persistSnapshot],
  );

  const persistNow = useCallback(
    (snapshot: QueueDraftSnapshot) => {
      latestRef.current = snapshot;
      void persistSnapshot(snapshot);
    },
    [persistSnapshot],
  );

  const flushPending = () => {
    if (!debounceRef.current || !latestRef.current) return;
    void persistSnapshot(latestRef.current);
  };

  const makeSnapshot = (
    overrides: Partial<QueueDraftSnapshot> = {},
  ): QueueDraftSnapshot | null => {
    if (!selected) return null;
    return {
      queueId: selected.id,
      isDefault: selected.is_default,
      hasSchedule:
        latestRef.current?.queueId === selected.id
          ? latestRef.current.hasSchedule
          : Boolean(selected.schedule),
      fallbackMaxConcurrent: selected.max_concurrent,
      fallbackSpeedLimit: selected.speed_limit,
      name,
      maxConcurrent,
      speedBps,
      postType,
      postCommand,
      schedEnabled,
      daysMask,
      startTime,
      stopTime,
      ...overrides,
    };
  };

  const handleSelectQueue = (nextId: string) => {
    if (nextId === selected?.id) return;
    if (debounceRef.current && latestRef.current) {
      void persistSnapshot(latestRef.current);
    }
    setSelectedId(nextId);
  };

  const handleCreate = async () => {
    const trimmed = newName.trim();
    if (!trimmed || creating) return;
    setCreating(true);
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      if (debounceRef.current && latestRef.current) {
        await persistSnapshot(latestRef.current);
      }
      const created = await api.createQueue({
        name: trimmed,
        max_concurrent: 3,
        speed_limit: 0,
        post_action: { type: "none" },
      });
      setNewName("");
      upsertQueue(created);
      setSelectedId(created.id);
      pushToast({ kind: "success", message: `Created queue "${created.name}"` });
    } catch (err) {
      const message = String(err);
      setErrorMsg(message);
      pushToast({ kind: "error", message });
    } finally {
      setCreating(false);
    }
  };

  const handleDelete = async () => {
    if (!selected || selected.is_default) return;
    const deletedId = selected.id;
    const deletedName = selected.name;
    if (debounceRef.current) {
      clearTimeout(debounceRef.current);
      debounceRef.current = null;
    }
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      await api.deleteQueue(deletedId);
      removeQueueLocal(deletedId);
      const remaining = useAppStore.getState().queues;
      setSelectedId(remaining[0]?.id ?? "default");
      pushToast({ kind: "success", message: `Deleted queue "${deletedName}"` });
    } catch (err) {
      const message = String(err);
      setErrorMsg(message);
      pushToast({ kind: "error", message });
    }
  };

  const selectedSchedStatus = evaluateScheduleStatus(
    schedEnabled
      ? {
          enabled: true,
          days_mask: daysMask,
          start_minute: parseHHMMToMinutes(startTime),
          stop_minute: parseHHMMToMinutes(stopTime),
        }
      : null,
    now,
  );

  const emptyNameInvalid =
    Boolean(selected) && !selected?.is_default && name.trim().length === 0;

  return (
    <div className="page-view queues-page">
      <div className="queues-shell">
        <div className="page-header">
          <div>
            <h1>Queues</h1>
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

        <div className="queue-split">
          <div className="queue-rail">
            <div className="queue-create-card">
              <div className="input-with-btn">
                <input
                  type="text"
                  aria-label="New queue name"
                  placeholder="New queue name"
                  value={newName}
                  onChange={(e) => setNewName(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") void handleCreate();
                  }}
                />
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={!newName.trim() || creating}
                  onClick={() => void handleCreate()}
                >
                  <Plus size={14} aria-hidden="true" />
                  Create
                </button>
              </div>
            </div>

            <div className="queue-list" role="listbox" aria-label="Queues">
              {queues.map((q) => {
                const isSelected = selected?.id === q.id;
                const effectiveSched = isSelected
                  ? schedEnabled
                    ? {
                        enabled: true,
                        days_mask: daysMask,
                        start_minute: parseHHMMToMinutes(startTime),
                        stop_minute: parseHHMMToMinutes(stopTime),
                      }
                    : null
                  : q.schedule;
                const itemSched = evaluateScheduleStatus(effectiveSched, now);
                return (
                  <button
                    key={q.id}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    className={`queue-list-item ${isSelected ? "active" : ""}`}
                    onClick={() => handleSelectQueue(q.id)}
                  >
                    <span>{isSelected ? name.trim() || q.name : q.name}</span>
                    <span className="queue-list-meta">
                      <span
                        className={`queue-list-dot ${itemSched.state}`}
                        title={itemSched.label}
                        aria-hidden="true"
                      />
                      <span className="sidebar-count">{q.max_concurrent} max</span>
                    </span>
                  </button>
                );
              })}
            </div>
          </div>

          {selected && (
            <div key={selected.id} className="queue-editor scanline-subpanel">
              <div className="queue-editor-head">
                <h2>{name.trim() || selected.name}</h2>
                <span className={`schedule-badge ${selectedSchedStatus.state}`}>
                  {selectedSchedStatus.label}
                </span>
              </div>

              <div className="form-row">
                <div className="form-field">
                  <label htmlFor="q-name">Queue name</label>
                  <input
                    id="q-name"
                    type="text"
                    disabled={selected.is_default}
                    value={name}
                    onChange={(e) => {
                      const nextName = e.target.value;
                      setName(nextName);
                      const snap = makeSnapshot({ name: nextName });
                      if (snap) schedulePersist(snap);
                    }}
                    onBlur={flushPending}
                  />
                  {emptyNameInvalid && (
                    <span className="settings-hint text-err">
                      Queue name cannot be empty
                    </span>
                  )}
                </div>

                <div className="form-field">
                  <label htmlFor="q-conc">Max concurrent downloads</label>
                  <input
                    id="q-conc"
                    type="number"
                    min={1}
                    max={32}
                    value={maxConcurrent}
                    onChange={(e) => {
                      const nextConc = Number(e.target.value);
                      setMaxConcurrent(nextConc);
                      const snap = makeSnapshot({ maxConcurrent: nextConc });
                      if (snap) schedulePersist(snap);
                    }}
                    onBlur={flushPending}
                  />
                </div>
              </div>

              <div className="form-row">
                <div className="form-field">
                  <SpeedLimitField
                    id="q-speed"
                    label="Speed cap"
                    unitAriaLabel="Speed unit for queue cap"
                    bytesPerSec={speedBps}
                    unit={speedInput.unit}
                    value={speedInput.value}
                    minBps={0}
                    presets={CAP_SPEED_PRESETS}
                    onValueChange={(nextValue, nextBps) => {
                      setSpeedInput((prev) => ({ ...prev, value: nextValue }));
                      setSpeedBps(nextBps);
                      const snap = makeSnapshot({ speedBps: nextBps });
                      if (snap) schedulePersist(snap);
                    }}
                    onUnitChange={(nextUnit, nextValue) => {
                      const nextBps = speedInputToBps(nextValue, nextUnit, 0);
                      setSpeedInput({ value: nextValue, unit: nextUnit });
                      setSpeedBps(nextBps);
                      const snap = makeSnapshot({ speedBps: nextBps });
                      if (snap) persistNow(snap);
                    }}
                    onPresetSelect={(nextValue, nextUnit, nextBps) => {
                      setSpeedInput({ value: nextValue, unit: nextUnit });
                      setSpeedBps(nextBps);
                      const snap = makeSnapshot({ speedBps: nextBps });
                      if (snap) persistNow(snap);
                    }}
                    onBlur={flushPending}
                  />
                </div>

                <div className="form-field">
                  <label htmlFor="q-post">When queue finishes</label>
                  <select
                    id="q-post"
                    value={postType}
                    onChange={(e) => {
                      const nextPostType = e.target.value as PostAction["type"];
                      setPostType(nextPostType);
                      const snap = makeSnapshot({ postType: nextPostType });
                      if (snap) persistNow(snap);
                    }}
                  >
                    <option value="none">Do nothing</option>
                    <option value="notify">Send notification</option>
                    <option value="run_command">Run shell command</option>
                    <option value="suspend">Suspend system</option>
                    <option value="power_off">Power off system</option>
                  </select>
                </div>
              </div>

              {postType === "run_command" && (
                <div className="form-field">
                  <label htmlFor="q-cmd">Shell command (executed via sh -c)</label>
                  <input
                    id="q-cmd"
                    type="text"
                    placeholder="notify-send 'Queue complete'"
                    value={postCommand}
                    onChange={(e) => {
                      const nextCmd = e.target.value;
                      setPostCommand(nextCmd);
                      const snap = makeSnapshot({ postCommand: nextCmd });
                      if (snap) schedulePersist(snap);
                    }}
                    onBlur={flushPending}
                  />
                </div>
              )}

              <ToggleSwitch
                id="q-sched-enabled"
                label="Enable weekly schedule window"
                checked={schedEnabled}
                onChange={(nextEnabled) => {
                  setSchedEnabled(nextEnabled);
                  const snap = makeSnapshot({ schedEnabled: nextEnabled });
                  if (snap) persistNow(snap);
                }}
              />

              {schedEnabled && (
                <>
                  <div className="form-field">
                    <label>Active days</label>
                    <div className="day-toggles">
                      {DAYS.map((d) => {
                        const active = (daysMask & d.bit) !== 0;
                        return (
                          <button
                            key={d.label}
                            type="button"
                            className={`day-btn ${active ? "active" : ""}`}
                            aria-pressed={active}
                            onClick={() => {
                              const nextMask = daysMask ^ d.bit;
                              setDaysMask(nextMask);
                              const snap = makeSnapshot({ daysMask: nextMask });
                              if (snap) persistNow(snap);
                            }}
                          >
                            {d.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <div className="form-row">
                    <div className="form-field">
                      <label htmlFor="q-start">Start time</label>
                      <input
                        id="q-start"
                        type="time"
                        value={startTime}
                        onChange={(e) => {
                          const nextStart = e.target.value;
                          setStartTime(nextStart);
                          const snap = makeSnapshot({ startTime: nextStart });
                          if (snap) persistNow(snap);
                        }}
                      />
                    </div>
                    <div className="form-field">
                      <label htmlFor="q-stop">Stop time</label>
                      <input
                        id="q-stop"
                        type="time"
                        value={stopTime}
                        onChange={(e) => {
                          const nextStop = e.target.value;
                          setStopTime(nextStop);
                          const snap = makeSnapshot({ stopTime: nextStop });
                          if (snap) persistNow(snap);
                        }}
                      />
                    </div>
                  </div>
                </>
              )}

              <div
                style={{
                  display: "flex",
                  justifyContent: "flex-start",
                  paddingTop: "var(--sp-2)",
                }}
              >
                <button
                  type="button"
                  className="btn btn-danger"
                  disabled={selected.is_default}
                  onClick={() => void handleDelete()}
                >
                  <Trash2 size={13} aria-hidden="true" />
                  Delete Queue
                </button>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
