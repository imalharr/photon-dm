# Testing the Photon Browser Extension

This guide covers building the extension and native host, installing the native messaging manifests, and loading the unpacked extension in Chrome-family browsers and Firefox.

## Identifiers

- Native messaging host name: `io.github.imalharr.photon`
- Deterministic Chrome extension ID: `pkpcmnhjddlikjkcncbkkbbmhnlfhfjc`
- Firefox Gecko add-on ID: `photon@imalharr.github.io`

## 1. Build the Native Host and Extension

From the repository root:

```bash
cargo build --release -p photon-host -p photon-app
cd extension
npm install
npm run build
npm run validate
```

This produces:

- `target/release/photon-host`
- `extension/dist/chrome/` (Chrome, Chromium, Brave, Vivaldi, Edge, Opera)
- `extension/dist/firefox/` (Firefox)

## 2. Install the Native Messaging Host

Run the install script manually (it writes to `~/.local/bin/photon-host` and the per-browser native messaging directories under `~/.config` and `~/.mozilla`):

```bash
./scripts/install-native-host.sh
```

To remove the host binary and all manifests later:

```bash
./scripts/uninstall-native-host.sh
```

Note on sandboxed browsers: browsers installed via Flatpak or Snap run inside a filesystem/process sandbox and cannot execute native messaging host binaries installed in `~/.local/bin`. Use a native Arch/CachyOS package (for example `firefox`, `chromium`, `google-chrome`, or `brave-bin`) for native messaging support.

## 3. Load Unpacked in Chrome / Chromium / Brave / Vivaldi / Edge / Opera

1. Open `chrome://extensions` (or `brave://extensions`, `edge://extensions`, `vivaldi://extensions`).
2. Enable **Developer mode** in the top-right corner.
3. Click **Load unpacked**.
4. Select `extension/dist/chrome` inside your `photon-dm` repository.
5. Verify that the loaded extension shows ID `pkpcmnhjddlikjkcncbkkbbmhnlfhfjc`.
6. Click the Photon toolbar icon. The popup should show either **Connected to Photon** (if `photon-app` is running) or **Host ready, app stopped** (if `photon-app` is not running yet).

## 4. Load as Temporary Add-on in Firefox

1. Open `about:debugging#/runtime/this-firefox`.
2. Click **Load Temporary Add-on...**.
3. Select `extension/dist/firefox/manifest.json`.
4. Verify that the extension loads with ID `photon@imalharr.github.io`.
5. Click the Photon toolbar icon to confirm the native host connection status.

## 5. Manual Verification Checklist

- **Automatic interception**: click a download link larger than 2 MiB (for example a Linux ISO or `.tar.xz` archive). Photon should receive the download (launching `photon-app` automatically if it was closed) and cancel/erase the browser's own download.
- **Minimum size rule**: click a small file (< 2 MiB). The browser should download it normally.
- **Alt bypass**: hold `Alt` while clicking a large download link. The browser should download it normally.
- **Context menu (single link)**: right-click any link and choose **Download with Photon**.
- **Context menu (selection)**: highlight a list of links on a page, right-click the selection, and choose **Download all links with Photon**.
- **Fallback when host is missing**: run `./scripts/uninstall-native-host.sh`, then click a download link. The browser's own download must continue normally without being cancelled or lost.
- **Options page**: click **Options** in the popup, change minimum size or excluded domains, save, reload the page, and verify persistence.

## Regenerating the Chrome Extension Key Pair

The Chrome manifest includes only the public RSA key (`"key"`) so the extension ID stays stable across unpacked reloads. Private keys are excluded from git (`.gitignore` ignores `*.pem` and `extension/*.key`).

If you need to generate a new key pair and compute its extension ID:

```bash
openssl genrsa -out extension/private.pem 2048
python3 -c '
import subprocess, hashlib, base64
pub_der = subprocess.check_output(["openssl", "rsa", "-in", "extension/private.pem", "-pubout", "-outform", "DER"])
print("Public key:", base64.b64encode(pub_der).decode("ascii"))
digest = hashlib.sha256(pub_der).digest()[:16]
ext_id = "".join(chr(ord("a") + (b >> 4)) + chr(ord("a") + (b & 0x0f)) for b in digest)
print("Extension ID:", ext_id)
'
```

Then update `CHROME_PUBLIC_KEY` and `CHROME_EXTENSION_ID` in `extension/scripts/build.mjs`, `extension/scripts/validate-manifests.mjs`, `extension/src/shared/constants.ts`, and `scripts/install-native-host.sh`, and keep `extension/private.pem` out of version control.
