# Blocked or Skipped Sub-Steps

## Phase 7: Packaging + Release Prep

All previously blocked sub-steps have been resolved:

1. **`namcap` PKGBUILD / package linting — Resolved**
   - `namcap packaging/arch/PKGBUILD` passed with 0 errors and 0 warnings.
   - `namcap photon-dm-0.1.0-1-x86_64.pkg.tar.zst` passed with 0 errors (only standard Rust/glibc transitive warnings and the expected `dlopen` false positive for `libayatana-appindicator`).

2. **Desktop UI screenshots — Resolved**
   - Captured `assets/screenshots/main-window.png` on live KDE Wayland and embedded it in `README.md`.
