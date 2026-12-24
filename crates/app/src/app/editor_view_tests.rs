use super::*;
use std::fs;
use std::io::{Cursor, Seek};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::sync::atomic::{AtomicUsize, Ordering};

use dualpane_core::{Capabilities, Entry, Metadata, SizeHint};
use dualpane_vfs::{ReadSeek, Result as VfsResult, WriteSeek};

#[test]
fn quick_editor_loads_saves_atomically_and_detects_external_edits() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("config.toml");
    fs::write(&file, "key = 1\n").unwrap();
    let vpath = VPath::from(file.as_path());

    let (text, mtime) = load_editable_text(&LocalFs, &vpath).unwrap();
    assert_eq!(text, "key = 1\n");

    let updated = save_editable_text(&LocalFs, &vpath, mtime, "key = 2\n", Access::User).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "key = 2\n");
    assert_eq!(updated.size, 8);

    // Stale mtime is rejected cleanly.
    let stale = Version {
        modified: Some(dualpane_core::Timestamp {
            seconds: 1,
            nanoseconds: 0,
        }),
        ..updated
    };
    assert!(save_editable_text(&LocalFs, &vpath, stale, "key = 3\n", Access::User).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "key = 2\n");
}

fn edit(vfs: &dyn Vfs, path: &std::path::Path, text: &str) -> Result<Version, String> {
    let path = VPath::from(path);
    let (_, version) = load_editable_text(vfs, &path).unwrap();
    save_editable_text(vfs, &path, version, text, Access::User)
}

fn names(folder: &std::path::Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn saving_keeps_hard_links_attributes_and_permissions() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("notes.txt");
    fs::write(&file, "old").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    let attribute = |value: Option<&str>| {
        let file = gio::File::for_path(&file);
        if let Some(value) = value {
            let _ = file.set_attribute_string(
                "xattr::commander-test",
                value,
                gio::FileQueryInfoFlags::NONE,
                gio::Cancellable::NONE,
            );
        }
        extended_attributes(&VPath::from(file.path().unwrap())).unwrap()
    };
    let before = attribute(Some("kept"));

    // An ordinary file is swapped, and the new one has all of the old one's.
    let inode = fs::metadata(&file).unwrap().ino();
    edit(&LocalFs, &file, "swapped").unwrap();
    let saved = fs::metadata(&file).unwrap();
    assert_ne!(saved.ino(), inode);
    assert_eq!(saved.mode() & 0o7777, 0o640);
    assert_eq!(attribute(None), before);

    // Its other names would keep the old text, so this one is written in place.
    let link = fixture.path().join("the same.txt");
    fs::hard_link(&file, &link).unwrap();
    edit(&LocalFs, &file, "both").unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), "both");
    assert_eq!(fs::metadata(&link).unwrap().ino(), saved.ino());
    assert_eq!(attribute(None), before);
    assert_eq!(names(fixture.path()), ["notes.txt", "the same.txt"]);
}

#[test]
fn saving_neither_drops_nor_adds_access_for_others() {
    let fixture = tempfile::tempdir().unwrap();
    let set = |options: &[&str], path: &std::path::Path| {
        Command::new("setfacl")
            .args(options)
            .arg(path)
            .status()
            .is_ok_and(|status| status.success())
    };
    for listed in [true, false] {
        let file = fixture.path().join(format!("listed-{listed}.txt"));
        fs::write(&file, "old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        // New files in this folder would let one more account in.
        if listed && !set(&["-m", "u:65534:r"], &file)
            || !set(&["-d", "-m", "u:65533:rw"], fixture.path())
        {
            eprintln!("skipped: no access lists here");
            return;
        }
        let path = VPath::from(file.as_path());
        let before = extended_attributes(&path).unwrap();
        assert_eq!(
            before.iter().any(|(name, _)| name.contains("posix_acl")),
            listed
        );
        edit(&LocalFs, &file, "new").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(extended_attributes(&path).unwrap(), before);
        set(&["-k"], fixture.path());
    }
}

#[test]
fn a_write_protected_file_is_not_replaced() {
    if dualpane_platform::current_user() == 0 {
        eprintln!("skipped: root may write every file");
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("locked.txt");
    fs::write(&file, "old").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    let files = ProtectedFs::probing(Arc::new(LocalFs));
    let error = edit(&files, &file, "new").unwrap_err();
    assert!(error.contains("write-protected"), "{error}");
    assert!(files.denied(), "an administrator is offered");
    assert_eq!(fs::read_to_string(&file).unwrap(), "old");
    assert_eq!(names(fixture.path()), ["locked.txt"]);
}

/// Loses what is written to existing files, as often as asked.
struct FaultyFs {
    faults: AtomicUsize,
    /// Reports success, like a network folder whose upload fails later.
    silent: bool,
}

struct FullDisk(Cursor<Vec<u8>>);
impl Write for FullDisk {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::StorageFull.into())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Seek for FullDisk {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(to)
    }
}

impl Vfs for FaultyFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> VfsResult<Box<dyn Iterator<Item = VfsResult<Entry>> + Send>> {
        LocalFs.read_dir(path, cancel)
    }
    fn stat(&self, path: &VPath, follow: bool) -> VfsResult<Metadata> {
        LocalFs.stat(path, follow)
    }
    fn open_read(&self, path: &VPath) -> VfsResult<Box<dyn ReadSeek>> {
        LocalFs.open_read(path)
    }
    fn open_write(&self, path: &VPath) -> VfsResult<Box<dyn WriteSeek>> {
        LocalFs.open_write(path)
    }
    fn create_write(&self, path: &VPath, hint: SizeHint) -> VfsResult<Box<dyn WriteSeek>> {
        LocalFs.create_write(path, hint)
    }
    fn rewrite(&self, path: &VPath) -> VfsResult<Box<dyn WriteSeek>> {
        let left = self
            .faults
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            });
        if left.is_err() {
            return LocalFs.rewrite(path);
        }
        let lost = Cursor::new(Vec::new());
        if self.silent {
            return Ok(Box::new(lost));
        }
        drop(LocalFs.rewrite(path)?);
        Ok(Box::new(FullDisk(lost)))
    }
    fn sync_file(&self, path: &VPath) -> VfsResult<()> {
        LocalFs.sync_file(path)
    }
    fn rename(&self, from: &VPath, to: &VPath) -> VfsResult<()> {
        LocalFs.rename(from, to)
    }
    fn remove(&self, path: &VPath, kind: EntryKind) -> VfsResult<()> {
        LocalFs.remove(path, kind)
    }
    fn capabilities(&self) -> Capabilities {
        LocalFs.capabilities()
    }
}

#[test]
fn a_failed_write_in_place_never_loses_the_old_content() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("a.txt");
    fs::write(&file, "old").unwrap();
    fs::hard_link(&file, fixture.path().join("b.txt")).unwrap();
    let faulty = |faults| FaultyFs {
        faults: AtomicUsize::new(faults),
        silent: false,
    };
    edit(&faulty(1), &file, "new").unwrap_err();
    assert_eq!(fs::read_to_string(&file).unwrap(), "old");
    assert_eq!(names(fixture.path()), ["a.txt", "b.txt"]);

    // Not even the old content can be written back: it stays next to the file.
    let error = edit(&faulty(2), &file, "new").unwrap_err();
    let kept = fixture.path().join(&names(fixture.path())[0]);
    assert_eq!(fs::read_to_string(&kept).unwrap(), "old");
    assert!(error.contains(&kept.display().to_string()), "{error}");
}

#[test]
fn a_network_folder_that_loses_the_upload_is_noticed() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("remote.txt");
    fs::write(&file, "old").unwrap();
    let path = VPath::from(file.as_path());
    let folder = FaultyFs {
        faults: AtomicUsize::new(1),
        silent: true,
    };
    let patience = Duration::from_millis(250);
    let error = save_remotely(&folder, &path, b"new", patience).unwrap_err();
    assert!(error.contains("did not keep"), "{error}");
    save_remotely(&folder, &path, b"new", patience).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "new");
}
