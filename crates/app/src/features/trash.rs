//! Native XDG Trash browsing, restoration, and emptying.

use dualpane_core::{tr, tr_n};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

use dualpane_core::{CancelToken, EntryKind, VPath};
use dualpane_vfs::Vfs;

/// Parsed metadata from an XDG `.trashinfo` file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrashEntryInfo {
    pub original_path: VPath,
    pub deletion_date: Option<String>,
    pub info_path: VPath,
}

/// Returns the user's XDG Trash root (`$XDG_DATA_HOME/Trash` or `~/.local/share/Trash`).
pub fn trash_root() -> Option<PathBuf> {
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(data_home).join("Trash"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".local/share/Trash"))
}

/// Returns the `files/` directory of the user's XDG Trash.
pub fn trash_files_dir() -> Option<VPath> {
    trash_root().map(|root| VPath::from(root.join("files")))
}

/// Ensures the user's XDG Trash `files/` and `info/` directories exist and
/// returns the `files/` path for browsing.
pub fn ensure_trash_files_dir() -> Result<VPath, String> {
    let root =
        trash_root().ok_or_else(|| tr("Could not determine XDG Trash directory").to_owned())?;
    let files = root.join("files");
    let info = root.join("info");
    fs::create_dir_all(&files).map_err(|error| tr!("Could not prepare Trash: {error}", error))?;
    fs::create_dir_all(&info)
        .map_err(|error| tr!("Could not prepare Trash info: {error}", error))?;
    Ok(VPath::from(files))
}

/// Returns `true` when `path` is the XDG Trash `files/` directory or inside it.
pub fn is_in_trash(path: &VPath) -> bool {
    trash_files_dir().is_some_and(|files| path.as_path().starts_with(files.as_path()))
}

/// Reads and parses the `.trashinfo` record corresponding to a trashed item.
pub fn read_trash_info(trashed_item: &VPath) -> Option<TrashEntryInfo> {
    let files_dir = trashed_item.parent()?;
    if files_dir.file_name() != Some(OsStr::new("files")) {
        return None;
    }
    let root = files_dir.parent()?;
    let info_path = info_path(trashed_item)?;
    let content = fs::read_to_string(info_path.as_path()).ok()?;
    parse_trash_info(&content, root.as_path(), info_path)
}

/// Where the record of an item in `files/` belongs.
fn info_path(trashed_item: &VPath) -> Option<VPath> {
    let root = trashed_item.parent()?.parent()?;
    let mut name = OsString::from(trashed_item.file_name()?);
    name.push(".trashinfo");
    Some(root.join_name(OsStr::new("info")).join_name(&name))
}

fn parse_trash_info(content: &str, trash_root: &Path, info_path: VPath) -> Option<TrashEntryInfo> {
    let mut in_section = false;
    let mut raw_path: Option<&str> = None;
    let mut deletion_date: Option<String> = None;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = trimmed == "[Trash Info]";
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("Path=") {
            raw_path = Some(value);
        } else if let Some(value) = trimmed.strip_prefix("DeletionDate=") {
            deletion_date = Some(value.to_owned());
        }
    }
    let decoded = decode_trash_path(raw_path?);
    let original = if decoded.is_absolute() {
        decoded
    } else {
        dualpane_engine::trash_top_directory(trash_root)
            .or_else(|| trash_root.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| trash_root.to_path_buf())
            .join(decoded)
    };
    Some(TrashEntryInfo {
        original_path: VPath::from(original),
        deletion_date,
        info_path,
    })
}

fn decode_trash_path(input: &str) -> PathBuf {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(OsString::from_vec(out))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(&out).into_owned())
    }
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Restores trashed items back to their recorded `.trashinfo` original paths.
/// Refuses to overwrite existing destinations.
pub fn restore_from_trash(vfs: &dyn Vfs, items: &[VPath]) -> Result<usize, String> {
    let mut restored = 0;
    for item in items {
        let info = read_trash_info(item).ok_or_else(|| {
            tr!(
                "No .trashinfo metadata found for {path}",
                path = item.as_path().display()
            )
        })?;
        if let Some(parent) = info.original_path.parent()
            && !parent.as_path().exists()
        {
            fs::create_dir_all(parent.as_path()).map_err(|error| {
                tr!(
                    "Could not recreate parent folder {path}: {error}",
                    path = parent.as_path().display(),
                    error
                )
            })?;
        }
        vfs.rename_noreplace(item, &info.original_path)
            .map_err(|error| {
                tr!(
                    "Could not restore {path} to {path2}: {error}",
                    path = item.as_path().display(),
                    path2 = info.original_path.as_path().display(),
                    error
                )
            })?;
        let _ = vfs.remove(&info.info_path, EntryKind::File);
        restored += 1;
    }
    Ok(restored)
}

/// Permanently removes selected trashed items and their `.trashinfo` records. An
/// item that cannot be removed keeps its record and does not hold up the others.
pub fn delete_from_trash(vfs: &dyn Vfs, items: &[VPath]) -> Result<usize, String> {
    let mut removed = 0;
    let mut kept = 0;
    let mut first_error = None;
    for item in items {
        let result = vfs
            .stat(item, false)
            .map_err(|error| error.to_string())
            .and_then(|metadata| {
                dualpane_engine::remove_tree(vfs, item, metadata.kind)
                    .map_err(|error| error.message)
            });
        match result {
            Ok(()) => {
                if let Some(info_path) = info_path(item) {
                    let _ = vfs.remove(&info_path, EntryKind::File);
                }
                removed += 1;
            }
            Err(error) => {
                kept += 1;
                first_error.get_or_insert(error);
            }
        }
    }
    match first_error {
        None => Ok(removed),
        Some(error) => Err(tr_n!(
            count = kept,
            "{count} item stays in Trash: {error}",
            "{count} items stay in Trash: {error}",
            error
        )),
    }
}

/// A record is written before its item arrives, so a younger one without an item
/// may belong to something that is on its way.
const ARRIVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// Empties the given Trash root (`files/` and `info/`). Items that arrive meanwhile
/// stay, together with the record of where they came from.
pub fn empty_trash_at(vfs: &dyn Vfs, root: &Path) -> Result<usize, String> {
    let list = |name: &str| -> Result<Vec<VPath>, String> {
        let folder = VPath::from(root.join(name));
        if !folder.as_path().is_dir() {
            return Ok(Vec::new());
        }
        vfs.read_dir(&folder, &CancelToken::new())
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| folder.join_name(entry.name())))
                    .collect()
            })
            .map_err(|error| error.to_string())
    };
    let records = list("info")?;
    let result = delete_from_trash(vfs, &list("files")?);
    for record in records {
        // Unfinished records have names of their own and never belong to an item.
        let owner = record
            .file_name()
            .and_then(|name| Path::new(name).file_stem())
            .map(|name| root.join("files").join(name));
        let waiting = owner.is_some_and(|owner| fs::symlink_metadata(owner).is_ok())
            || fs::symlink_metadata(record.as_path())
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|written| written.elapsed().map_or(true, |age| age < ARRIVAL));
        if !waiting && let Ok(metadata) = vfs.stat(&record, false) {
            let _ = dualpane_engine::remove_tree(vfs, &record, metadata.kind);
        }
    }
    result
}

/// Empties the user's XDG Trash.
pub fn empty_trash(vfs: &dyn Vfs) -> Result<usize, String> {
    let root =
        trash_root().ok_or_else(|| tr("Could not determine XDG Trash directory").to_owned())?;
    empty_trash_at(vfs, &root)
}

#[cfg(test)]
mod tests {
    use dualpane_vfs::LocalFs;

    use super::*;

    #[test]
    fn parses_trashinfo_restores_and_empties_trash() {
        let fixture = tempfile::tempdir().unwrap();
        let trash = fixture.path().join("Trash");
        let files = trash.join("files");
        let info = trash.join("info");
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&info).unwrap();

        let original_dir = fixture.path().join("restored/sub");
        let original_file = original_dir.join("note with space.txt");
        let trashed_file = files.join("note with space.txt");
        fs::write(&trashed_file, b"saved").unwrap();
        let encoded = original_file.to_string_lossy().replace(' ', "%20");
        fs::write(
            info.join("note with space.txt.trashinfo"),
            format!("[Trash Info]\nPath={encoded}\nDeletionDate=2026-12-03T01:00:00\n"),
        )
        .unwrap();

        let parsed = read_trash_info(&VPath::from(trashed_file.as_path())).expect("trashinfo");
        assert_eq!(parsed.original_path, VPath::from(original_file.as_path()));
        assert_eq!(parsed.deletion_date.as_deref(), Some("2026-12-03T01:00:00"));

        assert_eq!(
            restore_from_trash(&LocalFs, &[VPath::from(trashed_file.as_path())]).unwrap(),
            1
        );
        assert_eq!(fs::read(&original_file).unwrap(), b"saved");
        assert!(!trashed_file.exists());
        assert!(!info.join("note with space.txt.trashinfo").exists());

        // Emptying removes both files and nested folders plus info records.
        fs::create_dir_all(files.join("folder")).unwrap();
        fs::write(files.join("folder/inner.txt"), b"x").unwrap();
        fs::write(info.join("folder.trashinfo"), "[Trash Info]\nPath=/tmp/f\n").unwrap();
        assert_eq!(empty_trash_at(&LocalFs, &trash).unwrap(), 1);
        assert_eq!(fs::read_dir(&files).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&info).unwrap().count(), 0);
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn emptying_continues_after_an_item_that_stays() {
        use std::os::unix::fs::PermissionsExt as _;
        let fixture = tempfile::tempdir().unwrap();
        let trash = fixture.path().join("Trash");
        let (files, info) = (trash.join("files"), trash.join("info"));
        fs::create_dir_all(files.join("b/locked")).unwrap();
        fs::create_dir_all(&info).unwrap();
        fs::write(files.join("b/locked/file"), b"x").unwrap();
        fs::write(files.join("a"), b"x").unwrap();
        fs::write(files.join("c"), b"x").unwrap();
        for name in ["a", "b", "c"] {
            fs::write(
                info.join(format!("{name}.trashinfo")),
                "[Trash Info]\nPath=/x\n",
            )
            .unwrap();
        }
        let locked = files.join("b/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::write(locked.join("probe"), b"").is_ok() {
            return; // Nothing stays when an administrator empties the trash.
        }
        let error = empty_trash_at(&LocalFs, &trash).unwrap_err();
        assert!(error.starts_with("1 item stays in Trash: "), "{error}");
        assert_eq!(names(&files), ["b"]);
        assert_eq!(names(&info), ["b.trashinfo"]);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(empty_trash_at(&LocalFs, &trash), Ok(1));
        assert!(names(&files).is_empty() && names(&info).is_empty());
    }

    #[test]
    fn emptying_keeps_the_records_of_items_on_their_way() {
        let fixture = tempfile::tempdir().unwrap();
        let trash = fixture.path().join("Trash");
        let (files, info) = (trash.join("files"), trash.join("info"));
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&info).unwrap();
        for (name, age) in [
            ("arriving.trashinfo", 1),
            ("orphan.trashinfo", 600),
            (".dualpane-tmp-trashinfo-0000000000000000", 600),
        ] {
            let record = info.join(name);
            fs::write(&record, "[Trash Info]\nPath=/x\n").unwrap();
            fs::File::open(&record)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age))
                .unwrap();
        }
        assert_eq!(empty_trash_at(&LocalFs, &trash), Ok(0));
        assert_eq!(names(&info), ["arriving.trashinfo"]);
    }

    #[test]
    fn records_on_other_disks_start_at_their_top_folder() {
        let fixture = tempfile::tempdir().unwrap();
        for trash in [".Trash-1000", ".Trash/1000"] {
            let root = fixture.path().join(trash);
            fs::create_dir_all(root.join("files")).unwrap();
            fs::create_dir_all(root.join("info")).unwrap();
            let item = VPath::from(root.join("files/item"));
            for path in [
                "folder/an%20item".to_owned(),
                format!("{}/folder/an%20item", fixture.path().display()),
            ] {
                fs::write(
                    root.join("info/item.trashinfo"),
                    format!("[Trash Info]\nPath={path}\n"),
                )
                .unwrap();
                assert_eq!(
                    read_trash_info(&item).unwrap().original_path,
                    VPath::from(fixture.path().join("folder/an item"))
                );
            }
        }
    }
}
