# Security Policy

## Cookie and Credential Handling

- By default, cookies and authentication headers passed to a download (for example from the browser extension) are stored only in memory using `DownloadOptions::ephemeral_headers`.
- Ephemeral headers are never written to `.part.photon` resume sidecar files and are never persisted to the SQLite database unless the user explicitly enables `keep_cookies_for_resume` in Settings.
- When a download that required cookies is resumed after a restart with `keep_cookies_for_resume` disabled (the default), and the server responds with `401` or `403`, Photon transitions the download to `AuthRequired` so the user can supply fresh cookies via `supply_cookies` instead of silently failing or leaking credentials to disk.
- `photon-host` redacts cookie values before writing any diagnostic entries to `$XDG_STATE_HOME/photon/photon-host.log` and never writes logs to stdout.

## Local IPC Socket Permissions

- `photon-core` listens on a local Unix domain socket at `$XDG_RUNTIME_DIR/photon.sock` (or `/tmp/photon-<uid>.sock` when `XDG_RUNTIME_DIR` is unset).
- Photon does not open any TCP or UDP listening ports.
- On creation, the socket permissions are restricted to `0600` (owner read/write only) so other local users on the same machine cannot connect to the IPC server or inject downloads.
- Before binding, Photon checks whether an existing socket file is live (`Ping`) and only unlinks stale sockets left behind by a crashed process.

## No Telemetry Statement

Photon collects no telemetry, analytics, crash reports, or usage metrics, and does not perform automatic update checks.

This statement was verified before tagging `v0.1.0` by grepping all source files under `crates/`, `photon-app/src/`, `photon-app/src-tauri/src/`, and `extension/src/` for HTTP clients, raw sockets, `fetch(`, `XMLHttpRequest`, and `WebSocket`:

- The only outbound network requests in the entire repository are made by `crates/photon-engine` (`src/probe.rs` and `src/segment.rs`) using `reqwest` with `rustls-tls`, strictly to download URLs explicitly supplied by the user (following up to 10 HTTP redirects).
- The React frontend uses a strict Tauri Content Security Policy (`default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:`) and makes no external network calls.
- The Firefox extension manifest declares `data_collection_permissions.required: ["none"]`.

## Reporting a Vulnerability

If you discover a security issue in Photon, please avoid posting exploit details in a public issue before a fix is available. Open a private security advisory on GitHub at https://github.com/imalharr/photon-dm/security/advisories/new or contact the maintainer through GitHub (`@imalharr`).
