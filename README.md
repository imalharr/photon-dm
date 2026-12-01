# Photon

Photon is an open-source, MIT-licensed multi-connection HTTP(S) download manager for Linux, written in Rust and built for CachyOS / Arch on Wayland + Hyprland.

Current status: **v0.1.0 (Phases 1 to 7 complete)**

## Features

Implemented in `0.1.0`:

- **Multi-connection HTTP(S) engine (`photon-engine`)**: splits range-capable downloads across up to 32 parallel connections using Tokio and `reqwest` (`rustls-tls`, HTTP/2), with preallocated positional writes and per-segment retries with exponential backoff and `Retry-After` support.
- **Crash-safe resume**: writes versioned `.part.photon` JSON sidecars using `sync_data()` before advancing offsets and atomic temp-file renames, validates `ETag` and `Last-Modified` via `If-Range`, and recovers cleanly from missing, truncated, or corrupt sidecars.
- **Dynamic work-stealing and slow-connection takeover**: idle workers split the largest remaining active segment so fast connections do not wait on a single slow tail; segments falling below 25% of peer median speed are handed off automatically.
- **Adaptive per-host connection limits**: HTTP 429, HTTP 503, connection resets, and connection refusals step down concurrency per host without failing the download and persist learned limits in `$XDG_DATA_HOME/photon/host_limits.json`.
- **Speed limits**: token-bucket rate limiting globally, per queue, and per download, adjustable while downloads are running.
- **Queues, schedules, categories, and checksums (`photon-core`)**: SQLite-backed state (`~/.local/share/photon/photon.db`), per-queue concurrency and speed caps, priority and manual ordering, weekly active windows, post-completion actions (`none`, `run_command`, `notify`, `suspend`, `power_off` gated behind an opt-in setting), automatic folder routing by extension and MIME type, and streaming SHA-256 / SHA-1 / MD5 verification.
- **Desktop app (`photon-app`)**: Tauri 2 + React + TypeScript UI with dark, light, and system themes, virtualized sortable/resizable table, multi-select and context menus, per-segment progress map and live SVG speed graph, multi-URL Add Download dialog with live probing, Queue Manager, Settings screen, drag-and-drop URL/file import, system tray, desktop notifications, and single-instance Unix-socket IPC (`0600`).
- **Command-line tool (`photon-cli`)**: direct downloads, automatic resume, `resume`, `inspect`, `limits`, `add`, `list`, and `queue` subcommands.
- **Browser integration (`photon-host` + `extension/`)**: MV3 extension for Chrome-family browsers and Firefox with size/extension/domain rules, Alt-click bypass, cookie forwarding (in-memory by default), safe fallback when the host is unavailable, link and selection context menus, popup, and options page.
- **Zero telemetry**: makes no network requests other than user-supplied download URLs (see [SECURITY.md](SECURITY.md)).

## Screenshots

Screenshots are not included yet because `v0.1.0` was assembled in an unattended headless run where interactive window captures could not be taken. Real desktop screenshots will be added after manual visual review on Hyprland.

## Architecture

See [docs/architecture.md](docs/architecture.md) for the workspace crate diagram and [docs/ipc.md](docs/ipc.md) for the local Unix-socket IPC protocol specification.

## Installation

### Arch Linux / CachyOS (PKGBUILD)

An AUR-style `PKGBUILD` is provided in `packaging/arch/PKGBUILD`. It builds from the release tag tarball and installs `photon-app`, `photon-host`, the `photon` CLI, `photon.desktop`, hicolor icons, AppStream metainfo, and system-wide native messaging manifests for Chrome, Chromium, and Firefox.

```bash
cd packaging/arch
makepkg -si
```

### AppImage (and `.deb` on Debian / Ubuntu)

Draft release builds attach an `.AppImage`, a `.deb` package, a `photon-v0.1.0-linux-x86_64.tar.gz` archive (containing `photon`, `photon-host`, and helper scripts), and packaged browser extensions.

Make the AppImage executable and run it:

```bash
chmod +x Photon_*.AppImage
./Photon_*.AppImage
```

**AppImage browser integration note**: AppImages run from a mounted read-only filesystem image and cannot auto-register browser native messaging manifests at install time. To enable the browser extension with the AppImage, extract `photon-host` and `scripts/install-native-host.sh` from the CLI/host release tarball (or build `photon-host` from source) and run:

```bash
./scripts/install-native-host.sh --binary /path/to/photon-host
```

### Building from Source

Requires a recent stable Rust toolchain (`rustc`, `cargo`), Node.js 22+ / `npm`, and Linux desktop libraries (`webkit2gtk-4.1`, `gtk3`, `libayatana-appindicator`).

```bash
cd photon-app && npm ci && npm run build && cd ..
cargo build --release
```

Run the desktop app:

```bash
./target/release/photon-app
```

On Wayland/Hyprland, `photon-app` starts natively without extra environment variables on current `webkit2gtk-4.1`. If you hit a blank window on a specific GPU/driver combination, launch with `WEBKIT_DISABLE_COMPOSITING_MODE=1 ./target/release/photon-app`.

To build a local AppImage (or `.deb` on Debian/Ubuntu) with the Tauri bundler:

```bash
cd photon-app
NO_STRIP=true npx tauri build --bundles appimage
```

## CLI Usage

```text
photon <URL> [-o DIR] [-c CONNECTIONS] [-l RATE] [--header "K: V"]...
photon resume <PART_FILE> [-c CONNECTIONS] [-l RATE] [--header "K: V"]...
photon inspect <PART_FILE>
photon limits [--clear HOST | --clear-all]
photon add <URL> [--dir DIR] [--queue QUEUE] [--filename NAME] [--checksum SPEC] [--priority N] [--wait] [--db PATH]
photon list [--queue QUEUE] [--status STATUS] [--db PATH]
photon queue <list | create | update | delete | schedule> ...
```

Example:

```bash
cargo run --release -p photon-cli -- <URL> -o ~/Downloads -c 8
```

Running `photon <URL>` automatically resumes if a matching `.part` file and `.part.photon` sidecar exist in the output directory.

## Browser Extension Setup

Build the native host and both extension targets:

```bash
cargo build --release -p photon-host
cd extension && npm ci && npm run build && npm run validate && cd ..
```

Install the native messaging host (`~/.local/bin/photon-host`) and per-browser manifests (Chrome, Chromium, Brave, Vivaldi, Edge, Opera, and Firefox):

```bash
./scripts/install-native-host.sh
```

Remove them at any time with `./scripts/uninstall-native-host.sh`. See [docs/extension-testing.md](docs/extension-testing.md) for loading `extension/dist/chrome` unpacked in Chrome-family browsers and `extension/dist/firefox` as a temporary add-on in Firefox.

**Flatpak / Snap limitation**: browsers packaged as Flatpak or Snap run inside a sandbox and cannot launch native messaging host binaries installed in `~/.local/bin`. Use a native Linux package (for example Arch/CachyOS `firefox`, `chromium`, `google-chrome`, or `brave-bin`) for browser integration.

## Testing

```bash
cd photon-app && npm run lint && npx tsc --noEmit && npm test && npm run build && cd ..
cd extension && npm run lint && npx tsc --noEmit && npm test && npm run build && npm run validate && cd ..
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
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

Caveat: internet numbers depend on the network, route, and time of day. Opening more connections helps most when a server throttles per-connection bandwidth; hosts that cap concurrent connections per IP automatically trigger Photon's adaptive host limiter.

## Roadmap

### Completed (`v0.1.0`)

1. **Phase 1: Engine + CLI** (done) - Multi-connection HTTP(S) engine, probing, positional file writes, retry with backoff, pause/cancel, and CLI.
2. **Phase 2: Crash-Safe Resume** (done) - Versioned `.part.photon` sidecar persistence, atomic fsync checkpointing, `If-Range` validation, corruption/truncation safety, and CLI `resume`/`inspect`.
3. **Phase 3: Work-Stealing + Adaptive Connections** (done) - Dynamic work-stealing, slow-connection takeover, persisted adaptive per-host connection limits, global/per-download speed limiters, and local throttled benchmarks.
4. **Phase 4: Core + Queue + Scheduler + IPC** (done) - `photon-core` with SQLite migrations, queues, weekly schedules, categories, checksum verification, crash recovery, opt-in cookie persistence, and local Unix-socket IPC.
5. **Phase 5: Desktop UI** (done) - Tauri 2 + React/TypeScript desktop app (`photon-app`) tuned for Wayland + Hyprland.
6. **Phase 6: Browser Integration** (done) - Native messaging host (`photon-host`), Chrome and Firefox MV3 extensions, install/uninstall scripts, and testing guide.
7. **Phase 7: Packaging + Release Prep** (done) - Geometric icon and PNG export script, desktop entry and validated AppStream metainfo, Arch PKGBUILD, AppImage/`.deb` bundling, CI and draft release workflows, and release documentation.

### Future (planned, not built)

The following items are **planned, not built** in `0.1.0`:

- **BitTorrent support** (magnet links and `.torrent` files) - planned, not built.
- **Video downloads via `yt-dlp` integration** - planned, not built.
- **Site grabber / recursive page crawler** - planned, not built.
- **FTP / FTPS protocol support** - planned, not built.

## Documentation

- [Architecture](docs/architecture.md)
- [IPC Protocol](docs/ipc.md)
- [Browser Extension Testing](docs/extension-testing.md)
- [Contributing](CONTRIBUTING.md)
- [Security Policy](SECURITY.md)
- [Changelog](CHANGELOG.md)

## License

MIT. See [LICENSE](LICENSE).
