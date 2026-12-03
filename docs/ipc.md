# Photon Local IPC Protocol

`photon-core` exposes a local Unix domain socket server so the desktop app, CLI, and browser native messaging host can coordinate with a single running core instance.

## Transport and Socket Location

- Transport: Unix stream socket (`AF_UNIX`, `SOCK_STREAM`).
- Default path: `$XDG_RUNTIME_DIR/photon.sock`.
- Fallback path (when `XDG_RUNTIME_DIR` is unset or empty): `/tmp/photon-<uid>.sock`, where `<uid>` is the effective numeric user ID from `geteuid()`.
- Permissions: the server binds the socket inside a private `0700` staging directory, sets mode `0600` (owner read/write only), and atomically renames it into place so the socket is never exposed with looser permissions. Existing non-socket files at the target path are rejected rather than unlinked.
- Framing: UTF-8 JSON-lines (one JSON object terminated by `\n` per request and per response). Maximum line length is 1 MiB (`1048576` bytes). Multiple request/response exchanges may occur over a single connection.

## Single-Instance Detection and Stale Socket Cleanup

When a Photon instance starts:

1. If the socket file already exists, it connects and sends a `ping` request with a 2-second timeout.
2. If a live instance responds with `{"ok": true, ...}`, the new launch does not bind the socket. Instead, it forwards its requests (such as `add_download` or `focus`) over the existing socket and exits.
3. If connecting fails or times out, the existing socket file is treated as stale, unlinked, and replaced by a fresh `0600` listener.

## Request Messages

Every request object is tagged with `"type"`.

### `ping`

Checks server liveness and protocol version.

```json
{"type":"ping"}
```

Response:

```json
{"ok":true,"version":1,"message":"pong"}
```

### `add_download`

Queues a new download in the running core instance. Only `"url"` is required; all other fields are optional.

```json
{
  "type": "add_download",
  "url": "https://example.com/file.iso",
  "referrer": "https://example.com/downloads",
  "cookies": "session=abc123",
  "headers": [["X-Custom", "value"]],
  "filename_hint": "file.iso",
  "size_hint": 104857600,
  "user_agent": "Mozilla/5.0 ...",
  "dir": "/home/user/Downloads/Disk Images",
  "queue_id": "default",
  "checksum": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "mime_type": "application/x-iso9660-image",
  "ytdlp_format": "bestvideo+bestaudio/best"
}
```

If `"ytdlp_format"` is provided, the download is routed through the configured external `yt-dlp` binary with that `-f` format selector.

Response on success:

```json
{"ok":true,"id":"550e8400-e29b-41d4-a716-446655440000","message":"queued"}
```

Cookie handling:
- `cookies` is attached only to HTTP requests for that specific download.
- `cookies` is never written to logs or `.part.photon` sidecar files.
- `cookies` is persisted to SQLite only when the user enables `keep_cookies_for_resume` in settings. Otherwise it is kept in memory for the current session only.

### `status`

Queries active, queued, and seeding download counts, aggregate download speed, and external `yt-dlp` availability. Never triggers UI focus or launches the desktop application.

```json
{"type":"status"}
```

Response:

```json
{"ok":true,"active_count":2,"queued_count":1,"seeding_count":0,"total_speed_bps":1048576,"ytdlp_available":true}
```

### `focus`

Signals the running desktop application to bring its main window to the foreground (broadcast internally as `CoreEvent::FocusRequested`).

```json
{"type":"focus"}
```

Response:

```json
{"ok":true,"message":"focus_requested"}
```

## Response Format

Every response is a single JSON object containing `"ok": true` or `"ok": false`:

```json
{"ok":true,"id":"...","version":1,"message":"..."}
```

Error response:

```json
{"ok":false,"error":"invalid URL 'not-a-url': relative URL without a base"}
```

Optional fields (`id`, `version`, `message`, `error`, `active_count`, `queued_count`, `seeding_count`, `total_speed_bps`, `ytdlp_available`) are omitted when not applicable.
