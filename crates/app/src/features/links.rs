//! Symbolic link and hard link creation, atomic retargeting, and broken-link checks.

use dualpane_core::tr;
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use dualpane_core::{EntryKind, VPath};
use dualpane_vfs::Vfs;

static NEXT_LINK_TEMP: AtomicU64 = AtomicU64::new(1);

fn validate_link_name(name: &OsStr) -> Result<(), String> {
    if name.is_empty()
        || name == OsStr::new(".")
        || name == OsStr::new("..")
        || name.to_string_lossy().contains('/')
    {
        return Err(tr("Enter a valid link name without path separators").to_owned());
    }
    Ok(())
}

/// Creates a symbolic link `link_dir/link_name` pointing to `target`.
/// Refuses to overwrite any existing entry.
pub fn create_symlink(
    vfs: &dyn Vfs,
    target: &VPath,
    link_dir: &VPath,
    link_name: &OsStr,
) -> Result<VPath, String> {
    validate_link_name(link_name)?;
    if target.as_path().as_os_str().is_empty() {
        return Err(tr("Symlink target cannot be empty").to_owned());
    }
    let link_path = link_dir.join_name(link_name);
    if vfs.stat(&link_path, false).is_ok() {
        return Err(tr!(
            "{path} already exists",
            path = link_path.as_path().display()
        ));
    }
    vfs.create_symlink(target, &link_path)
        .map_err(|error| tr!("Could not create symbolic link: {error}", error))?;
    Ok(link_path)
}

/// Creates a hard link `link_dir/link_name` pointing to an existing regular file `source`.
/// Refuses to overwrite any existing entry.
pub fn create_hard_link(
    vfs: &dyn Vfs,
    source: &VPath,
    link_dir: &VPath,
    link_name: &OsStr,
) -> Result<VPath, String> {
    validate_link_name(link_name)?;
    let meta = vfs
        .stat(source, false)
        .map_err(|error| tr!("Could not inspect source file: {error}", error))?;
    if meta.kind != EntryKind::File {
        return Err(tr("Hard links can only be created for regular files").to_owned());
    }
    let link_path = link_dir.join_name(link_name);
    if vfs.stat(&link_path, false).is_ok() {
        return Err(tr!(
            "{path} already exists",
            path = link_path.as_path().display()
        ));
    }
    vfs.hard_link(source, &link_path)
        .map_err(|error| tr!("Could not create hard link: {error}", error))?;
    Ok(link_path)
}

/// Atomically updates an existing symbolic link to point to `new_target`.
pub fn retarget_symlink(vfs: &dyn Vfs, link: &VPath, new_target: &VPath) -> Result<(), String> {
    if new_target.as_path().as_os_str().is_empty() {
        return Err(tr("Symlink target cannot be empty").to_owned());
    }
    let meta = vfs
        .stat(link, false)
        .map_err(|error| tr!("Could not inspect link: {error}", error))?;
    if meta.kind != EntryKind::Symlink {
        return Err(tr!(
            "{path} is not a symbolic link",
            path = link.as_path().display()
        ));
    }
    let parent = link
        .parent()
        .ok_or_else(|| tr("Cannot retarget a root path").to_owned())?;
    let id = NEXT_LINK_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join_name(&OsString::from(format!(".commander-link-tmp-{id:x}")));
    vfs.create_symlink(new_target, &temp)
        .map_err(|error| tr!("Could not stage updated symlink: {error}", error))?;
    if let Err(error) = vfs.rename(&temp, link) {
        let _ = vfs.remove(&temp, EntryKind::Symlink);
        return Err(tr!("Could not replace symbolic link: {error}", error));
    }
    Ok(())
}

/// Returns the link target and whether the symlink is broken for a local path.
pub fn inspect_local_symlink(path: &Path) -> Option<(String, bool)> {
    let target = std::fs::read_link(path).ok()?;
    let broken = std::fs::metadata(path).is_err();
    Some((target.to_string_lossy().into_owned(), broken))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use dualpane_vfs::LocalFs;

    use super::*;

    #[test]
    fn creates_retargets_and_detects_broken_symlinks_and_hardlinks() {
        let fixture = tempfile::tempdir().unwrap();
        let file = fixture.path().join("hello.txt");
        fs::write(&file, b"payload").unwrap();

        let dir = VPath::from(fixture.path());
        let link = create_symlink(
            &LocalFs,
            &VPath::from(file.as_path()),
            &dir,
            OsStr::new("hello.link"),
        )
        .unwrap();
        assert_eq!(
            inspect_local_symlink(link.as_path()),
            Some((file.to_string_lossy().into_owned(), false))
        );

        let missing = fixture.path().join("does-not-exist");
        retarget_symlink(&LocalFs, &link, &VPath::from(missing.as_path())).unwrap();
        assert_eq!(
            inspect_local_symlink(link.as_path()),
            Some((missing.to_string_lossy().into_owned(), true))
        );

        let hard = create_hard_link(
            &LocalFs,
            &VPath::from(file.as_path()),
            &dir,
            OsStr::new("hello.hard"),
        )
        .unwrap();
        assert_eq!(fs::read(hard.as_path()).unwrap(), b"payload");
        // Refuses to overwrite existing entries.
        assert!(
            create_hard_link(
                &LocalFs,
                &VPath::from(file.as_path()),
                &dir,
                OsStr::new("hello.hard"),
            )
            .is_err()
        );
    }
}
