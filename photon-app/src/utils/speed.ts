import type { SpeedUnit } from "../types";

const KIB = 1024;
const MIB = 1024 * 1024;

export interface SpeedInputState {
  value: number;
  unit: SpeedUnit;
}

export function inferSpeedInput(bytesPerSec: number): SpeedInputState {
  if (!Number.isFinite(bytesPerSec) || bytesPerSec <= 0) {
    return { value: 0, unit: "kib" };
  }
  if (bytesPerSec <= MIB || bytesPerSec % MIB !== 0) {
    return { value: Math.max(0, Math.round(bytesPerSec / KIB)), unit: "kib" };
  }
  return { value: bytesPerSec / MIB, unit: "mib" };
}

export function speedInputToBps(
  value: number,
  unit: SpeedUnit,
  minBps = 0,
): number {
  const multiplier = unit === "mib" ? MIB : KIB;
  if (!Number.isFinite(value)) {
    return minBps;
  }
  return Math.max(minBps, Math.round(value * multiplier));
}

export function convertSpeedUnit(
  value: number,
  from: SpeedUnit,
  to: SpeedUnit,
): number {
  if (from === to) return value;
  if (!Number.isFinite(value) || value <= 0) return 0;
  if (from === "kib" && to === "mib") {
    return Number((value / 1024).toFixed(2));
  }
  return Math.round(value * 1024);
}

export const CAP_SPEED_PRESETS = [
  { label: "Unlimited", bps: 0 },
  { label: "512 KiB/s", bps: 512 * KIB },
  { label: "2 MiB/s", bps: 2 * MIB },
  { label: "5 MiB/s", bps: 5 * MIB },
  { label: "10 MiB/s", bps: 10 * MIB },
  { label: "25 MiB/s", bps: 25 * MIB },
] as const;

export const YIELD_SPEED_PRESETS = [
  { label: "256 KiB/s", bps: 256 * KIB },
  { label: "512 KiB/s", bps: 512 * KIB },
  { label: "1 MiB/s", bps: MIB },
  { label: "2 MiB/s", bps: 2 * MIB },
  { label: "5 MiB/s", bps: 5 * MIB },
] as const;
