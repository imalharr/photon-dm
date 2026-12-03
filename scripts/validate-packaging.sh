#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${REPO_ROOT}"

CHECK_CARGO=false
if [[ "${1:-}" == "--check-cargo" ]]; then
  CHECK_CARGO=true
fi

echo "==> 1. Validating GitHub workflow YAML files"
python3 - "${REPO_ROOT}" <<'PY'
import pathlib
import sys

try:
    import yaml
except ImportError as exc:
    raise SystemExit(f"PyYAML is required for workflow YAML validation: {exc}")

repo_root = pathlib.Path(sys.argv[1])
workflows = sorted(
    list((repo_root / ".github" / "workflows").glob("*.yml"))
    + list((repo_root / ".github" / "workflows").glob("*.yaml"))
)
if not workflows:
    raise SystemExit("No workflow files found under .github/workflows/")

for wf in workflows:
    data = yaml.safe_load(wf.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise SystemExit(f"{wf}: top-level YAML must be a mapping")
    # Note: PyYAML parses unquoted `on:` as boolean True unless YAML 1.2 loader is used
    has_on = ("on" in data) or (True in data)
    if not has_on or "jobs" not in data or not isinstance(data["jobs"], dict):
        raise SystemExit(f"{wf}: missing required 'on' or 'jobs' mapping")
    print(f"  OK: {wf.relative_to(repo_root)}")

release_wf = repo_root / ".github" / "workflows" / "release.yml"
release_text = release_wf.read_text(encoding="utf-8")
if "aur.archlinux.org" in release_text:
    raise SystemExit("release.yml must not reference or push to aur.archlinux.org")

release_data = yaml.safe_load(release_text)
jobs = release_data.get("jobs", {})
for required_job in ("build-linux", "validate-arch-pkgbuild", "release"):
    if required_job not in jobs:
        raise SystemExit(f"release.yml missing required job: {required_job}")

print("  OK: release.yml job graph & AUR no-push guardrails")
PY

echo "==> 2. Validating desktop entry"
desktop-file-validate packaging/linux/photon.desktop
echo "  OK: packaging/linux/photon.desktop"

echo "==> 3. Validating AppStream metainfo"
appstreamcli validate --pedantic --no-net packaging/linux/io.github.imalharr.Photon.metainfo.xml
echo "  OK: packaging/linux/io.github.imalharr.Photon.metainfo.xml"

echo "==> 4. Checking bash syntax for PKGBUILD and packaging scripts"
bash -n packaging/arch/PKGBUILD
bash -n scripts/update-pkgbuild.sh
bash -n scripts/validate-packaging.sh
echo "  OK: bash syntax checks passed"

echo "==> 5. Validating Tauri bundle config and packaging version alignment"
python3 - "${REPO_ROOT}" "${CHECK_CARGO}" <<'PY'
import json
import pathlib
import re
import sys
import xml.etree.ElementTree as ET

repo_root = pathlib.Path(sys.argv[1])
check_cargo = sys.argv[2].lower() == "true"

tauri_conf = json.loads((repo_root / "photon-app" / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8"))
targets = tauri_conf.get("bundle", {}).get("targets", [])
for required in ("appimage", "deb", "rpm"):
    if required not in targets:
        raise SystemExit(f"tauri.conf.json bundle.targets missing '{required}': {targets}")

rpm_cfg = tauri_conf.get("bundle", {}).get("linux", {}).get("rpm", {})
if not isinstance(rpm_cfg, dict) or "release" not in rpm_cfg or "epoch" not in rpm_cfg:
    raise SystemExit(f"tauri.conf.json bundle.linux.rpm missing epoch/release: {rpm_cfg}")

app_pkg = json.loads((repo_root / "photon-app" / "package.json").read_text(encoding="utf-8"))
ext_pkg = json.loads((repo_root / "extension" / "package.json").read_text(encoding="utf-8"))

pkgbuild_text = (repo_root / "packaging" / "arch" / "PKGBUILD").read_text(encoding="utf-8")
m_pkgver = re.search(r"(?m)^pkgver=([^\s#]+)", pkgbuild_text)
if not m_pkgver:
    raise SystemExit("Could not find pkgver in packaging/arch/PKGBUILD")
pkgbuild_ver = m_pkgver.group(1).strip("'\"")

metainfo_tree = ET.parse(repo_root / "packaging" / "linux" / "io.github.imalharr.Photon.metainfo.xml")
releases = metainfo_tree.findall("./releases/release")
if not releases:
    raise SystemExit("No <release> entries found in metainfo.xml")
metainfo_ver = releases[0].attrib.get("version", "")

versions = {
    "tauri.conf.json": tauri_conf.get("version"),
    "photon-app/package.json": app_pkg.get("version"),
    "extension/package.json": ext_pkg.get("version"),
    "PKGBUILD": pkgbuild_ver,
    "metainfo.xml (latest release)": metainfo_ver,
}

unique_versions = set(versions.values())
if len(unique_versions) != 1 or None in unique_versions:
    raise SystemExit(f"Packaging version mismatch: {versions}")

cargo_text = (repo_root / "Cargo.toml").read_text(encoding="utf-8")
m_cargo = re.search(r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"', cargo_text)
cargo_ver = m_cargo.group(1) if m_cargo else None
if check_cargo and cargo_ver != next(iter(unique_versions)):
    raise SystemExit(f"Cargo.toml workspace version ({cargo_ver}) != packaging version ({next(iter(unique_versions))})")
elif cargo_ver != next(iter(unique_versions)):
    print(f"  NOTE: Cargo.toml workspace version is {cargo_ver} (packaging version is {next(iter(unique_versions))})")

print(f"  OK: tauri.conf.json targets={targets}, rpm={rpm_cfg}, version={next(iter(unique_versions))}")
PY

echo "==> 6. Checking Arch PKGBUILD tooling (if available)"
if command -v makepkg >/dev/null 2>&1; then
  if [[ "$(id -u)" -ne 0 ]]; then
    (
      cd packaging/arch
      makepkg --printsrcinfo >/dev/null
    )
    echo "  OK: makepkg --printsrcinfo"
  else
    echo "  SKIP: makepkg --printsrcinfo (running as root)"
  fi
else
  echo "  SKIP: makepkg not installed"
fi

if command -v namcap >/dev/null 2>&1; then
  namcap packaging/arch/PKGBUILD
  echo "  OK: namcap packaging/arch/PKGBUILD"
else
  echo "  SKIP: namcap not installed"
fi

echo "==> 7. Testing scripts/update-pkgbuild.sh (stable & pre-release tags in isolated temp dir)"
TMP_TEST_DIR="$(mktemp -d)"
cleanup_validate() {
  rm -rf "${TMP_TEST_DIR}"
}
trap cleanup_validate EXIT

cp packaging/arch/PKGBUILD "${TMP_TEST_DIR}/PKGBUILD"
printf 'photon-dm packaging test tarball\n' > "${TMP_TEST_DIR}/payload.txt"
tar -C "${TMP_TEST_DIR}" -czf "${TMP_TEST_DIR}/test.tar.gz" payload.txt
TEST_SHA="$(sha256sum "${TMP_TEST_DIR}/test.tar.gz" | awk '{print $1}')"

# Stable release tag
./scripts/update-pkgbuild.sh --pkgbuild "${TMP_TEST_DIR}/PKGBUILD" v0.4.0 "${TMP_TEST_DIR}/test.tar.gz" >/dev/null
grep -Fqx "pkgver=0.4.0" "${TMP_TEST_DIR}/PKGBUILD"
grep -Fqx '_tagver="$pkgver"' "${TMP_TEST_DIR}/PKGBUILD"
grep -Fqx "sha256sums=('${TEST_SHA}')" "${TMP_TEST_DIR}/PKGBUILD"
if command -v makepkg >/dev/null 2>&1 && [[ "$(id -u)" -ne 0 ]]; then
  grep -Fq "pkgver = 0.4.0" "${TMP_TEST_DIR}/.SRCINFO"
  grep -Fq "source = photon-dm-0.4.0.tar.gz::https://github.com/imalharr/photon-dm/archive/refs/tags/v0.4.0.tar.gz" "${TMP_TEST_DIR}/.SRCINFO"
fi
if command -v namcap >/dev/null 2>&1; then
  namcap "${TMP_TEST_DIR}/PKGBUILD"
fi

# Pre-release semver tag (hyphen sanitized in pkgver, preserved in _tagver / source URL)
./scripts/update-pkgbuild.sh --pkgbuild "${TMP_TEST_DIR}/PKGBUILD" v0.4.0-rc.1 "${TMP_TEST_DIR}/test.tar.gz" >/dev/null
grep -Fqx "pkgver=0.4.0.rc.1" "${TMP_TEST_DIR}/PKGBUILD"
grep -Fqx "_tagver=0.4.0-rc.1" "${TMP_TEST_DIR}/PKGBUILD"
grep -Fqx "sha256sums=('${TEST_SHA}')" "${TMP_TEST_DIR}/PKGBUILD"
if command -v makepkg >/dev/null 2>&1 && [[ "$(id -u)" -ne 0 ]]; then
  grep -Fq "pkgver = 0.4.0.rc.1" "${TMP_TEST_DIR}/.SRCINFO"
  grep -Fq "source = photon-dm-0.4.0-rc.1.tar.gz::https://github.com/imalharr/photon-dm/archive/refs/tags/v0.4.0-rc.1.tar.gz" "${TMP_TEST_DIR}/.SRCINFO"
fi
if command -v namcap >/dev/null 2>&1; then
  namcap "${TMP_TEST_DIR}/PKGBUILD"
fi
echo "  OK: update-pkgbuild.sh stable (v0.4.0) & pre-release (v0.4.0-rc.1) regression checks passed"

echo "All packaging validation checks passed."
