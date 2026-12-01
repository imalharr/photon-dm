import { getBrowserApi } from "./browserApi.js";
import { DEFAULT_SETTINGS, STORAGE_KEY } from "./constants.js";
import { normalizeDomain, normalizeExtension } from "./rules.js";
import type { ExtensionSettings } from "./types.js";

export function sanitizeSettings(
  raw: Partial<ExtensionSettings> | undefined,
): ExtensionSettings {
  if (!raw || typeof raw !== "object") {
    return { ...DEFAULT_SETTINGS };
  }

  const minSizeBytes =
    typeof raw.minSizeBytes === "number" &&
    Number.isFinite(raw.minSizeBytes) &&
    raw.minSizeBytes >= 0
      ? Math.floor(raw.minSizeBytes)
      : DEFAULT_SETTINGS.minSizeBytes;

  const includedExtensions = Array.isArray(raw.includedExtensions)
    ? Array.from(
        new Set(
          raw.includedExtensions
            .filter((v): v is string => typeof v === "string")
            .map(normalizeExtension)
            .filter((v) => v.length > 0),
        ),
      )
    : [...DEFAULT_SETTINGS.includedExtensions];

  const excludedExtensions = Array.isArray(raw.excludedExtensions)
    ? Array.from(
        new Set(
          raw.excludedExtensions
            .filter((v): v is string => typeof v === "string")
            .map(normalizeExtension)
            .filter((v) => v.length > 0),
        ),
      )
    : [...DEFAULT_SETTINGS.excludedExtensions];

  const excludedDomains = Array.isArray(raw.excludedDomains)
    ? Array.from(
        new Set(
          raw.excludedDomains
            .filter((v): v is string => typeof v === "string")
            .map(normalizeDomain)
            .filter((v) => v.length > 0),
        ),
      )
    : [...DEFAULT_SETTINGS.excludedDomains];

  return {
    enabled:
      typeof raw.enabled === "boolean" ? raw.enabled : DEFAULT_SETTINGS.enabled,
    minSizeBytes,
    includedExtensions,
    excludedExtensions,
    excludedDomains,
  };
}

export async function loadSettings(): Promise<ExtensionSettings> {
  const api = getBrowserApi();
  const stored = await api.storageGet(STORAGE_KEY);
  return sanitizeSettings(
    stored[STORAGE_KEY] as Partial<ExtensionSettings> | undefined,
  );
}

export async function saveSettings(
  settings: ExtensionSettings,
): Promise<ExtensionSettings> {
  const clean = sanitizeSettings(settings);
  const api = getBrowserApi();
  await api.storageSet({ [STORAGE_KEY]: clean });
  return clean;
}
