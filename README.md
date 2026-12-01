# Photon

Photon is an open-source, MIT-licensed download manager for Linux, built in Rust and targeting CachyOS / Arch on Wayland + Hyprland.

Current status: **Phase 6: browser extension (Chrome + Firefox MV3) and native messaging host (`photon-host`)**

## Architecture

This repository is a Cargo workspace:

- `crates/photon-engine`: pure Rust download engine library (Tokio + reqwest with rustls). Handles probing, range splitting, dynamic work-stealing, slow-connection handling, adaptive per-host connection limits (`host_limits.json`), global/queue/per-download token-bucket speed limits, preallocated positional writes, per-segment retries, crash-safe `.part.photon` sidecar checkpointing, `If-Range` resume validation, progress reporting, and pause/cancel control.
- `crates/photon-core`: core state and orchestration library. Manages SQLite persistence (`~/.local/share/photon/photon.db`) with versioned migrations, queues with concurrency limits and speed caps, weekly per-queue schedules, post-completion actions, category routing by file extension and MIME type, SHA-256/SHA-1/MD5 checksum verification, startup crash recovery, opt-in cookie persistence, and a local Unix-socket JSON-lines IPC server (see [docs/ipc.md](docs/ipc.md)).
- `crates/photon-cli`: command-line frontend for running, resuming, and inspecting downloads, managing learned host limits, and testing `photon-core` queues and state in embedded mode.
- `photon-app/`: Tauri 2 + React + TypeScript desktop app (`photon-app` crate in `photon-app/src-tauri/`). Wraps `photon-core::Manager` over Tauri commands and 10 Hz batched events, with a virtualized sortable/resizable table, per-segment map and live speed graph detail panel, multi-URL Add Download dialog with probing, Queue Manager, Settings screen, system tray, desktop notifications, drag-and-drop URL/file import, and single-instance IPC forwarding.
- `crates/photon-host`: browser native messaging host binary (`io.github.imalharr.photon`). Reads 4-byte little-endian length-prefixed JSON frames on stdin, replies on stdout, logs to `$XDG_STATE_HOME/photon/photon-host.log` (never stdout), forwards `add` requests to the `photon-core` IPC socket, and launches `photon-app` on demand if it is not running.
- `extension/`: shared TypeScript + esbuild MV3 browser extension building `extension/dist/chrome` (service worker, deterministic Chrome extension ID `pkpcmnhjddlikjkcncbkkbbmhnlfhfjc`) and `extension/dist/firefox` (`background.scripts`, Gecko ID `photon@imalharr.github.io`). Supports size/extension/domain rules, Alt-click bypass, cookie forwarding, safe fallback when the host is unavailable, link and selection context menus, popup status/toggle, and options page.

## Building

Requires a recent stable Rust toolchain (`rustc`, `cargo`). Building `photon-app` also requires Node.js/npm, `webkit2gtk-4.1`, `gtk3`, and `libayatana-appindicator`.

```bash
cd photon-app && npm install && npm run build && cd ..
cargo build --release
```

Run the desktop app:

```bash
./target/release/photon-app
```

On Wayland/Hyprland, `photon-app` starts natively without extra environment variables on current `webkit2gtk-4.1`. If you encounter a blank window on a specific GPU/driver combination, launch with `WEBKIT_DISABLE_COMPOSITING_MODE=1 ./target/release/photon-app`.

Run a download with the CLI:

```bash
cargo run --release -p photon-cli -- <URL> -o ~/Downloads -c 8
```

CLI options:

```text
photon <URL> [-o DIR] [-c CONNECTIONS] [-l RATE] [--header "K: V"]...
photon resume <PART_FILE> [-c CONNECTIONS] [-l RATE] [--header "K: V"]...
photon inspect <PART_FILE>
photon limits [--clear HOST | --clear-all]
photon add <URL> [--dir DIR] [--queue QUEUE] [--filename NAME] [--checksum SPEC] [--priority N] [--wait] [--db PATH]
photon list [--queue QUEUE] [--status STATUS] [--db PATH]
photon queue <list | create | update | delete | schedule> ...
```

Running `photon <URL>` automatically resumes if a matching `.part` file and `.part.photon` sidecar exist in the output directory.

## Browser Integration

Build the native host and both extension targets:

```bash
cargo build --release -p photon-host
cd extension && npm install && npm run build && npm run validate && cd ..
```

Install the native messaging host (`~/.local/bin/photon-host`) and per-browser manifests (Chrome, Chromium, Brave, Vivaldi, Edge, Opera, and Firefox):

```bash
./scripts/install-native-host.sh
```

Remove them at any time with `./scripts/uninstall-native-host.sh`. See [docs/extension-testing.md](docs/extension-testing.md) for loading the unpacked extension in Chrome-family browsers and as a temporary add-on in Firefox.

**Flatpak / Snap limitation**: browsers packaged as Flatpak or Snap run inside a sandbox and cannot launch native messaging host binaries installed in `~/.local/bin`. Use a native Linux package (for example Arch/CachyOS `firefox`, `chromium`, `google-chrome`, or `brave-bin`) for browser integration.

## Testing

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
cd photon-app && npm run lint && npx tsc --noEmit && npm test && npm run build
cd extension && npm run lint && npx tsc --noEmit && npm test && npm run build && npm run validate
```

## Benchmarks

### Local throttled test server (`cargo bench -p photon-engine --bench connections`)

Measured in release mode against an in-process HTTP server serving a 16 MiB payload with each connection throttled to 1.00 MiB/s (`min_segment_size = 256 KiB`). All four runs verified byte-identical SHA-256 hashes.

| Connections | Elapsed | Average speed | Speedup |
| ----------- | ------- | ------------- | ------- |
| 1           | 16.00s  | 1.00 MiB/s    | 1.00x   |
| 4           | 4.00s   | 4.00 MiB/s    | 4.00x   |
| 16          | 1.00s   | 15.96 MiB/s   | 15.97x  |
| 32          | 0.51s   | 31.49 MiB/s   | 31.50x  |

### Real-world internet run (rough)

Measured on a single home connection on CachyOS Linux using the release build (`target/release/photon`) against `https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.12.tar.xz` (141.06 MiB / 147,906,904 bytes). Both runs produced identical SHA-256 hashes (`b1a2562be56e42afb3f8489d4c2a7ac472ac23098f1ef1c1e40da601f54625eb`).

| Connections | Elapsed | Average speed |
| ----------- | ------- | ------------- |
| `-c 1`      | 23.20s  | 6.08 MiB/s    |
| `-c 16`     | 12.16s  | 11.60 MiB/s   |

Caveat: internet numbers depend on the network, route, and time of day. Opening more connections helps most when a server throttles per-connection bandwidth; hosts that cap concurrent connections per IP will automatically trigger Photon's adaptive host limiter.

## Roadmap

1. **Phase 1: Engine + CLI** (done) - Core multi-connection HTTP(S) engine, probing, positional file writes, retry with backoff, pause/cancel, and a CLI for verification.
2. **Phase 2: Crash-Safe Resume** (done) - Versioned `.part.photon` sidecar persistence, atomic fsync checkpointing, `If-Range` validation, corruption/truncation safety, and CLI `resume`/`inspect` commands.
3. **Phase 3: Work-Stealing + Adaptive Connections** (done) - Dynamic work-stealing with atomic bounds, slow-connection stealing, adaptive per-host connection limits persisted to XDG data dir, global and per-download token-bucket speed limiters with live `set_speed_limit`, and local throttled benchmarks.
4. **Phase 4: Core Daemon + Queue + Scheduler** (done) - `photon-core` with SQLite state and versioned migrations, queues with concurrency/speed caps and priority/manual ordering, weekly scheduler, categories, checksum verification, crash recovery, opt-in cookie persistence, local Unix-socket IPC (`docs/ipc.md`), and embedded CLI subcommands (`add`, `list`, `queue`).
5. **Phase 5: Desktop UI** (done) - Tauri 2 + React/TypeScript desktop app (`photon-app`) tuned for Wayland + Hyprland.
6. **Phase 6: Browser Integration** (done) - Native messaging host (`photon-host`), MV3 extensions for Chrome and Firefox (`extension/`), install/uninstall scripts, and testing guide (`docs/extension-testing.md`).
7. **Phase 7: Packaging + Polish** - AUR PKGBUILD, systemd user service integration, and release automation.

## License

MIT. See [LICENSE](LICENSE).
