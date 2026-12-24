use super::*;
use dualpane_vfs::LocalFs;
use std::{
    fs,
    sync::{Arc, atomic::Ordering},
};

use crate::fault_fs;
use fault_fs::{Failure, FaultFs};

fn folders() -> (tempfile::TempDir, VPath, VPath) {
    let fixture = tempfile::tempdir().unwrap();
    let left = fixture.path().join("left");
    let right = fixture.path().join("right");
    fs::create_dir(&left).unwrap();
    fs::create_dir(&right).unwrap();
    (fixture, left.into(), right.into())
}
fn write(root: &VPath, name: &str, content: impl AsRef<[u8]>) {
    let path = root.as_path().join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}
fn plan(left: &VPath, right: &VPath, mirror: bool, verified: bool) -> SyncPlan {
    plan_sync(
        left.clone(),
        right.clone(),
        compare_with_contents(&LocalFs, left, right, verified, &CancelToken::new()).unwrap(),
        SyncDirection::LeftToRight,
        mirror,
        verified,
    )
    .unwrap()
}
fn same_time(left: &VPath, right: &VPath) {
    let stamp = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for path in [left, right] {
        fs::File::options()
            .write(true)
            .open(path.as_path())
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    }
}

#[test]
fn content_comparison_detects_equal_metadata_with_different_bytes() {
    let (_fixture, left, right) = folders();
    write(&left, "same.txt", "AAAA");
    write(&right, "same.txt", "BBBB");
    same_time(
        &left.join_name("same.txt".as_ref()),
        &right.join_name("same.txt".as_ref()),
    );
    assert_eq!(
        compare_directories(&LocalFs, &left, &right, &CancelToken::new()).unwrap()[0].status,
        CompareStatus::Same
    );
    let checked =
        compare_with_contents(&LocalFs, &left, &right, true, &CancelToken::new()).unwrap();
    assert_eq!(checked[0].status, CompareStatus::Different);
    assert_ne!(checked[0].left_digest, checked[0].right_digest);
    write(&right, "same.txt", "AAAA");
    assert_eq!(
        compare_with_contents(&LocalFs, &left, &right, true, &CancelToken::new()).unwrap()[0]
            .status,
        CompareStatus::Same
    );
}

#[test]
fn dates_cut_off_by_the_destination_drive_count_as_equal() {
    let at = |seconds, nanoseconds| {
        Some(Timestamp {
            seconds,
            nanoseconds,
        })
    };
    let exact = at(1_700_000_001, 987_654_321);
    for (drive, cut) in [
        ("the same", exact),
        ("FAT", at(1_700_000_000, 0)),
        ("SFTP", at(1_700_000_001, 0)),
        ("exFAT", at(1_700_000_001, 980_000_000)),
        ("GVfs", at(1_700_000_001, 987_654_000)),
        ("NTFS", at(1_700_000_001, 987_654_300)),
    ] {
        assert!(super::same_time(exact, cut), "{drive}");
        assert!(super::same_time(cut, exact), "{drive}");
    }
    // An edit right after the sync leaves another date than a cut one.
    for different in [
        None,
        at(1_699_999_999, 0),
        at(1_700_000_002, 0),
        at(1_700_000_001, 900_000_001),
        at(1_700_000_001, 987_654_320),
        at(1_700_000_000, 987_654_321),
    ] {
        assert!(!super::same_time(exact, different), "{different:?}");
        assert!(!super::same_time(different, exact), "{different:?}");
    }
    assert!(super::same_time(None, None));

    let (_fixture, left, right) = folders();
    write(&left, "file", "AAAA");
    write(&right, "file", "BBBB");
    for (root, nanoseconds) in [(&left, 987_654_321), (&right, 0)] {
        fs::File::options()
            .write(true)
            .open(root.as_path().join("file"))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::new(1_700_000_000, nanoseconds))
            .unwrap();
    }
    let status = |verify| {
        compare_with_contents(&LocalFs, &left, &right, verify, &CancelToken::new()).unwrap()[0]
            .status
    };
    assert_eq!(status(false), CompareStatus::Same);
    assert_eq!(status(true), CompareStatus::Different);
    write(&right, "file", "longer");
    assert_eq!(status(false), CompareStatus::Different);
}

#[test]
fn directories_compare_by_children_and_symlinks_by_targets() {
    let (_fixture, left, right) = folders();
    write(&left, "folder/a", "same");
    write(&right, "folder/a", "same");
    fs::File::open(left.as_path().join("folder"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    std::os::unix::fs::symlink("aaa", left.as_path().join("link")).unwrap();
    std::os::unix::fs::symlink("bbb", right.as_path().join("link")).unwrap();
    let entries =
        compare_with_contents(&LocalFs, &left, &right, true, &CancelToken::new()).unwrap();
    assert_eq!(entries[0].status, CompareStatus::Same);
    assert_eq!(entries[1].status, CompareStatus::Same);
    assert_eq!(entries[2].status, CompareStatus::Different);
}

#[test]
fn reviewed_sync_copies_replaces_and_trashes_only_destination_extras_in_both_directions() {
    for reverse in [false, true] {
        let (fixture, left, right) = folders();
        let (source, destination) = if reverse {
            (&right, &left)
        } else {
            (&left, &right)
        };
        write(source, "replace.txt", "new content");
        write(destination, "replace.txt", "original");
        write(source, "new/deep/file.txt", "new nested");
        write(destination, "extra/deep/old.txt", "keep in trash");
        fs::create_dir(source.as_path().join("empty")).unwrap();
        std::os::unix::fs::symlink("replace.txt", source.as_path().join("link")).unwrap();
        let mut plan = plan(&left, &right, true, true);
        if reverse {
            plan = plan_sync(
                left.clone(),
                right.clone(),
                plan.entries,
                SyncDirection::RightToLeft,
                true,
                true,
            )
            .unwrap();
        }
        assert!(!plan.blocked());
        assert_eq!(
            plan.actions
                .iter()
                .filter(|action| action.kind == SyncActionKind::Trash)
                .count(),
            1
        );
        let vfs = Arc::new(FaultFs::new(
            source.join_name("replace.txt".as_ref()),
            fixture.path().join("trash"),
        ));
        let engine =
            OperationEngine::new(vfs.clone()).with_journal_directory(fixture.path().join("jobs"));
        let count = execute_sync_plan(vfs.as_ref(), &engine, &plan, &CancelToken::new(), |_, _| {})
            .unwrap();
        assert_eq!(count, plan.actions.len());
        assert_eq!(
            fs::read(destination.as_path().join("replace.txt")).unwrap(),
            b"new content"
        );
        assert_eq!(
            fs::read(destination.as_path().join("new/deep/file.txt")).unwrap(),
            b"new nested"
        );
        assert_eq!(
            fs::read_link(destination.as_path().join("link")).unwrap(),
            Path::new("replace.txt")
        );
        assert!(destination.as_path().join("empty").is_dir());
        assert!(!destination.as_path().join("extra").exists());
        assert!(
            fixture
                .path()
                .join("trash/files/extra/deep/old.txt")
                .exists()
        );
        assert!(
            compare_with_contents(&LocalFs, &left, &right, true, &CancelToken::new())
                .unwrap()
                .iter()
                .all(|entry| entry.status == CompareStatus::Same)
        );
        let (records, errors) =
            dualpane_engine::journal::scan_journals(&fixture.path().join("jobs"));
        assert!(errors.is_empty());
        assert!(
            records
                .iter()
                .flat_map(|record| &record.backups)
                .any(|backup| fs::read(backup.backup.as_path()).unwrap() == b"original")
        );
    }
}

#[test]
fn stale_comparisons_do_not_apply_any_changes() {
    for side in [true, false] {
        let (_fixture, left, right) = folders();
        write(&left, "file", "new");
        write(&right, "file", "old");
        let plan = plan(&left, &right, true, false);
        write(
            if side { &left } else { &right },
            "added-after-review",
            "unreviewed",
        );
        let error = execute_sync_plan(
            &LocalFs,
            &OperationEngine::default(),
            &plan,
            &CancelToken::new(),
            |_, _| {},
        )
        .unwrap_err();
        assert!(error.contains("no changes were applied"));
        assert_eq!(fs::read(right.as_path().join("file")).unwrap(), b"old");
    }
}

#[test]
fn verified_sync_rechecks_same_metadata_edits_immediately_before_replacement() {
    for mutate_source in [true, false] {
        let (_fixture, left, right) = folders();
        write(&left, "file", "AAAA");
        write(&right, "file", "BBBB");
        let source = left.join_name("file".as_ref());
        let target = right.join_name("file".as_ref());
        same_time(&source, &target);
        let plan = plan(&left, &right, false, true);
        let error = execute_sync_plan(
            &LocalFs,
            &OperationEngine::default(),
            &plan,
            &CancelToken::new(),
            |_, message| {
                if message.starts_with("Replace:") {
                    write(if mutate_source { &left } else { &right }, "file", "XXXX");
                    same_time(&source, &target);
                }
            },
        )
        .unwrap_err();
        assert!(error.contains("since review"));
        assert_eq!(
            fs::read(target.as_path()).unwrap(),
            if mutate_source { b"BBBB" } else { b"XXXX" }
        );
    }
}

#[test]
fn mirror_rechecks_nested_children_before_moving_a_folder_to_trash() {
    let (fixture, left, right) = folders();
    write(&right, "extra/nested/file", "old");
    let plan = plan(&left, &right, true, false);
    let vfs = Arc::new(FaultFs::new(left.clone(), fixture.path().join("trash")));
    let engine = OperationEngine::new(vfs.clone());
    let error = execute_sync_plan(
        vfs.as_ref(),
        &engine,
        &plan,
        &CancelToken::new(),
        |_, message| {
            if message.starts_with("Move to Trash:") {
                write(&right, "extra/nested/file", "changed after preflight");
            }
        },
    )
    .unwrap_err();
    assert!(error.contains("since review"));
    assert!(right.as_path().join("extra/nested/file").exists());
    assert!(!fixture.path().join("trash/files/extra").exists());
}

#[test]
fn failed_sync_replacements_preserve_originals_and_do_not_start_mirror_cleanup() {
    for failure in [
        Failure::DiskFull,
        Failure::Disconnected,
        Failure::Flush,
        Failure::Sync,
    ] {
        let (fixture, left, right) = folders();
        write(&left, "file", vec![b'N'; 2 * 1024 * 1024]);
        write(&right, "file", "original");
        write(&right, "extra", "must remain");
        let plan = plan(&left, &right, true, false);
        let mut vfs = FaultFs::new(
            left.join_name("file".as_ref()),
            fixture.path().join("trash"),
        );
        vfs.failure = Some(failure);
        let vfs = Arc::new(vfs);
        let engine =
            OperationEngine::new(vfs.clone()).with_journal_directory(fixture.path().join("jobs"));
        let error = execute_sync_plan(vfs.as_ref(), &engine, &plan, &CancelToken::new(), |_, _| {})
            .unwrap_err();
        assert!(vfs.triggered.load(Ordering::SeqCst));
        assert!(error.contains("Stopped after 0"));
        assert_eq!(fs::read(right.as_path().join("file")).unwrap(), b"original");
        assert!(right.as_path().join("extra").exists());
        assert_eq!(fs::read_dir(right.as_path()).unwrap().count(), 2);
    }
}

#[test]
fn cancelled_invalid_overlapping_and_type_conflict_plans_do_not_mutate() {
    let (_fixture, left, right) = folders();
    write(&left, "file/child", "source");
    write(&right, "file", "original");
    let plan = plan(&left, &right, true, false);
    assert!(plan.blocked());
    assert!(
        execute_sync_plan(
            &LocalFs,
            &OperationEngine::default(),
            &plan,
            &CancelToken::new(),
            |_, _| {}
        )
        .is_err()
    );
    assert_eq!(fs::read(right.as_path().join("file")).unwrap(), b"original");
    for destination in [left.clone(), left.join_name("file".as_ref())] {
        let mut overlapping = plan.clone();
        overlapping.actions.clear();
        overlapping.right = destination;
        assert!(
            execute_sync_plan(
                &LocalFs,
                &OperationEngine::default(),
                &overlapping,
                &CancelToken::new(),
                |_, _| {}
            )
            .unwrap_err()
            .contains("separate folders")
        );
    }
    let mut invalid = plan.clone();
    invalid.actions[0].relative_path = "../outside".into();
    assert!(
        execute_sync_plan(
            &LocalFs,
            &OperationEngine::default(),
            &invalid,
            &CancelToken::new(),
            |_, _| {}
        )
        .unwrap_err()
        .contains("invalid relative path")
    );
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(
        execute_sync_plan(
            &LocalFs,
            &OperationEngine::default(),
            &plan,
            &cancel,
            |_, _| {}
        )
        .unwrap_err()
        .contains("cancelled")
    );
}

#[test]
fn redirected_destination_parents_cannot_receive_unreviewed_writes() {
    let (fixture, left, right) = folders();
    write(&left, "folder/new-file", "source");
    fs::create_dir(right.as_path().join("folder")).unwrap();
    let outside = fixture.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let plan = plan(&left, &right, false, false);
    let error = execute_sync_plan(
        &LocalFs,
        &OperationEngine::default(),
        &plan,
        &CancelToken::new(),
        |_, message| {
            if message.starts_with("Copy new:") {
                fs::remove_dir(right.as_path().join("folder")).unwrap();
                std::os::unix::fs::symlink(&outside, right.as_path().join("folder")).unwrap();
            }
        },
    )
    .unwrap_err();
    assert!(error.contains("no longer a directory"));
    assert!(!outside.join("new-file").exists());
}

#[test]
fn mirror_cannot_trash_a_folder_containing_unknown_recovery_backups() {
    let (fixture, left, right) = folders();
    let backup = "extra/.commander-undo-123abc-1";
    write(&right, backup, "recoverable original");
    let plan = plan(&left, &right, true, true);
    assert_eq!(plan.actions.len(), 1);
    let vfs = Arc::new(FaultFs::new(left.clone(), fixture.path().join("trash")));
    let engine =
        OperationEngine::new(vfs.clone()).with_journal_directory(fixture.path().join("journals"));
    let error = execute_sync_plan(vfs.as_ref(), &engine, &plan, &CancelToken::new(), |_, _| {})
        .unwrap_err();
    assert!(error.contains("contains recovery files"));
    assert_eq!(
        fs::read(right.as_path().join(backup)).unwrap(),
        b"recoverable original"
    );
}

#[test]
fn mirror_rechecks_missing_source_before_trash() {
    let (f, left, right) = folders();
    write(&left, "first", "one");
    write(&right, "late", "old destination");
    let p = plan(&left, &right, true, true);
    let vfs = Arc::new(FaultFs::new(
        left.join_name("unused".as_ref()),
        f.path().join("trash"),
    ));
    let engine = OperationEngine::new(vfs.clone()).with_journal_directory(f.path().join("jobs"));
    let result = execute_sync_plan(vfs.as_ref(), &engine, &p, &CancelToken::new(), |done, _| {
        if done == 1 {
            write(&left, "late", "new source")
        }
    });
    assert!(
        result.is_err() && right.as_path().join("late").exists(),
        "result {result:?}, destination exists = {}",
        right.as_path().join("late").exists()
    );
}

#[test]
fn sync_reports_insufficient_space_without_waiting_for_external_cancellation() {
    let (f, left, right) = folders();
    write(&left, "first", "one");
    let p = plan(&left, &right, false, true);
    let mut faults = FaultFs::new(left.join_name("unused".as_ref()), f.path().join("trash"));
    faults.available_bytes = Some(Arc::new(std::sync::atomic::AtomicU64::new(0)));
    let vfs = Arc::new(faults);
    let engine = OperationEngine::new(vfs.clone()).with_journal_directory(f.path().join("jobs"));
    let cancel = CancelToken::new();
    let timeout = cancel.clone();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if rx.recv_timeout(Duration::from_secs(2)).is_err() {
            timeout.cancel();
        }
    });
    let result = execute_sync_plan(vfs.as_ref(), &engine, &p, &cancel, |_, _| {});
    let _ = tx.send(());
    watchdog.join().unwrap();
    assert!(!cancel.is_cancelled(), "sync needed external cancellation");
    let error = result.unwrap_err();
    assert!(
        error.contains("Insufficient space") && error.contains("3 bytes, 0 available"),
        "{error}"
    );
    assert!(!right.as_path().join("first").exists());
}

fn review(left: &VPath, right: &VPath, patterns: &str, mirror: bool) -> Review {
    let exclusions = Exclusions::parse(patterns).unwrap();
    let entries = compare_filtered(
        &LocalFs,
        left,
        right,
        true,
        &exclusions,
        &CancelToken::new(),
    )
    .unwrap();
    Review::new(
        left.clone(),
        right.clone(),
        entries,
        SyncDirection::LeftToRight,
        mirror,
        true,
        exclusions,
    )
    .unwrap()
}

fn index(review: &Review, name: &str) -> usize {
    review
        .snapshot()
        .entries
        .iter()
        .position(|e| e.relative_path == Path::new(name))
        .unwrap()
}

#[test]
fn selective_sync_filters_keep_dependencies_and_skip_conflicting_trees() {
    let (fixture, left, right) = folders();
    write(&left, "new/a", "abc");
    write(&left, "new/b", "two");
    write(&left, "changed", "hello");
    write(&right, "changed", "old");
    write(&left, "equal", "same");
    write(&right, "equal", "same");
    write(&left, "conflict/nested/child", "never");
    write(&right, "conflict", "keep");
    let mut r = review(&left, &right, "", false);
    assert_eq!(r.totals().bytes, 11);
    assert!(r.totals().conflicts > 0);
    assert_eq!(
        r.rows
            .iter()
            .filter(|row| Filter::Identical.includes(row))
            .count(),
        1
    );
    r.set_filter_checked(Filter::Conflicts, false);
    r.set_filter_checked(Filter::Modified, false);
    r.set_checked(index(&r, "new"), false);
    assert_eq!(r.totals().changes(), 0);
    r.set_checked(index(&r, "new/b"), true);
    assert!(r.rows[index(&r, "new")].partial());
    assert_eq!(r.totals().bytes, 3);
    assert_eq!(r.totals().new, 2);
    r.configure(SyncDirection::LeftToRight, true);
    assert_eq!(r.totals().changes(), 2);
    let p = r.into_plan();
    assert!(!p.blocked());
    let engine = OperationEngine::default().with_journal_directory(fixture.path().join("jobs"));
    execute_sync_plan(&LocalFs, &engine, &p, &CancelToken::new(), |_, _| {}).unwrap();
    assert!(!right.as_path().join("new/a").exists());
    assert_eq!(fs::read(right.as_path().join("new/b")).unwrap(), b"two");
    assert_eq!(fs::read(right.as_path().join("changed")).unwrap(), b"old");
    assert_eq!(fs::read(right.as_path().join("conflict")).unwrap(), b"keep");
}

#[test]
fn exclusions_and_partial_mirror_keep_unselected_descendants_in_both_directions() {
    for reverse in [false, true] {
        let (fixture, left, right) = folders();
        let (src, dst) = if reverse {
            (&right, &left)
        } else {
            (&left, &right)
        };
        write(src, "app/.git/objects/id", "private");
        write(src, "app/node_modules/pkg/data", "ignored");
        write(src, "app/source", "new");
        write(src, "app/build/debug/binary", "generated");
        write(dst, "extra/keep.log", "excluded");
        write(dst, "extra/clean", "trash");
        write(dst, "manual/nested/keep", "safe");
        write(dst, "manual/nested/remove", "trash");
        write(dst, "only-ignored/.git/config", "safe");
        let mut r = review(
            &left,
            &right,
            "*.log, .git; node_modules, app/build/**",
            true,
        );
        if reverse {
            r.configure(SyncDirection::RightToLeft, true);
        }
        assert!(
            !r.snapshot()
                .entries
                .iter()
                .any(|e| e.relative_path.ends_with("keep.log")
                    || e.relative_path.ends_with("node_modules")
                    || e.relative_path.ends_with(".git")
                    || e.relative_path.ends_with("binary"))
        );
        r.set_checked(index(&r, "manual/nested/keep"), false);
        assert!(r.rows[index(&r, "manual")].partial());
        assert_eq!(r.totals().trash, 2);
        let p = r.into_plan();
        let vfs = Arc::new(FaultFs::new(src.clone(), fixture.path().join("trash")));
        let engine =
            OperationEngine::new(vfs.clone()).with_journal_directory(fixture.path().join("jobs"));
        execute_sync_plan(vfs.as_ref(), &engine, &p, &CancelToken::new(), |_, _| {}).unwrap();
        for path in [
            "extra/keep.log",
            "manual/nested/keep",
            "only-ignored/.git/config",
            "app/source",
        ] {
            assert!(dst.as_path().join(path).is_file(), "{path}");
        }
        for path in [
            "extra/clean",
            "manual/nested/remove",
            "app/.git",
            "app/node_modules",
            "app/build/debug",
        ] {
            assert!(!dst.as_path().join(path).exists(), "{path}");
        }
    }
}

#[test]
fn new_excluded_child_after_review_prevents_whole_directory_removal() {
    let (fixture, left, right) = folders();
    write(&right, "extra/file", "old");
    let p = review(&left, &right, "*.log", true).into_plan();
    write(&right, "extra/new.log", "preserve");
    let vfs = Arc::new(FaultFs::new(left, fixture.path().join("trash")));
    let engine =
        OperationEngine::new(vfs.clone()).with_journal_directory(fixture.path().join("jobs"));
    assert!(
        execute_sync_plan(vfs.as_ref(), &engine, &p, &CancelToken::new(), |_, _| {})
            .unwrap_err()
            .contains("no changes were applied")
    );
    assert!(right.as_path().join("extra/new.log").exists());
}

#[test]
fn partial_mirror_rechecks_the_missing_source_parent_after_preflight() {
    let (fixture, left, right) = folders();
    write(&right, "extra/keep", "safe");
    write(&right, "extra/remove", "old");
    let mut r = review(&left, &right, "", true);
    r.set_checked(index(&r, "extra/keep"), false);
    let p = r.into_plan();
    assert_eq!(p.actions.len(), 1);
    assert_eq!(p.actions[0].relative_path, Path::new("extra/remove"));
    let vfs = Arc::new(FaultFs::new(left.clone(), fixture.path().join("trash")));
    let engine =
        OperationEngine::new(vfs.clone()).with_journal_directory(fixture.path().join("jobs"));
    let err = execute_sync_plan(
        vfs.as_ref(),
        &engine,
        &p,
        &CancelToken::new(),
        |_, message| {
            if message.starts_with("Move to Trash:") {
                write(&left, "extra/remove", "appeared");
            }
        },
    )
    .unwrap_err();
    assert!(err.contains("since review"));
    assert_eq!(
        fs::read(right.as_path().join("extra/remove")).unwrap(),
        b"old"
    );
    assert_eq!(
        fs::read(right.as_path().join("extra/keep")).unwrap(),
        b"safe"
    );
}
