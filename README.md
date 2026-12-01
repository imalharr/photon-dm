# Photon

Photon is an open-source, MIT-licensed download manager for Linux, built in Rust and targeting CachyOS / Arch on Wayland + Hyprland.

Current status: **Phase 2: crash-safe resume**

## Architecture

This repository is a Cargo workspace:

- `crates/photon-engine`: pure Rust download engine library (Tokio + reqwest with rustls). Handles probing, range splitting, preallocated positional writes, per-segment retries, crash-safe `.part.photon` sidecar checkpointing, `If-Range` resume validation, progress reporting, and pause/cancel control.
- `crates/photon-cli`: command-line frontend for running, resuming, and inspecting downloads.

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
photon resume <PART_FILE> [-c CONNECTIONS] [--header "K: V"]...
photon inspect <PART_FILE>
```

Running `photon <URL>` automatically resumes if a matching `.part` file and `.part.photon` sidecar exist in the output directory.

## Testing

```bash
cargo test --workspace
cargo clippy --workspace -- -D warnings
cargo fmt --check
```

## Benchmarks (rough)

Measured on a single home connection on CachyOS Linux using the release build (`target/release/photon`) against `https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.12.tar.xz` (141.06 MiB / 147,906,904 bytes). Both runs produced identical SHA-256 hashes (`b1a2562be56e42afb3f8489d4c2a7ac472ac23098f1ef1c1e40da601f54625eb`).

| Connections | Elapsed | Average speed |
| ----------- | ------- | ------------- |
| `-c 1`      | 23.20s  | 6.08 MiB/s    |
| `-c 16`     | 12.16s  | 11.60 MiB/s   |

Caveat: these numbers are specific to my network, route, and time of day. Opening 16 connections is not always faster: servers that do not throttle per-connection bandwidth will see little gain, and some hosts (for example `proof.ovh.net` during testing) cap concurrent connections per IP and drop excess streams.

## Roadmap

1. **Phase 1: Engine + CLI** (done) - Core multi-connection HTTP(S) engine, probing, positional file writes, retry with backoff, pause/cancel, and a CLI for verification.
2. **Phase 2: Crash-Safe Resume** (done) - Versioned `.part.photon` sidecar persistence, atomic fsync checkpointing, `If-Range` validation, corruption/truncation safety, and CLI `resume`/`inspect` commands.
3. **Phase 3: Dynamic Work-Stealing + Bandwidth Limits + Checksums** - Dynamic tail splitting, token-bucket speed limiting, and SHA-256/SHA-512/MD5 verification.
4. **Phase 4: Core Daemon + Queue + Scheduler** - `photon-core` with SQLite state, queues, concurrency limits, scheduler, and local IPC server.
5. **Phase 5: Desktop UI** - Tauri 2 + React/TypeScript desktop app (`photon-app`) tuned for Wayland + Hyprland.
6. **Phase 6: Browser Integration** - Native messaging host (`photon-host`) and MV3 extensions for Chrome and Firefox.
7. **Phase 7: Packaging + Polish** - AUR PKGBUILD, systemd user service integration, and release automation.

## License

MIT. See [LICENSE](LICENSE).
