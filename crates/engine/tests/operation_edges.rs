//! Rare turns of ordinary operations: names that meet or are too long, folders put
//! where they already are, and failures or cancellation around publication.
use dualpane_core::{CancelToken, Capabilities, Entry, EntryKind, Metadata, SizeHint, VPath};
use dualpane_engine::*;
use dualpane_vfs::{
    LocalFs, ReadSeek, Result as VfsResult, TrashLocation, Vfs, VfsError, WriteSeek,
};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tempfile::tempdir;

type Hook = Box<dyn Fn(&str, &Path) -> Option<i32> + Send + Sync>;

/// The local filesystem, with a look at each call before it happens. An error
/// number from `hook` fails the call; `trash` replaces the user's trash.
struct HookFs {
    trash: PathBuf,
    hook: Hook,
}

impl HookFs {
    fn new(
        trash: &Path,
        hook: impl Fn(&str, &Path) -> Option<i32> + Send + Sync + 'static,
    ) -> Self {
        Self {
            trash: trash.to_path_buf(),
            hook: Box::new(hook),
        }
    }

    fn call(&self, operation: &'static str, path: &VPath) -> VfsResult<()> {
        match (self.hook)(operation, path.as_path()) {
            Some(code) => Err(VfsError::Io {
                operation,
                path: path.clone(),
                source: std::io::Error::from_raw_os_error(code),
            }),
            None => Ok(()),
        }
    }
}

impl Vfs for HookFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> VfsResult<Box<dyn Iterator<Item = VfsResult<Entry>> + Send>> {
        LocalFs.read_dir(path, cancel)
    }
    fn stat(&self, path: &VPath, follow: bool) -> VfsResult<Metadata> {
        self.call("stat", path)?;
        LocalFs.stat(path, follow)
    }
    fn open_read(&self, path: &VPath) -> VfsResult<Box<dyn ReadSeek>> {
        self.call("open_read", path)?;
        LocalFs.open_read(path)
    }
    fn create_write(&self, path: &VPath, hint: SizeHint) -> VfsResult<Box<dyn WriteSeek>> {
        LocalFs.create_write(path, hint)
    }
    fn open_write(&self, path: &VPath) -> VfsResult<Box<dyn WriteSeek>> {
        LocalFs.open_write(path)
    }
    fn create_dir(&self, path: &VPath) -> VfsResult<()> {
        LocalFs.create_dir(path)
    }
    fn read_link(&self, path: &VPath) -> VfsResult<PathBuf> {
        LocalFs.read_link(path)
    }
    fn create_symlink(&self, target: &VPath, link: &VPath) -> VfsResult<()> {
        LocalFs.create_symlink(target, link)
    }
    fn hard_link(&self, source: &VPath, link: &VPath) -> VfsResult<()> {
        self.call("hard_link", link)?;
        LocalFs.hard_link(source, link)
    }
    fn set_len(&self, path: &VPath, length: u64) -> VfsResult<()> {
        LocalFs.set_len(path, length)
    }
    fn preserve_metadata(
        &self,
        source: &VPath,
        destination: &VPath,
        metadata: &Metadata,
    ) -> VfsResult<Vec<String>> {
        if self.call("preserve_metadata", destination).is_err() {
            return Ok(vec!["user.tag: not supported".to_owned()]);
        }
        LocalFs.preserve_metadata(source, destination, metadata)
    }
    fn sync_file(&self, path: &VPath) -> VfsResult<()> {
        self.call("sync_file", path)?;
        LocalFs.sync_file(path)
    }
    fn prepare_trash(&self, _: &VPath) -> VfsResult<TrashLocation> {
        let (files, info) = (self.trash.join("files"), self.trash.join("info"));
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&info).unwrap();
        Ok(TrashLocation {
            files: files.into(),
            info: info.into(),
            deletion_date: "2026-12-24T12:00:00".to_owned(),
        })
    }
    fn canonicalize(&self, path: &VPath) -> VfsResult<VPath> {
        LocalFs.canonicalize(path)
    }
    fn rename(&self, from: &VPath, to: &VPath) -> VfsResult<()> {
        LocalFs.rename(from, to)?;
        self.call("renamed", to)
    }
    fn rename_noreplace(&self, from: &VPath, to: &VPath) -> VfsResult<()> {
        self.call("rename_noreplace", from)?;
        LocalFs.rename_noreplace(from, to)?;
        self.call("renamed", to)
    }
    fn remove(&self, path: &VPath, kind: EntryKind) -> VfsResult<()> {
        self.call("remove", path)?;
        LocalFs.remove(path, kind)
    }
    fn capabilities(&self) -> Capabilities {
        LocalFs.capabilities()
    }
}

fn vp(path: impl AsRef<Path>) -> VPath {
    VPath::from(path.as_ref())
}

fn careful() -> TransferOptions {
    TransferOptions {
        verify: true,
        durable: true,
        ..TransferOptions::default()
    }
}

/// Copies or moves `sources`, answering conflicts with `answer`.
fn transfer(
    vfs: &dyn Vfs,
    moving: bool,
    sources: &[PathBuf],
    destination: &Path,
    mut answer: impl FnMut(&Conflict) -> ConflictAction,
) -> TransferOutcome {
    let control = JobControl::new();
    let sources = sources.iter().map(vp).collect::<Vec<_>>();
    let ask = |conflict: &Conflict| {
        Ok(ConflictDecision {
            action: answer(conflict),
            apply_to_all: false,
        })
    };
    if moving {
        return move_sources(
            vfs,
            &sources,
            &vp(destination),
            ScanOptions::default(),
            careful(),
            &control,
            |_| {},
            |_| {},
            ask,
        )
        .unwrap();
    }
    let plan = scan_sources(vfs, &sources, ScanOptions::default(), &control, |_| {}).unwrap();
    copy_plan(
        vfs,
        &plan,
        &vp(destination),
        careful(),
        &control,
        |_| {},
        |_| {},
        ask,
    )
    .unwrap()
}

fn never(conflict: &Conflict) -> ConflictAction {
    panic!("unexpected question about {}", conflict.destination)
}

fn keep_both(conflict: &Conflict) -> ConflictAction {
    ConflictAction::Rename(unique_renamed_path(&conflict.destination, |path| {
        fs::symlink_metadata(path.as_path()).is_ok()
    }))
}

fn names(folder: &Path) -> Vec<String> {
    let mut names = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn items_of_the_same_name_are_asked_about_one_after_the_other() {
    for moving in [false, true] {
        let f = tempdir().unwrap();
        let target = f.path().join("target");
        fs::create_dir(&target).unwrap();
        let mut sources = Vec::new();
        for parent in ["one", "two", "three"] {
            let folder = f.path().join(parent).join("album");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("cover"), parent).unwrap();
            fs::write(folder.join(parent), parent).unwrap();
            fs::hard_link(folder.join(parent), folder.join(format!("{parent}-link"))).unwrap();
            let file = f.path().join(parent).join("notes.txt");
            fs::write(&file, parent).unwrap();
            sources.extend([folder, file]);
        }
        let mut asked = Vec::new();
        let outcome = transfer(&LocalFs, moving, &sources, &target, |conflict| {
            asked.push(conflict.destination.file_name().unwrap().to_owned());
            keep_both(conflict)
        });
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        asked.sort();
        assert_eq!(asked, ["cover", "cover", "notes.txt", "notes.txt"]);
        assert_eq!(
            names(&target),
            ["album", "notes (2).txt", "notes (3).txt", "notes.txt"]
        );
        assert_eq!(
            names(&target.join("album")),
            [
                "cover",
                "cover (2)",
                "cover (3)",
                "one",
                "one-link",
                "three",
                "three-link",
                "two",
                "two-link"
            ]
        );
        for (name, content) in [("notes.txt", "one"), ("notes (2).txt", "two")] {
            assert_eq!(fs::read_to_string(target.join(name)).unwrap(), content);
        }
        assert_eq!(sources.iter().any(|source| source.exists()), !moving);
    }
}

#[test]
fn a_folder_copied_to_where_it_is_gets_another_name() {
    let f = tempdir().unwrap();
    let folder = f.path().join("folder");
    fs::create_dir_all(folder.join("inner")).unwrap();
    fs::write(folder.join("inner/file"), b"content").unwrap();
    let outcome = transfer(
        &LocalFs,
        false,
        std::slice::from_ref(&folder),
        f.path(),
        keep_both,
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(names(f.path()), ["folder", "folder (2)"]);
    assert_eq!(
        fs::read(f.path().join("folder (2)/inner/file")).unwrap(),
        b"content"
    );
    assert_eq!(names(&folder), ["inner"]);

    let skipped = transfer(&LocalFs, false, &[folder], f.path(), |_| {
        ConflictAction::Skip
    });
    assert!(skipped.errors.is_empty() && skipped.transfers.is_empty());
}

#[test]
fn merging_leaves_the_attributes_of_existing_folders_alone() {
    let f = tempdir().unwrap();
    let source = f.path().join("shared");
    let target = f.path().join("target");
    let private = target.join("shared");
    fs::create_dir_all(source.join("fresh")).unwrap();
    fs::create_dir_all(source.join("known")).unwrap();
    fs::create_dir_all(private.join("known")).unwrap();
    fs::write(source.join("file"), b"new").unwrap();
    fs::write(private.join("file"), b"old").unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
    for (path, bits) in [
        (source.join("fresh"), 0o750),
        (source.join("known"), 0o751),
        (source.clone(), 0o751),
        (private.join("known"), 0o700),
        (private.clone(), 0o700),
    ] {
        fs::set_permissions(&path, fs::Permissions::from_mode(bits)).unwrap();
        if path.starts_with(&source) {
            fs::File::open(&path).unwrap().set_modified(old).unwrap();
        }
    }
    let known_before = LocalFs.stat(&vp(private.join("known")), false).unwrap();
    let source_before = LocalFs.stat(&vp(&source), false).unwrap();
    let outcome = transfer(
        &LocalFs,
        false,
        std::slice::from_ref(&source),
        &target,
        |_| ConflictAction::Skip,
    );
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(mode(&private), 0o700);
    assert_eq!(mode(&private.join("known")), 0o700);
    assert_eq!(
        LocalFs
            .stat(&vp(private.join("known")), false)
            .unwrap()
            .modified,
        known_before.modified
    );
    // A folder the copy created takes after its source.
    assert_eq!(mode(&private.join("fresh")), 0o750);
    assert_eq!(
        fs::metadata(private.join("fresh"))
            .unwrap()
            .modified()
            .unwrap(),
        old
    );
    let record = |path: &Path| {
        outcome
            .transfers
            .iter()
            .find(|record| record.destination == vp(path))
            .unwrap()
    };
    assert_eq!(
        record(&private).source_metadata.as_ref().unwrap().mode,
        source_before.mode
    );
    assert!(record(&private.join("fresh")).source_metadata.is_none());
}

#[test]
fn names_close_to_the_limit_can_be_copied_replaced_kept_twice_and_trashed() {
    for name in [
        format!("{}.txt", "я".repeat(125)),
        "名".repeat(85),
        "x".repeat(250),
    ] {
        let f = tempdir().unwrap();
        let (source, target) = (f.path().join("source"), f.path().join("target"));
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(source.join(&name), b"new").unwrap();
        let sources = [source.join(&name)];
        let trash = f.path().join("trash");
        let vfs = HookFs::new(&trash, |_, _| None);

        let copied = transfer(&vfs, false, &sources, &target, never);
        assert!(copied.errors.is_empty(), "{:?}", copied.errors);
        fs::write(target.join(&name), b"old").unwrap();
        let replaced = transfer(&vfs, false, &sources, &target, |_| {
            ConflictAction::Overwrite
        });
        assert!(replaced.errors.is_empty(), "{:?}", replaced.errors);
        assert_eq!(fs::read(target.join(&name)).unwrap(), b"new");
        let kept = transfer(&vfs, false, &sources, &target, keep_both);
        assert!(kept.errors.is_empty(), "{:?}", kept.errors);
        assert_eq!(names(&target).len(), 2);

        let folder = f.path().join("d".repeat(250));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("child"), b"child").unwrap();
        let copied = transfer(&vfs, false, std::slice::from_ref(&folder), &target, never);
        assert!(copied.errors.is_empty(), "{:?}", copied.errors);

        for round in 0..2 {
            fs::write(source.join(&name), format!("{round}")).unwrap();
            let trashed =
                trash_sources(&vfs, &[vp(&sources[0])], &JobControl::new(), |_| {}).unwrap();
            assert!(trashed.errors.is_empty(), "{:?}", trashed.errors);
            let record = &trashed.trash_records[0];
            assert_eq!(
                fs::read_to_string(record.trashed.as_path()).unwrap(),
                format!("{round}")
            );
            assert!(record.info.as_path().exists());
        }
        assert_eq!(names(&trash.join("files")).len(), 2);
    }
}

#[test]
fn a_folder_replaces_a_file_unless_part_of_it_is_missing() {
    for unreadable in ["other/file", "folder/file"] {
        let f = tempdir().unwrap();
        let target = f.path().join("target");
        fs::create_dir(&target).unwrap();
        for name in ["other", "folder"] {
            fs::create_dir(f.path().join(name)).unwrap();
            fs::write(f.path().join(name).join("file"), b"new").unwrap();
        }
        fs::write(target.join("folder"), b"precious").unwrap();
        let bad = f.path().join(unreadable);
        let vfs = HookFs::new(&f.path().join("trash"), move |operation, path| {
            (operation == "open_read" && path == bad).then_some(5)
        });
        let sources = [f.path().join("other"), f.path().join("folder")];
        let outcome = transfer(&vfs, false, &sources, &target, |_| {
            ConflictAction::Overwrite
        });
        if unreadable == "other/file" {
            assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
            assert_eq!(fs::read(target.join("folder/file")).unwrap(), b"new");
        } else {
            assert_eq!(outcome.errors.len(), 2, "{:?}", outcome.errors);
            assert!(
                outcome.errors[1]
                    .message
                    .contains("“folder” was not replaced")
            );
            assert_eq!(fs::read(target.join("folder")).unwrap(), b"precious");
        }
        assert_eq!(names(&target), ["folder", "other"]);
    }
}

#[test]
fn cancelling_while_a_file_is_put_in_place_still_records_it() {
    let f = tempdir().unwrap();
    let source = f.path().join("file");
    let target = f.path().join("target");
    fs::create_dir(&target).unwrap();
    fs::write(&source, b"new").unwrap();
    fs::write(target.join("file"), b"old").unwrap();
    let control = Arc::new(OnceLock::<JobControl>::new());
    let hook = Arc::clone(&control);
    let published = target.join("file");
    let vfs = HookFs::new(&f.path().join("trash"), move |operation, path| {
        if operation == "renamed" && path == published {
            hook.wait().cancel();
        }
        None
    });
    let handle = OperationEngine::new(Arc::new(vfs))
        .with_journal_directory(f.path().join("journals"))
        .spawn_copy(
            vec![vp(&source)],
            vp(&target),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                ..careful()
            },
        );
    assert!(control.set(handle.control()).is_ok());
    let summary = handle.join();
    assert_eq!(summary.state, JobState::Cancelled);
    assert_eq!(fs::read(target.join("file")).unwrap(), b"new");
    assert_eq!(summary.outcome.completed_items, 1);
    assert_eq!(
        summary.outcome.transfers[0].destination,
        vp(target.join("file"))
    );
    assert_eq!(summary.outcome.backups.len(), 1);
}

#[test]
fn a_failed_folder_flush_before_replacing_puts_the_original_back() {
    for links in [true, false] {
        let f = tempdir().unwrap();
        let source = f.path().join("file");
        let target = f.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(&source, b"new").unwrap();
        fs::write(target.join("file"), b"old").unwrap();
        let flushed = target.clone();
        let vfs = HookFs::new(
            &f.path().join("trash"),
            move |operation, path| match operation {
                "sync_file" if path == flushed => Some(5),
                "hard_link" if !links => Some(1),
                _ => None,
            },
        );
        let summary = OperationEngine::new(Arc::new(vfs))
            .with_journal_directory(f.path().join("journals"))
            .spawn_copy(
                vec![vp(&source)],
                vp(&target),
                ScanOptions::default(),
                TransferOptions {
                    conflict_policy: ConflictPolicy::Overwrite,
                    ..careful()
                },
            )
            .join();
        assert_eq!(summary.state, JobState::Failed);
        assert_eq!(summary.outcome.errors.len(), 1);
        assert_eq!(names(&target), ["file"], "links: {links}");
        assert_eq!(fs::read(target.join("file")).unwrap(), b"old");
    }
}

#[test]
fn a_failed_folder_flush_after_copying_is_reported_and_keeps_move_sources() {
    for moving in [false, true] {
        let f = tempdir().unwrap();
        let source = f.path().join("file");
        let target = f.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(&source, b"new").unwrap();
        let (flushed, moved) = (target.clone(), source.clone());
        let vfs = HookFs::new(
            &f.path().join("trash"),
            move |operation, path| match operation {
                "sync_file" if path == flushed => Some(5),
                "rename_noreplace" if path == moved => Some(18),
                _ => None,
            },
        );
        let outcome = transfer(&vfs, moving, std::slice::from_ref(&source), &target, never);
        assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
        assert_eq!(outcome.transfers.len(), 1);
        assert_eq!(names(&target), ["file"]);
        assert!(!outcome.transfers[0].source_removed);
        assert!(source.exists());
    }
}

/// Puts a link to `real` in the place of `folder` at the `nth` look at it.
fn swap_for_link(
    folder: PathBuf,
    real: PathBuf,
    nth: usize,
) -> impl Fn(&str, &Path) -> Option<i32> + Send + Sync {
    let looks = Mutex::new(0);
    move |operation, path| {
        if operation == "stat" && path == folder {
            let mut looks = looks.lock().unwrap();
            *looks += 1;
            if *looks == nth {
                fs::rename(&folder, folder.with_extension("away")).unwrap();
                symlink(&real, &folder).unwrap();
            }
        }
        // Moves copy, as between two disks.
        (operation == "rename_noreplace" && path == folder).then_some(18)
    }
}

#[test]
fn deleting_and_moving_never_follow_a_link_in_place_of_a_scanned_folder() {
    let prepare = || {
        let f = tempdir().unwrap();
        let (real, folder) = (f.path().join("real"), f.path().join("folder"));
        for path in [&real, &folder] {
            fs::create_dir_all(path.join("inner")).unwrap();
            fs::write(path.join("inner/file"), b"content").unwrap();
        }
        fs::create_dir(f.path().join("target")).unwrap();
        (f, real, folder)
    };
    let untouched = |real: &Path| {
        assert_eq!(fs::read(real.join("inner/file")).unwrap(), b"content");
    };

    // Looked at once by the scan and again before the first removal.
    let (f, real, folder) = prepare();
    let vfs = HookFs::new(
        &f.path().join("trash"),
        swap_for_link(folder.clone(), real.clone(), 2),
    );
    let outcome = delete_permanently(&vfs, &[vp(&folder)], 1, &JobControl::new(), |_| {}).unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    untouched(&real);
    assert!(fs::symlink_metadata(&folder).is_err());

    let (f, real, folder) = prepare();
    let vfs = HookFs::new(
        &f.path().join("trash"),
        swap_for_link(folder.clone(), real.clone(), 2),
    );
    remove_tree(&vfs, &vp(&folder), EntryKind::Directory).unwrap();
    assert!(!folder.exists());
    assert!(fs::symlink_metadata(&folder).is_err());
    symlink(&real, &folder).unwrap();
    remove_tree(&LocalFs, &vp(&folder), EntryKind::Directory).unwrap();
    assert!(fs::symlink_metadata(&folder).is_err());
    untouched(&real);

    // The last look before anything is removed from the source.
    for nth in 1..12 {
        let (f, real, folder) = prepare();
        let vfs = HookFs::new(
            &f.path().join("trash"),
            swap_for_link(folder.clone(), real.clone(), nth),
        );
        transfer(
            &vfs,
            true,
            std::slice::from_ref(&folder),
            &f.path().join("target"),
            never,
        );
        untouched(&real);
    }
}

#[test]
fn a_folder_with_an_unreadable_part_is_trashed_without_an_error() {
    if fs::metadata("/proc/self").is_ok_and(|me| std::os::unix::fs::MetadataExt::uid(&me) == 0) {
        return;
    }
    let f = tempdir().unwrap();
    let folder = f.path().join("folder");
    let locked = folder.join("locked");
    fs::create_dir_all(&locked).unwrap();
    fs::write(locked.join("file"), b"content").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let trash = f.path().join("trash");
    let engine = OperationEngine::new(Arc::new(HookFs::new(&trash, |_, _| None)));
    let summary = engine
        .spawn_trash(vec![vp(&folder), vp(f.path().join("missing"))])
        .join();
    assert_eq!(summary.outcome.errors.len(), 1, "{summary:?}");
    assert_eq!(summary.outcome.errors[0].path, vp(f.path().join("missing")));
    assert_eq!(summary.outcome.trash_records.len(), 1);
    fs::rename(trash.join("files/folder"), &folder).unwrap();
    fs::remove_file(trash.join("info/folder.trashinfo")).unwrap();
    let summary = engine.spawn_trash(vec![vp(&folder)]).join();
    assert_eq!(summary.state, JobState::Done, "{summary:?}");

    // Deleting needs to read it. Each reason is named once.
    fs::rename(trash.join("files/folder"), &folder).unwrap();
    fs::create_dir(folder.join("empty")).unwrap();
    fs::set_permissions(folder.join("empty"), fs::Permissions::from_mode(0o000)).unwrap();
    let summary = engine.spawn_delete_permanently(vec![vp(&folder)], 1).join();
    let refused = summary
        .outcome
        .errors
        .iter()
        .filter(|error| error.kind == JobErrorKind::PermissionDenied)
        .collect::<Vec<_>>();
    assert_eq!(refused.len(), 1, "{summary:?}");
    assert_eq!(refused[0].path, vp(&locked));
    assert!(!folder.join("empty").exists());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_failed_move_to_the_trash_leaves_no_record_behind() {
    for step in ["sync_file", "rename_noreplace", "source"] {
        let f = tempdir().unwrap();
        let source = f.path().join("file");
        fs::write(&source, b"content").unwrap();
        let trash = f.path().join("trash");
        let (info, item) = (trash.join("info"), source.clone());
        let vfs = HookFs::new(&trash, move |operation, path| {
            let failing = if step == "source" {
                operation == "rename_noreplace" && path == item
            } else {
                operation == step && path.starts_with(&info)
            };
            failing.then_some(5)
        });
        let outcome = trash_sources(&vfs, &[vp(&source)], &JobControl::new(), |_| {}).unwrap();
        assert_eq!(outcome.errors.len(), 1, "{step}");
        assert!(source.exists());
        assert!(names(&trash.join("info")).is_empty(), "{step}");
        assert!(names(&trash.join("files")).is_empty(), "{step}");
    }
}

#[test]
fn trash_on_another_disk_records_places_from_its_top_folder() {
    let f = tempdir().unwrap();
    let top = fs::canonicalize(f.path()).unwrap();
    fs::create_dir(top.join("real folder")).unwrap();
    symlink(top.join("real folder"), top.join("alias")).unwrap();
    let source = top.join("alias/a file");
    for (trash, recorded) in [
        (top.join(".Trash-1000"), "real%20folder/a%20file".to_owned()),
        (top.join(".Trash/1000"), "real%20folder/a%20file".to_owned()),
        (
            top.join("home/Trash"),
            source.to_str().unwrap().replace(' ', "%20"),
        ),
    ] {
        fs::write(&source, b"content").unwrap();
        let vfs = HookFs::new(&trash, |_, _| None);
        let outcome = trash_sources(&vfs, &[vp(&source)], &JobControl::new(), |_| {}).unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let record = &outcome.trash_records[0];
        assert_eq!(record.original, vp(&source));
        let info = fs::read_to_string(record.info.as_path()).unwrap();
        assert_eq!(
            info,
            format!("[Trash Info]\nPath={recorded}\nDeletionDate=2026-12-24T12:00:00\n")
        );
    }
}

#[test]
fn moved_items_that_lose_attributes_are_counted() {
    let f = tempdir().unwrap();
    let source = f.path().join("folder");
    let target = f.path().join("target");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&target).unwrap();
    for name in ["one", "two", "three"] {
        fs::write(source.join(name), name).unwrap();
    }
    let moved = source.clone();
    let vfs = HookFs::new(&f.path().join("trash"), move |operation, path| {
        let name = path.file_name()?.to_str()?;
        match operation {
            "rename_noreplace" if path == moved => Some(18),
            // Both the folder and its files get their attributes under other names.
            "preserve_metadata" if !name.contains("three") => Some(95),
            _ => None,
        }
    });
    let outcome = transfer(&vfs, true, &[source], &target, never);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(names(&target.join("folder")), ["one", "three", "two"]);
    assert_eq!(outcome.incomplete_items as usize, outcome.warnings.len());
    assert!(outcome.incomplete_items >= 3, "{:?}", outcome.warnings);
}

#[test]
fn a_partly_failed_deletion_tells_which_items_are_gone() {
    let f = tempdir().unwrap();
    let (gone, kept) = (f.path().join("gone"), f.path().join("kept"));
    for folder in [&gone, &kept] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("file"), b"x").unwrap();
    }
    let held = kept.join("file");
    let vfs = HookFs::new(&f.path().join("trash"), move |operation, path| {
        (operation == "remove" && path == held).then_some(13)
    });
    let summary = OperationEngine::new(Arc::new(vfs))
        .with_journal_directory(f.path().join("jobs"))
        .spawn_delete_permanently(vec![vp(&gone), vp(&kept)], 2)
        .join();
    assert_eq!(summary.state, JobState::Failed);
    assert_eq!(summary.outcome.deleted, [vp(&gone)]);
    assert!(!gone.exists() && kept.join("file").exists());
}
