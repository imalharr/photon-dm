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
  "linux-pkg":
    "https://github.com/imalharr/photon-dm/releases/latest  # Download .AppImage, .deb, or .rpm for Linux x86_64",
  windows:
    "https://github.com/imalharr/photon-dm/releases/latest  # Download Photon NSIS (.exe) or MSI (.msi) installer",
  source:
    "# Deps (Arch): sudo pacman -S webkit2gtk-4.1 openssl base-devel nodejs npm rust\ngit clone https://github.com/imalharr/photon-dm.git && cd photon-dm/photon-app && npm ci && npm run build && cd .. && cargo build --release -p photon-app --features tauri/custom-protocol",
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

// Interactive Auto-Yield demo
const yieldBtn = document.getElementById("demo-yield-btn");
const yieldSpeed = document.getElementById("demo-yield-speed");
const yieldBadge = document.getElementById("demo-yield-badge");
const yieldBar = document.getElementById("demo-yield-bar");
const yieldCaption = document.getElementById("demo-yield-caption");
let yieldActive = false;

if (yieldBtn && yieldSpeed && yieldBadge && yieldBar && yieldCaption) {
  yieldBtn.addEventListener("click", () => {
    yieldActive = !yieldActive;
    yieldBtn.textContent = yieldActive
      ? "Exit game (cs2)"
      : "Simulate game launch (cs2)";
    yieldSpeed.textContent = yieldActive ? "2.0 MiB/s" : "94.2 MiB/s";
    yieldBadge.textContent = yieldActive
      ? "YIELD ACTIVE · PING 14ms"
      : "FULL SPEED · PING 14ms";
    yieldBadge.className = `demo-badge ${yieldActive ? "warn" : ""}`;
    yieldBar.style.transform = yieldActive ? "scaleX(0.06)" : "scaleX(0.94)";
    yieldBar.classList.toggle("warn", yieldActive);
    yieldCaption.textContent = yieldActive
      ? "cs2 detected — ephemeral 2.0 MiB/s cap applied. Your saved speed limit is untouched and restores automatically when you exit."
      : "Running uncapped. Launch a game or voice call and Photon throttles automatically without overwriting your saved cap.";
  });
}

// Interactive 1-Click Stream demo
const streamBtn = document.getElementById("demo-stream-btn");
const streamStatus = document.getElementById("demo-stream-status");
const streamBadge = document.getElementById("demo-stream-badge");
const streamPieces = document.getElementById("demo-stream-pieces");
const streamCaption = document.getElementById("demo-stream-caption");
let streaming = false;
let streamInterval = null;
let bufferedCount = 4;

function renderPieces() {
  if (!streamPieces) return;
  streamPieces.innerHTML = "";
  for (let i = 0; i < 20; i++) {
    const el = document.createElement("div");
    el.className = `demo-piece ${i < bufferedCount ? "done" : i === bufferedCount && streaming ? "head" : ""}`;
    streamPieces.appendChild(el);
  }
}
renderPieces();

if (streamBtn && streamStatus && streamBadge && streamCaption) {
  streamBtn.addEventListener("click", () => {
    streaming = !streaming;
    if (streaming) {
      streamBtn.textContent = "Stop stream";
      streamBadge.textContent = "STREAMING · 127.0.0.1";
      streamBadge.className = "demo-badge ok";
      streamCaption.textContent =
        "Sequential piece priority active — mpv is playing directly from Photon's local HTTP Range stream while the swarm finishes.";
      streamInterval = setInterval(() => {
        bufferedCount = bufferedCount >= 20 ? 5 : bufferedCount + 1;
        streamStatus.textContent = `48 peers · ${Math.round((bufferedCount / 20) * 100)}%`;
        renderPieces();
      }, 320);
    } else {
      if (streamInterval) clearInterval(streamInterval);
      streamBtn.textContent = "Stream in mpv";
      streamBadge.textContent = "READY";
      streamBadge.className = "demo-badge";
      streamCaption.textContent =
        "Prioritizes sequential pieces over a loopback HTTP Range server so video torrents play in mpv or VLC before finishing.";
      renderPieces();
    }
  });
}
