//! GNU-compatible `SHA256SUMS` / `.sha256` / `.sha512` checksum manifest
//! generation and verification in pure Rust.

use dualpane_core::{tr, tr_n};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path};

use dualpane_core::{CancelToken, EntryKind, VPath};
use dualpane_vfs::Vfs;
use sha2::{Digest, Sha256, Sha512};

const BUFFER_SIZE: usize = 128 * 1_024;
/// Longer than any path, so that a file without lines is not read as one.
const LONGEST_LINE: u64 = 64 * 1_024;
/// Lines without a checksum after which a file does not pass for a manifest.
const FOREIGN_LINES: usize = 1_000;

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
    /// Lines that may name files which were not checked.
    pub unreadable_lines: usize,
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
        if failed == 0 && missing == 0 && errors == 0 && self.unreadable_lines == 0 {
            tr_n!(
                total,
                "{total} file verified OK",
                "All {total} files verified OK"
            )
        } else {
            let summary = tr!(
                "{passed} OK · {failed} mismatch · {missing} missing · {errors} unreadable (of {total})",
                passed,
                failed,
                missing,
                errors,
                total
            );
            if self.unreadable_lines == 0 {
                return summary;
            }
            let lines = tr_n!(
                count = self.unreadable_lines,
                "{count} line of the list was not understood",
                "{count} lines of the list were not understood"
            );
            format!("{summary} · {lines}")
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
) -> Result<(Vec<u8>, usize), String> {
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
                    .map(|entry| entry.map(|entry| path.join_name(entry.name())))
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?;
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
    let mut output = Vec::new();
    for file in &files {
        let digest = hash_file(vfs, file, algorithm, cancel)?;
        let relative = file
            .as_path()
            .strip_prefix(base_dir.as_path())
            .unwrap_or(file.as_path());
        write_manifest_line(&mut output, &digest, relative);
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
    let mut manifest = BufReader::new(
        vfs.open_read(manifest_path)
            .map_err(|e| tr!("Could not open manifest: {e}", e))?,
    );

    let mut report = ManifestReport::default();
    let mut line = Vec::new();
    loop {
        cancel
            .check()
            .map_err(|_| tr("Verification cancelled").to_owned())?;
        line.clear();
        let length = (&mut manifest)
            .take(LONGEST_LINE)
            .read_until(b'\n', &mut line)
            .map_err(|e| tr!("Could not read manifest: {e}", e))?;
        if length == 0 {
            break;
        }
        let line = line.strip_suffix(b"\n").unwrap_or(&line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let line = line.strip_prefix("\u{feff}".as_bytes()).unwrap_or(line);
        if line.trim_ascii().is_empty() || line.starts_with(b"#") {
            continue;
        }
        let Some((expected_hex, name)) = parse_manifest_line(line) else {
            report.unreadable_lines += 1;
            if report.entries.is_empty() && report.unreadable_lines > FOREIGN_LINES {
                break;
            }
            continue;
        };
        let rel = Path::new(OsStr::from_bytes(&name));
        let rel_path = rel.to_string_lossy();
        let Some(algorithm) = ChecksumAlgorithm::from_hex_len(expected_hex.len()) else {
            report.entries.push(VerifiedEntry {
                relative_path: rel_path.into_owned(),
                status: EntryStatus::Error(tr("Unsupported hash length").to_owned()),
            });
            continue;
        };
        if rel.is_absolute()
            || rel.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            report.entries.push(VerifiedEntry {
                relative_path: rel_path.into_owned(),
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
                    relative_path: rel_path.into_owned(),
                    status: EntryStatus::Missing,
                });
            }
            Err(error) => {
                report.entries.push(VerifiedEntry {
                    relative_path: rel_path.into_owned(),
                    status: EntryStatus::Error(error.to_string()),
                });
            }
            Ok(_) => match hash_file(vfs, &full, algorithm, cancel) {
                Ok(actual) if actual.eq_ignore_ascii_case(expected_hex) => {
                    report.entries.push(VerifiedEntry {
                        relative_path: rel_path.into_owned(),
                        status: EntryStatus::Ok,
                    });
                }
                Ok(actual) => {
                    report.entries.push(VerifiedEntry {
                        relative_path: rel_path.into_owned(),
                        status: EntryStatus::Mismatch {
                            expected: expected_hex.to_lowercase(),
                            actual,
                        },
                    });
                }
                Err(error) => {
                    report.entries.push(VerifiedEntry {
                        relative_path: rel_path.into_owned(),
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

/// Names with line breaks or backslashes are escaped, which a backslash at the
/// start of the line announces.
fn write_manifest_line(output: &mut Vec<u8>, digest: &str, path: &Path) {
    let name = path.as_os_str().as_bytes();
    let mut escaped = Vec::with_capacity(name.len());
    for byte in name {
        match byte {
            b'\\' => escaped.extend(br"\\"),
            b'\n' => escaped.extend(br"\n"),
            b'\r' => escaped.extend(br"\r"),
            byte => escaped.push(*byte),
        }
    }
    if escaped.len() != name.len() {
        output.push(b'\\');
    }
    output.extend(digest.as_bytes());
    output.extend(b"  ");
    output.extend(escaped);
    output.push(b'\n');
}

fn unescape(name: &[u8]) -> Option<Vec<u8>> {
    let mut plain = Vec::with_capacity(name.len());
    let mut bytes = name.iter();
    while let Some(byte) = bytes.next() {
        plain.push(match byte {
            b'\\' => match bytes.next()? {
                b'\\' => b'\\',
                b'n' => b'\n',
                b'r' => b'\r',
                _ => return None,
            },
            byte => *byte,
        });
    }
    Some(plain)
}

/// Reads `HASH  name`, `HASH *name` and the tagged `SHA256 (name) = HASH`.
/// Everything after the separator belongs to the name, also spaces.
fn parse_manifest_line(line: &[u8]) -> Option<(&str, Vec<u8>)> {
    let line = line.trim_ascii_start();
    let plain = line.strip_prefix(b"\\").unwrap_or(line);
    let tagged = ["SHA256 (", "SHA512 ("]
        .iter()
        .find_map(|tag| plain.strip_prefix(tag.as_bytes()));
    let (hash, name) = if let Some(rest) = tagged {
        let end = rest.windows(4).rposition(|part| part == b") = ")?;
        (rest[end + 4..].trim_ascii_end(), &rest[..end])
    } else {
        let end = plain.iter().position(u8::is_ascii_whitespace)?;
        let rest = &plain[end + 1..];
        let name = rest
            .strip_prefix(b" ")
            .or_else(|| rest.strip_prefix(b"*"))
            .unwrap_or(rest);
        (&plain[..end], name)
    };
    if name.is_empty() || !hash.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let name = if plain.len() < line.len() {
        unescape(name)?
    } else {
        name.to_vec()
    };
    Some((std::str::from_utf8(hash).ok()?, name))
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

    fn sums(folder: &Path, manifest: &[u8]) -> Result<ManifestReport, String> {
        let path = folder.join("SHA256SUMS");
        fs::write(&path, manifest).unwrap();
        verify_manifest(&LocalFs, &VPath::from(path), &CancelToken::new())
    }

    fn unusual_names(folder: &Path) -> Vec<&'static OsStr> {
        let names: Vec<_> = [
            &b" leading space"[..],
            b"*star",
            b"trailing space ",
            b"line\nbreak",
            br"back\slash",
            b"caf\xe9",
            b"plain",
        ]
        .into_iter()
        .map(OsStr::from_bytes)
        .collect();
        for name in &names {
            fs::write(folder.join(name), name.as_bytes()).unwrap();
        }
        names
    }

    #[test]
    fn every_name_in_a_manifest_is_checked() {
        let files = tempfile::tempdir().unwrap();
        let names = unusual_names(files.path());
        let (manifest, count) = generate_manifest(
            &LocalFs,
            &files.path().into(),
            &[files.path().into()],
            ChecksumAlgorithm::Sha256,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(count, names.len());
        let report = sums(files.path(), &manifest).unwrap();
        assert_eq!(report.passed(), names.len(), "{report:?}");
        assert_eq!(
            report.summary(),
            format!("All {} files verified OK", names.len())
        );
        for name in names {
            let path = files.path().join(name);
            fs::write(&path, "changed").unwrap();
            let report = sums(files.path(), &manifest).unwrap();
            assert_eq!(report.failed(), 1, "{name:?}");
            fs::write(&path, name.as_bytes()).unwrap();
        }
    }

    #[test]
    fn manifests_are_exchanged_with_coreutils() {
        if std::process::Command::new("sha256sum")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("sha256sum is not installed");
            return;
        }
        let files = tempfile::tempdir().unwrap();
        let names = unusual_names(files.path());
        for option in ["--text", "--binary", "--tag"] {
            let manifest = std::process::Command::new("sha256sum")
                .args([option, "--"])
                .args(&names)
                .current_dir(files.path())
                .output()
                .unwrap()
                .stdout;
            let report = sums(files.path(), &manifest).unwrap();
            assert_eq!(report.passed(), names.len(), "{option}: {report:?}");
            fs::remove_file(files.path().join("SHA256SUMS")).unwrap();
        }
        let (manifest, _) = generate_manifest(
            &LocalFs,
            &files.path().into(),
            &[files.path().into()],
            ChecksumAlgorithm::Sha256,
            &CancelToken::new(),
        )
        .unwrap();
        let list = tempfile::NamedTempFile::new().unwrap();
        fs::write(list.path(), manifest).unwrap();
        let checked = std::process::Command::new("sha256sum")
            .args(["--check", "--strict"])
            .arg(list.path())
            .current_dir(files.path())
            .output()
            .unwrap();
        assert!(checked.status.success(), "{checked:?}");
    }

    #[test]
    fn a_manifest_is_never_verified_only_in_part() {
        let files = tempfile::tempdir().unwrap();
        fs::write(files.path().join("a"), "a").unwrap();
        let hash = hash_file(
            &LocalFs,
            &files.path().join("a").into(),
            ChecksumAlgorithm::Sha256,
            &CancelToken::new(),
        )
        .unwrap();
        // More than the 4 MiB that used to be read.
        let good = format!("{hash}  a\n");
        let mut long = format!("#{}\n", "x".repeat(60_000)).repeat(80);
        long.push_str(&good);
        long.push_str(&format!("{hash}  missing\n"));
        let report = sums(files.path(), long.as_bytes()).unwrap();
        assert_eq!((report.passed(), report.missing()), (1, 1));

        let report = sums(
            files.path(),
            format!("\u{feff}{good}\r\n{hash}  a\r\nnot a checksum\nMD5 (a) = 0cc1\n").as_bytes(),
        )
        .unwrap();
        assert_eq!((report.passed(), report.unreadable_lines), (2, 2));
        assert_eq!(
            report.summary(),
            "2 OK · 0 mismatch · 0 missing · 0 unreadable (of 2) · 2 lines of the list were not understood"
        );
        assert!(sums(files.path(), &vec![0; 1 << 20]).is_err());
    }
}
