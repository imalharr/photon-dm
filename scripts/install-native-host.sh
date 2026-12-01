#!/usr/bin/env bash
set -euo pipefail

HOST_NAME="io.github.imalharr.photon"
CHROME_EXT_ID="pkpcmnhjddlikjkcncbkkbbmhnlfhfjc"
FIREFOX_GECKO_ID="photon@imalharr.github.io"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

INSTALL_BIN_DIR="${HOME}/.local/bin"
INSTALL_BIN_PATH="${INSTALL_BIN_DIR}/photon-host"

SOURCE_BIN=""
if [[ "${1:-}" == "--binary" && -n "${2:-}" ]]; then
  SOURCE_BIN="$2"
elif [[ -x "${REPO_ROOT}/target/release/photon-host" ]]; then
  SOURCE_BIN="${REPO_ROOT}/target/release/photon-host"
elif [[ -x "${REPO_ROOT}/target/debug/photon-host" ]]; then
  SOURCE_BIN="${REPO_ROOT}/target/debug/photon-host"
else
  echo "Error: photon-host binary not found." >&2
  echo "Build it first with: cargo build --release -p photon-host" >&2
  echo "Or pass an explicit path: $0 --binary /path/to/photon-host" >&2
  exit 1
fi

if [[ ! -f "${SOURCE_BIN}" ]]; then
  echo "Error: specified binary does not exist: ${SOURCE_BIN}" >&2
  exit 1
fi

mkdir -p "${INSTALL_BIN_DIR}"
install -m 0755 "${SOURCE_BIN}" "${INSTALL_BIN_PATH}"
echo "Installed host binary: ${INSTALL_BIN_PATH} (from ${SOURCE_BIN})"

CHROME_DIRS=(
  "${HOME}/.config/google-chrome/NativeMessagingHosts"
  "${HOME}/.config/chromium/NativeMessagingHosts"
  "${HOME}/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts"
  "${HOME}/.config/vivaldi/NativeMessagingHosts"
  "${HOME}/.config/microsoft-edge/NativeMessagingHosts"
  "${HOME}/.config/opera/NativeMessagingHosts"
)

write_chrome_manifest() {
  local target_dir="$1"
  local manifest_path="${target_dir}/${HOST_NAME}.json"
  mkdir -p "${target_dir}"
  cat > "${manifest_path}" <<EOF
{
  "name": "${HOST_NAME}",
  "description": "Photon download manager native messaging host",
  "path": "${INSTALL_BIN_PATH}",
  "type": "stdio",
  "allowed_origins": [
    "chrome-extension://${CHROME_EXT_ID}/"
  ]
}
EOF
  chmod 0644 "${manifest_path}"
  echo "Wrote Chrome-family manifest: ${manifest_path}"
}

for dir in "${CHROME_DIRS[@]}"; do
  write_chrome_manifest "${dir}"
done

FIREFOX_DIR="${HOME}/.mozilla/native-messaging-hosts"
FIREFOX_MANIFEST="${FIREFOX_DIR}/${HOST_NAME}.json"
mkdir -p "${FIREFOX_DIR}"
cat > "${FIREFOX_MANIFEST}" <<EOF
{
  "name": "${HOST_NAME}",
  "description": "Photon download manager native messaging host",
  "path": "${INSTALL_BIN_PATH}",
  "type": "stdio",
  "allowed_extensions": [
    "${FIREFOX_GECKO_ID}"
  ]
}
EOF
chmod 0644 "${FIREFOX_MANIFEST}"
echo "Wrote Firefox manifest: ${FIREFOX_MANIFEST}"

echo "Done. Restart your browser if it was already open."
