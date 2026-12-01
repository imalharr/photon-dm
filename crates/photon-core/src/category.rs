//! File categorization by extension and MIME type, plus default category folders.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use url::Url;

/// Built-in download categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// Video files (mp4, mkv, webm, etc.).
    Video,
    /// Audio files (mp3, flac, ogg, wav, etc.).
    Audio,
    /// Documents and ebooks (pdf, docx, txt, epub, etc.).
    Documents,
    /// Compressed archives (zip, tar, gz, xz, zst, 7z, rar, etc.).
    Archives,
    /// Executables, packages, and installers (deb, rpm, AppImage, pkg.tar.zst, etc.).
    Programs,
    /// Disk and filesystem images (iso, img, dmg, qcow2, etc.).
    DiskImages,
    /// Fallback category for unrecognized file types.
    Other,
}

impl Category {
    /// All supported categories in display order.
    pub const ALL: [Self; 7] = [
        Self::Video,
        Self::Audio,
        Self::Documents,
        Self::Archives,
        Self::Programs,
        Self::DiskImages,
        Self::Other,
    ];

    /// Stable string identifier stored in SQLite.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Documents => "documents",
            Self::Archives => "archives",
            Self::Programs => "programs",
            Self::DiskImages => "disk_images",
            Self::Other => "other",
        }
    }

    /// Default subdirectory name under the user's XDG downloads directory.
    #[must_use]
    pub const fn default_subfolder(self) -> Option<&'static str> {
        match self {
            Self::Video => Some("Video"),
            Self::Audio => Some("Audio"),
            Self::Documents => Some("Documents"),
            Self::Archives => Some("Archives"),
            Self::Programs => Some("Programs"),
            Self::DiskImages => Some("Disk Images"),
            Self::Other => None,
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Category {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "video" => Ok(Self::Video),
            "audio" => Ok(Self::Audio),
            "documents" | "document" => Ok(Self::Documents),
            "archives" | "archive" => Ok(Self::Archives),
            "programs" | "program" => Ok(Self::Programs),
            "disk_images" | "diskimages" | "disk-images" | "disk images" => Ok(Self::DiskImages),
            "other" => Ok(Self::Other),
            other => Err(format!("unknown category '{other}'")),
        }
    }
}

/// Builds default per-category download directories rooted at `base_downloads_dir`.
#[must_use]
pub fn default_category_dirs(base_downloads_dir: &Path) -> BTreeMap<Category, PathBuf> {
    let mut map = BTreeMap::new();
    for cat in Category::ALL {
        let dir = match cat.default_subfolder() {
            Some(sub) => base_downloads_dir.join(sub),
            None => base_downloads_dir.to_path_buf(),
        };
        map.insert(cat, dir);
    }
    map
}

/// Classifies a download using an optional filename, URL, and MIME type.
///
/// File extension is checked first because many servers send `application/octet-stream`
/// for arbitrary binaries. If no known extension matches, the MIME type is inspected.
#[must_use]
pub fn classify(filename: Option<&str>, url: Option<&str>, mime_type: Option<&str>) -> Category {
    if let Some(name) = filename
        && let Some(cat) = classify_filename(name)
    {
        return cat;
    }

    if let Some(raw_url) = url
        && let Ok(parsed) = Url::parse(raw_url)
        && let Some(last) = parsed.path_segments().and_then(Iterator::last)
        && let Some(cat) = classify_filename(last)
    {
        return cat;
    }

    if let Some(mime) = mime_type
        && let Some(cat) = classify_mime(mime)
    {
        return cat;
    }

    Category::Other
}

/// Classifies based on filename (including multi-part suffixes such as `.tar.gz` or `.pkg.tar.zst`).
#[must_use]
pub fn classify_filename(filename: &str) -> Option<Category> {
    let lower = filename.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }

    // Check compound Arch package suffixes before generic archive suffixes.
    if lower.ends_with(".pkg.tar.zst")
        || lower.ends_with(".pkg.tar.xz")
        || lower.ends_with(".pkg.tar.gz")
    {
        return Some(Category::Programs);
    }

    // Check compound tarball suffixes.
    if lower.ends_with(".tar.gz")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".tar.bz2")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".tar.lz4")
    {
        return Some(Category::Archives);
    }

    let ext = Path::new(&lower).extension()?.to_str()?;
    match ext {
        // Video
        "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "m4v" | "mpg" | "mpeg" | "ogv"
        | "ts" | "m2ts" | "3gp" => Some(Category::Video),

        // Audio
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "aac" | "m4a" | "wma" | "aiff" | "alac"
        | "mid" | "midi" => Some(Category::Audio),

        // Documents
        "pdf" | "doc" | "docx" | "odt" | "rtf" | "txt" | "md" | "markdown" | "epub" | "mobi"
        | "djvu" | "xls" | "xlsx" | "ods" | "csv" | "ppt" | "pptx" | "odp" | "tex" => {
            Some(Category::Documents)
        }

        // Archives
        "zip" | "tar" | "gz" | "bz2" | "xz" | "zst" | "lz4" | "lzma" | "7z" | "rar" | "tgz"
        | "tbz2" | "txz" | "cab" | "cpio" => Some(Category::Archives),

        // Programs / installers / packages
        "appimage" | "deb" | "rpm" | "flatpak" | "flatpakref" | "snap" | "exe" | "msi" | "apk"
        | "run" | "sh" | "bin" | "jar" | "whl" => Some(Category::Programs),

        // Disk images
        "iso" | "img" | "dmg" | "vhd" | "vhdx" | "vdi" | "vmdk" | "qcow2" | "raw" | "ova"
        | "ovf" => Some(Category::DiskImages),

        _ => None,
    }
}

/// Classifies based on a MIME type string (parameters after `;` are ignored).
#[must_use]
pub fn classify_mime(mime_type: &str) -> Option<Category> {
    let base = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        return None;
    }

    if base.starts_with("video/") {
        return Some(Category::Video);
    }
    if base.starts_with("audio/") {
        return Some(Category::Audio);
    }
    if base.starts_with("text/") {
        return Some(Category::Documents);
    }

    match base.as_str() {
        "application/pdf"
        | "application/msword"
        | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        | "application/vnd.oasis.opendocument.text"
        | "application/vnd.oasis.opendocument.spreadsheet"
        | "application/vnd.oasis.opendocument.presentation"
        | "application/epub+zip"
        | "application/rtf" => Some(Category::Documents),

        "application/zip"
        | "application/x-tar"
        | "application/gzip"
        | "application/x-gzip"
        | "application/x-bzip2"
        | "application/x-xz"
        | "application/zstd"
        | "application/x-7z-compressed"
        | "application/vnd.rar"
        | "application/x-rar-compressed" => Some(Category::Archives),

        "application/x-executable"
        | "application/x-sharedlib"
        | "application/x-elf"
        | "application/vnd.debian.binary-package"
        | "application/x-rpm"
        | "application/vnd.appimage"
        | "application/x-msdownload"
        | "application/vnd.microsoft.portable-executable"
        | "application/vnd.android.package-archive"
        | "application/java-archive" => Some(Category::Programs),

        "application/x-iso9660-image"
        | "application/x-raw-disk-image"
        | "application/x-apple-diskimage"
        | "application/x-cd-image" => Some(Category::DiskImages),

        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_by_extension_and_compound_suffixes() {
        assert_eq!(classify(Some("movie.mkv"), None, None), Category::Video);
        assert_eq!(classify(Some("track.flac"), None, None), Category::Audio);
        assert_eq!(classify(Some("paper.pdf"), None, None), Category::Documents);
        assert_eq!(
            classify(Some("linux-6.12.tar.xz"), None, None),
            Category::Archives
        );
        assert_eq!(
            classify(Some("photon-0.1.0-1-x86_64.pkg.tar.zst"), None, None),
            Category::Programs
        );
        assert_eq!(
            classify(Some("cachyos-desktop.iso"), None, None),
            Category::DiskImages
        );
        assert_eq!(classify(Some("README"), None, None), Category::Other);
    }

    #[test]
    fn falls_back_to_mime_when_extension_missing() {
        assert_eq!(
            classify(
                Some("download"),
                Some("https://example.com/get?id=42"),
                Some("video/mp4; codecs=avc1")
            ),
            Category::Video
        );
        assert_eq!(
            classify(None, None, Some("application/x-iso9660-image")),
            Category::DiskImages
        );
        assert_eq!(
            classify(None, None, Some("application/pdf")),
            Category::Documents
        );
        assert_eq!(
            classify(None, None, Some("application/octet-stream")),
            Category::Other
        );
    }
}
