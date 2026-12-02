import { createElement } from "react";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SpeedLimitField } from "../components/SpeedLimitField";
import { ToastStack } from "../components/ToastStack";
import { ToggleSwitch } from "../components/ToggleSwitch";
import { useAppStore } from "../store/useAppStore";
import type { DownloadRecord, DownloadState, QueueRecord } from "../types";
import {
  formatFilterLabel,
  isDefaultFilter,
  matchesFilter,
  matchesStatusBucket,
} from "../utils/filters";
import { evaluateScheduleStatus } from "../utils/schedule";
import {
  CAP_SPEED_PRESETS,
  convertSpeedUnit,
  inferSpeedInput,
  speedInputToBps,
} from "../utils/speed";

function makeDownload(overrides: Partial<DownloadRecord> = {}): DownloadRecord {
  return {
    id: "dl-1",
    url: "https://example.com/archive.zip",
    final_url: null,
    filename: "archive.zip",
    dir: "/home/user/Downloads",
    size: 1024,
    bytes_done: 512,
    status: "downloading",
    error: null,
    created_at: 1700000000,
    finished_at: null,
    queue_id: "q1",
    category: "archives",
    referrer: null,
    had_cookies: false,
    headers: [],
    user_agent: null,
    checksum_expected: null,
    checksum_actual: null,
    priority: 0,
    position: 0,
    file_missing: false,
    ...overrides,
  };
}

function makeQueue(overrides: Partial<QueueRecord> = {}): QueueRecord {
  return {
    id: "q1",
    name: "Night",
    max_concurrent: 2,
    speed_limit: 0,
    post_action: { type: "none" },
    is_default: false,
    created_at: 1,
    schedule: null,
    ...overrides,
  };
}

describe("filters utilities", () => {
  const allStatuses: DownloadState[] = [
    "queued",
    "probing",
    "downloading",
    "paused",
    "completed",
    "verified",
    "checksum_mismatch",
    "cancelled",
    "failed",
    "auth_required",
  ];

  it("matchesStatusBucket partitions all download states accurately", () => {
    for (const status of allStatuses) {
      expect(matchesStatusBucket(makeDownload({ status }), "all")).toBe(true);
    }

    expect(
      allStatuses.filter((status) =>
        matchesStatusBucket(makeDownload({ status }), "downloading"),
      ),
    ).toEqual(["probing", "downloading"]);

    expect(
      allStatuses.filter((status) =>
        matchesStatusBucket(makeDownload({ status }), "queued"),
      ),
    ).toEqual(["queued", "paused"]);

    expect(
      allStatuses.filter((status) =>
        matchesStatusBucket(makeDownload({ status }), "completed"),
      ),
    ).toEqual(["completed", "verified"]);

    expect(
      allStatuses.filter((status) =>
        matchesStatusBucket(makeDownload({ status }), "failed"),
      ),
    ).toEqual(["checksum_mismatch", "cancelled", "failed", "auth_required"]);
  });

  it("matchesFilter handles status, queue, and category filters", () => {
    const dl = makeDownload({ status: "paused", queue_id: "q-night", category: "video" });

    expect(matchesFilter(dl, { kind: "status", value: "queued" })).toBe(true);
    expect(matchesFilter(dl, { kind: "status", value: "downloading" })).toBe(false);
    expect(matchesFilter(dl, { kind: "queue", queueId: "q-night" })).toBe(true);
    expect(matchesFilter(dl, { kind: "queue", queueId: "q-other" })).toBe(false);
    expect(matchesFilter(dl, { kind: "category", category: "video" })).toBe(true);
    expect(matchesFilter(dl, { kind: "category", category: "audio" })).toBe(false);
  });

  it("isDefaultFilter only returns true for status: all", () => {
    expect(isDefaultFilter({ kind: "status", value: "all" })).toBe(true);
    expect(isDefaultFilter({ kind: "status", value: "downloading" })).toBe(false);
    expect(isDefaultFilter({ kind: "queue", queueId: "q1" })).toBe(false);
    expect(isDefaultFilter({ kind: "category", category: "video" })).toBe(false);
  });

  it("formatFilterLabel formats status, queue (with fallback), and category", () => {
    const queues = [makeQueue({ id: "q1", name: "Night" })];

    expect(formatFilterLabel({ kind: "status", value: "all" }, queues)).toBe(
      "All downloads",
    );
    expect(formatFilterLabel({ kind: "status", value: "downloading" }, queues)).toBe(
      "Downloading",
    );
    expect(formatFilterLabel({ kind: "status", value: "queued" }, queues)).toBe("Queued");
    expect(formatFilterLabel({ kind: "status", value: "completed" }, queues)).toBe(
      "Completed",
    );
    expect(formatFilterLabel({ kind: "status", value: "failed" }, queues)).toBe("Failed");

    expect(formatFilterLabel({ kind: "queue", queueId: "q1" }, queues)).toBe(
      "Queue: Night",
    );
    expect(formatFilterLabel({ kind: "queue", queueId: "missing" }, queues)).toBe(
      "Queue: Unknown",
    );
    expect(formatFilterLabel({ kind: "category", category: "disk_images" }, queues)).toBe(
      "Category: Disk Images",
    );
  });
});

describe("speed utilities", () => {
  it("inferSpeedInput follows test-compatibility rules for 0, 1 MiB, 2 MiB, and non-multiples", () => {
    expect(inferSpeedInput(0)).toEqual({ value: 0, unit: "kib" });
    expect(inferSpeedInput(-500)).toEqual({ value: 0, unit: "kib" });
    expect(inferSpeedInput(Number.NaN)).toEqual({ value: 0, unit: "kib" });
    expect(inferSpeedInput(512 * 1024)).toEqual({ value: 512, unit: "kib" });
    expect(inferSpeedInput(1024 * 1024)).toEqual({ value: 1024, unit: "kib" });
    expect(inferSpeedInput(2 * 1024 * 1024)).toEqual({ value: 2, unit: "mib" });
    expect(inferSpeedInput(5 * 1024 * 1024)).toEqual({ value: 5, unit: "mib" });
    expect(inferSpeedInput(1536 * 1024)).toEqual({ value: 1536, unit: "kib" });
  });

  it("speedInputToBps converts units, clamps minBps, and handles NaN/Infinity", () => {
    expect(speedInputToBps(500, "kib")).toBe(500 * 1024);
    expect(speedInputToBps(2.5, "mib")).toBe(2.5 * 1024 * 1024);
    expect(speedInputToBps(16, "kib", 64 * 1024)).toBe(64 * 1024);
    expect(speedInputToBps(0, "kib", 64 * 1024)).toBe(64 * 1024);
    expect(speedInputToBps(Number.NaN, "kib", 64 * 1024)).toBe(64 * 1024);
    expect(speedInputToBps(Number.POSITIVE_INFINITY, "mib", 1024)).toBe(1024);
  });

  it("convertSpeedUnit converts cleanly between KiB/s and MiB/s", () => {
    expect(convertSpeedUnit(512, "kib", "kib")).toBe(512);
    expect(convertSpeedUnit(2048, "kib", "mib")).toBe(2);
    expect(convertSpeedUnit(1536, "kib", "mib")).toBe(1.5);
    expect(convertSpeedUnit(100, "kib", "mib")).toBe(0.1);
    expect(convertSpeedUnit(2, "mib", "kib")).toBe(2048);
    expect(convertSpeedUnit(1.5, "mib", "kib")).toBe(1536);
    expect(convertSpeedUnit(0, "kib", "mib")).toBe(0);
    expect(convertSpeedUnit(-10, "mib", "kib")).toBe(0);
  });
});

describe("schedule utilities", () => {
  // Helper: 2026-12-07 is a Monday (local time) -> Mon=bit 0 .. Sun=bit 6.
  function localDate(weekdayOffsetFromMon: number, hour: number, minute: number): Date {
    return new Date(2026, 11, 7 + weekdayOffsetFromMon, hour, minute, 0, 0);
  }

  it("returns always when schedule is null or disabled", () => {
    expect(evaluateScheduleStatus(null)).toEqual({
      state: "always",
      label: "Always active",
    });
    expect(
      evaluateScheduleStatus({
        enabled: false,
        days_mask: 0,
        start_minute: 60,
        stop_minute: 120,
      }),
    ).toEqual({
      state: "always",
      label: "Always active",
    });
  });

  it("returns inactive when enabled with empty days_mask", () => {
    expect(
      evaluateScheduleStatus(
        {
          enabled: true,
          days_mask: 0,
          start_minute: 0,
          stop_minute: 0,
        },
        localDate(0, 12, 0),
      ),
    ).toEqual({
      state: "inactive",
      label: "Outside window",
    });
  });

  it("handles start === stop as 24h on enabled weekdays (Mon=bit 0 .. Sun=bit 6)", () => {
    // Only Monday (bit 0) and Sunday (bit 6) enabled
    const mask = (1 << 0) | (1 << 6);
    const schedule = {
      enabled: true,
      days_mask: mask,
      start_minute: 540,
      stop_minute: 540,
    };

    expect(evaluateScheduleStatus(schedule, localDate(0, 0, 0)).state).toBe("active");
    expect(evaluateScheduleStatus(schedule, localDate(0, 23, 59)).state).toBe("active");
    expect(evaluateScheduleStatus(schedule, localDate(1, 12, 0)).state).toBe("inactive");
    expect(evaluateScheduleStatus(schedule, localDate(6, 18, 30)).state).toBe("active");
  });

  it("handles same-day [start, stop) windows accurately", () => {
    const tuesdayBit = 1 << 1;
    const schedule = {
      enabled: true,
      days_mask: tuesdayBit,
      start_minute: 9 * 60, // 09:00
      stop_minute: 17 * 60, // 17:00
    };

    expect(evaluateScheduleStatus(schedule, localDate(1, 8, 59)).state).toBe("inactive");
    expect(evaluateScheduleStatus(schedule, localDate(1, 9, 0)).state).toBe("active");
    expect(evaluateScheduleStatus(schedule, localDate(1, 16, 59)).state).toBe("active");
    expect(evaluateScheduleStatus(schedule, localDate(1, 17, 0)).state).toBe("inactive");
    expect(evaluateScheduleStatus(schedule, localDate(2, 12, 0)).state).toBe("inactive");
  });

  it("handles overnight start > stop across midnight on todayBit and yesterdayBit", () => {
    // Sunday night 22:00 -> Monday morning 06:00 (only Sunday bit 6 enabled)
    const sundayBit = 1 << 6;
    const schedule = {
      enabled: true,
      days_mask: sundayBit,
      start_minute: 22 * 60,
      stop_minute: 6 * 60,
    };

    // Sunday 21:59 -> inactive
    expect(evaluateScheduleStatus(schedule, localDate(6, 21, 59)).state).toBe("inactive");
    // Sunday 22:00 -> active via todayBit
    expect(evaluateScheduleStatus(schedule, localDate(6, 22, 0)).state).toBe("active");
    // Monday 05:59 -> active via yesterdayBit (Sunday)
    expect(evaluateScheduleStatus(schedule, localDate(0, 5, 59)).state).toBe("active");
    // Monday 06:00 -> inactive (stop_minute is exclusive)
    expect(evaluateScheduleStatus(schedule, localDate(0, 6, 0)).state).toBe("inactive");
    // Monday 23:00 -> inactive because Monday bit is not enabled
    expect(evaluateScheduleStatus(schedule, localDate(0, 23, 0)).state).toBe("inactive");
  });
});

describe("ToggleSwitch", () => {
  it("renders accessible switch and toggles via click and keyboard", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();

    const { rerender } = render(
      createElement(ToggleSwitch, {
        id: "watch-clip",
        label: "Watch clipboard",
        checked: false,
        indented: true,
        onChange,
      }),
    );

    const control = screen.getByLabelText("Watch clipboard");
    expect(control).toHaveAttribute("role", "switch");
    expect(control).toHaveAttribute("aria-checked", "false");
    expect(control.closest("label")).toHaveClass("toggle-row", "indented");

    await user.click(control);
    expect(onChange).toHaveBeenCalledWith(true);

    rerender(
      createElement(ToggleSwitch, {
        id: "watch-clip",
        label: "Watch clipboard",
        checked: true,
        onChange,
      }),
    );
    expect(control).toHaveAttribute("aria-checked", "true");
    expect(control).toHaveClass("toggle-switch", "on");

    control.focus();
    await user.keyboard(" ");
    expect(onChange).toHaveBeenLastCalledWith(false);
  });

  it("does not fire onChange when disabled", async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();

    render(
      createElement(ToggleSwitch, {
        id: "disabled-toggle",
        label: "Locked setting",
        checked: false,
        disabled: true,
        onChange,
      }),
    );

    const control = screen.getByRole("switch", { name: "Locked setting" });
    expect(control).toBeDisabled();
    expect(control.closest("label")).toHaveClass("toggle-row", "disabled");

    await user.click(control);
    expect(onChange).not.toHaveBeenCalled();
  });
});

describe("SpeedLimitField", () => {
  it("keeps raw draft un-clamped mid-typing when clearing and typing 512 with minBps=64 KiB", async () => {
    const user = userEvent.setup();
    const onValueChange = vi.fn();
    const onUnitChange = vi.fn();
    const onPresetSelect = vi.fn();
    const onBlur = vi.fn();

    render(
      createElement(SpeedLimitField, {
        id: "yield-cap",
        label: "Yield speed cap",
        unitAriaLabel: "Speed unit for yield cap",
        bytesPerSec: 1024 * 1024,
        unit: "kib",
        value: 1024,
        minBps: 64 * 1024,
        presets: CAP_SPEED_PRESETS,
        onValueChange,
        onUnitChange,
        onPresetSelect,
        onBlur,
      }),
    );

    const input = screen.getByLabelText("Yield speed cap") as HTMLInputElement;
    expect(input).toHaveValue(1024);

    await user.clear(input);
    // Clearing emits clamped bps (64 KiB/s) but keeps the input visually empty for typing
    expect(input.value).toBe("");
    expect(onValueChange).toHaveBeenLastCalledWith(0, 64 * 1024);

    await user.type(input, "512");
    expect(input.value).toBe("512");
    expect(onValueChange).toHaveBeenLastCalledWith(512, 512 * 1024);

    fireEvent.blur(input);
    expect(onBlur).toHaveBeenCalledTimes(1);
  });

  it("supports unit switching, preset clicks, and distinct unitAriaLabel", async () => {
    const user = userEvent.setup();
    const onValueChange = vi.fn();
    const onUnitChange = vi.fn();
    const onPresetSelect = vi.fn();

    render(
      createElement(SpeedLimitField, {
        id: "global-cap",
        label: "Global speed limit",
        unitAriaLabel: "Speed unit for global limit",
        bytesPerSec: 2 * 1024 * 1024,
        unit: "mib",
        value: 2,
        presets: CAP_SPEED_PRESETS,
        onValueChange,
        onUnitChange,
        onPresetSelect,
      }),
    );

    expect(screen.getByLabelText("Global speed limit")).toHaveValue(2);
    expect(
      screen.getByText("2.00 MiB/s", { selector: ".speed-field-hint" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "2 MiB/s" })).toHaveClass("active");

    const unitSelect = screen.getByLabelText("Speed unit for global limit");
    await user.selectOptions(unitSelect, "kib");
    expect(onUnitChange).toHaveBeenCalledWith("kib", 2048);

    await user.click(screen.getByRole("button", { name: "5 MiB/s" }));
    expect(onPresetSelect).toHaveBeenCalledWith(5, "mib", 5 * 1024 * 1024);
  });
});

describe("ToastStack", () => {
  beforeEach(() => {
    useAppStore.setState({ toasts: [], errorBanner: null });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("auto-dismisses timed toasts with fake timers and keeps durationMs=0 sticky", () => {
    vi.useFakeTimers();

    render(createElement(ToastStack));
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();

    act(() => {
      useAppStore.getState().pushToast({ kind: "success", message: "Saved" });
      useAppStore.getState().pushToast({
        kind: "error",
        message: "Disk full",
        durationMs: 5500,
      });
      useAppStore.getState().pushToast({
        kind: "info",
        message: "Pinned notice",
        durationMs: 0,
      });
    });

    expect(screen.getByRole("alert")).toHaveTextContent("Disk full");
    expect(screen.getAllByRole("status")).toHaveLength(2);

    act(() => {
      vi.advanceTimersByTime(3199);
    });
    expect(screen.getByText("Saved")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByText("Saved")).toBeNull();
    expect(screen.getByText("Disk full")).toBeInTheDocument();
    expect(screen.getByText("Pinned notice")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(2300);
    });
    expect(screen.queryByText("Disk full")).toBeNull();
    expect(screen.getByText("Pinned notice")).toBeInTheDocument();
  });

  it("supports manual dismiss via close button", async () => {
    const user = userEvent.setup();
    render(createElement(ToastStack));

    act(() => {
      useAppStore.getState().pushToast({
        kind: "info",
        message: "Clipboard watched",
        durationMs: 0,
      });
    });

    expect(screen.getByText("Clipboard watched")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Dismiss notification" }));
    expect(screen.queryByText("Clipboard watched")).toBeNull();
    expect(useAppStore.getState().toasts).toEqual([]);
  });
});
