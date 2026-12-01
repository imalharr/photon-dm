//! Post-download auto-unpack pipeline for common archive formats.

use std::path::{Path, PathBuf};

use tokio::process::Command;
use tracing::{info, warn};

/// Supported archive kinds for auto-extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Tar,
    Zip,
    SevenZip,
    Rar,
}

/// Detects whether `path` is a supported archive and returns its kind plus clean folder stem.
#[must_use]
pub fn detect_archive(path: &Path) -> Option<(ArchiveKind, String)> {
    let name = path.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();

    for suffix in [
        ".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2", ".tgz", ".txz", ".tzst", ".tbz2", ".tar",
    ] {
        if lower.ends_with(suffix) {
            let stem = name[..name.len() - suffix.len()].trim_end_matches('.');
            if !stem.is_empty() {
                return Some((ArchiveKind::Tar, stem.to_owned()));
            }
        }
    }

    if lower.ends_with(".zip") {
        let stem = &name[..name.len() - 4];
        if !stem.is_empty() {
            return Some((ArchiveKind::Zip, stem.to_owned()));
        }
    }
    if lower.ends_with(".7z") {
        let stem = &name[..name.len() - 3];
        if !stem.is_empty() {
            return Some((ArchiveKind::SevenZip, stem.to_owned()));
        }
    }
    if lower.ends_with(".rar") {
        let stem = &name[..name.len() - 4];
        if !stem.is_empty() {
            return Some((ArchiveKind::Rar, stem.to_owned()));
        }
    }
    None
}

/// Extracts `archive_path` into a clean sibling subfolder, optionally deleting the archive on success.
pub async fn unpack_archive(
    archive_path: &Path,
    delete_after_unpack: bool,
) -> Result<Option<PathBuf>, String> {
    let Some((kind, stem)) = detect_archive(archive_path) else {
        return Ok(None);
    };
    let parent = archive_path
        .parent()
        .ok_or_else(|| "archive has no parent directory".to_owned())?;
    let dest_dir = parent.join(&stem);
    tokio::fs::create_dir_all(&dest_dir)
        .await
        .map_err(|err| format!("failed to create extract dir: {err}"))?;

    let status = match kind {
        ArchiveKind::Tar => Command::new("tar")
            .arg("-xf")
            .arg(archive_path)
            .arg("-C")
            .arg(&dest_dir)
            .status()
            .await
            .map_err(|err| format!("failed to run tar: {err}"))?,
        ArchiveKind::Zip => {
            if let Ok(st) = Command::new("unzip")
                .arg("-o")
                .arg("-q")
                .arg(archive_path)
                .arg("-d")
                .arg(&dest_dir)
                .status()
                .await
            {
                st
            } else {
                Command::new("bsdtar")
                    .arg("-xf")
                    .arg(archive_path)
                    .arg("-C")
                    .arg(&dest_dir)
                    .status()
                    .await
                    .map_err(|err| format!("failed to run unzip/bsdtar: {err}"))?
            }
        }
        ArchiveKind::SevenZip => Command::new("7z")
            .arg("x")
            .arg("-y")
            .arg(format!("-o{}", dest_dir.display()))
            .arg(archive_path)
            .status()
            .await
            .map_err(|err| format!("failed to run 7z: {err}"))?,
        ArchiveKind::Rar => {
            if let Ok(st) = Command::new("unrar")
                .arg("x")
                .arg("-o+")
                .arg(archive_path)
                .arg(&dest_dir)
                .status()
                .await
            {
                st
            } else {
                Command::new("bsdtar")
                    .arg("-xf")
                    .arg(archive_path)
                    .arg("-C")
                    .arg(&dest_dir)
                    .status()
                    .await
                    .map_err(|err| format!("failed to run unrar/bsdtar: {err}"))?
            }
        }
    };

    if !status.success() {
        return Err(format!("archive extraction exited with status {status}"));
    }

    info!(
        archive = %archive_path.display(),
        dest = %dest_dir.display(),
        "auto-unpacked archive"
    );

    if delete_after_unpack && let Err(err) = tokio::fs::remove_file(archive_path).await {
        warn!(
            archive = %archive_path.display(),
            error = %err,
            "failed to delete archive after unpack"
        );
    }

    Ok(Some(dest_dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_compound_and_simple_archive_extensions() {
        assert_eq!(
            detect_archive(Path::new("/tmp/linux-6.12.tar.xz")),
            Some((ArchiveKind::Tar, "linux-6.12".to_owned()))
        );
        assert_eq!(
            detect_archive(Path::new("/tmp/game-repack.zip")),
            Some((ArchiveKind::Zip, "game-repack".to_owned()))
        );
        assert_eq!(
            detect_archive(Path::new("/tmp/assets.7z")),
            Some((ArchiveKind::SevenZip, "assets".to_owned()))
        );
        assert_eq!(
            detect_archive(Path::new("/tmp/chapter.rar")),
            Some((ArchiveKind::Rar, "chapter".to_owned()))
        );
        assert_eq!(detect_archive(Path::new("/tmp/ubuntu.iso")), None);
    }
}
