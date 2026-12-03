//! Streaming checksum verification for SHA-256, SHA-1, and MD5.

use std::fmt;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::error::CoreError;

const HASH_BUF_SIZE: usize = 64 * 1024;

/// Supported cryptographic/integrity hash algorithms for post-download verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChecksumAlgorithm {
    /// SHA-256 (64 hex characters).
    Sha256,
    /// SHA-1 (40 hex characters).
    Sha1,
    /// MD5 (32 hex characters).
    Md5,
}

impl ChecksumAlgorithm {
    /// Prefix used in canonical `<algo>:<hex>` strings.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Sha1 => "sha1",
            Self::Md5 => "md5",
        }
    }

    /// Expected hex string length in characters.
    #[must_use]
    pub const fn hex_len(self) -> usize {
        match self {
            Self::Sha256 => 64,
            Self::Sha1 => 40,
            Self::Md5 => 32,
        }
    }
}

impl fmt::Display for ChecksumAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parsed expected checksum specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedChecksum {
    /// Algorithm to compute.
    pub algorithm: ChecksumAlgorithm,
    /// Lowercase hexadecimal digest string.
    pub expected_hex: String,
}

impl ExpectedChecksum {
    /// Parses a checksum string in `<algo>:<hex>` format (for example `sha256:abcd...`,
    /// `sha1:...`, `md5:...`) or a bare hex digest inferred from its length (64/40/32).
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidArgument(
                "checksum cannot be empty".to_owned(),
            ));
        }

        let (algorithm, hex_part) = if let Some((prefix, rest)) = trimmed.split_once(':') {
            let algo = match prefix.trim().to_ascii_lowercase().as_str() {
                "sha256" | "sha-256" => ChecksumAlgorithm::Sha256,
                "sha1" | "sha-1" => ChecksumAlgorithm::Sha1,
                "md5" => ChecksumAlgorithm::Md5,
                other => {
                    return Err(CoreError::InvalidArgument(format!(
                        "unsupported checksum algorithm '{other}' (expected sha256, sha1, or md5)"
                    )));
                }
            };
            (algo, rest.trim())
        } else {
            let algo = match trimmed.len() {
                64 => ChecksumAlgorithm::Sha256,
                40 => ChecksumAlgorithm::Sha1,
                32 => ChecksumAlgorithm::Md5,
                len => {
                    return Err(CoreError::InvalidArgument(format!(
                        "cannot infer checksum algorithm from digest length {len} (use sha256:<hex>, sha1:<hex>, or md5:<hex>)"
                    )));
                }
            };
            (algo, trimmed)
        };

        if hex_part.len() != algorithm.hex_len() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(CoreError::InvalidArgument(format!(
                "invalid {algorithm} hex digest '{hex_part}'"
            )));
        }

        Ok(Self {
            algorithm,
            expected_hex: hex_part.to_ascii_lowercase(),
        })
    }

    /// Formats as canonical `<algo>:<hex>`.
    #[must_use]
    pub fn canonical(&self) -> String {
        format!("{}:{}", self.algorithm, self.expected_hex)
    }
}

/// Result of verifying a file against an [`ExpectedChecksum`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChecksumResult {
    /// Computed digest matched the expected digest.
    Matched {
        /// Canonical `<algo>:<hex>` actual digest.
        actual: String,
    },
    /// Computed digest did not match the expected digest.
    Mismatch {
        /// Canonical `<algo>:<hex>` expected digest.
        expected: String,
        /// Canonical `<algo>:<hex>` actual digest.
        actual: String,
    },
}

/// Computes the hex digest of `path` using `algorithm` on a blocking thread.
pub async fn compute_file_digest(
    path: impl AsRef<Path>,
    algorithm: ChecksumAlgorithm,
) -> Result<String, CoreError> {
    let path = path.as_ref().to_path_buf();
    tokio::task::spawn_blocking(move || compute_file_digest_sync(&path, algorithm))
        .await
        .map_err(|err| CoreError::Io(std::io::Error::other(format!("hash task panicked: {err}"))))?
}

/// Verifies `path` against `expected_raw` on a blocking thread.
pub async fn verify_file_checksum(
    path: impl AsRef<Path>,
    expected_raw: &str,
) -> Result<ChecksumResult, CoreError> {
    let expected = ExpectedChecksum::parse(expected_raw)?;
    let actual_hex = compute_file_digest(path, expected.algorithm).await?;
    let actual_canonical = format!("{}:{actual_hex}", expected.algorithm);
    if actual_hex == expected.expected_hex {
        Ok(ChecksumResult::Matched {
            actual: actual_canonical,
        })
    } else {
        Ok(ChecksumResult::Mismatch {
            expected: expected.canonical(),
            actual: actual_canonical,
        })
    }
}

fn compute_file_digest_sync(
    path: &Path,
    algorithm: ChecksumAlgorithm,
) -> Result<String, CoreError> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(HASH_BUF_SIZE, file);
    let mut buf = vec![0u8; HASH_BUF_SIZE];

    match algorithm {
        ChecksumAlgorithm::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(bytes_to_hex(&hasher.finalize()))
        }
        ChecksumAlgorithm::Sha1 => {
            let mut hasher = Sha1::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(bytes_to_hex(&hasher.finalize()))
        }
        ChecksumAlgorithm::Md5 => {
            let mut hasher = Md5::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(bytes_to_hex(&hasher.finalize()))
        }
    }
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

/// Parses a `.sha256` / `.sha1` / `.md5` sidecar file (e.g. `sha256sum` output or bare digest)
/// and returns a canonical `<algo>:<hex>` checksum string for `target_filename` if found.
#[must_use]
pub fn parse_sidecar_checksum(
    content: &str,
    target_filename: &str,
    algorithm: ChecksumAlgorithm,
) -> Option<String> {
    let expected_len = algorithm.hex_len();
    let target_lower = target_filename.trim().to_ascii_lowercase();
    let mut single_bare_candidate: Option<String> = None;
    let mut non_empty_lines = 0usize;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        non_empty_lines += 1;

        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        let is_valid_hex =
            first.len() == expected_len && first.bytes().all(|b| b.is_ascii_hexdigit());
        if !is_valid_hex {
            continue;
        }

        if let Some(rest) = parts.next() {
            let file_token = rest.trim_start_matches('*');
            let base = file_token
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(file_token)
                .to_ascii_lowercase();
            if base == target_lower {
                return Some(format!(
                    "{}:{}",
                    algorithm.as_str(),
                    first.to_ascii_lowercase()
                ));
            }
        } else {
            single_bare_candidate = Some(format!(
                "{}:{}",
                algorithm.as_str(),
                first.to_ascii_lowercase()
            ));
        }
    }

    if non_empty_lines == 1 {
        single_bare_candidate
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use tempfile::NamedTempFile;

    use super::*;

    #[tokio::test]
    async fn verifies_sha256_sha1_and_md5() {
        let mut tmp = NamedTempFile::new().expect("temp file");
        tmp.write_all(b"photon download manager").expect("write");
        tmp.flush().expect("flush");

        let sha256_hex = compute_file_digest(tmp.path(), ChecksumAlgorithm::Sha256)
            .await
            .expect("sha256");
        let sha1_hex = compute_file_digest(tmp.path(), ChecksumAlgorithm::Sha1)
            .await
            .expect("sha1");
        let md5_hex = compute_file_digest(tmp.path(), ChecksumAlgorithm::Md5)
            .await
            .expect("md5");

        assert_eq!(sha256_hex.len(), 64);
        assert_eq!(sha1_hex.len(), 40);
        assert_eq!(md5_hex.len(), 32);

        let res = verify_file_checksum(tmp.path(), &format!("sha256:{sha256_hex}"))
            .await
            .expect("verify sha256");
        assert!(matches!(res, ChecksumResult::Matched { .. }));

        let res = verify_file_checksum(tmp.path(), &sha1_hex)
            .await
            .expect("verify bare sha1");
        assert!(matches!(res, ChecksumResult::Matched { .. }));

        let bad_md5 = "0".repeat(32);
        let res = verify_file_checksum(tmp.path(), &format!("md5:{bad_md5}"))
            .await
            .expect("verify bad md5");
        assert!(matches!(res, ChecksumResult::Mismatch { .. }));
    }

    #[test]
    fn rejects_invalid_checksum_specs() {
        assert!(ExpectedChecksum::parse("").is_err());
        assert!(ExpectedChecksum::parse("sha512:abcd").is_err());
        assert!(ExpectedChecksum::parse("sha256:nothex").is_err());
        assert!(ExpectedChecksum::parse("12345").is_err());
    }

    #[test]
    fn parses_sidecar_checksum_formats() {
        let hex = "a".repeat(64);
        let multi = format!(
            "# checksums\n{}  other.iso\n{} *archlinux-2026.iso\n",
            "b".repeat(64),
            hex
        );
        assert_eq!(
            parse_sidecar_checksum(&multi, "archlinux-2026.iso", ChecksumAlgorithm::Sha256),
            Some(format!("sha256:{hex}"))
        );

        let bare = format!("{hex}\n");
        assert_eq!(
            parse_sidecar_checksum(&bare, "anything.iso", ChecksumAlgorithm::Sha256),
            Some(format!("sha256:{hex}"))
        );
    }
}
