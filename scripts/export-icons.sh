#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
SVG_SRC="${REPO_ROOT}/assets/icons/photon.svg"

if [[ ! -f "${SVG_SRC}" ]]; then
  echo "Error: source icon not found: ${SVG_SRC}" >&2
  exit 1
fi

render_png() {
  local size="$1"
  local dest="$2"
  mkdir -p "$(dirname "${dest}")"
  if command -v rsvg-convert >/dev/null 2>&1; then
    rsvg-convert -w "${size}" -h "${size}" "${SVG_SRC}" -o "${dest}"
  elif command -v magick >/dev/null 2>&1; then
    magick -background none -density 384 "${SVG_SRC}" -resize "${size}x${size}" "${dest}"
  else
    echo "Error: neither rsvg-convert nor magick is installed." >&2
    exit 1
  fi
}

SIZES=(16 32 48 64 128 256 512)

HICOLOR_ROOT="${REPO_ROOT}/assets/icons/hicolor"
mkdir -p "${HICOLOR_ROOT}/scalable/apps"
cp "${SVG_SRC}" "${HICOLOR_ROOT}/scalable/apps/photon.svg"

for size in "${SIZES[@]}"; do
  render_png "${size}" "${HICOLOR_ROOT}/${size}x${size}/apps/photon.png"
done

# Wire Tauri bundle icons
TAURI_ICONS="${REPO_ROOT}/photon-app/src-tauri/icons"
mkdir -p "${TAURI_ICONS}"
cp "${HICOLOR_ROOT}/32x32/apps/photon.png" "${TAURI_ICONS}/32x32.png"
cp "${HICOLOR_ROOT}/128x128/apps/photon.png" "${TAURI_ICONS}/128x128.png"
cp "${HICOLOR_ROOT}/256x256/apps/photon.png" "${TAURI_ICONS}/128x128@2x.png"
cp "${HICOLOR_ROOT}/512x512/apps/photon.png" "${TAURI_ICONS}/icon.png"

# Wire browser extension icons
EXT_ICONS="${REPO_ROOT}/extension/icons"
mkdir -p "${EXT_ICONS}"
cp "${HICOLOR_ROOT}/16x16/apps/photon.png" "${EXT_ICONS}/icon-16.png"
cp "${HICOLOR_ROOT}/32x32/apps/photon.png" "${EXT_ICONS}/icon-32.png"
cp "${HICOLOR_ROOT}/48x48/apps/photon.png" "${EXT_ICONS}/icon-48.png"
cp "${HICOLOR_ROOT}/128x128/apps/photon.png" "${EXT_ICONS}/icon-128.png"

echo "Exported Photon icons (${SIZES[*]}) to assets/icons/hicolor, photon-app/src-tauri/icons, and extension/icons."
