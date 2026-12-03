#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
PKGBUILD_PATH="${PKGBUILD_PATH:-${REPO_ROOT}/packaging/arch/PKGBUILD}"

usage() {
  cat <<'EOF'
Usage: scripts/update-pkgbuild.sh [options] <version-or-tag> [tarball-path-or-sha256]

Updates pkgver, pkgrel=1, and sha256sums in packaging/arch/PKGBUILD, and
regenerates .SRCINFO if makepkg is available and running as a non-root user.

Checksum modes (default: --skip if no second argument is given):
  <tarball-path>     Compute sha256sum of the specified local tarball file
  <64-hex-sha256>    Use the provided 64-character SHA-256 hex digest
  --sha256 <hex>     Use the provided 64-character SHA-256 hex digest
  --from-github      Download the GitHub tag tarball via curl and compute sha256
  --skip             Set sha256sums=('SKIP')

Options:
  --pkgbuild <path>  Override target PKGBUILD path (useful for isolated tests)
  -h, --help         Show this help text
EOF
}

VERSION_INPUT=""
CHECKSUM_MODE=""
CHECKSUM_ARG=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --pkgbuild)
      [[ $# -ge 2 ]] || { echo "Error: --pkgbuild requires a path" >&2; exit 1; }
      PKGBUILD_PATH="$2"
      shift 2
      ;;
    --sha256)
      [[ $# -ge 2 ]] || { echo "Error: --sha256 requires a 64-char hex digest" >&2; exit 1; }
      CHECKSUM_MODE="sha256"
      CHECKSUM_ARG="$2"
      shift 2
      ;;
    --from-github)
      CHECKSUM_MODE="github"
      shift
      ;;
    --skip)
      CHECKSUM_MODE="skip"
      shift
      ;;
    -*)
      echo "Error: unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
    *)
      if [[ -z "${VERSION_INPUT}" ]]; then
        VERSION_INPUT="$1"
      elif [[ -z "${CHECKSUM_MODE}" ]]; then
        if [[ "$1" =~ ^[0-9a-fA-F]{64}$ ]]; then
          CHECKSUM_MODE="sha256"
          CHECKSUM_ARG="$1"
        else
          CHECKSUM_MODE="tarball"
          CHECKSUM_ARG="$1"
        fi
      else
        echo "Error: unexpected positional argument: $1" >&2
        usage >&2
        exit 1
      fi
      shift
      ;;
  esac
done

if [[ -z "${VERSION_INPUT}" ]]; then
  echo "Error: missing <version-or-tag> argument" >&2
  usage >&2
  exit 1
fi

VERSION="${VERSION_INPUT#v}"
if [[ ! "${VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$ ]]; then
  echo "Error: invalid semver version '${VERSION_INPUT}' (normalized: '${VERSION}')" >&2
  exit 1
fi
ARCH_PKGVER="${VERSION//-/.}"

if [[ ! -f "${PKGBUILD_PATH}" ]]; then
  echo "Error: PKGBUILD not found at ${PKGBUILD_PATH}" >&2
  exit 1
fi

compute_sha256_file() {
  local file_path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${file_path}" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "${file_path}" | awk '{print $1}'
  else
    echo "Error: neither sha256sum nor shasum is installed" >&2
    exit 1
  fi
}

NEW_SHA256="SKIP"
TMP_TARBALL=""
cleanup() {
  if [[ -n "${TMP_TARBALL}" && -f "${TMP_TARBALL}" ]]; then
    rm -f "${TMP_TARBALL}"
  fi
}
trap cleanup EXIT

case "${CHECKSUM_MODE:-skip}" in
  skip)
    NEW_SHA256="SKIP"
    ;;
  sha256)
    if [[ ! "${CHECKSUM_ARG}" =~ ^[0-9a-fA-F]{64}$ ]]; then
      echo "Error: invalid SHA-256 hex digest '${CHECKSUM_ARG}'" >&2
      exit 1
    fi
    NEW_SHA256="$(printf '%s' "${CHECKSUM_ARG}" | tr '[:upper:]' '[:lower:]')"
    ;;
  tarball)
    if [[ ! -f "${CHECKSUM_ARG}" ]]; then
      echo "Error: tarball file not found: ${CHECKSUM_ARG}" >&2
      exit 1
    fi
    NEW_SHA256="$(compute_sha256_file "${CHECKSUM_ARG}")"
    ;;
  github)
    if ! command -v curl >/dev/null 2>&1; then
      echo "Error: curl is required for --from-github" >&2
      exit 1
    fi
    TMP_TARBALL="$(mktemp "${TMPDIR:-/tmp}/photon-dm-v${VERSION}-XXXXXX.tar.gz")"
    TARBALL_URL="https://github.com/imalharr/photon-dm/archive/refs/tags/v${VERSION}.tar.gz"
    curl -fsSL --retry 5 --retry-delay 5 -o "${TMP_TARBALL}" "${TARBALL_URL}"
    NEW_SHA256="$(compute_sha256_file "${TMP_TARBALL}")"
    ;;
esac

python3 - "${PKGBUILD_PATH}" "${ARCH_PKGVER}" "${VERSION}" "${NEW_SHA256}" <<'PY'
import pathlib
import re
import sys

pkgbuild_path = pathlib.Path(sys.argv[1])
arch_pkgver = sys.argv[2]
tag_ver = sys.argv[3]
sha256 = sys.argv[4]

content = pkgbuild_path.read_text(encoding="utf-8")

content, n_ver = re.subn(r"(?m)^pkgver=.*$", f"pkgver={arch_pkgver}", content, count=1)
if n_ver != 1:
    raise SystemExit(f"Failed to update pkgver in {pkgbuild_path}")

tagver_line = '_tagver="$pkgver"' if tag_ver == arch_pkgver else f"_tagver={tag_ver}"
if re.search(r"(?m)^_tagver=.*$", content):
    content, n_tag = re.subn(r"(?m)^_tagver=.*$", tagver_line, content, count=1)
    if n_tag != 1:
        raise SystemExit(f"Failed to update _tagver in {pkgbuild_path}")
else:
    content, n_ins = re.subn(
        r"(?m)^(pkgver=.*)$",
        rf"\1\n{tagver_line}",
        content,
        count=1,
    )
    if n_ins != 1:
        raise SystemExit(f"Failed to insert _tagver in {pkgbuild_path}")

content, n_rel = re.subn(r"(?m)^pkgrel=.*$", "pkgrel=1", content, count=1)
if n_rel != 1:
    raise SystemExit(f"Failed to update pkgrel in {pkgbuild_path}")

content, n_sum = re.subn(
    r"(?ms)^sha256sums=\(.*?\)",
    f"sha256sums=('{sha256}')",
    content,
    count=1,
)
if n_sum != 1:
    raise SystemExit(f"Failed to update sha256sums in {pkgbuild_path}")

pkgbuild_path.write_text(content, encoding="utf-8")
PY

bash -n "${PKGBUILD_PATH}"

PKGBUILD_DIR="$(cd "$(dirname "${PKGBUILD_PATH}")" && pwd)"
if command -v makepkg >/dev/null 2>&1; then
  if [[ "$(id -u)" -ne 0 ]]; then
    (
      cd "${PKGBUILD_DIR}"
      makepkg --printsrcinfo > .SRCINFO
    )
    echo "Updated ${PKGBUILD_PATH} (pkgver=${ARCH_PKGVER}, tagver=${VERSION}, pkgrel=1, sha256=${NEW_SHA256}) and regenerated ${PKGBUILD_DIR}/.SRCINFO"
  else
    echo "Updated ${PKGBUILD_PATH} (pkgver=${ARCH_PKGVER}, tagver=${VERSION}, pkgrel=1, sha256=${NEW_SHA256}); skipped .SRCINFO generation as root"
  fi
else
  echo "Updated ${PKGBUILD_PATH} (pkgver=${ARCH_PKGVER}, tagver=${VERSION}, pkgrel=1, sha256=${NEW_SHA256})"
fi
