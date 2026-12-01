# Contributing to Photon

Contributions, bug reports, and packaging improvements are welcome.

## Prerequisites

- Stable Rust toolchain (`rustc`, `cargo`, `rustfmt`, `clippy`)
- Node.js 22+ and `npm`
- Linux desktop build dependencies for `photon-app`:
  - Arch / CachyOS: `webkit2gtk-4.1`, `gtk3`, `libayatana-appindicator`, `librsvg`
  - Debian / Ubuntu: `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `patchelf`, `pkg-config`, `build-essential`

## Architectural Rules

Keep these crate boundaries intact:

- `crates/photon-engine` stays UI-free and database-free.
- `crates/photon-core` depends on `photon-engine`.
- `photon-app` and `crates/photon-host` depend on `photon-core` (or its IPC protocol), never on each other.

See [docs/architecture.md](docs/architecture.md) for the full diagram.

## Running Checks Locally

Build the frontend first so `tauri-build` finds `photon-app/dist`:

```bash
cd photon-app
npm ci
npm run lint
npx tsc --noEmit
npm test
npm run build
cd ..
```

Run the browser extension checks:

```bash
cd extension
npm ci
npm run lint
npx tsc --noEmit
npm test
npm run build
npm run validate
cd ..
```

Run the Rust workspace checks:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If you modify `assets/icons/photon.svg`, regenerate all PNG sizes with:

```bash
./scripts/export-icons.sh
```

If you modify `packaging/linux/io.github.imalharr.Photon.metainfo.xml`, validate it with:

```bash
appstreamcli validate --no-net packaging/linux/io.github.imalharr.Photon.metainfo.xml
```

## Style Guidelines

- Write plain, specific, human-readable commit messages, comments, and documentation.
- Do not leave `unwrap()`, `todo!()`, `unimplemented!()`, `TODO`, or `FIXME` in non-test code.
- Keep pull requests focused on one logical change and include tests for new behavior or bug fixes.
