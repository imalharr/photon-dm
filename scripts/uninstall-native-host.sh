#!/usr/bin/env bash
set -euo pipefail

HOST_NAME="io.github.imalharr.photon"
INSTALL_BIN_PATH="${HOME}/.local/bin/photon-host"

MANIFEST_PATHS=(
  "${HOME}/.config/google-chrome/NativeMessagingHosts/${HOST_NAME}.json"
  "${HOME}/.config/chromium/NativeMessagingHosts/${HOST_NAME}.json"
  "${HOME}/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/${HOST_NAME}.json"
  "${HOME}/.config/vivaldi/NativeMessagingHosts/${HOST_NAME}.json"
  "${HOME}/.config/microsoft-edge/NativeMessagingHosts/${HOST_NAME}.json"
  "${HOME}/.config/opera/NativeMessagingHosts/${HOST_NAME}.json"
  "${HOME}/.mozilla/native-messaging-hosts/${HOST_NAME}.json"
)

if [[ -f "${INSTALL_BIN_PATH}" ]]; then
  rm -f "${INSTALL_BIN_PATH}"
  echo "Removed host binary: ${INSTALL_BIN_PATH}"
else
  echo "Host binary not present (already removed): ${INSTALL_BIN_PATH}"
fi

for manifest_path in "${MANIFEST_PATHS[@]}"; do
  if [[ -f "${manifest_path}" ]]; then
    rm -f "${manifest_path}"
    echo "Removed manifest: ${manifest_path}"
  else
    echo "Manifest not present (already removed): ${manifest_path}"
  fi
done

echo "Done."
