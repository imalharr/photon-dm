import { getBrowserApi } from "../shared/browserApi.js";
import type { PopupStatus } from "../shared/types.js";

const enabledToggle = document.getElementById(
  "enabled-toggle",
) as HTMLInputElement;
const enabledLabel = document.getElementById("enabled-label") as HTMLSpanElement;
const statusDot = document.getElementById("status-dot") as HTMLSpanElement;
const statusTitle = document.getElementById("status-title") as HTMLSpanElement;
const statusDetail = document.getElementById(
  "status-detail",
) as HTMLParagraphElement;
const refreshBtn = document.getElementById("refresh-btn") as HTMLButtonElement;
const optionsBtn = document.getElementById("options-btn") as HTMLButtonElement;

function renderStatus(status: PopupStatus): void {
  enabledToggle.checked = status.enabled;
  enabledLabel.textContent = status.enabled ? "On" : "Off";

  statusDot.classList.remove("ok", "warn", "err");

  if (status.hostConnected && status.appRunning) {
    statusDot.classList.add("ok");
    statusTitle.textContent = "Connected to Photon";
    statusDetail.textContent = status.hostVersion
      ? `Native host v${status.hostVersion}. Desktop app is running.`
      : "Desktop app is running.";
  } else if (status.hostConnected) {
    statusDot.classList.add("warn");
    statusTitle.textContent = "Host ready, app stopped";
    statusDetail.textContent = status.hostVersion
      ? `Native host v${status.hostVersion}. Photon will launch on the next download.`
      : "Photon will launch automatically on the next download.";
  } else {
    statusDot.classList.add("err");
    statusTitle.textContent = "Native host unreachable";
    statusDetail.textContent =
      status.error ??
      "Run scripts/install-native-host.sh to connect this browser to Photon.";
  }
}

async function refresh(): Promise<void> {
  statusDot.classList.remove("ok", "warn", "err");
  statusTitle.textContent = "Checking host...";
  statusDetail.textContent = "Querying local native messaging host.";

  try {
    const api = getBrowserApi();
    const status = await api.sendRuntimeMessage<PopupStatus>({
      type: "get_status",
    });
    renderStatus(status);
  } catch (err) {
    renderStatus({
      enabled: enabledToggle.checked,
      hostConnected: false,
      appRunning: false,
      error: err instanceof Error ? err.message : "Failed to query background",
    });
  }
}

enabledToggle.addEventListener("change", () => {
  const api = getBrowserApi();
  void api
    .sendRuntimeMessage<PopupStatus>({
      type: "set_enabled",
      enabled: enabledToggle.checked,
    })
    .then(renderStatus)
    .catch(() => {
      void refresh();
    });
});

refreshBtn.addEventListener("click", () => {
  void refresh();
});

optionsBtn.addEventListener("click", () => {
  const api = getBrowserApi();
  void api.openOptionsPage();
});

void refresh();
