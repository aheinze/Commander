use super::*;
use dualpane_core::{Capabilities, Entry, Metadata};
use dualpane_vfs::{LocalFs, ReadSeek, Result as VfsResult, TrashLocation, VfsError, WriteSeek};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use tempfile::tempdir;

fn path(value: impl AsRef<std::path::Path>) -> VPath {
    VPath::from(value.as_ref())
}

/// Records of a copy that created every entry under `roots`.
fn created_records(roots: &[&std::path::Path]) -> Vec<TransferRecord> {
    let mut records = Vec::new();
    let mut pending: Vec<PathBuf> = roots.iter().map(|root| root.to_path_buf()).collect();
    while let Some(next) = pending.pop() {
        let destination = path(&next);
        let metadata = LocalFs.stat(&destination, false).unwrap();
        if metadata.kind == EntryKind::Directory {
            pending.extend(
                fs::read_dir(&next)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        }
        records.push(TransferRecord {
            source: destination.clone(),
            destination,
            metadata,
            created: true,
            source_removed: false,
            fingerprint: None,
            source_metadata: None,
        });
    }
    records
}

struct TestFs {
    trash: PathBuf,
    /// Treats names that differ in upper and lower case as the same item.
    ignores_case: bool,
    fail_rename_at: usize,
    rename_count: AtomicUsize,
}
impl TestFs {
    fn new(trash: PathBuf) -> Self {
        Self {
            trash,
            ignores_case: false,
            fail_rename_at: 0,
            rename_count: AtomicUsize::new(0),
        }
    }

    fn found(&self, p: &VPath) -> VPath {
        let name = |path: &std::path::Path| path.file_name().unwrap().to_ascii_lowercase();
        if self.ignores_case
            && let Ok(entries) = fs::read_dir(p.as_path().parent().unwrap())
        {
            for entry in entries {
                let entry = entry.unwrap().path();
                if name(&entry) == name(p.as_path()) {
                    return path(entry);
                }
            }
        }
        p.clone()
    }
}
impl Vfs for TestFs {
    fn read_dir(
        &self,
        p: &VPath,
        c: &CancelToken,
    ) -> VfsResult<Box<dyn Iterator<Item = VfsResult<Entry>> + Send>> {
        LocalFs.read_dir(p, c)
    }
    fn stat(&self, p: &VPath, f: bool) -> VfsResult<Metadata> {
        LocalFs.stat(&self.found(p), f)
    }
    fn open_read(&self, p: &VPath) -> VfsResult<Box<dyn ReadSeek>> {
        LocalFs.open_read(p)
    }
    fn create_write(&self, p: &VPath, h: SizeHint) -> VfsResult<Box<dyn WriteSeek>> {
        LocalFs.create_write(p, h)
    }
    fn open_write(&self, p: &VPath) -> VfsResult<Box<dyn WriteSeek>> {
        LocalFs.open_write(p)
    }
    fn create_dir(&self, p: &VPath) -> VfsResult<()> {
        LocalFs.create_dir(p)
    }
    fn set_len(&self, p: &VPath, n: u64) -> VfsResult<()> {
        LocalFs.set_len(p, n)
    }
    fn preserve_metadata(&self, s: &VPath, d: &VPath, m: &Metadata) -> VfsResult<Vec<String>> {
        LocalFs.preserve_metadata(s, d, m)
    }
    fn sync_file(&self, p: &VPath) -> VfsResult<()> {
        LocalFs.sync_file(p)
    }
    fn rename(&self, s: &VPath, d: &VPath) -> VfsResult<()> {
        LocalFs.rename(s, d)
    }
    fn rename_noreplace(&self, s: &VPath, d: &VPath) -> VfsResult<()> {
        if self.rename_count.fetch_add(1, Ordering::SeqCst) + 1 == self.fail_rename_at {
            return Err(VfsError::Io {
                operation: "injected rename failure",
                path: d.clone(),
                source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
            });
        }
        LocalFs.rename_noreplace(&self.found(s), &self.found(d))
    }
    fn remove(&self, p: &VPath, k: EntryKind) -> VfsResult<()> {
        LocalFs.remove(p, k)
    }
    fn capabilities(&self) -> Capabilities {
        LocalFs.capabilities()
    }
    fn prepare_trash(&self, _: &VPath) -> VfsResult<TrashLocation> {
        let files = self.trash.join("files");
        let info = self.trash.join("info");
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&info).unwrap();
        Ok(TrashLocation {
            files: path(files),
            info: path(info),
            deletion_date: "2026-09-07T00:00:00".into(),
        })
    }
}

#[test]
fn batch_rename_rejects_collisions_with_unchanged_items_in_either_order() {
    for reverse in [false, true] {
        let f = tempdir().unwrap();
        let a = f.path().join("a.txt");
        let b = f.path().join("b.txt");
        fs::write(&a, b"A").unwrap();
        fs::write(&b, b"B").unwrap();
        let mut items = vec![(path(&a), "b.txt".into()), (path(&b), "b.txt".into())];
        if reverse {
            items.reverse();
        }
        assert!(batch_rename(&LocalFs, &items, &CancelToken::new()).is_err());
        assert_eq!(fs::read(&a).unwrap(), b"A");
        assert_eq!(fs::read(&b).unwrap(), b"B");
    }
}

#[test]
fn overlapping_batch_rename_undo_redo_preserves_both_files() {
    let f = tempdir().unwrap();
    let a = f.path().join("a.txt");
    let aa = f.path().join("aa.txt");
    let aaa = f.path().join("aaa.txt");
    fs::write(&a, b"A").unwrap();
    fs::write(&aa, b"B").unwrap();
    let moves = batch_rename(
        &LocalFs,
        &[(path(&a), "aa.txt".into()), (path(&aa), "aaa.txt".into())],
        &CancelToken::new(),
    )
    .unwrap();
    let mut history = HistoryEntry::BatchRename { moves };
    apply_history(
        OperationEngine::default(),
        &LocalFs,
        &mut history,
        HistoryDirection::Undo,
    )
    .unwrap();
    assert_eq!(fs::read(&a).unwrap(), b"A");
    assert_eq!(fs::read(&aa).unwrap(), b"B");
    apply_history(
        OperationEngine::default(),
        &LocalFs,
        &mut history,
        HistoryDirection::Redo,
    )
    .unwrap();
    assert_eq!(fs::read(&aa).unwrap(), b"A");
    assert_eq!(fs::read(&aaa).unwrap(), b"B");
    assert!(!a.exists());
}

#[test]
fn batch_rename_rolls_back_each_staging_and_publication_failure() {
    for fail_at in 1..=6 {
        let f = tempdir().unwrap();
        let a = f.path().join("a");
        let b = f.path().join("b");
        let c = f.path().join("c");
        fs::write(&a, b"A").unwrap();
        fs::write(&b, b"B").unwrap();
        fs::write(&c, b"C").unwrap();
        let mut vfs = TestFs::new(f.path().join("trash"));
        vfs.fail_rename_at = fail_at;
        let result = rename_paths(
            &vfs,
            &[
                (path(&a), path(&b)),
                (path(&b), path(&c)),
                (path(&c), path(&a)),
            ],
            &CancelToken::new(),
        );
        assert!(result.is_err());
        assert_eq!(fs::read(&a).unwrap(), b"A", "failure {fail_at}");
        assert_eq!(fs::read(&b).unwrap(), b"B");
        assert_eq!(fs::read(&c).unwrap(), b"C");
        assert_eq!(fs::read_dir(f.path()).unwrap().count(), 3);
    }
}

#[test]
fn batch_rename_rejects_dot_names_and_observes_cancellation() {
    let f = tempdir().unwrap();
    let a = f.path().join("a");
    fs::write(&a, b"A").unwrap();
    for name in [".", ".."] {
        assert!(batch_rename(&LocalFs, &[(path(&a), name.into())], &CancelToken::new()).is_err());
    }
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(batch_rename(&LocalFs, &[(path(&a), "b".into())], &cancel).is_err());
    assert_eq!(fs::read(&a).unwrap(), b"A");
}

#[test]
fn skipped_copy_has_no_undo_that_could_remove_existing_destination() {
    let f = tempdir().unwrap();
    let source = f.path().join("file");
    let dest = f.path().join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(&source, b"source").unwrap();
    fs::write(dest.join("file"), b"existing").unwrap();
    let summary = OperationEngine::default()
        .spawn_copy(
            vec![path(&source)],
            path(&dest),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Skip,
                ..TransferOptions::default()
            },
        )
        .join();
    assert!(summary.outcome.errors.is_empty());
    assert!(transfer_history(JobKind::Copy, summary.outcome.transfers).is_none());
    assert_eq!(fs::read(dest.join("file")).unwrap(), b"existing");
}

#[test]
fn copy_keep_both_history_restores_exact_output_on_redo() {
    let f = tempdir().unwrap();
    let vfs = Arc::new(TestFs::new(f.path().join("trash")));
    let engine = OperationEngine::new(vfs.clone());
    let source = f.path().join("file");
    let dest = f.path().join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(&source, b"copied").unwrap();
    fs::write(dest.join("file"), b"existing").unwrap();
    let summary = engine
        .spawn_copy(
            vec![path(&source)],
            path(&dest),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Rename,
                ..TransferOptions::default()
            },
        )
        .join();
    assert!(
        summary.outcome.errors.is_empty(),
        "{:?}",
        summary.outcome.errors
    );
    let mut history = transfer_history(JobKind::Copy, summary.outcome.transfers).unwrap();
    apply_history(
        engine.clone(),
        vfs.as_ref(),
        &mut history,
        HistoryDirection::Undo,
    )
    .unwrap();
    assert_eq!(fs::read(dest.join("file")).unwrap(), b"existing");
    assert!(!dest.join("file (2)").exists());
    fs::write(&source, b"source edited after undo").unwrap();
    apply_history(
        engine.clone(),
        vfs.as_ref(),
        &mut history,
        HistoryDirection::Redo,
    )
    .unwrap();
    assert_eq!(fs::read(dest.join("file (2)")).unwrap(), b"copied");
    apply_history(engine, vfs.as_ref(), &mut history, HistoryDirection::Undo).unwrap();
    assert_eq!(fs::read(dest.join("file")).unwrap(), b"existing");
}

#[test]
fn undo_refuses_modified_outputs_and_unrecorded_children() {
    for directory in [false, true] {
        let f = tempdir().unwrap();
        let source = f.path().join("source");
        let dest = f.path().join("dest");
        fs::create_dir(&dest).unwrap();
        if directory {
            fs::create_dir(&source).unwrap();
            fs::write(source.join("original"), b"original").unwrap();
        } else {
            fs::write(&source, b"original").unwrap();
        }
        let summary = OperationEngine::default()
            .spawn_copy(
                vec![path(&source)],
                path(&dest),
                ScanOptions::default(),
                TransferOptions::default(),
            )
            .join();
        assert!(summary.outcome.errors.is_empty());
        let mut history = transfer_history(JobKind::Copy, summary.outcome.transfers).unwrap();
        let changed = if directory {
            dest.join("source/new")
        } else {
            dest.join("source")
        };
        fs::write(&changed, b"user edit").unwrap();
        assert!(
            apply_history(
                OperationEngine::default(),
                &LocalFs,
                &mut history,
                HistoryDirection::Undo
            )
            .is_err()
        );
        assert_eq!(fs::read(changed).unwrap(), b"user edit");
    }
}

#[test]
fn copy_redo_refuses_a_new_occupant() {
    let f = tempdir().unwrap();
    let vfs = Arc::new(TestFs::new(f.path().join("trash")));
    let engine = OperationEngine::new(vfs.clone());
    let source = f.path().join("source");
    let dest = f.path().join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(&source, b"original").unwrap();
    let summary = engine
        .spawn_copy(
            vec![path(&source)],
            path(&dest),
            ScanOptions::default(),
            TransferOptions::default(),
        )
        .join();
    let mut history = transfer_history(JobKind::Copy, summary.outcome.transfers).unwrap();
    apply_history(
        engine.clone(),
        vfs.as_ref(),
        &mut history,
        HistoryDirection::Undo,
    )
    .unwrap();
    fs::write(dest.join("source"), b"new occupant").unwrap();
    assert!(apply_history(engine, vfs.as_ref(), &mut history, HistoryDirection::Redo).is_err());
    assert_eq!(fs::read(dest.join("source")).unwrap(), b"new occupant");
}

#[test]
fn move_keep_both_undo_redo_uses_exact_names() {
    let f = tempdir().unwrap();
    let source = f.path().join("file");
    let dest = f.path().join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(&source, b"moved").unwrap();
    fs::write(dest.join("file"), b"existing").unwrap();
    let engine = OperationEngine::default();
    let summary = engine
        .spawn_move(
            vec![path(&source)],
            path(&dest),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Rename,
                ..TransferOptions::default()
            },
        )
        .join();
    assert!(
        summary.outcome.errors.is_empty(),
        "{:?}",
        summary.outcome.errors
    );
    let mut history = transfer_history(JobKind::Move, summary.outcome.transfers).unwrap();
    apply_history(
        engine.clone(),
        &LocalFs,
        &mut history,
        HistoryDirection::Undo,
    )
    .unwrap();
    assert_eq!(fs::read(&source).unwrap(), b"moved");
    assert!(!dest.join("file (2)").exists());
    apply_history(engine, &LocalFs, &mut history, HistoryDirection::Redo).unwrap();
    assert_eq!(fs::read(dest.join("file (2)")).unwrap(), b"moved");
    assert_eq!(fs::read(dest.join("file")).unwrap(), b"existing");
    assert!(!source.exists());
}

#[test]
fn directory_copy_undo_redo_round_trip_preserves_the_tree() {
    let f = tempdir().unwrap();
    let vfs = Arc::new(TestFs::new(f.path().join("trash")));
    let engine = OperationEngine::new(vfs.clone());
    let source = f.path().join("source");
    let dest = f.path().join("dest");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(source.join("nested/file"), b"contents").unwrap();
    let summary = engine
        .spawn_copy(
            vec![path(&source)],
            path(&dest),
            ScanOptions::default(),
            TransferOptions::default(),
        )
        .join();
    assert!(
        summary.outcome.errors.is_empty(),
        "{:?}",
        summary.outcome.errors
    );
    let mut history = transfer_history(JobKind::Copy, summary.outcome.transfers).unwrap();
    apply_history(
        engine.clone(),
        vfs.as_ref(),
        &mut history,
        HistoryDirection::Undo,
    )
    .unwrap();
    assert!(!dest.join("source").exists());
    apply_history(engine, vfs.as_ref(), &mut history, HistoryDirection::Redo).unwrap();
    assert_eq!(
        fs::read(dest.join("source/nested/file")).unwrap(),
        b"contents"
    );
}

#[test]
fn replacing_or_merging_existing_items_does_not_offer_destructive_undo() {
    for directory in [true, false] {
        let f = tempdir().unwrap();
        let source = f.path().join("source");
        let dest = f.path().join("dest");
        fs::create_dir(&dest).unwrap();
        if directory {
            fs::create_dir(&source).unwrap();
            fs::write(source.join("new"), b"new").unwrap();
            fs::create_dir(dest.join("source")).unwrap();
            fs::write(dest.join("source/existing"), b"existing").unwrap();
        } else {
            fs::write(&source, b"new").unwrap();
            fs::write(dest.join("source"), b"existing").unwrap();
        }
        let summary = OperationEngine::default()
            .spawn_copy(
                vec![path(&source)],
                path(&dest),
                ScanOptions::default(),
                TransferOptions {
                    conflict_policy: ConflictPolicy::Overwrite,
                    ..TransferOptions::default()
                },
            )
            .join();
        assert!(summary.outcome.errors.is_empty());
        assert!(transfer_history(JobKind::Copy, summary.outcome.transfers).is_none());
        if directory {
            assert_eq!(fs::read(dest.join("source/existing")).unwrap(), b"existing");
        }
    }
}

#[test]
fn journalled_overwrites_survive_restart_and_round_trip_undo_redo() {
    for moving in [false, true] {
        for merged in [false, true] {
            let fixture = tempdir().unwrap();
            let source = fixture
                .path()
                .join(if merged { "tree" } else { "file.txt" });
            let destination = fixture.path().join("destination");
            fs::create_dir(&destination).unwrap();
            let target = destination.join(source.file_name().unwrap());
            let (source_file, target_file) = if merged {
                fs::create_dir(&source).unwrap();
                fs::create_dir(&target).unwrap();
                fs::write(target.join("unrelated.txt"), b"keep me").unwrap();
                (source.join("file.txt"), target.join("file.txt"))
            } else {
                (source.clone(), target.clone())
            };
            fs::write(&source_file, b"new contents").unwrap();
            fs::write(&target_file, b"old contents").unwrap();
            let vfs = Arc::new(TestFs::new(fixture.path().join("trash")));
            let engine = OperationEngine::new(vfs.clone())
                .with_journal_directory(fixture.path().join("jobs"));
            let options = TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                verify: true,
                durable: true,
                parallel: false,
            };
            let handle = if moving {
                engine.spawn_move(
                    vec![path(&source)],
                    path(&destination),
                    ScanOptions::default(),
                    options,
                )
            } else {
                engine.spawn_copy(
                    vec![path(&source)],
                    path(&destination),
                    ScanOptions::default(),
                    options,
                )
            };
            let summary = handle.join();
            assert_eq!(
                summary.state,
                JobState::Done,
                "{:?}",
                summary.outcome.errors
            );
            assert_eq!(fs::read(&target_file).unwrap(), b"new contents");
            assert_eq!(summary.outcome.backups.len(), 1);
            let history = fileops::transfer_history_with_backups(
                summary.kind,
                summary.outcome.transfers,
                summary.outcome.backups,
            )
            .expect("reversible replacement");
            let mut history: HistoryEntry =
                serde_json::from_slice(&serde_json::to_vec(&history).unwrap()).unwrap();
            apply_history(
                engine.clone(),
                vfs.as_ref(),
                &mut history,
                HistoryDirection::Undo,
            )
            .unwrap();
            assert_eq!(fs::read(&target_file).unwrap(), b"old contents");
            assert_eq!(fs::read(&source_file).unwrap(), b"new contents");
            apply_history(engine, vfs.as_ref(), &mut history, HistoryDirection::Redo).unwrap();
            assert_eq!(fs::read(&target_file).unwrap(), b"new contents");
            assert_eq!(source.exists(), !moving);
            if merged {
                assert_eq!(fs::read(target.join("unrelated.txt")).unwrap(), b"keep me");
            }
        }
    }
}

#[test]
fn overwrite_undo_refuses_modified_outputs_and_retains_the_original() {
    let fixture = tempdir().unwrap();
    let source = fixture.path().join("file");
    let destination = fixture.path().join("destination");
    fs::create_dir(&destination).unwrap();
    fs::write(&source, b"new").unwrap();
    fs::write(destination.join("file"), b"old").unwrap();
    let vfs = Arc::new(TestFs::new(fixture.path().join("trash")));
    let engine =
        OperationEngine::new(vfs.clone()).with_journal_directory(fixture.path().join("jobs"));
    let summary = engine
        .spawn_copy(
            vec![path(&source)],
            path(&destination),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                ..TransferOptions::default()
            },
        )
        .join();
    let backup = summary.outcome.backups[0].backup.clone();
    let mut history = fileops::transfer_history_with_backups(
        summary.kind,
        summary.outcome.transfers,
        summary.outcome.backups,
    )
    .unwrap();
    fs::write(destination.join("file"), b"user edits after copying").unwrap();
    assert!(apply_history(engine, vfs.as_ref(), &mut history, HistoryDirection::Undo).is_err());
    assert_eq!(
        fs::read(destination.join("file")).unwrap(),
        b"user edits after copying"
    );
    assert_eq!(fs::read(backup.as_path()).unwrap(), b"old");
}

#[test]
fn recovery_restores_only_missing_originals() {
    let fixture = tempdir().unwrap();
    let source = fixture.path().join("file");
    let destination = fixture.path().join("destination");
    fs::create_dir(&destination).unwrap();
    fs::write(&source, b"new").unwrap();
    fs::write(destination.join("file"), b"old").unwrap();
    let summary = OperationEngine::default()
        .with_journal_directory(fixture.path().join("jobs"))
        .spawn_copy(
            vec![path(&source)],
            path(&destination),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                ..TransferOptions::default()
            },
        )
        .join();
    let record =
        dualpane_engine::journal::read_journal(summary.outcome.journal_path.as_ref().unwrap())
            .unwrap();
    assert!(
        super::recovery::restore_absent_backups(&LocalFs, &record)
            .unwrap()
            .contains("Restored 0")
    );
    assert_eq!(fs::read(destination.join("file")).unwrap(), b"new");
    fs::remove_file(destination.join("file")).unwrap();
    assert!(
        super::recovery::restore_absent_backups(&LocalFs, &record)
            .unwrap()
            .contains("Restored 1")
    );
    assert_eq!(fs::read(destination.join("file")).unwrap(), b"old");
}

fn mode_change(path: VPath, mode: u32, recursive: bool) -> PermissionChange {
    PermissionChange {
        path,
        mode: Some(mode),
        owner: None,
        group: None,
        recursive,
    }
}

#[test]
fn recursive_permissions_skip_links_and_finish_children_before_directories() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = tempdir().unwrap();
    let root = fixture.path().join("selected");
    let child = root.join("nested");
    let outside = fixture.path().join("outside.txt");
    fs::create_dir_all(&child).unwrap();
    fs::write(child.join("file"), b"payload").unwrap();
    fs::write(&outside, b"untouched").unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&outside, child.join("link")).unwrap();
    symlink(fixture.path(), child.join("directory-link")).unwrap();
    symlink(fixture.path().join("missing"), child.join("broken-link")).unwrap();

    let result = change_permissions(
        &LocalFs,
        &mode_change(path(&root), 0o400, true),
        &CancelToken::new(),
    );
    let root_mode = fs::metadata(&root).unwrap().permissions().mode() & 0o777;
    // Always restore directory access before assertions / fixture cleanup.
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let child_mode = fs::metadata(&child).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&child, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(result.unwrap(), 3);
    assert_eq!(root_mode, 0o400);
    assert_eq!(child_mode, 0o400);
    assert_eq!(
        fs::metadata(child.join("file"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o400
    );
    assert_eq!(
        fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        change_permissions(
            &LocalFs,
            &mode_change(path(child.join("link")), 0o777, false),
            &CancelToken::new()
        )
        .is_err()
    );
    assert_eq!(
        fs::metadata(outside).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn undo_without_a_trash_sets_copies_aside_and_deletes_them_last() {
    let fixture = tempdir().unwrap();
    let folder = fixture.path().join("copied folder");
    fs::create_dir_all(folder.join("nested")).unwrap();
    fs::write(folder.join("nested/file.txt"), b"copy").unwrap();
    let file = fixture.path().join("copied.txt");
    fs::write(&file, b"copy").unwrap();
    let original = fixture.path().join("original.txt");
    let backup = fixture.path().join(".commander-undo-test");
    fs::write(&backup, b"original").unwrap();
    let vfs = TestFs::new(fixture.path().join("trash"));

    let records = created_records(&[&folder, &file]);
    let restored = std::cell::Cell::new(false);
    let leftovers = remove_remote_outputs(&vfs, &records, || {
        // The copies already left their names when originals come back.
        assert!(!folder.exists() && !file.exists());
        rename_paths(
            &vfs,
            &[(path(&backup), path(&original))],
            &CancelToken::new(),
        )?;
        restored.set(true);
        Ok(())
    })
    .unwrap();
    assert!(restored.get());
    assert_eq!(leftovers, 0);
    assert_eq!(fs::read(&original).unwrap(), b"original");
    let names: Vec<_> = fs::read_dir(fixture.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["original.txt"],
        "copies and set-aside names are gone"
    );
}

#[test]
fn undo_without_a_trash_puts_copies_back_when_originals_cannot_return() {
    let fixture = tempdir().unwrap();
    let folder = fixture.path().join("copied folder");
    fs::create_dir_all(folder.join("nested")).unwrap();
    fs::write(folder.join("nested/file.txt"), b"copy").unwrap();
    let vfs = TestFs::new(fixture.path().join("trash"));
    let records = created_records(&[&folder]);
    let error = remove_remote_outputs(&vfs, &records, || {
        Err("the original could not return".to_owned())
    })
    .unwrap_err();
    assert!(error.contains("could not return"), "{error}");
    assert_eq!(fs::read(folder.join("nested/file.txt")).unwrap(), b"copy");
    assert_eq!(fs::read_dir(fixture.path()).unwrap().count(), 1);

    // A failure to set a copy aside leaves everything where it was.
    let mut failing = TestFs::new(fixture.path().join("trash"));
    failing.fail_rename_at = 1;
    let restored = std::cell::Cell::new(false);
    assert!(
        remove_remote_outputs(&failing, &records, || {
            restored.set(true);
            Ok(())
        })
        .is_err()
    );
    assert!(!restored.get());
    assert_eq!(fs::read(folder.join("nested/file.txt")).unwrap(), b"copy");
}

#[test]
fn undo_without_a_trash_deletes_only_recorded_copies() {
    let fixture = tempdir().unwrap();
    let folder = fixture.path().join("copied folder");
    fs::create_dir_all(folder.join("nested")).unwrap();
    fs::write(folder.join("nested/file.txt"), b"copy").unwrap();
    let records = created_records(&[&folder]);
    // Another client writes into the folder after the undo validated it.
    fs::write(folder.join("nested/theirs.txt"), b"not ours").unwrap();
    let vfs = TestFs::new(fixture.path().join("trash"));

    let leftovers = remove_remote_outputs(&vfs, &records, || Ok(())).unwrap();
    assert_eq!(leftovers, 1);
    assert!(!folder.exists());
    let aside = fs::read_dir(fixture.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(aside.len(), 1);
    assert!(!aside[0].join("nested/file.txt").exists());
    assert_eq!(
        fs::read(aside[0].join("nested/theirs.txt")).unwrap(),
        b"not ours"
    );
}

#[test]
fn transfers_that_changed_nothing_keep_history() {
    let fixture = tempdir().unwrap();
    let folder = fixture.path().join("folder");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("file.txt"), b"data").unwrap();
    let merged = |kind: EntryKind, created: bool, source_removed: bool| {
        let name = if kind == EntryKind::Directory {
            "folder"
        } else {
            "folder/file.txt"
        };
        let destination = path(fixture.path().join(name));
        TransferRecord {
            source: destination.clone(),
            metadata: LocalFs.stat(&destination, false).unwrap(),
            destination,
            created,
            source_removed,
            fingerprint: None,
            source_metadata: None,
        }
    };
    let directory = EntryKind::Directory;

    // A merge into an existing folder that skipped everything inside.
    assert!(matches!(
        classify_transfer(
            JobKind::Copy,
            vec![merged(directory, false, false)],
            Vec::new()
        ),
        TransferHistory::Unchanged
    ));
    // New outputs are recorded.
    assert!(matches!(
        classify_transfer(
            JobKind::Copy,
            vec![
                merged(directory, false, false),
                merged(EntryKind::File, true, false)
            ],
            Vec::new()
        ),
        TransferHistory::Record(_)
    ));
    // A replaced file without a backup, or a merged move that emptied its
    // source, changed something that cannot be undone.
    assert!(matches!(
        classify_transfer(
            JobKind::Copy,
            vec![merged(EntryKind::File, false, false)],
            Vec::new()
        ),
        TransferHistory::Invalidate
    ));
    assert!(matches!(
        classify_transfer(
            JobKind::Move,
            vec![merged(directory, false, true)],
            Vec::new()
        ),
        TransferHistory::Invalidate
    ));
}

#[test]
fn remote_overwrites_are_not_recorded_for_undo() {
    let fixture = tempdir().unwrap();
    let local_file = fixture.path().join("file.txt");
    fs::write(&local_file, b"data").unwrap();
    let metadata = LocalFs.stat(&path(&local_file), false).unwrap();

    let remote_dir = gtk::glib::user_runtime_dir().join("gvfs/sftp:host=example/project");
    let remote_original = path(remote_dir.join("file.txt"));
    let remote_backup = path(remote_dir.join(".commander-undo-1-0"));
    let remote_record = TransferRecord {
        source: path(&local_file),
        destination: remote_original.clone(),
        metadata: metadata.clone(),
        created: false,
        source_removed: false,
        fingerprint: None,
        source_metadata: None,
    };
    let backup = dualpane_engine::journal::BackupRecord {
        directory_fingerprint: None,
        original: remote_original,
        backup: remote_backup,
        metadata: metadata.clone(),
    };

    // Overwriting on remote storage invalidates history rather than leaving
    // `.commander-undo-…` backups on the server.
    assert!(matches!(
        classify_transfer(
            JobKind::Copy,
            vec![remote_record.clone()],
            vec![backup.clone()]
        ),
        TransferHistory::Invalidate
    ));
    let mut moved_record = remote_record;
    moved_record.source_removed = true;
    assert!(matches!(
        classify_transfer(JobKind::Move, vec![moved_record], vec![backup]),
        TransferHistory::Invalidate
    ));

    // Merging new files into an existing remote folder (no overwrites) stays undoable.
    let mut remote_dir_meta = metadata.clone();
    remote_dir_meta.kind = EntryKind::Directory;
    let new_remote_file = path(remote_dir.join("fresh.txt"));
    assert!(matches!(
        classify_transfer(
            JobKind::Copy,
            vec![
                TransferRecord {
                    source: path(fixture.path()),
                    destination: path(&remote_dir),
                    metadata: remote_dir_meta,
                    created: false,
                    source_removed: false,
                    fingerprint: None,
                    source_metadata: None,
                },
                TransferRecord {
                    source: path(&local_file),
                    destination: new_remote_file,
                    metadata,
                    created: true,
                    source_removed: false,
                    fingerprint: None,
                    source_metadata: None,
                },
            ],
            Vec::new(),
        ),
        TransferHistory::Record(_)
    ));

    // Local backups are unaffected by `discard_remote_backups`.
    let local_backup = path(fixture.path().join(".commander-undo-1-0"));
    fs::write(local_backup.as_path(), b"old").unwrap();
    let local_record = dualpane_engine::journal::BackupRecord {
        directory_fingerprint: None,
        original: path(&local_file),
        backup: local_backup.clone(),
        metadata: LocalFs.stat(&local_backup, false).unwrap(),
    };
    assert!(!discard_remote_backups(&LocalFs, &[local_record]));
    assert!(local_backup.as_path().exists());
}

#[test]
fn discarding_backups_removes_only_unchanged_commander_backups() {
    let fixture = tempdir().unwrap();
    let source = fixture.path().join("source");
    let destination = fixture.path().join("destination");
    fs::create_dir_all(source.join("folder")).unwrap();
    fs::create_dir_all(destination.join("source/folder")).unwrap();
    let names = ["kept.txt", "changed.txt", "touched.txt", "folder/deep.txt"];
    for name in names {
        fs::write(source.join(name), b"new").unwrap();
        fs::write(destination.join("source").join(name), b"old").unwrap();
    }
    let vfs = Arc::new(TestFs::new(fixture.path().join("trash")));
    let summary = OperationEngine::new(vfs.clone())
        .with_journal_directory(fixture.path().join("jobs"))
        .spawn_copy(
            vec![path(&source)],
            path(&destination),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                verify: true,
                durable: true,
                parallel: false,
            },
        )
        .join();
    assert_eq!(
        summary.state,
        JobState::Done,
        "{:?}",
        summary.outcome.errors
    );
    let mut backups = summary.outcome.backups;
    assert_eq!(backups.len(), 4);
    for backup in &backups {
        assert_eq!(fs::read(backup.backup.as_path()).unwrap(), b"old");
    }
    let backup_of = |name: &str| {
        backups
            .iter()
            .find(|backup| backup.original.as_path().ends_with(name))
            .unwrap()
            .backup
            .clone()
    };
    // Backups someone edited or touched, a backup whose original is missing
    // (an interrupted undo left it the only copy), and a record that does not
    // name a backup all stay.
    let changed = backup_of("changed.txt");
    fs::write(changed.as_path(), b"edited since").unwrap();
    let touched = backup_of("touched.txt");
    fs::File::options()
        .write(true)
        .open(touched.as_path())
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000))
        .unwrap();
    let deep = backup_of("folder/deep.txt");
    let kept = backup_of("kept.txt");
    let deep_original = destination.join("source/folder/deep.txt");
    fs::remove_file(&deep_original).unwrap();
    let foreign = fixture.path().join("not-a-backup.txt");
    fs::write(&foreign, b"user data").unwrap();
    let mut foreign_record = backups[0].clone();
    foreign_record.backup = path(&foreign);
    foreign_record.metadata = LocalFs.stat(&path(&foreign), false).unwrap();
    backups.push(foreign_record);

    assert_eq!(discard_backups(vfs.as_ref(), &backups), 1);
    assert!(!kept.as_path().exists());
    for retained in [&changed, &touched, &deep] {
        assert!(retained.as_path().exists(), "{retained}");
    }
    assert_eq!(fs::read(deep.as_path()).unwrap(), b"old");
    assert_eq!(fs::read(&foreign).unwrap(), b"user data");
    for name in ["kept.txt", "changed.txt", "touched.txt"] {
        assert_eq!(
            fs::read(destination.join("source").join(name)).unwrap(),
            b"new"
        );
    }
    // Once its original is back, that backup can go; nothing else changes.
    fs::write(&deep_original, b"new").unwrap();
    assert_eq!(discard_backups(vfs.as_ref(), &backups), 1);
    assert!(!deep.as_path().exists());
    assert_eq!(discard_backups(vfs.as_ref(), &backups), 0);
}

#[test]
fn remote_objects_are_compared_without_inode_numbers() {
    let fixture = tempdir().unwrap();
    let file = path(fixture.path().join("file"));
    fs::write(file.as_path(), b"same").unwrap();
    let expected = LocalFs.stat(&file, false).unwrap();
    let mut remounted = expected.clone();
    remounted.identity = None;
    assert!(same_object(&remounted, &expected, true));
    assert!(!same_object(&remounted, &expected, false));
    let mut edited = expected.clone();
    edited.size += 1;
    assert!(!same_object(&edited, &expected, true));
    assert!(!on_remote_storage(&file));
    // GVfs FUSE paths are remote even when GIO runs without its GVfs client.
    let mounted = gtk::glib::user_runtime_dir().join("gvfs/sftp:host=example/file");
    assert!(on_remote_storage(&path(mounted)));
}

#[test]
fn set_aside_copies_use_the_hidden_backup_naming() {
    let name = set_aside_path(&path("/folder/copied.txt"), 10).unwrap();
    assert_eq!(name.parent(), Some(path("/folder")));
    let name = name.file_name().unwrap().to_str().unwrap().to_owned();
    // Comparisons and recovery treat `.commander-undo-<hex>-<hex>` as Commander's own.
    let (nonce, index) = name
        .strip_prefix(".commander-undo-")
        .and_then(|rest| rest.split_once('-'))
        .unwrap();
    assert!(!nonce.is_empty() && nonce.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(index, "a");
    assert!(set_aside_path(&path("/"), 0).is_err());
}

#[test]
fn journalled_copy_can_replace_a_file_with_a_directory() {
    let f = tempdir().unwrap();
    let src = f.path().join("docs");
    let dst = f.path().join("destination");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dst).unwrap();
    fs::write(src.join("readme"), "new").unwrap();
    fs::write(dst.join("docs"), "old").unwrap();
    let job = OperationEngine::default()
        .with_journal_directory(f.path().join("jobs"))
        .spawn_copy(
            vec![path(&src)],
            path(&dst),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                ..Default::default()
            },
        )
        .join();
    assert_eq!(
        job.state,
        JobState::Done,
        "errors {:?}, backups {:?}, original still a file = {}",
        job.outcome.errors,
        job.outcome.backups,
        dst.join("docs").is_file()
    );
    assert_eq!(fs::read(dst.join("docs/readme")).unwrap(), b"new");
    let vfs = Arc::new(TestFs::new(f.path().join("trash")));
    let engine = OperationEngine::new(vfs.clone());
    let mut entry =
        transfer_history_with_backups(job.kind, job.outcome.transfers, job.outcome.backups)
            .unwrap();
    apply_history(
        engine.clone(),
        vfs.as_ref(),
        &mut entry,
        HistoryDirection::Undo,
    )
    .unwrap();
    assert_eq!(fs::read(dst.join("docs")).unwrap(), b"old");
    apply_history(engine, vfs.as_ref(), &mut entry, HistoryDirection::Redo).unwrap();
    assert_eq!(fs::read(dst.join("docs/readme")).unwrap(), b"new");
}

#[test]
fn cleanup_keeps_modified_directory_backups_and_removes_verified_ones() {
    let f = tempdir().unwrap();
    let src = f.path().join("docs");
    let dst = f.path().join("destination");
    fs::create_dir_all(dst.join("docs")).unwrap();
    fs::write(dst.join("docs/readme"), "old").unwrap();
    fs::write(&src, "new").unwrap();
    let job = OperationEngine::default()
        .with_journal_directory(f.path().join("jobs"))
        .spawn_copy(
            vec![path(&src)],
            path(&dst),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                ..Default::default()
            },
        )
        .join();
    assert_eq!(job.state, JobState::Done, "errors {:?}", job.outcome.errors);
    let backup = job.outcome.backups[0].backup.as_path();
    let added = backup.join("unrelated");
    fs::write(&added, "new file").unwrap();
    assert_eq!(discard_backups(&LocalFs, &job.outcome.backups), 0);
    assert_eq!(fs::read(&added).unwrap(), b"new file");
    assert_eq!(fs::read(backup.join("readme")).unwrap(), b"old");
    fs::remove_file(added).unwrap();

    let mut legacy = job.outcome.backups.clone();
    legacy[0].directory_fingerprint = None;
    assert_eq!(discard_backups(&LocalFs, &legacy), 0);
    assert_eq!(discard_backups(&LocalFs, &job.outcome.backups), 1);
    assert!(!backup.exists());
}

#[test]
fn direct_directory_move_checks_descendants_on_undo_and_redo() {
    let f = tempdir().unwrap();
    let src = f.path().join("docs");
    let dst = f.path().join("destination");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dst).unwrap();
    fs::write(src.join("readme"), "new").unwrap();
    let engine = OperationEngine::default().with_journal_directory(f.path().join("jobs"));
    let job = engine
        .spawn_move(
            vec![path(&src)],
            path(&dst),
            ScanOptions::default(),
            TransferOptions::default(),
        )
        .join();
    assert_eq!(job.state, JobState::Done);
    let mut entry = transfer_history(JobKind::Move, job.outcome.transfers).unwrap();
    fs::write(dst.join("docs/other"), "other app's file").unwrap();
    let mut replay = |direction| apply_history(engine.clone(), &LocalFs, &mut entry, direction);
    assert!(replay(HistoryDirection::Undo).is_err());
    assert!(dst.join("docs/other").exists());
    assert!(!src.exists());
    fs::remove_file(dst.join("docs/other")).unwrap();
    replay(HistoryDirection::Undo).unwrap();
    replay(HistoryDirection::Redo).unwrap();
    replay(HistoryDirection::Undo).unwrap();
    fs::write(src.join("readme"), "edited after undo").unwrap();
    assert!(replay(HistoryDirection::Redo).is_err());
    assert_eq!(fs::read(src.join("readme")).unwrap(), b"edited after undo");
}

#[test]
fn trash_redo_refuses_an_unrelated_replacement() {
    let f = tempdir().unwrap();
    let src = f.path().join("draft");
    fs::write(&src, "old").unwrap();
    let vfs = Arc::new(TestFs::new(f.path().join("trash")));
    let engine = OperationEngine::new(vfs.clone());
    let job = engine.spawn_trash(vec![path(&src)]).join();
    assert_eq!(job.state, JobState::Done);
    let mut entry = HistoryEntry::Trash {
        records: job.outcome.trash_records,
    };
    apply_history(
        engine.clone(),
        vfs.as_ref(),
        &mut entry,
        HistoryDirection::Undo,
    )
    .unwrap();
    fs::rename(&src, f.path().join("saved")).unwrap();
    fs::write(&src, "new unrelated file").unwrap();
    let result = apply_history(engine, vfs.as_ref(), &mut entry, HistoryDirection::Redo);
    assert!(
        result.is_err() && src.exists(),
        "result {result:?}, new draft is still present = {}",
        src.exists()
    );
}

#[test]
fn rename_undo_refuses_an_unrelated_replacement() {
    let f = tempdir().unwrap();
    let a = f.path().join("A");
    let b = f.path().join("B");
    fs::write(&a, "initial").unwrap();
    let mut moves = rename_paths(&LocalFs, &[(path(&a), path(&b))], &CancelToken::new()).unwrap();
    let mut entry = HistoryEntry::Rename(Box::new(moves.pop().unwrap()));
    fs::rename(&b, f.path().join("saved")).unwrap();
    fs::write(&b, "new unrelated file").unwrap();
    let result = apply_history(
        OperationEngine::default(),
        &LocalFs,
        &mut entry,
        HistoryDirection::Undo,
    );
    assert!(
        result.is_err() && b.exists(),
        "result {result:?}, unrelated file moved to A = {}",
        a.exists()
    );
}

#[test]
fn legacy_renames_deserialize_but_cannot_act_on_unverified_files() {
    let f = tempdir().unwrap();
    let from = path(f.path().join("old"));
    let to = path(f.path().join("new"));
    fs::write(to.as_path(), b"unrelated").unwrap();
    for legacy in [
        serde_json::json!({"Rename": {"from": from, "to": to}}),
        serde_json::json!({"BatchRename": {"moves": [[from, to]]}}),
    ] {
        let mut entry: HistoryEntry = serde_json::from_value(legacy).unwrap();
        let err = apply_history(
            OperationEngine::default(),
            &LocalFs,
            &mut entry,
            HistoryDirection::Undo,
        )
        .unwrap_err();
        assert!(err.contains("Cannot verify"), "{err}");
        assert!(!from.as_path().exists());
        assert_eq!(fs::read(to.as_path()).unwrap(), b"unrelated");
    }
}

#[test]
fn batch_rename_rechecks_all_identities_before_moving_any_item() {
    let f = tempdir().unwrap();
    let a = path(f.path().join("a"));
    let b = path(f.path().join("b"));
    fs::write(a.as_path(), b"A").unwrap();
    fs::write(b.as_path(), b"B").unwrap();
    let moves = batch_rename(
        &LocalFs,
        &[(a.clone(), "b".into()), (b.clone(), "a".into())],
        &CancelToken::new(),
    )
    .unwrap();
    let saved = serde_json::to_vec(&HistoryEntry::BatchRename { moves }).unwrap();
    let mut entry = serde_json::from_slice(&saved).unwrap();
    fs::rename(a.as_path(), f.path().join("saved")).unwrap();
    fs::write(a.as_path(), b"C").unwrap();
    assert!(
        apply_history(
            OperationEngine::default(),
            &LocalFs,
            &mut entry,
            HistoryDirection::Undo
        )
        .is_err()
    );
    assert_eq!(fs::read(a.as_path()).unwrap(), b"C");
    assert_eq!(fs::read(b.as_path()).unwrap(), b"A");
}

fn names(folder: &std::path::Path) -> Vec<String> {
    let mut names = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[test]
fn names_can_change_only_their_case_where_the_folder_ignores_it() {
    let f = tempdir().unwrap();
    let folder = f.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let at = |name: &str| path(folder.join(name));
    fs::write(folder.join("a"), b"A").unwrap();
    fs::write(folder.join("b"), b"B").unwrap();
    let mut vfs = TestFs::new(f.path().join("trash"));
    vfs.ignores_case = true;

    let record = rename_item(&vfs, &at("a"), &at("A")).unwrap();
    assert_eq!(names(&folder), ["A", "b"]);
    let mut entry = HistoryEntry::Rename(Box::new(record));
    let mut replay = |direction| {
        apply_history(OperationEngine::default(), &vfs, &mut entry, direction).unwrap();
        names(&folder)
    };
    assert_eq!(replay(HistoryDirection::Undo), ["a", "b"]);
    assert_eq!(replay(HistoryDirection::Redo), ["A", "b"]);
    assert_eq!(replay(HistoryDirection::Undo), ["a", "b"]);

    // Another item is in the way in any spelling.
    assert!(rename_item(&vfs, &at("a"), &at("B")).is_err());
    let cancel = CancelToken::new();
    assert!(batch_rename(&vfs, &[(at("a"), "B".into())], &cancel).is_err());
    assert_eq!(names(&folder), ["a", "b"]);
    batch_rename(
        &vfs,
        &[(at("a"), "B".into()), (at("b"), "A".into())],
        &cancel,
    )
    .unwrap();
    assert_eq!(names(&folder), ["A", "B"]);
    assert_eq!(fs::read(folder.join("A")).unwrap(), b"B");
    assert_eq!(fs::read(folder.join("B")).unwrap(), b"A");
}

#[test]
fn a_second_link_to_the_same_file_is_not_another_spelling() {
    let f = tempdir().unwrap();
    let (one, two) = (f.path().join("name"), f.path().join("Name"));
    fs::write(&one, b"x").unwrap();
    fs::hard_link(&one, &two).unwrap();
    assert!(rename_item(&LocalFs, &path(&one), &path(&two)).is_err());
    let items = [(path(&one), "Name".to_owned())];
    assert!(batch_rename(&LocalFs, &items, &CancelToken::new()).is_err());
    assert_eq!(names(f.path()), ["Name", "name"]);
}

#[test]
fn undoing_a_merging_move_brings_back_each_folder_as_it_was() {
    use std::os::unix::fs::PermissionsExt as _;
    let f = tempdir().unwrap();
    let source = f.path().join("docs");
    let target = f.path().join("destination");
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    for (folder, file, bits) in [
        (source.clone(), "new", 0o751),
        (target.join("docs"), "old", 0o710),
    ] {
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(file), file).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(bits)).unwrap();
    }
    let engine = OperationEngine::default().with_journal_directory(f.path().join("jobs"));
    let job = engine
        .spawn_move(
            vec![path(&source)],
            path(&target),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                ..TransferOptions::default()
            },
        )
        .join();
    assert_eq!(job.state, JobState::Done, "{:?}", job.outcome.errors);
    assert_eq!(mode(&target.join("docs")), 0o710);
    let TransferHistory::Record(mut entry) =
        classify_transfer(JobKind::Move, job.outcome.transfers, job.outcome.backups)
    else {
        panic!("a merging move can be undone");
    };
    // It outlives a restart.
    entry = serde_json::from_str(&serde_json::to_string(&entry).unwrap()).unwrap();
    apply_history(engine, &LocalFs, &mut entry, HistoryDirection::Undo).unwrap();
    assert_eq!(
        (names(&source), mode(&source)),
        (vec!["new".to_owned()], 0o751)
    );
    assert_eq!(names(&target.join("docs")), ["old"]);
    assert_eq!(mode(&target.join("docs")), 0o710);
}
