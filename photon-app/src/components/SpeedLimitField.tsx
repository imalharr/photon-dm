import { useEffect, useRef, useState } from "react";
import type { SpeedUnit } from "../types";
import { formatSpeed } from "../utils/format";
import {
  convertSpeedUnit,
  inferSpeedInput,
  speedInputToBps,
} from "../utils/speed";

export interface SpeedLimitFieldProps {
  id: string;
  label: string;
  unitAriaLabel: string;
  bytesPerSec: number;
  unit: SpeedUnit;
  value: number;
  minBps?: number;
  disabled?: boolean;
  presets: readonly { label: string; bps: number }[];
  onValueChange: (nextValue: number, nextBps: number) => void;
  onUnitChange: (nextUnit: SpeedUnit, nextValue: number) => void;
  onPresetSelect: (nextValue: number, nextUnit: SpeedUnit, nextBps: number) => void;
  onBlur?: () => void;
}

export function SpeedLimitField({
  id,
  label,
  unitAriaLabel,
  bytesPerSec,
  unit,
  value,
  minBps = 0,
  disabled = false,
  presets,
  onValueChange,
  onUnitChange,
  onPresetSelect,
  onBlur,
}: SpeedLimitFieldProps) {
  const [draftText, setDraftText] = useState<string>(() => String(value));
  const isFocusedRef = useRef(false);

  useEffect(() => {
    if (!isFocusedRef.current) {
      setDraftText(String(value));
    }
  }, [value, unit]);

  const hintText = bytesPerSec <= 0 ? "Unlimited" : formatSpeed(bytesPerSec);
  const inputMin = unit === "kib" ? Math.ceil(minBps / 1024) : 0;

  const handleInputChange = (raw: string) => {
    setDraftText(raw);
    const trimmed = raw.trim();
    if (trimmed === "") {
      onValueChange(0, speedInputToBps(0, unit, minBps));
      return;
    }
    const parsed = Number(trimmed);
    if (!Number.isFinite(parsed)) {
      return;
    }
    onValueChange(parsed, speedInputToBps(parsed, unit, minBps));
  };

  const handleInputBlur = () => {
    isFocusedRef.current = false;
    const trimmed = draftText.trim();
    const parsed = Number(trimmed);
    const hasValidNumber = trimmed !== "" && Number.isFinite(parsed);
    const clampedBps = hasValidNumber
      ? speedInputToBps(parsed, unit, minBps)
      : minBps;

    const rawBps = hasValidNumber ? speedInputToBps(parsed, unit, 0) : -1;
    const wasClamped = !hasValidNumber || parsed < 0 || rawBps < minBps;

    let clampedDisplay: number;
    if (!wasClamped) {
      clampedDisplay = parsed;
    } else if (clampedBps <= 0) {
      clampedDisplay = 0;
    } else if (unit === "mib") {
      clampedDisplay = Math.ceil((clampedBps / (1024 * 1024)) * 100) / 100;
    } else {
      clampedDisplay = Math.ceil(clampedBps / 1024);
    }

    setDraftText(String(clampedDisplay));
    if (clampedDisplay !== value || clampedBps !== bytesPerSec) {
      onValueChange(clampedDisplay, clampedBps);
    }
    onBlur?.();
  };

  const handleUnitChange = (nextUnit: SpeedUnit) => {
    const parsed = Number(draftText.trim());
    const currentValue =
      draftText.trim() !== "" && Number.isFinite(parsed) ? parsed : value;
    const converted = convertSpeedUnit(currentValue, unit, nextUnit);
    setDraftText(String(converted));
    onUnitChange(nextUnit, converted);
  };

  const handlePresetClick = (bps: number) => {
    const inferred = inferSpeedInput(bps);
    setDraftText(String(inferred.value));
    onPresetSelect(inferred.value, inferred.unit, bps);
  };

  return (
    <div className="speed-field">
      <div className="speed-field-head">
        <label htmlFor={id}>{label}</label>
        <span className="speed-field-hint">{hintText}</span>
      </div>

      <div className="speed-input-group">
        <input
          id={id}
          type="number"
          min={inputMin}
          step={unit === "mib" ? "any" : 1}
          disabled={disabled}
          value={draftText}
          onFocus={() => {
            isFocusedRef.current = true;
          }}
          onChange={(e) => handleInputChange(e.target.value)}
          onBlur={handleInputBlur}
        />
        <select
          className="speed-unit-select"
          aria-label={unitAriaLabel}
          disabled={disabled}
          value={unit}
          onChange={(e) => handleUnitChange(e.target.value as SpeedUnit)}
        >
          <option value="kib">KiB/s</option>
          <option value="mib">MiB/s</option>
        </select>
      </div>

      {presets.length > 0 && (
        <div className="speed-presets">
          {presets.map((preset) => {
            const isActive = bytesPerSec === preset.bps;
            return (
              <button
                key={preset.label}
                type="button"
                disabled={disabled}
                className={`speed-preset-btn ${isActive ? "active" : ""}`}
                onClick={() => handlePresetClick(preset.bps)}
              >
                {preset.label}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
