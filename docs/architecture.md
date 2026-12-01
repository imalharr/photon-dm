# Architecture

Photon is organized as a Rust Cargo workspace plus a TypeScript/React desktop frontend and a TypeScript MV3 browser extension.

## Component and Dependency Diagram

```text
+-----------------------------------------------------------------------+
|  Browser (Chrome / Chromium / Brave / Vivaldi / Edge / Opera / FF)    |
|  extension/ (MV3 TypeScript + esbuild)                                |
+-----------------------------------+-----------------------------------+
                                    |
                                    | Native Messaging stdio
                                    | (4-byte LE length-prefixed JSON)
                                    v
+---------------------------+       +-----------------------------------+
|  photon-cli               |       |  photon-host                      |
|  crates/photon-cli        |       |  crates/photon-host               |
|  (CLI + embedded core)    |       |  (spawns photon-app if stopped)   |
+-------------+-------------+       +-----------------+-----------------+
              |                                       |
              | Rust API                              | Unix socket IPC
              |                                       | ($XDG_RUNTIME_DIR/photon.sock)
              v                                       | JSON-lines, mode 0600
+---------------------------+                         v
|  photon-core              | <---------> +-----------------------------+
|  crates/photon-core       |   Rust API  |  photon-app                 |
|  - SQLite state (WAL)     |             |  photon-app/src-tauri       |
|  - Queues & scheduler     |             |  (Tauri 2 + React + TS UI)  |
|  - Categories & checksums |             +-----------------------------+
|  - IPC server & client    |
+-------------+-------------+
              |
              | Rust API
              v
+---------------------------+
|  photon-engine            |
|  crates/photon-engine     |
|  - Probing & range plan   |
|  - Work-stealing workers  |
|  - Adaptive host limits   |
|  - Token-bucket limiters  |
|  - .part.photon sidecars  |
+---------------------------+
```

## Fixed Architectural Boundaries

1. `photon-engine` is UI-free and database-free. It handles HTTP(S) probing, range planning, parallel segment downloads, dynamic work-stealing, slow-connection takeover, adaptive per-host connection limits, token-bucket speed limiting, and crash-safe `.part.photon` sidecar persistence.
2. `photon-core` depends on `photon-engine`. It owns SQLite persistence (`~/.local/share/photon/photon.db`), versioned schema migrations, queues, weekly schedules, post-completion actions, file categorization, checksum verification, startup recovery, opt-in cookie handling, and the local Unix-socket IPC server/client.
3. `photon-app` depends on `photon-core` and wraps `Manager` behind Tauri commands and a 10 Hz batched event bridge. It never touches `photon-engine` directly and never depends on `photon-host`.
4. `photon-host` depends only on `photon-core` IPC types and client helpers. It never depends on `photon-app`. If `photon-app` is not running when a browser hands off a download, `photon-host` launches `photon-app` as a detached process and waits up to 5 seconds for the IPC socket to appear.
5. `extension/` is a standalone TypeScript MV3 codebase targeting both Chrome-family browsers (service worker) and Firefox (`background.scripts`). It communicates only with `photon-host` through the browser native messaging API.

## IPC Protocol Summary

Local communication between `photon-host` (or a second `photon-app` invocation) and the running `photon-app` instance uses a Unix domain socket at `$XDG_RUNTIME_DIR/photon.sock` (falling back to `/tmp/photon-<uid>.sock`).

- Permissions: socket permissions are set to `0600` (owner read/write only).
- Framing: UTF-8 JSON lines (one JSON object per `\n`-terminated line), capped at 1 MiB per frame.
- Requests:
  - `Ping`: returns `{ "type": "Pong", "version": "<version>" }`.
  - `AddDownload`: forwards `url` and optional `referrer`, `cookies`, `headers`, `filename_hint`, `size_hint`, `user_agent`, `dir`, `queue_id`, `checksum`, and `mime_type`. Returns `{ "type": "DownloadAdded", "id": "<uuid>" }`.
  - `Focus`: brings the existing desktop window to the foreground. Returns `{ "type": "Focused" }`.
- Errors: returns `{ "type": "Error", "message": "<reason>" }`.

For complete wire schemas, stale-socket recovery rules, and examples, see [docs/ipc.md](ipc.md).
