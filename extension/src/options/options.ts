import { DEFAULT_SETTINGS } from "../shared/constants.js";
import { parseListInput } from "../shared/rules.js";
import { loadSettings, saveSettings } from "../shared/storage.js";
import type { ExtensionSettings } from "../shared/types.js";

const BYTES_PER_MIB = 1024 * 1024;

const form = document.getElementById("options-form") as HTMLFormElement;
const enabledInput = document.getElementById("enabled") as HTMLInputElement;
const minSizeInput = document.getElementById("min-size-mib") as HTMLInputElement;
const includedExtInput = document.getElementById(
  "included-extensions",
) as HTMLInputElement;
const excludedExtInput = document.getElementById(
  "excluded-extensions",
) as HTMLInputElement;
const excludedDomainsInput = document.getElementById(
  "excluded-domains",
) as HTMLTextAreaElement;
const resetBtn = document.getElementById("reset-btn") as HTMLButtonElement;
const saveStatus = document.getElementById("save-status") as HTMLSpanElement;

function populateForm(settings: ExtensionSettings): void {
  enabledInput.checked = settings.enabled;
  const mib = settings.minSizeBytes / BYTES_PER_MIB;
  minSizeInput.value = Number.isInteger(mib) ? String(mib) : mib.toFixed(2);
  includedExtInput.value = settings.includedExtensions.join(", ");
  excludedExtInput.value = settings.excludedExtensions.join(", ");
  excludedDomainsInput.value = settings.excludedDomains.join("\n");
}

function readForm(): ExtensionSettings {
  const parsedMib = Number.parseFloat(minSizeInput.value);
  const minSizeBytes =
    Number.isFinite(parsedMib) && parsedMib >= 0
      ? Math.round(parsedMib * BYTES_PER_MIB)
      : DEFAULT_SETTINGS.minSizeBytes;

  return {
    enabled: enabledInput.checked,
    minSizeBytes,
    includedExtensions: parseListInput(includedExtInput.value),
    excludedExtensions: parseListInput(excludedExtInput.value),
    excludedDomains: parseListInput(excludedDomainsInput.value),
  };
}

let statusTimer: number | undefined;
function showStatus(text: string): void {
  saveStatus.textContent = text;
  if (statusTimer !== undefined) {
    window.clearTimeout(statusTimer);
  }
  statusTimer = window.setTimeout(() => {
    saveStatus.textContent = "";
  }, 2500);
}

form.addEventListener("submit", (event) => {
  event.preventDefault();
  void saveSettings(readForm()).then((saved) => {
    populateForm(saved);
    showStatus("Saved");
  });
});

resetBtn.addEventListener("click", () => {
  void saveSettings({ ...DEFAULT_SETTINGS }).then((saved) => {
    populateForm(saved);
    showStatus("Defaults restored");
  });
});

void loadSettings().then(populateForm);
