import type { ExtensionSettings } from "./types.js";

export const NATIVE_HOST_NAME = "io.github.imalharr.photon";

export const CHROME_EXTENSION_ID = "pkpcmnhjddlikjkcncbkkbbmhnlfhfjc";

export const CHROME_PUBLIC_KEY =
  "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAwFjdK3Ew/t0tI+37+AcEbAofeyZaT1kDJarWgRQfWToYq7il9Aa4FdcikdleUZh/Bu25H0XNP5mAqr4cm18wkykmt6Y1pxSAD0rfyX0SajNyeu1RVuG1+hQfUzAaz6e7m3uiVthIZYg+Aews6n7muBoEPJ5jCt36OlmiMo71vMBMpTBvmlLs5HaPFKLLXUsgFrwrVSJgNhI6tyP33J/Yt1tP2saQw3H4mg7SwMfA7s965/9kZDiGU61mrZhhA/mmurKRzYJqeX2u5y+TkkTHKaRyud5rSdcWGdGNaBkZBSSEkxviflO5xYT2BrXieWqYQWB9uGtGjLzQBLHtZYAfyQIDAQAB";

export const FIREFOX_GECKO_ID = "photon@imalharr.github.io";

export const STORAGE_KEY = "photon_extension_settings_v1";

export const ALT_BYPASS_SESSION_KEY = "photon_alt_click_timestamp";

export const DEFAULT_MIN_SIZE_BYTES = 2 * 1024 * 1024; // 2 MiB

export const ALT_BYPASS_WINDOW_MS = 3000;

export const BADGE_ALARM_NAME = "photon-badge-refresh";

export const BADGE_POLL_PERIOD_MINUTES = 0.5;

export const BADGE_BACKGROUND_COLOR = "#e5a93c";

export const DEFAULT_SETTINGS: ExtensionSettings = {
  enabled: true,
  minSizeBytes: DEFAULT_MIN_SIZE_BYTES,
  includedExtensions: [],
  excludedExtensions: ["html", "htm", "mhtml", "webp", "svg"],
  excludedDomains: [],
};
