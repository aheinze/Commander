//! GNU-compatible `SHA256SUMS` / `.sha256` / `.sha512` checksum manifest
//! generation and verification in pure Rust.

use dualpane_core::{tr, tr_n};
use std::io::Read;
use std::path::{Component, Path};

use dualpane_core::{CancelToken, EntryKind, VPath};
use dualpane_vfs::Vfs;
use sha2::{Digest, Sha256, Sha512};

const BUFFER_SIZE: usize = 128 * 1_024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChecksumAlgorithm {
    Sha256,
    Sha512,
}

impl ChecksumAlgorithm {
    pub const fn default_filename(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA256SUMS",
            Self::Sha512 => "SHA512SUMS",
        }
    }

    fn from_hex_len(len: usize) -> Option<Self> {
        match len {
            64 => Some(Self::Sha256),
            128 => Some(Self::Sha512),
            _ => None,
        }
    }
}

/// Verification result for one manifest entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EntryStatus {
    Ok,
    Mismatch { expected: String, actual: String },
    Missing,
    Error(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedEntry {
    pub relative_path: String,
    pub status: EntryStatus,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ManifestReport {
    pub entries: Vec<VerifiedEntry>,
}

impl ManifestReport {
    pub fn passed(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, EntryStatus::Ok))
            .count()
    }

    pub fn failed(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, EntryStatus::Mismatch { .. }))
            .count()
    }

    pub fn missing(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, EntryStatus::Missing))
            .count()
    }

    pub fn errors(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.status, EntryStatus::Error(_)))
            .count()
    }

    pub fn summary(&self) -> String {
        let total = self.entries.len();
        let passed = self.passed();
        let failed = self.failed();
        let missing = self.missing();
        let errors = self.errors();
        if failed == 0 && missing == 0 && errors == 0 {
            tr_n!(
                total,
                "{total} file verified OK",
                "All {total} files verified OK"
            )
        } else {
            tr!(
                "{passed} OK · {failed} mismatch · {missing} missing · {errors} unreadable (of {total})",
                passed,
                failed,
                missing,
                errors,
                total
            )
        }
    }
}

pub fn hash_file(
    vfs: &dyn Vfs,
    path: &VPath,
    algorithm: ChecksumAlgorithm,
    cancel: &CancelToken,
) -> Result<String, String> {
    let mut reader = vfs.open_read(path).map_err(|error| error.to_string())?;
    let mut buffer = vec![0_u8; BUFFER_SIZE];
    match algorithm {
        ChecksumAlgorithm::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                cancel
                    .check()
                    .map_err(|_| tr("Checksum cancelled").to_owned())?;
                let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                hasher.update(&buffer[..n]);
            }
            Ok(format!("{:x}", hasher.finalize()))
        }
        ChecksumAlgorithm::Sha512 => {
            let mut hasher = Sha512::new();
            loop {
                cancel
                    .check()
                    .map_err(|_| tr("Checksum cancelled").to_owned())?;
                let n = reader.read(&mut buffer).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                hasher.update(&buffer[..n]);
            }
            Ok(format!("{:x}", hasher.finalize()))
        }
    }
}

/// Generates a GNU coreutils checksum manifest for `sources` relative to `base_dir`.
pub fn generate_manifest(
    vfs: &dyn Vfs,
    base_dir: &VPath,
    sources: &[VPath],
    algorithm: ChecksumAlgorithm,
    cancel: &CancelToken,
) -> Result<(String, usize), String> {
    let mut files = Vec::new();
    let mut stack: Vec<VPath> = sources.iter().rev().cloned().collect();
    while let Some(path) = stack.pop() {
        cancel
            .check()
            .map_err(|_| tr("Checksum cancelled").to_owned())?;
        let meta = vfs.stat(&path, false).map_err(|e| e.to_string())?;
        match meta.kind {
            EntryKind::File => files.push(path),
            EntryKind::Directory => {
                let mut children: Vec<VPath> = vfs
                    .read_dir(&path, cancel)
                    .map_err(|e| e.to_string())?
                    .filter_map(Result::ok)
                    .map(|entry| path.join_name(entry.name()))
                    .collect();
                children.sort();
                for child in children.into_iter().rev() {
                    stack.push(child);
                }
            }
            _ => {}
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(tr("No regular files selected to hash").to_owned());
    }
    let mut output = String::new();
    for file in &files {
        let digest = hash_file(vfs, file, algorithm, cancel)?;
        let relative = file
            .as_path()
            .strip_prefix(base_dir.as_path())
            .unwrap_or(file.as_path())
            .to_string_lossy();
        output.push_str(&format!("{digest}  {relative}\n"));
    }
    Ok((output, files.len()))
}

/// Parses and verifies a GNU checksum manifest file (`SHA256SUMS`, `.sha256`, `.sha512`).
pub fn verify_manifest(
    vfs: &dyn Vfs,
    manifest_path: &VPath,
    cancel: &CancelToken,
) -> Result<ManifestReport, String> {
    cancel
        .check()
        .map_err(|_| tr("Verification cancelled").to_owned())?;
    let base_dir = manifest_path
        .parent()
        .ok_or_else(|| tr("Manifest has no parent directory").to_owned())?;
    let mut raw = String::new();
    vfs.open_read(manifest_path)
        .map_err(|e| tr!("Could not open manifest: {e}", e))?
        .take(4 * 1_024 * 1_024)
        .read_to_string(&mut raw)
        .map_err(|e| tr!("Could not read manifest: {e}", e))?;

    let mut report = ManifestReport::default();
    for line in raw.lines() {
        cancel
            .check()
            .map_err(|_| tr("Verification cancelled").to_owned())?;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((expected_hex, rel_path)) = parse_manifest_line(trimmed) else {
            continue;
        };
        let Some(algorithm) = ChecksumAlgorithm::from_hex_len(expected_hex.len()) else {
            report.entries.push(VerifiedEntry {
                relative_path: rel_path.to_owned(),
                status: EntryStatus::Error(tr("Unsupported hash length").to_owned()),
            });
            continue;
        };
        let rel = Path::new(rel_path);
        if rel.is_absolute()
            || rel.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            report.entries.push(VerifiedEntry {
                relative_path: rel_path.to_owned(),
                status: EntryStatus::Error(
                    tr("Refused unsafe path outside manifest directory").to_owned(),
                ),
            });
            continue;
        }
        let full = VPath::from(base_dir.as_path().join(rel));
        match vfs.stat(&full, false) {
            Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => {
                report.entries.push(VerifiedEntry {
                    relative_path: rel_path.to_owned(),
                    status: EntryStatus::Missing,
                });
            }
            Err(error) => {
                report.entries.push(VerifiedEntry {
                    relative_path: rel_path.to_owned(),
                    status: EntryStatus::Error(error.to_string()),
                });
            }
            Ok(_) => match hash_file(vfs, &full, algorithm, cancel) {
                Ok(actual) if actual.eq_ignore_ascii_case(expected_hex) => {
                    report.entries.push(VerifiedEntry {
                        relative_path: rel_path.to_owned(),
                        status: EntryStatus::Ok,
                    });
                }
                Ok(actual) => {
                    report.entries.push(VerifiedEntry {
                        relative_path: rel_path.to_owned(),
                        status: EntryStatus::Mismatch {
                            expected: expected_hex.to_lowercase(),
                            actual,
                        },
                    });
                }
                Err(error) => {
                    report.entries.push(VerifiedEntry {
                        relative_path: rel_path.to_owned(),
                        status: EntryStatus::Error(error),
                    });
                }
            },
        }
    }
    if report.entries.is_empty() {
        return Err(tr("No valid checksum entries found in manifest").to_owned());
    }
    Ok(report)
}

fn parse_manifest_line(line: &str) -> Option<(&str, &str)> {
    let split = line.find(|ch: char| ch.is_ascii_whitespace())?;
    let hash = &line[..split];
    if !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rest = line[split..].trim_start();
    let path = rest.strip_prefix('*').unwrap_or(rest).trim();
    (!path.is_empty()).then_some((hash, path))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use dualpane_vfs::LocalFs;

    use super::*;

    #[test]
    fn generates_and_verifies_sha256_manifest_with_mismatch_and_missing() {
        let fixture = tempfile::tempdir().unwrap();
        let root = VPath::from(fixture.path());
        fs::create_dir_all(fixture.path().join("sub")).unwrap();
        let a = fixture.path().join("a.txt");
        let b = fixture.path().join("sub/b.txt");
        fs::write(&a, b"alpha").unwrap();
        fs::write(&b, b"beta").unwrap();

        let cancel = CancelToken::new();
        let (manifest, count) = generate_manifest(
            &LocalFs,
            &root,
            &[
                VPath::from(a.as_path()),
                VPath::from(fixture.path().join("sub")),
            ],
            ChecksumAlgorithm::Sha256,
            &cancel,
        )
        .unwrap();
        assert_eq!(count, 2);
        let manifest_path = fixture.path().join("SHA256SUMS");
        fs::write(&manifest_path, &manifest).unwrap();

        let ok_report =
            verify_manifest(&LocalFs, &VPath::from(manifest_path.as_path()), &cancel).unwrap();
        assert_eq!(ok_report.passed(), 2);
        assert_eq!(ok_report.failed(), 0);
        assert_eq!(ok_report.missing(), 0);

        // Tamper with a.txt and remove sub/b.txt
        fs::write(&a, b"tampered").unwrap();
        fs::remove_file(&b).unwrap();
        let bad_report =
            verify_manifest(&LocalFs, &VPath::from(manifest_path.as_path()), &cancel).unwrap();
        assert_eq!(bad_report.passed(), 0);
        assert_eq!(bad_report.failed(), 1);
        assert_eq!(bad_report.missing(), 1);
    }
}
