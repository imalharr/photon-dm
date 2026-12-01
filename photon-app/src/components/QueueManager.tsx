import { useEffect, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { api } from "../api/tauri";
import { useAppStore } from "../store/useAppStore";
import type { PostAction, QueueRecord } from "../types";
import { formatMinutesToHHMM, parseHHMMToMinutes } from "../utils/format";

const DAYS: { bit: number; label: string }[] = [
  { bit: 1 << 0, label: "Mon" },
  { bit: 1 << 1, label: "Tue" },
  { bit: 1 << 2, label: "Wed" },
  { bit: 1 << 3, label: "Thu" },
  { bit: 1 << 4, label: "Fri" },
  { bit: 1 << 5, label: "Sat" },
  { bit: 1 << 6, label: "Sun" },
];

export function QueueManager() {
  const queues = useAppStore((s) => s.queues);
  const refreshAll = useAppStore((s) => s.refreshAll);

  const [selectedId, setSelectedId] = useState<string>(queues[0]?.id ?? "default");
  const [newName, setNewName] = useState("");
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const selected: QueueRecord | undefined =
    queues.find((q) => q.id === selectedId) ?? queues[0];

  const [name, setName] = useState("");
  const [maxConcurrent, setMaxConcurrent] = useState(3);
  const [speedKib, setSpeedKib] = useState(0);
  const [postType, setPostType] = useState<PostAction["type"]>("none");
  const [postCommand, setPostCommand] = useState("");

  const [schedEnabled, setSchedEnabled] = useState(false);
  const [daysMask, setDaysMask] = useState(0b0111_1111);
  const [startTime, setStartTime] = useState("23:00");
  const [stopTime, setStopTime] = useState("06:00");

  const selectedQueueId = selected?.id;

  useEffect(() => {
    const current = useAppStore
      .getState()
      .queues.find((q) => q.id === selectedQueueId);
    if (!current) return;
    setSelectedId(current.id);
    setName(current.name);
    setMaxConcurrent(current.max_concurrent);
    setSpeedKib(Math.round(current.speed_limit / 1024));
    setPostType(current.post_action.type);
    setPostCommand(
      current.post_action.type === "run_command" ? current.post_action.command : "",
    );

    if (current.schedule) {
      setSchedEnabled(current.schedule.enabled);
      setDaysMask(current.schedule.days_mask);
      setStartTime(formatMinutesToHHMM(current.schedule.start_minute));
      setStopTime(formatMinutesToHHMM(current.schedule.stop_minute));
    } else {
      setSchedEnabled(false);
      setDaysMask(0b0111_1111);
      setStartTime("23:00");
      setStopTime("06:00");
    }
  }, [selectedQueueId]);

  const buildPostAction = (): PostAction => {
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
  };

  const handleCreate = async () => {
    const trimmed = newName.trim();
    if (!trimmed) return;
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      const created = await api.createQueue({
        name: trimmed,
        max_concurrent: 3,
        speed_limit: 0,
        post_action: { type: "none" },
      });
      setNewName("");
      await refreshAll();
      setSelectedId(created.id);
      setStatusMsg(`Created queue "${created.name}".`);
    } catch (err) {
      setErrorMsg(String(err));
    }
  };

  const handleSaveQueue = async () => {
    if (!selected) return;
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      const safeConcurrent = Number.isFinite(maxConcurrent)
        ? Math.max(1, Math.min(32, Math.floor(maxConcurrent)))
        : selected.max_concurrent;
      const safeSpeed = Number.isFinite(speedKib)
        ? Math.max(0, Math.round(speedKib * 1024))
        : selected.speed_limit;
      await api.updateQueue({
        id: selected.id,
        name: selected.is_default ? undefined : name.trim(),
        max_concurrent: safeConcurrent,
        speed_limit: safeSpeed,
        post_action: buildPostAction(),
      });
      if (schedEnabled) {
        await api.setQueueSchedule({
          queue_id: selected.id,
          enabled: true,
          days_mask: daysMask,
          start_minute: parseHHMMToMinutes(startTime),
          stop_minute: parseHHMMToMinutes(stopTime),
        });
      } else if (selected.schedule) {
        await api.clearQueueSchedule(selected.id);
      }
      await refreshAll();
      setStatusMsg("Queue settings saved.");
    } catch (err) {
      setErrorMsg(String(err));
    }
  };

  const handleDelete = async () => {
    if (!selected || selected.is_default) return;
    setErrorMsg(null);
    setStatusMsg(null);
    try {
      await api.deleteQueue(selected.id);
      await refreshAll();
      setSelectedId("default");
      setStatusMsg(`Deleted queue "${selected.name}".`);
    } catch (err) {
      setErrorMsg(String(err));
    }
  };

  const toggleDay = (bit: number) => {
    setDaysMask((prev) => prev ^ bit);
  };

  return (
    <div className="page-view">
      <div className="page-header">
        <h1>Queue Manager</h1>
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
            style={{
              padding: "4px 8px",
              background: "var(--bg-input)",
              border: "1px solid var(--border-subtle)",
              borderRadius: "var(--radius-sm)",
            }}
          />
          <button
            type="button"
            className="btn btn-primary"
            disabled={!newName.trim()}
            onClick={() => void handleCreate()}
          >
            <Plus size={14} aria-hidden="true" />
            Create Queue
          </button>
        </div>
      </div>

      {errorMsg && <div className="detail-error">{errorMsg}</div>}
      {statusMsg && (
        <div style={{ color: "var(--status-ok)", fontSize: 12 }}>{statusMsg}</div>
      )}

      <div className="queue-split">
        <div className="queue-list" role="listbox" aria-label="Queues">
          {queues.map((q) => (
            <button
              key={q.id}
              type="button"
              role="option"
              aria-selected={selected?.id === q.id}
              className={`queue-list-item ${selected?.id === q.id ? "active" : ""}`}
              onClick={() => setSelectedId(q.id)}
            >
              <span>{q.name}</span>
              <span className="sidebar-count">
                {q.max_concurrent} max
              </span>
            </button>
          ))}
        </div>

        {selected && (
          <div className="queue-editor">
            <div className="form-row">
              <div className="form-field">
                <label htmlFor="q-name">Queue name</label>
                <input
                  id="q-name"
                  type="text"
                  disabled={selected.is_default}
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
              </div>

              <div className="form-field">
                <label htmlFor="q-conc">Max concurrent downloads</label>
                <input
                  id="q-conc"
                  type="number"
                  min={1}
                  max={32}
                  value={maxConcurrent}
                  onChange={(e) => setMaxConcurrent(Number(e.target.value))}
                />
              </div>
            </div>

            <div className="form-row">
              <div className="form-field">
                <label htmlFor="q-speed">Speed cap (KiB/s, 0 = unlimited)</label>
                <input
                  id="q-speed"
                  type="number"
                  min={0}
                  value={speedKib}
                  onChange={(e) => setSpeedKib(Number(e.target.value))}
                />
              </div>

              <div className="form-field">
                <label htmlFor="q-post">When queue finishes</label>
                <select
                  id="q-post"
                  value={postType}
                  onChange={(e) => setPostType(e.target.value as PostAction["type"])}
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
                  onChange={(e) => setPostCommand(e.target.value)}
                />
              </div>
            )}

            <div className="form-field">
              <label className="checkbox-row">
                <input
                  type="checkbox"
                  checked={schedEnabled}
                  onChange={(e) => setSchedEnabled(e.target.checked)}
                />
                <span>Enable weekly schedule window</span>
              </label>
            </div>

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
                          onClick={() => toggleDay(d.bit)}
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
                      onChange={(e) => setStartTime(e.target.value)}
                    />
                  </div>
                  <div className="form-field">
                    <label htmlFor="q-stop">Stop time</label>
                    <input
                      id="q-stop"
                      type="time"
                      value={stopTime}
                      onChange={(e) => setStopTime(e.target.value)}
                    />
                  </div>
                </div>
              </>
            )}

            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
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

              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void handleSaveQueue()}
              >
                Save Queue
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
