import { getBrowserApi } from "../shared/browserApi.js";

function notifyAltClick(): void {
  try {
    const api = getBrowserApi();
    void api
      .sendRuntimeMessage({ type: "alt_click", timestamp: Date.now() })
      .catch(() => {
        // Ignore transient disconnect while background worker is restarting.
      });
  } catch {
    // Ignore outside extension context.
  }
}

document.addEventListener(
  "mousedown",
  (event: MouseEvent) => {
    if (event.altKey) {
      notifyAltClick();
    }
  },
  true,
);

document.addEventListener(
  "click",
  (event: MouseEvent) => {
    if (event.altKey) {
      notifyAltClick();
    }
  },
  true,
);
