# Blocked or Skipped Sub-Steps

## Phase 7: Packaging + Release Prep

1. **`namcap` PKGBUILD / package linting skipped**
   - Reason: `namcap` is not installed on this machine (`/usr/bin/namcap` not found), and installing system packages via `sudo pacman` is forbidden under the unattended safety rules.
   - Mitigation: `packaging/arch/PKGBUILD` was verified with a full local `makepkg -f --noconfirm --nodeps` build from a `git archive` tarball, inspecting the resulting `.pkg.tar.zst` file tree to confirm all binaries, desktop entry, hicolor icons, AppStream metainfo, license, and system native-messaging manifests are installed at the expected paths. `appstreamcli validate --pedantic --no-net` and `desktop-file-validate` both passed.
   - Next step for maintainer: Run `namcap packaging/arch/PKGBUILD` and `namcap photon-dm-0.1.0-1-x86_64.pkg.tar.zst` after installing `namcap`.

2. **Desktop UI screenshots not captured**
   - Reason: This run executed unattended without an interactive desktop screenshot session.
   - Mitigation: Left an explicit note in the Screenshots section of `README.md`.
