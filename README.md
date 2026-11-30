# Photon

Photon is an open-source, MIT-licensed download manager for Linux, built in Rust and targeting CachyOS / Arch on Wayland + Hyprland.

Current status: **Phase 1: engine + CLI**

## Architecture

This repository is a Cargo workspace:

- `crates/photon-engine`: pure Rust download engine library (Tokio + reqwest with rustls). Handles probing, range splitting, preallocated positional writes, per-segment retries, progress reporting, and pause/cancel control.
- `crates/photon-cli`: command-line frontend for running and testing the engine.

## Building

Requires a recent stable Rust toolchain (`rustc`, `cargo`).

```bash
cargo build --release
```

Run a download with the CLI:

```bash
cargo run --release -p photon-cli -- <URL> -o ~/Downloads -c 8
```

CLI options:

```text
photon <URL> [-o DIR] [-c CONNECTIONS] [--header "K: V"]...
```

## Testing

```bash
cargo test --workspace
cargo clippy --workspace -- -D warnings
cargo fmt --check
```

## Roadmap

1. **Phase 1: Engine + CLI** (current) - Core multi-connection HTTP(S) engine, probing, positional file writes, retry with backoff, pause/cancel, and a CLI for verification.
2. **Phase 2: Persistence + Resume** - Crash-safe metadata persistence, resume across restarts, ETag/Last-Modified validation, and dynamic work-stealing.
3. **Phase 3: Queue + Scheduler** - Download queues, concurrency limits, bandwidth throttling, and categories.
4. **Phase 4: Desktop UI** - Tauri 2 + React/TypeScript desktop app (`photon-app`) tuned for Wayland + Hyprland.
5. **Phase 5: Browser Integration** - Native messaging host (`photon-host`) and MV3 extensions for Chrome and Firefox.
6. **Phase 6: Checksums + Post-processing** - Hash verification (SHA-256/MD5), archive inspection, and notifications.
7. **Phase 7: Packaging + Polish** - AUR PKGBUILD, systemd user service integration, and release automation.

## License

MIT. See [LICENSE](LICENSE).
