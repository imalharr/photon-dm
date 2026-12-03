//! Positional file writer for preallocated `.part` files.

use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(windows)]
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use tokio::task::spawn_blocking;

use crate::error::DownloadError;

/// Shared, cursor-free positional writer backed by a `.part` file.
///
/// Cloning `PartWriter` clones the underlying `Arc<File>` so multiple segment tasks
/// can write concurrently at disjoint offsets without any shared mutable cursor.
#[derive(Clone, Debug)]
pub struct PartWriter {
    file: Arc<File>,
    part_path: PathBuf,
}

impl PartWriter {
    /// Creates (or truncates) `part_path` and optionally preallocates it to `preallocate_size` bytes.
    pub async fn create(
        part_path: PathBuf,
        preallocate_size: Option<u64>,
    ) -> Result<Self, DownloadError> {
        let path_for_open = part_path.clone();
        let file = spawn_blocking(move || -> std::io::Result<File> {
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&path_for_open)?;
            if let Some(size) = preallocate_size {
                file.set_len(size)?;
            }
            Ok(file)
        })
        .await
        .map_err(|err| DownloadError::Internal(format!("file creation task failed: {err}")))??;

        Ok(Self {
            file: Arc::new(file),
            part_path,
        })
    }

    /// Opens an existing `.part` file for resuming without truncating existing bytes.
    ///
    /// If `expected_size` is `Some(size)` and the file is currently shorter than `size`,
    /// extends the file length to `size` so positional writes remain preallocated.
    pub async fn open_existing(
        part_path: PathBuf,
        expected_size: Option<u64>,
    ) -> Result<Self, DownloadError> {
        let path_for_open = part_path.clone();
        let file = spawn_blocking(move || -> std::io::Result<File> {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path_for_open)?;
            if let Some(size) = expected_size {
                let current_len = file.metadata()?.len();
                if current_len < size {
                    file.set_len(size)?;
                }
            }
            Ok(file)
        })
        .await
        .map_err(|err| DownloadError::Internal(format!("file open task failed: {err}")))??;

        Ok(Self {
            file: Arc::new(file),
            part_path,
        })
    }

    /// Flushes all written data for the `.part` file to persistent storage (`fdatasync`).
    pub async fn sync_data(&self) -> Result<(), DownloadError> {
        let file = Arc::clone(&self.file);
        spawn_blocking(move || file.sync_data())
            .await
            .map_err(|err| DownloadError::Internal(format!("sync_data task failed: {err}")))??;
        Ok(())
    }

    /// Writes `data` at `offset` using positional I/O (`pwrite` on Unix, `seek_write` on Windows).
    pub async fn write_at(&self, offset: u64, data: Bytes) -> Result<(), DownloadError> {
        if data.is_empty() {
            return Ok(());
        }
        let file = Arc::clone(&self.file);
        spawn_blocking(move || write_all_at_platform(&file, &data, offset))
            .await
            .map_err(|err| DownloadError::Internal(format!("write_at task failed: {err}")))??;
        Ok(())
    }

    /// Adjusts the file length (used when restarting a non-range single-connection stream).
    pub async fn set_len(&self, size: u64) -> Result<(), DownloadError> {
        let file = Arc::clone(&self.file);
        spawn_blocking(move || file.set_len(size))
            .await
            .map_err(|err| DownloadError::Internal(format!("set_len task failed: {err}")))??;
        Ok(())
    }

    /// Flushes data to disk, closes the writer handle, and renames `.part` to `final_path`.
    pub async fn finalize(self, final_path: &Path) -> Result<(), DownloadError> {
        let file = self.file;
        let part_path = self.part_path;

        spawn_blocking(move || file.sync_data())
            .await
            .map_err(|err| DownloadError::Internal(format!("sync task failed: {err}")))??;

        tokio::fs::rename(&part_path, final_path).await?;
        Ok(())
    }

    /// Flushes data written so far and drops the handle while keeping the `.part` file intact.
    pub async fn keep_part(self) -> Result<(), DownloadError> {
        let file = self.file;
        spawn_blocking(move || file.sync_data())
            .await
            .map_err(|err| DownloadError::Internal(format!("sync task failed: {err}")))??;
        Ok(())
    }

    /// Drops the file handle and deletes the `.part` file if it exists.
    pub async fn discard(self) -> Result<(), DownloadError> {
        let part_path = self.part_path;
        drop(self.file);

        match tokio::fs::remove_file(&part_path).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(DownloadError::Io(err)),
        }
    }

    /// Returns the path of the `.part` file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.part_path
    }
}

#[cfg(unix)]
fn write_all_at_platform(file: &File, data: &[u8], offset: u64) -> std::io::Result<()> {
    file.write_all_at(data, offset)
}

#[cfg(windows)]
fn write_all_at_platform(file: &File, mut data: &[u8], mut offset: u64) -> std::io::Result<()> {
    while !data.is_empty() {
        let written = file.seek_write(data, offset)?;
        if written == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "failed to write whole buffer at offset",
            ));
        }
        data = &data[written..];
        offset = offset.saturating_add(written as u64);
    }
    Ok(())
}
