use super::*;
use crate::gvfs_fs::{GvfsFs, RemoteActivity};

/// The engine as the app builds it: SFTP contents move through GVfs's GIO paths.
fn app_engine(journal: std::path::PathBuf) -> (OperationEngine, Arc<RemoteActivity>) {
    let fs = GvfsFs::default();
    let activity = fs.activity();
    (
        OperationEngine::new(Arc::new(fs)).with_journal_directory(journal),
        activity,
    )
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fixture from scripts/test-sftp.py"]
fn sftp_move_browse_copy_back_and_delete_preserve_contents() {
    let uri = std::env::var("COMMANDER_SFTP_TEST_URI").expect("loopback SFTP fixture");
    assert!(
        uri.contains("@127.0.0.1:")
            || (std::env::var("COMMANDER_SFTP_REAL_SERVER").as_deref() == Ok("1")
                && uri.contains("/tmp/commander-sftp-")),
        "live-server checks require an explicitly allocated disposable directory"
    );
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let connection = RemoteConnection::parse(&uri).unwrap();
                let file = gio::File::for_uri(&connection.uri);
                let mounted = mount_connection(connection, None).await.unwrap();
                assert!(
                    !gio::File::for_path(mounted.as_path()).is_native(),
                    "remote watch/delete detection"
                );
                let fixture = tempfile::tempdir().unwrap();
                let source = fixture.path().join("preview\\.agentejo.work");
                std::fs::create_dir_all(source.join("nested folder")).unwrap();
                let payload = vec![b'N'; 128 * 1024];
                let first = source.join("nested folder/first.txt");
                std::fs::write(&first, &payload).unwrap();
                std::fs::hard_link(&first, source.join("nested folder/linked.txt")).unwrap();
                std::fs::File::open(&first)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789))
                    .unwrap();
                // Large enough for GVfs push and pull; small files stream through FUSE.
                let large: Vec<u8> = (0..3 * 1024 * 1024 + 7)
                    .map(|index| (index % 249) as u8)
                    .collect();
                std::fs::write(source.join("large.bin"), &large).unwrap();
                let (engine, activity) = app_engine(fixture.path().join("jobs"));
                let options = TransferOptions {
                    conflict_policy: ConflictPolicy::Overwrite,
                    verify: true,
                    durable: true,
                    parallel: false,
                };
                let moved = engine
                    .spawn_move(
                        vec![VPath::from(source.as_path())],
                        mounted.clone(),
                        ScanOptions::default(),
                        options,
                    )
                    .join();
                assert_eq!(moved.state, JobState::Done, "{moved:?}");
                assert!(!source.exists());
                // The large upload uses GVfs push; verification reads back with ranged streams.
                let uploads = activity.copies.load(std::sync::atomic::Ordering::Relaxed);
                assert_eq!(uploads, 1, "only the large upload uses GVfs push");
                assert!(
                    activity
                        .ranged_readers
                        .load(std::sync::atomic::Ordering::Relaxed)
                        >= 1
                );
                let remote = mounted.join_name(source.file_name().unwrap());
                let modified = gio::File::for_path(
                    remote
                        .join_name(OsStr::new("nested folder"))
                        .join_name(OsStr::new("first.txt"))
                        .as_path(),
                )
                .query_info(
                    "time::modified",
                    gio::FileQueryInfoFlags::NONE,
                    gio::Cancellable::NONE,
                )
                .unwrap()
                .attribute_uint64("time::modified");
                assert_eq!(modified, 1_700_000_000, "SFTP keeps whole-second times");
                let nested = remote.join_name(OsStr::new("nested folder"));
                let listing =
                    ListingTask::spawn(Arc::new(LocalFs), ListingRequest::new(nested.clone()))
                        .unwrap()
                        .wait_complete()
                        .unwrap()
                        .0;
                assert_eq!(listing.len(), 2);
                for entry in listing.rows() {
                    assert_eq!(
                        std::fs::read(nested.join_name(entry.name()).as_path()).unwrap(),
                        payload
                    );
                }
                let download = fixture.path().join("download");
                std::fs::create_dir(&download).unwrap();
                let copied = engine
                    .spawn_copy(
                        vec![remote.clone()],
                        VPath::from(download.as_path()),
                        ScanOptions::default(),
                        options,
                    )
                    .join();
                assert_eq!(copied.state, JobState::Done, "{copied:?}");
                assert_eq!(
                    activity.copies.load(std::sync::atomic::Ordering::Relaxed),
                    uploads + 1,
                    "only the large download uses GVfs pull"
                );
                assert_eq!(
                    std::fs::read(download.join(source.file_name().unwrap()).join("large.bin"))
                        .unwrap(),
                    large
                );
                for name in ["first.txt", "linked.txt"] {
                    assert_eq!(
                        std::fs::read(
                            download
                                .join(source.file_name().unwrap())
                                .join("nested folder")
                                .join(name)
                        )
                        .unwrap(),
                        payload
                    );
                }
                let deleted = engine
                    .spawn_delete_permanently(vec![remote.clone()], 1)
                    .join();
                assert_eq!(deleted.state, JobState::Done, "{deleted:?}");
                assert!(!remote.as_path().exists());
                assert_eq!(std::fs::read_dir(mounted.as_path()).unwrap().count(), 0);
                file.find_enclosing_mount(gio::Cancellable::NONE)
                    .unwrap()
                    .unmount_with_operation_future(
                        gio::MountUnmountFlags::FORCE,
                        gio::MountOperation::NONE,
                    )
                    .await
                    .unwrap();
            })
        })
        .unwrap();
}

fn fault(mode: &str, rate: u64) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    assert!(
        std::env::var("COMMANDER_SFTP_TEST_URI")
            .unwrap()
            .contains("@127.0.0.1:")
    );
    let fixture = std::path::PathBuf::from(std::env::var_os("COMMANDER_SFTP_CONTROL").unwrap());
    let serial = format!("rust-{}", SERIAL.fetch_add(1, Ordering::SeqCst));
    let request = serde_json::json!({ "serial": serial, "mode": mode, "rate": rate });
    std::fs::write(fixture.join("control.tmp"), request.to_string()).unwrap();
    std::fs::rename(fixture.join("control.tmp"), fixture.join("control.json")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(bytes) = std::fs::read(fixture.join("ack.json"))
            && let Ok(ack) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && ack["serial"] == serial
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fault proxy did not acknowledge {mode}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn backing() -> std::path::PathBuf {
    assert!(
        std::env::var("COMMANDER_SFTP_TEST_URI")
            .unwrap()
            .contains("@127.0.0.1:")
    );
    std::env::var_os("COMMANDER_SFTP_ROOT").unwrap().into()
}

fn transfer_options() -> TransferOptions {
    TransferOptions {
        conflict_policy: ConflictPolicy::Overwrite,
        verify: true,
        durable: true,
        parallel: false,
    }
}

fn finish(job: JobHandle, mut event: impl FnMut(&JobEvent)) -> dualpane_engine::JobSummary {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < deadline, "SFTP operation did not finish");
        match job.events().recv_timeout(Duration::from_millis(50)) {
            Ok(value) => {
                event(&value);
                if matches!(value, JobEvent::Finished { .. }) {
                    break;
                }
                if matches!(value, JobEvent::Conflict { .. }) {
                    job.cancel();
                    panic!("unexpected conflict: {value:?}");
                }
            }
            Err(error) if error.is_timeout() => {}
            Err(error) => panic!("SFTP job ended without a summary: {error}"),
        }
    }
    job.join()
}

async fn mount_test() -> VPath {
    let uri = std::env::var("COMMANDER_SFTP_TEST_URI").unwrap();
    mount_connection(RemoteConnection::parse(&uri).unwrap(), None)
        .await
        .unwrap()
}

async fn unmount_test() {
    let file = gio::File::for_uri(&std::env::var("COMMANDER_SFTP_TEST_URI").unwrap());
    if let Ok(mount) = file.find_enclosing_mount(gio::Cancellable::NONE) {
        let _ = mount
            .unmount_with_operation_future(gio::MountUnmountFlags::FORCE, gio::MountOperation::NONE)
            .await;
    }
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fault fixture from scripts/test-sftp.py"]
fn sftp_disconnect_during_upload_preserves_sources_and_retries_after_reconnect() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let target = mount_test().await;
                let local = tempfile::tempdir().unwrap();
                let good = local.path().join("upload-completed.bin");
                let large = local.path().join("upload-interrupted.bin");
                let payload = vec![0xA7; 16 * 1024 * 1024];
                std::fs::write(&good, b"completed upload").unwrap();
                std::fs::write(&large, &payload).unwrap();
                std::fs::write(
                    backing().join(large.file_name().unwrap()),
                    b"original remote destination",
                )
                .unwrap();
                let (engine, _) = app_engine(local.path().join("jobs"));
                fault("forward", 512 * 1024);
                let mut disconnected = false;
                let first = finish(
                    engine.spawn_move(
                        vec![good.clone().into(), large.clone().into()],
                        target.clone(),
                        ScanOptions::default(),
                        transfer_options(),
                    ),
                    |event| {
                        if let JobEvent::Progress { progress, .. } = event
                            && progress.current_path.as_ref() == Some(&large.clone().into())
                            && progress.bytes_done > 64 * 1024
                            && !disconnected
                        {
                            fault("offline", 0);
                            disconnected = true;
                        }
                    },
                );
                assert!(disconnected, "fault must interrupt a real transfer");
                assert_eq!(first.state, JobState::Failed, "{first:?}");
                assert!(
                    !good.exists(),
                    "the completed move should be recorded before the failure"
                );
                assert_eq!(std::fs::read(&large).unwrap(), payload);
                assert_eq!(
                    std::fs::read(backing().join(large.file_name().unwrap())).unwrap(),
                    b"original remote destination"
                );
                assert_eq!(
                    std::fs::read(backing().join(good.file_name().unwrap())).unwrap(),
                    b"completed upload"
                );
                unmount_test().await;
                fault("forward", 0);
                let reconnected = mount_test().await;
                assert_eq!(
                    target, reconnected,
                    "reconnection must restore saved native paths"
                );
                let plan = dualpane_engine::recovery::RecoveryPlan::load(
                    first.outcome.journal_path.as_ref().unwrap(),
                )
                .unwrap();
                let retried = finish(
                    engine
                        .spawn_recovered(plan.claim().unwrap(), transfer_options())
                        .unwrap(),
                    |_| {},
                );
                assert_eq!(retried.state, JobState::Done, "{retried:?}");
                assert!(!large.exists());
                assert_eq!(
                    std::fs::read(backing().join(large.file_name().unwrap())).unwrap(),
                    payload
                );
                assert!(
                    dualpane_engine::journal::read_journal(
                        first.outcome.journal_path.as_ref().unwrap()
                    )
                    .unwrap()
                    .retry
                    .is_some()
                );
                unmount_test().await;
            })
        })
        .unwrap();
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fault fixture from scripts/test-sftp.py"]
fn sftp_disconnect_during_download_preserves_original_and_retries_after_reconnect() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let local = tempfile::tempdir().unwrap();
                let payload = vec![0xB6; 16 * 1024 * 1024];
                std::fs::write(
                    backing().join("download-completed.bin"),
                    b"completed download",
                )
                .unwrap();
                std::fs::write(backing().join("download-interrupted.bin"), &payload).unwrap();
                std::fs::write(
                    local.path().join("download-interrupted.bin"),
                    b"original local destination",
                )
                .unwrap();
                let remote = mount_test().await;
                let good = remote.join_name(OsStr::new("download-completed.bin"));
                let large = remote.join_name(OsStr::new("download-interrupted.bin"));
                let (engine, _) = app_engine(local.path().join("jobs"));
                fault("forward", 512 * 1024);
                let mut disconnected = false;
                let first = finish(
                    engine.spawn_copy(
                        vec![good, large.clone()],
                        local.path().into(),
                        ScanOptions::default(),
                        transfer_options(),
                    ),
                    |event| {
                        if let JobEvent::Progress { progress, .. } = event
                            && progress.current_path.as_ref() == Some(&large)
                            && progress.bytes_done > 64 * 1024
                            && !disconnected
                        {
                            fault("offline", 0);
                            disconnected = true;
                        }
                    },
                );
                assert!(disconnected);
                assert_eq!(first.state, JobState::Failed, "{first:?}");
                assert_eq!(
                    std::fs::read(local.path().join("download-interrupted.bin")).unwrap(),
                    b"original local destination"
                );
                let completed: VPath = local.path().join("download-completed.bin").into();
                let identity = LocalFs.stat(&completed, false).unwrap().identity;
                unmount_test().await;
                fault("forward", 0);
                assert_eq!(remote, mount_test().await);
                let plan = dualpane_engine::recovery::RecoveryPlan::load(
                    first.outcome.journal_path.as_ref().unwrap(),
                )
                .unwrap();
                let retry = finish(
                    engine
                        .spawn_recovered(plan.claim().unwrap(), transfer_options())
                        .unwrap(),
                    |_| {},
                );
                assert_eq!(retry.state, JobState::Done, "{retry:?}");
                assert_eq!(
                    std::fs::read(local.path().join("download-interrupted.bin")).unwrap(),
                    payload
                );
                assert_eq!(
                    LocalFs.stat(&completed, false).unwrap().identity,
                    identity,
                    "completed downloads must be reused"
                );
                assert_eq!(
                    std::fs::read(backing().join("download-interrupted.bin")).unwrap(),
                    payload
                );
                unmount_test().await;
            })
        })
        .unwrap();
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fault fixture from scripts/test-sftp.py"]
fn sftp_stalled_listing_times_out_and_cancels_without_waiting_for_io() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let remote = mount_test().await;
                for name in ["stalled-listing", "cancelled-listing"] {
                    std::fs::create_dir(backing().join(name)).unwrap();
                    std::fs::write(backing().join(name).join("proof"), b"listing recovers")
                        .unwrap();
                }
                fault("paused", 0);
                let started = Instant::now();
                let task = ListingTask::spawn(
                    Arc::new(LocalFs),
                    ListingRequest::new(remote.join_name(OsStr::new("stalled-listing"))),
                )
                .unwrap();
                let result = task.wait_complete();
                assert!(
                    matches!(
                        result,
                        Err(dualpane_index::IndexError::ListingTimeout { .. })
                    ),
                    "{result:?}"
                );
                assert!(
                    started.elapsed() >= Duration::from_secs(29)
                        && started.elapsed() < Duration::from_secs(40)
                );
                drop(task); // Must not join the blocked GVfs call.
                let task = ListingTask::spawn(
                    Arc::new(LocalFs),
                    ListingRequest::new(remote.join_name(OsStr::new("cancelled-listing"))),
                )
                .unwrap();
                thread::sleep(Duration::from_millis(150));
                let started = Instant::now();
                task.cancel();
                assert!(matches!(
                    task.wait_complete(),
                    Err(dualpane_index::IndexError::Cancelled)
                ));
                drop(task);
                assert!(started.elapsed() < Duration::from_secs(1));
                fault("forward", 0);
                let listing = ListingTask::spawn(
                    Arc::new(LocalFs),
                    ListingRequest::new(remote.join_name(OsStr::new("stalled-listing"))),
                )
                .unwrap()
                .wait_complete()
                .unwrap()
                .0;
                assert_eq!(listing.len(), 1);
                unmount_test().await;
            })
        })
        .unwrap();
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fault fixture from scripts/test-sftp.py"]
fn sftp_stalled_transfer_cancel_keeps_the_source_and_original() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let remote = mount_test().await;
                let local = tempfile::tempdir().unwrap();
                let source = local.path().join("cancel-upload.bin");
                let payload = vec![0xC5; 16 * 1024 * 1024];
                std::fs::write(&source, &payload).unwrap();
                std::fs::write(backing().join("cancel-upload.bin"), b"keep original").unwrap();
                let (engine, _) = app_engine(local.path().join("jobs"));
                fault("forward", 512 * 1024);
                let job = engine.spawn_move(
                    vec![source.clone().into()],
                    remote,
                    ScanOptions::default(),
                    transfer_options(),
                );
                let control = job.control();
                let mut interrupted = false;
                let result = finish(job, |event| {
                    if let JobEvent::Progress { progress, .. } = event
                        && progress.bytes_done > 64 * 1024
                        && !interrupted
                    {
                        fault("paused", 0);
                        thread::sleep(Duration::from_secs(2));
                        control.cancel();
                        // Cancellation must prevent publication when the blocked I/O returns.
                        fault("forward", 0);
                        interrupted = true;
                    }
                });
                assert!(interrupted);
                assert_eq!(result.state, JobState::Cancelled, "{result:?}");
                assert_eq!(std::fs::read(source).unwrap(), payload);
                assert_eq!(
                    std::fs::read(backing().join("cancel-upload.bin")).unwrap(),
                    b"keep original"
                );
                unmount_test().await;
            })
        })
        .unwrap();
}

#[test]
#[ignore = "requires an explicitly requested real-server read-only directory check"]
fn sftp_existing_folder_is_readable() {
    assert_eq!(
        std::env::var("COMMANDER_SFTP_REAL_SERVER").as_deref(),
        Ok("1")
    );
    let uri = std::env::var("COMMANDER_SFTP_BROWSE_URI").unwrap();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let path = mount_connection(RemoteConnection::parse(&uri).unwrap(), None)
                    .await
                    .unwrap();
                let started = Instant::now();
                let listing = ListingTask::spawn(Arc::new(LocalFs), ListingRequest::new(path))
                    .unwrap()
                    .wait_complete()
                    .unwrap()
                    .0;
                eprintln!(
                    "Read-only server listing: {} entries in {:?}",
                    listing.len(),
                    started.elapsed()
                );
                unmount_test().await;
            })
        })
        .unwrap();
}

/// Every path below `root`, relative to it.
fn server_tree(root: &std::path::Path) -> Vec<String> {
    fn walk(root: &std::path::Path, folder: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            found.push(
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
            if path.symlink_metadata().unwrap().is_dir() {
                walk(root, &path, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, root, &mut found);
    found.sort();
    found
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fault fixture from scripts/test-sftp.py"]
fn sftp_replace_merge_undo_and_delete_nested_trees() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let remote = mount_test().await;
                let server = backing().join("project");
                let write = |path: std::path::PathBuf, data: &[u8]| {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, data).unwrap();
                };
                let old_big: Vec<u8> = (0..2 * 1024 * 1024).map(|i| (i % 241) as u8).collect();
                let new_big: Vec<u8> = (0..3 * 1024 * 1024 + 5).map(|i| (i % 239) as u8).collect();
                write(server.join("readme.txt"), b"old readme");
                write(server.join("big.bin"), &old_big);
                write(server.join("docs/guide.md"), b"old guide");
                write(server.join("docs/old-only.txt"), b"keep me");
                write(server.join("docs/deep/nested/data.csv"), b"old data");
                write(server.join("switch-to-dir"), b"was a file");
                write(server.join("switch-to-file/inner.txt"), b"was a dir");
                let before = server_tree(&server);

                let local = tempfile::tempdir().unwrap();
                let source = local.path().join("project");
                write(source.join("readme.txt"), b"new readme");
                write(source.join("big.bin"), &new_big);
                write(source.join("docs/guide.md"), b"new guide");
                write(source.join("docs/new-only.txt"), b"fresh");
                write(source.join("docs/deep/nested/data.csv"), b"new data");
                write(source.join("space dir/ümlaut file.txt"), b"unicode");
                write(source.join("switch-to-dir/child.txt"), b"now a dir");
                write(source.join("switch-to-file"), b"now a file");
                let options = TransferOptions {
                    conflict_policy: ConflictPolicy::Overwrite,
                    verify: true,
                    durable: true,
                    parallel: true,
                };
                let (engine, activity) = app_engine(local.path().join("jobs"));

                // Uploading onto an existing tree merges it: same names are
                // replaced (types included), remote-only files stay.
                let uploaded = finish(
                    engine.spawn_copy(
                        vec![VPath::from(source.as_path())],
                        remote.clone(),
                        ScanOptions::default(),
                        options,
                    ),
                    |_| {},
                );
                assert_eq!(uploaded.state, JobState::Done, "{uploaded:?}");
                assert!(uploaded.outcome.errors.is_empty(), "{uploaded:?}");
                let read = |path: &str| std::fs::read(server.join(path)).unwrap();
                assert_eq!(read("readme.txt"), b"new readme");
                assert_eq!(read("big.bin"), new_big);
                assert_eq!(read("docs/guide.md"), b"new guide");
                assert_eq!(read("docs/old-only.txt"), b"keep me");
                assert_eq!(read("docs/new-only.txt"), b"fresh");
                assert_eq!(read("docs/deep/nested/data.csv"), b"new data");
                assert_eq!(read("space dir/ümlaut file.txt"), b"unicode");
                assert_eq!(read("switch-to-dir/child.txt"), b"now a dir");
                assert_eq!(read("switch-to-file"), b"now a file");
                assert!(activity.copies.load(std::sync::atomic::Ordering::Relaxed) >= 1);
                let after_upload = server_tree(&server);
                assert!(
                    after_upload
                        .iter()
                        .all(|path| !path.contains(".dualpane-tmp")),
                    "temporary files remain: {after_upload:?}"
                );
                assert!(
                    !uploaded.outcome.backups.is_empty(),
                    "replacements keep undo data"
                );

                // Undo deletes the new copies (SFTP has no trash) and puts every
                // replaced original back: the tree is exactly as before, with no
                // hidden leftovers. There is nothing to redo from.
                let history_engine = |name: &str| app_engine(local.path().join(name)).0;
                let mut history = crate::app::fileops::transfer_history_with_backups(
                    JobKind::Copy,
                    uploaded.outcome.transfers.clone(),
                    uploaded.outcome.backups.clone(),
                )
                .expect("replacing copies are undoable");
                let undone = crate::app::fileops::apply_history(
                    history_engine("undo-copy"),
                    &GvfsFs::default(),
                    &mut history,
                    HistoryDirection::Undo,
                );
                assert_eq!(
                    undone,
                    Ok(crate::app::fileops::Reversal::Unavailable { leftovers: 0 })
                );
                assert_eq!(server_tree(&server), before);
                assert_eq!(read("readme.txt"), b"old readme");
                assert_eq!(read("big.bin"), old_big);
                assert_eq!(read("docs/guide.md"), b"old guide");
                assert_eq!(read("docs/old-only.txt"), b"keep me");
                assert_eq!(read("docs/deep/nested/data.csv"), b"old data");
                assert_eq!(read("switch-to-dir"), b"was a file");
                assert_eq!(read("switch-to-file/inner.txt"), b"was a dir");

                // Replacing again, then dropping that history entry, deletes its backups.
                let replaced = finish(
                    engine.spawn_copy(
                        vec![VPath::from(source.as_path())],
                        remote.clone(),
                        ScanOptions::default(),
                        options,
                    ),
                    |_| {},
                );
                assert_eq!(replaced.state, JobState::Done, "{replaced:?}");
                // Backup names are unique per operation.
                let visible = |tree: Vec<String>| {
                    tree.into_iter()
                        .filter(|path| !path.contains(".commander-undo-"))
                        .collect::<Vec<_>>()
                };
                assert_eq!(visible(server_tree(&server)), visible(after_upload.clone()));
                let backups = replaced.outcome.backups.clone();
                assert_eq!(
                    crate::app::fileops::discard_backups(&GvfsFs::default(), &backups),
                    backups.len()
                );
                let after_discard = server_tree(&server);
                assert!(
                    after_discard
                        .iter()
                        .all(|path| !path.contains(".commander-undo-")),
                    "{after_discard:?}"
                );
                assert_eq!(read("readme.txt"), b"new readme");

                // Undoing a plain copy to the server deletes exactly that copy.
                write(local.path().join("fresh/inner/note.txt"), b"fresh copy");
                let copied = finish(
                    engine.spawn_copy(
                        vec![VPath::from(local.path().join("fresh"))],
                        remote.clone(),
                        ScanOptions::default(),
                        options,
                    ),
                    |_| {},
                );
                assert_eq!(copied.state, JobState::Done, "{copied:?}");
                assert!(backing().join("fresh/inner/note.txt").is_file());
                let mut history = crate::app::fileops::transfer_history_with_backups(
                    JobKind::Copy,
                    copied.outcome.transfers.clone(),
                    copied.outcome.backups.clone(),
                )
                .expect("new copies are undoable");
                assert_eq!(
                    crate::app::fileops::apply_history(
                        history_engine("undo-plain"),
                        &GvfsFs::default(),
                        &mut history,
                        HistoryDirection::Undo,
                    ),
                    Ok(crate::app::fileops::Reversal::Unavailable { leftovers: 0 })
                );
                assert!(!backing().join("fresh").exists());
                assert!(local.path().join("fresh/inner/note.txt").is_file());

                // Downloading onto an existing local tree replaces its files.
                let download = tempfile::tempdir().unwrap();
                write(download.path().join("project/readme.txt"), b"stale local");
                write(download.path().join("project/big.bin"), b"stale local big");
                write(
                    download.path().join("project/docs/deep/nested/data.csv"),
                    b"stale",
                );
                let downloaded = finish(
                    engine.spawn_copy(
                        vec![remote.join_name(OsStr::new("project"))],
                        VPath::from(download.path()),
                        ScanOptions::default(),
                        options,
                    ),
                    |_| {},
                );
                assert_eq!(downloaded.state, JobState::Done, "{downloaded:?}");
                for path in server_tree(&server) {
                    let remote_path = server.join(&path);
                    if remote_path.is_file() {
                        assert_eq!(
                            std::fs::read(download.path().join("project").join(&path)).unwrap(),
                            std::fs::read(&remote_path).unwrap(),
                            "{path}"
                        );
                    }
                }

                // Moving onto existing remote files replaces them and removes the
                // sources; undo moves them back and restores the replaced files,
                // and redo moves them again.
                let moving = tempfile::tempdir().unwrap();
                write(moving.path().join("project/readme.txt"), b"moved readme");
                write(
                    moving.path().join("project/docs/deep/nested/data.csv"),
                    b"moved data",
                );
                let moved = finish(
                    engine.spawn_move(
                        vec![VPath::from(moving.path().join("project"))],
                        remote.clone(),
                        ScanOptions::default(),
                        options,
                    ),
                    |_| {},
                );
                assert_eq!(moved.state, JobState::Done, "{moved:?}");
                assert!(!moving.path().join("project").exists());
                assert_eq!(read("readme.txt"), b"moved readme");
                assert_eq!(read("docs/deep/nested/data.csv"), b"moved data");
                let mut history = crate::app::fileops::transfer_history_with_backups(
                    JobKind::Move,
                    moved.outcome.transfers.clone(),
                    moved.outcome.backups.clone(),
                )
                .expect("replacing moves are undoable");
                for (direction, name) in [
                    (HistoryDirection::Undo, "undo-move"),
                    (HistoryDirection::Redo, "redo-move"),
                ] {
                    assert_eq!(
                        crate::app::fileops::apply_history(
                            history_engine(name),
                            &GvfsFs::default(),
                            &mut history,
                            direction,
                        ),
                        Ok(crate::app::fileops::Reversal::Available),
                        "{direction:?}"
                    );
                    let undo = matches!(direction, HistoryDirection::Undo);
                    assert_eq!(
                        std::fs::read(moving.path().join("project/readme.txt")).ok(),
                        undo.then(|| b"moved readme".to_vec())
                    );
                    assert_eq!(
                        read("readme.txt"),
                        if undo {
                            &b"new readme"[..]
                        } else {
                            b"moved readme"
                        }
                    );
                    assert_eq!(
                        read("docs/deep/nested/data.csv"),
                        if undo {
                            &b"new data"[..]
                        } else {
                            b"moved data"
                        }
                    );
                }
                let HistoryEntry::Replaced { backups, .. } = &history else {
                    panic!("{history:?}");
                };
                assert_eq!(
                    crate::app::fileops::discard_backups(&GvfsFs::default(), backups),
                    backups.len()
                );
                assert!(
                    server_tree(&server)
                        .iter()
                        .all(|path| !path.contains(".commander-undo-"))
                );

                // Deleting single files, a nested folder, then the whole tree.
                let project = remote.join_name(OsStr::new("project"));
                let deleted = finish(
                    engine.spawn_delete_permanently(
                        vec![
                            project.join_name(OsStr::new("readme.txt")),
                            project
                                .join_name(OsStr::new("space dir"))
                                .join_name(OsStr::new("ümlaut file.txt")),
                            project.join_name(OsStr::new("docs")),
                        ],
                        3,
                    ),
                    |_| {},
                );
                assert_eq!(deleted.state, JobState::Done, "{deleted:?}");
                assert!(!server.join("readme.txt").exists());
                assert!(!server.join("space dir/ümlaut file.txt").exists());
                assert!(server.join("space dir").is_dir());
                assert!(!server.join("docs").exists());
                let deleted = finish(engine.spawn_delete_permanently(vec![project], 1), |_| {});
                assert_eq!(deleted.state, JobState::Done, "{deleted:?}");
                assert!(!server.exists(), "{:?}", server_tree(&backing()));
                unmount_test().await;
            })
        })
        .unwrap();
}
