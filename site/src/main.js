const SCREENS = {
  downloads: {
    src: "/screenshots/downloads.png",
    alt: "Photon unified downloads ledger with live telemetry console",
  },
  add: {
    src: "/screenshots/add.png",
    alt: "Photon Add Download dialog with disk pre-flight and yt-dlp media probing",
  },
  queues: {
    src: "/screenshots/queues.png",
    alt: "Photon Queue Manager with live schedule status and speed presets",
  },
  settings: {
    src: "/screenshots/settings.png",
    alt: "Photon instant auto-save Settings with Bandwidth Yield and toggle switches",
  },
};

const INSTALL_CMDS = {
  arch: "git clone https://github.com/imalharr/photon-dm.git && cd photon-dm/packaging/arch && makepkg -si",
  source:
    "git clone https://github.com/imalharr/photon-dm.git && cd photon-dm/photon-app && npm ci && npm run build && cd .. && cargo build --release -p photon-app --features tauri/custom-protocol",
};

const stage = document.getElementById("showcase-stage");
const img = document.getElementById("showcase-img");
const tabs = document.querySelectorAll(".tab-btn");

tabs.forEach((btn) => {
  btn.addEventListener("click", () => {
    const key = btn.dataset.screen;
    const screen = SCREENS[key];
    if (!screen || !img || !stage) return;

    tabs.forEach((t) => {
      t.classList.toggle("active", t === btn);
      t.setAttribute("aria-selected", t === btn ? "true" : "false");
    });

    stage.classList.remove("sweeping");
    void stage.offsetWidth;
    stage.classList.add("sweeping");

    setTimeout(() => {
      img.src = screen.src;
      img.alt = screen.alt;
    }, 150);

    setTimeout(() => {
      stage.classList.remove("sweeping");
    }, 400);
  });
});

const installTabs = document.querySelectorAll(".install-tab");
const installCode = document.getElementById("install-code");
const copyBtn = document.getElementById("copy-install-btn");

installTabs.forEach((btn) => {
  btn.addEventListener("click", () => {
    const key = btn.dataset.install;
    if (!installCode || !INSTALL_CMDS[key]) return;
    installTabs.forEach((t) => t.classList.toggle("active", t === btn));
    installCode.textContent = INSTALL_CMDS[key];
  });
});

if (copyBtn && installCode) {
  copyBtn.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(installCode.textContent || "");
      copyBtn.textContent = "Copied";
      setTimeout(() => {
        copyBtn.textContent = "Copy";
      }, 1600);
    } catch {
      copyBtn.textContent = "Failed";
    }
  });
}
