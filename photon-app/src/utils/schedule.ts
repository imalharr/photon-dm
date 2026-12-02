import type { QueueSchedule } from "../types";

export type QueueScheduleBadgeState = "always" | "active" | "inactive";

export interface QueueScheduleStatus {
  state: QueueScheduleBadgeState;
  label: string;
}

export function evaluateScheduleStatus(
  schedule: Pick<
    QueueSchedule,
    "enabled" | "days_mask" | "start_minute" | "stop_minute"
  > | null,
  now: Date = new Date(),
): QueueScheduleStatus {
  if (!schedule || !schedule.enabled) {
    return { state: "always", label: "Always active" };
  }
  if (schedule.days_mask === 0) {
    return { state: "inactive", label: "Outside window" };
  }

  // JS getDay(): 0 = Sun .. 6 = Sat. Core bitmask: Mon = bit 0 .. Sun = bit 6.
  const todayIdx = (now.getDay() + 6) % 7;
  const yesterdayIdx = (todayIdx + 6) % 7;
  const todayBit = 1 << todayIdx;
  const yesterdayBit = 1 << yesterdayIdx;
  const minute = now.getHours() * 60 + now.getMinutes();

  let active = false;
  if (schedule.start_minute === schedule.stop_minute) {
    active = (schedule.days_mask & todayBit) !== 0;
  } else if (schedule.start_minute < schedule.stop_minute) {
    active =
      (schedule.days_mask & todayBit) !== 0 &&
      minute >= schedule.start_minute &&
      minute < schedule.stop_minute;
  } else {
    const inTonight =
      (schedule.days_mask & todayBit) !== 0 && minute >= schedule.start_minute;
    const inPrevOvernight =
      (schedule.days_mask & yesterdayBit) !== 0 && minute < schedule.stop_minute;
    active = inTonight || inPrevOvernight;
  }

  return active
    ? { state: "active", label: "Schedule active" }
    : { state: "inactive", label: "Outside window" };
}
