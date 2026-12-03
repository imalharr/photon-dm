//! Cross-platform disk-space pre-flight checks for download target directories.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Available and total disk space on the filesystem containing `path`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpaceInfo {
    /// Existing ancestor path that was queried.
    pub checked_path: PathBuf,
    /// Available space for non-root users, in bytes.
    pub available_bytes: u64,
    /// Total filesystem capacity, in bytes.
    pub total_bytes: u64,
}

/// Finds the nearest existing ancestor of `path` (or `path` itself if it exists).
fn nearest_existing_ancestor(path: &Path) -> PathBuf {
    let mut cur = path;
    while !cur.exists() {
        match cur.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cur = parent,
            _ => break,
        }
    }
    cur.to_path_buf()
}

/// Queries free and total bytes for the filesystem hosting `path`.
#[cfg(unix)]
pub fn check_disk_space(path: &Path) -> Result<DiskSpaceInfo, String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let existing = nearest_existing_ancestor(path);
    let c_path = CString::new(existing.as_os_str().as_bytes())
        .map_err(|_| "path contains interior NUL byte".to_owned())?;

    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &raw mut stat) };
    if rc != 0 {
        return Err(format!(
            "statvfs failed for '{}': {}",
            existing.display(),
            std::io::Error::last_os_error()
        ));
    }

    let frsize = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    let available_bytes = (stat.f_bavail as u64).saturating_mul(frsize);
    let total_bytes = (stat.f_blocks as u64).saturating_mul(frsize);

    Ok(DiskSpaceInfo {
        checked_path: existing,
        available_bytes,
        total_bytes,
    })
}

/// Queries free and total bytes for the filesystem hosting `path` on Windows via `GetDiskFreeSpaceExW`.
#[cfg(windows)]
pub fn check_disk_space(path: &Path) -> Result<DiskSpaceInfo, String> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> i32;
    }

    let existing = nearest_existing_ancestor(path);
    let wide: Vec<u16> = existing
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut available_bytes: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut total_free_bytes: u64 = 0;

    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &raw mut available_bytes,
            &raw mut total_bytes,
            &raw mut total_free_bytes,
        )
    };
    if ok == 0 {
        return Err(format!(
            "GetDiskFreeSpaceExW failed for '{}': {}",
            existing.display(),
            std::io::Error::last_os_error()
        ));
    }

    Ok(DiskSpaceInfo {
        checked_path: existing,
        available_bytes,
        total_bytes,
    })
}

/// Queries free and total bytes for the filesystem hosting `path` (fallback).
#[cfg(not(any(unix, windows)))]
pub fn check_disk_space(path: &Path) -> Result<DiskSpaceInfo, String> {
    let existing = nearest_existing_ancestor(path);
    Ok(DiskSpaceInfo {
        checked_path: existing,
        available_bytes: u64::MAX,
        total_bytes: u64::MAX,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_space_for_existing_and_nested_nonexistent_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let nested = tmp.path().join("does-not-exist").join("deep");
        let info = check_disk_space(&nested).expect("disk space");
        assert!(info.total_bytes > 0);
        assert!(info.available_bytes <= info.total_bytes);
    }
}
