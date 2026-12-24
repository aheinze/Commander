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
                    "replacements record recovery backups during transfer"
                );

                // Remote overwrites are not retained for Undo; their `.commander-undo-…`
                // backups are discarded immediately once the transfer finishes cleanly.
                let history_engine = |name: &str| app_engine(local.path().join(name)).0;
                assert!(
                    crate::app::fileops::transfer_history_with_backups(
                        JobKind::Copy,
                        uploaded.outcome.transfers.clone(),
                        uploaded.outcome.backups.clone(),
                    )
                    .is_none(),
                    "remote overwrites do not keep server-side undo backups"
                );
                assert!(crate::app::fileops::discard_remote_backups(
                    &GvfsFs::default(),
                    &uploaded.outcome.backups,
                ));
                let after_discard = server_tree(&server);
                assert!(
                    after_discard
                        .iter()
                        .all(|path| !path.contains(".commander-undo-")),
                    "{after_discard:?}"
                );
                assert_eq!(read("readme.txt"), b"new readme");
                assert_eq!(read("big.bin"), new_big);
                assert_eq!(read("docs/guide.md"), b"new guide");
                assert_eq!(read("docs/old-only.txt"), b"keep me");
                assert_eq!(read("docs/new-only.txt"), b"fresh");
                assert_eq!(read("docs/deep/nested/data.csv"), b"new data");
                assert_eq!(read("switch-to-dir/child.txt"), b"now a dir");
                assert_eq!(read("switch-to-file"), b"now a file");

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

                // Downloading onto an existing local tree replaces its files
                // and keeps local undo backups intact.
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
                assert!(!crate::app::fileops::discard_remote_backups(
                    &GvfsFs::default(),
                    &downloaded.outcome.backups,
                ));
                assert!(
                    crate::app::fileops::transfer_history_with_backups(
                        JobKind::Copy,
                        downloaded.outcome.transfers.clone(),
                        downloaded.outcome.backups.clone(),
                    )
                    .is_some(),
                    "local overwrites from SFTP remain undoable"
                );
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

                // Moving onto existing remote files replaces them, removes the
                // sources, and discards the remote `.commander-undo-…` backups
                // immediately on completion.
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
                assert!(
                    !moved.outcome.backups.is_empty(),
                    "remote move replacements record recovery backups during transfer"
                );
                assert!(
                    crate::app::fileops::transfer_history_with_backups(
                        JobKind::Move,
                        moved.outcome.transfers.clone(),
                        moved.outcome.backups.clone(),
                    )
                    .is_none(),
                    "remote overwrite moves do not keep server-side undo backups"
                );
                assert!(crate::app::fileops::discard_remote_backups(
                    &GvfsFs::default(),
                    &moved.outcome.backups,
                ));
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

/// Runs against the loopback fixture without a window, as the app reads folders.
fn with_mounted_folder(
    served: &tempfile::TempDir,
    test: impl FnOnce(&VPath, &Arc<dyn Vfs>, &RemoteActivity),
) {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let mounted = mount_test()
                    .await
                    .join_name(served.path().file_name().unwrap());
                assert!(!gio::File::for_path(mounted.as_path()).is_native());
                let fs = GvfsFs::default();
                let activity = fs.activity();
                let vfs: Arc<dyn Vfs> = Arc::new(fs);
                test(&mounted, &vfs, &activity);
                unmount_test().await;
            })
        })
        .unwrap();
}

fn listed(vfs: &Arc<dyn Vfs>, path: &VPath, key: SortKey) -> Arc<Listing> {
    let request = ListingRequest {
        path: path.clone(),
        sort: SortSpec {
            key,
            direction: SortDirection::Descending,
            directories_first: true,
        },
    };
    ListingTask::spawn(Arc::clone(vfs), request)
        .unwrap()
        .wait_complete()
        .unwrap()
        .0
}

fn relisted(vfs: &Arc<dyn Vfs>, previous: &Arc<Listing>) -> Arc<Listing> {
    ListingTask::spawn_refresh(Arc::clone(vfs), Arc::clone(previous), true)
        .unwrap()
        .wait_complete()
        .unwrap()
        .0
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fixture from scripts/test-sftp.py"]
fn sftp_selecting_one_file_of_a_large_folder_selects_only_that_file() {
    let served = tempfile::tempdir_in(backing()).unwrap();
    let backing = served.path();
    for index in 0..120 {
        std::fs::write(backing.join(format!("f{index:03}.txt")), b"x").unwrap();
    }
    with_mounted_folder(&served, |mounted, vfs, _| {
        // The FUSE bridge stops numbering files after the first few dozen.
        for _ in 0..2 {
            let listing = listed(vfs, mounted, SortKey::Name);
            assert_eq!(listing.len(), 120);
            for clicked in listing.rows() {
                let mut selection = Selection::new();
                selection.replace([SelectionKey::for_entry(mounted, clicked)]);
                let selected: Vec<_> = listing
                    .rows()
                    .filter(|entry| selection.contains(&SelectionKey::for_entry(mounted, entry)))
                    .map(|entry| entry.name())
                    .collect();
                assert_eq!(selected, [clicked.name()]);
            }
        }
    });
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fixture from scripts/test-sftp.py"]
fn sftp_sorting_by_size_and_date_covers_a_large_folder() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let served = tempfile::tempdir_in(backing()).unwrap();
    let backing = served.path();
    for index in 0..900 {
        std::fs::write(
            backing.join(format!("f{index:03}.txt")),
            vec![b'x'; index + 1],
        )
        .unwrap();
    }
    std::fs::File::options()
        .write(true)
        .open(backing.join("f450.txt"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(3_600))
        .unwrap();
    std::fs::create_dir(backing.join("folder")).unwrap();
    std::fs::set_permissions(
        backing.join("f000.txt"),
        std::fs::Permissions::from_mode(0o640),
    )
    .unwrap();
    symlink("folder", backing.join("link-folder")).unwrap();
    symlink("f001.txt", backing.join("link-file")).unwrap();
    symlink("missing", backing.join("link-broken")).unwrap();
    with_mounted_folder(&served, |mounted, vfs, activity| {
        let requests = || {
            activity
                .folder_details
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        let listing = listed(vfs, mounted, SortKey::Size);
        assert_eq!(requests(), 1, "one request instead of one per file");
        let files: Vec<_> = listing
            .rows()
            .filter(|entry| entry.kind() == EntryKind::File)
            .map(|entry| entry.name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('f'))
            .collect();
        let expected: Vec<_> = (0..900)
            .rev()
            .map(|index| format!("f{index:03}.txt"))
            .collect();
        assert_eq!(files, expected);

        let newest = listed(vfs, mounted, SortKey::Modified);
        let first = newest
            .rows()
            .find(|entry| entry.kind() == EntryKind::File)
            .unwrap();
        assert_eq!(first.name(), "f450.txt");

        // Both ways to read details must agree, or refreshes would see changes.
        for index in 0..listing.source_len() as u32 {
            let entry = listing.entry(index).unwrap();
            let details = listing.metadata(index).expect("details of every entry");
            let stat = vfs.stat(&mounted.join_name(entry.name()), false).unwrap();
            assert!(
                details.same_details(&stat),
                "{:?}: {details:?} differs from {stat:?}",
                entry.name()
            );
            assert_eq!(details.kind, entry.kind(), "{:?}", entry.name());
        }
    });
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fixture from scripts/test-sftp.py"]
fn sftp_refreshing_an_idle_folder_reports_no_change() {
    let served = tempfile::tempdir_in(backing()).unwrap();
    let backing = served.path();
    for index in 0..60 {
        std::fs::write(
            backing.join(format!("f{index:02}.txt")),
            vec![b'x'; index + 1],
        )
        .unwrap();
    }
    std::fs::create_dir(backing.join("folder")).unwrap();
    with_mounted_folder(&served, |mounted, vfs, activity| {
        for key in [SortKey::Name, SortKey::Size] {
            let listing = listed(vfs, mounted, key);
            // The rows on screen have details, read one by one or all at once.
            for rows in [0..4, 0..61] {
                let listing =
                    hydrate_metadata_rows(vfs.as_ref(), &listing, &CancelToken::new(), rows)
                        .unwrap()
                        .listing;
                for _ in 0..3 {
                    assert!(
                        Arc::ptr_eq(&relisted(vfs, &listing), &listing),
                        "nothing changed on the server ({key:?})"
                    );
                }
            }
        }
        assert!(
            activity
                .folder_details
                .load(std::sync::atomic::Ordering::Relaxed)
                > 0
        );

        let listing = listed(vfs, mounted, SortKey::Size);
        std::fs::write(backing.join("f59.txt"), vec![b'y'; 500]).unwrap();
        let grown = relisted(vfs, &listing);
        assert!(grown.shares_rows_with(&listing), "only its size changed");
        assert_eq!(
            grown
                .changed_since(&listing)
                .map(|entry| entry.name().to_owned())
                .collect::<Vec<_>>(),
            ["f59.txt"]
        );
        std::fs::write(backing.join("new.txt"), vec![b'y'; 900]).unwrap();
        let added = relisted(vfs, &grown);
        assert_eq!(added.len(), 62);
        assert!(added.rows().any(|entry| entry.name() == "new.txt"));
    });
}

/// A folder on the server with a file and a nested file.
fn served_folder(backing: &std::path::Path, name: &str) {
    std::fs::create_dir_all(backing.join(name).join("sub")).unwrap();
    std::fs::write(backing.join(name).join("keep.txt"), name).unwrap();
    std::fs::write(backing.join(name).join("sub/deep.txt"), name).unwrap();
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fixture from scripts/test-sftp.py"]
fn sftp_links_never_lead_changes_into_another_folder() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let served = tempfile::tempdir_in(backing()).unwrap();
    let backing = served.path();
    let link = |target: &str, name: &str| symlink(target, backing.join(name)).unwrap();
    served_folder(backing, "real");
    let big: Vec<u8> = (0..2 * 1024 * 1024).map(|i| (i % 241) as u8).collect();
    std::fs::write(backing.join("app-1.2.iso"), &big).unwrap();
    for name in ["current", "moved", "renamed"] {
        link("real", name);
    }
    for name in ["old", "tree"] {
        std::fs::create_dir(backing.join(name)).unwrap();
        link("../real", &format!("{name}/shared"));
        link("..", &format!("{name}/loop"));
        link("../app-1.2.iso", &format!("{name}/latest.iso"));
        link("missing", &format!("{name}/broken"));
        std::fs::write(backing.join(name).join("own.txt"), name).unwrap();
    }
    with_mounted_folder(&served, |mounted, vfs, _| {
        let local = tempfile::tempdir().unwrap();
        let (engine, _) = app_engine(local.path().join("jobs"));
        let at = |name: &str| VPath::from(mounted.as_path().join(name));
        let done = |job: JobHandle| {
            let summary = finish(job, |_| {});
            assert_eq!(summary.state, JobState::Done, "{summary:?}");
            assert!(summary.outcome.errors.is_empty(), "{summary:?}");
            summary
        };
        let intact = || {
            let expected = ["keep.txt", "sub", "sub/deep.txt"];
            assert_eq!(server_tree(&backing.join("real")), expected);
            assert_eq!(std::fs::read(backing.join("app-1.2.iso")).unwrap(), big);
        };
        let gone = |name: &str| backing.join(name).symlink_metadata().is_err();
        for name in ["current", "old/shared", "old/loop", "old/broken"] {
            assert_eq!(
                vfs.stat(&at(name), false).unwrap().kind,
                EntryKind::Symlink,
                "{name}"
            );
        }
        assert_eq!(
            vfs.stat(&at("current"), true).unwrap().kind,
            EntryKind::Directory
        );

        // Where GIO cannot tell, the answer is an error and not “no link”.
        assert!(crate::gvfs_fs::is_remote_link(&at("tree/latest.iso")).unwrap());
        assert!(!crate::gvfs_fs::is_remote_link(&at("app-1.2.iso")).unwrap());
        let unknown = glib::user_runtime_dir().join("gvfs/sftp:host=unknown.invalid");
        assert!(crate::gvfs_fs::is_remote_link(&VPath::from(unknown)).is_err());

        // Reading a tree with a link to its parent stays inside that tree.
        let cancel = CancelToken::new();
        let found = crate::features::stream_search(
            vfs.as_ref(),
            &at("tree"),
            &crate::features::SearchOptions {
                query: ".txt".into(),
                ..Default::default()
            },
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(found.hits.len(), 1, "{:?}", found.hits);
        let measured = crate::app::preview::measure_folder_paths(
            vfs.as_ref(),
            std::collections::BTreeSet::from([at("tree")]),
            &cancel,
        )
        .unwrap();
        assert!(measured.bytes < 2 * big.len() as u64, "{}", measured.bytes);
        let duplicates =
            crate::features::duplicates::find(vfs.as_ref(), mounted, false, &cancel).unwrap();
        assert!(
            duplicates.groups.iter().all(|group| group
                .files
                .iter()
                .all(|file| file.path != at("tree/latest.iso"))),
            "a link is no second copy of its file"
        );

        // Changing the permissions of a tree leaves what its links lead to.
        let private = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(backing.join("app-1.2.iso"), private).unwrap();
        crate::app::fileops::change_permissions(
            vfs.as_ref(),
            &crate::app::fileops::PermissionChange {
                path: at("tree"),
                mode: Some(0o755),
                owner: None,
                group: None,
                recursive: true,
            },
            &cancel,
        )
        .unwrap();
        let mode = |name: &str| {
            let metadata = std::fs::metadata(backing.join(name)).unwrap();
            metadata.permissions().mode() & 0o777
        };
        assert_eq!(mode("tree/own.txt"), 0o755);
        assert_eq!(mode("app-1.2.iso"), 0o600);

        // Deleting a link, and a folder with links in it.
        done(engine.spawn_delete_permanently(vec![at("current")], 1));
        assert!(gone("current"));
        intact();
        done(engine.spawn_delete_permanently(vec![at("old")], 1));
        assert!(gone("old"));
        intact();

        // Moving both within the server and back again.
        std::fs::create_dir(backing.join("inside")).unwrap();
        let moved = done(engine.spawn_move(
            vec![at("renamed"), at("tree")],
            at("inside"),
            ScanOptions::default(),
            transfer_options(),
        ));
        assert!(gone("renamed") && gone("tree"));
        assert_eq!(
            std::fs::read_link(backing.join("inside/renamed")).unwrap(),
            std::path::Path::new("real")
        );
        intact();
        let mut history = crate::app::fileops::transfer_history_with_backups(
            JobKind::Move,
            moved.outcome.transfers.clone(),
            moved.outcome.backups.clone(),
        )
        .expect("moves are undoable");
        crate::app::fileops::apply_history(
            app_engine(local.path().join("undo")).0,
            vfs.as_ref(),
            &mut history,
            HistoryDirection::Undo,
        )
        .unwrap();
        assert!(!gone("renamed") && !gone("tree") && gone("inside/tree"));
        intact();

        // Moving both to this computer.
        let destination = local.path().join("here");
        std::fs::create_dir(&destination).unwrap();
        done(engine.spawn_move(
            vec![at("moved"), at("tree")],
            VPath::from(destination.as_path()),
            ScanOptions::default(),
            transfer_options(),
        ));
        assert!(gone("moved") && gone("tree"));
        intact();
        assert_eq!(
            std::fs::read_link(destination.join("moved")).unwrap(),
            std::path::Path::new("real")
        );
        assert_eq!(
            server_tree(&destination.join("tree")),
            ["broken", "latest.iso", "loop", "own.txt", "shared"]
        );
        assert_eq!(
            std::fs::read(destination.join("tree/latest.iso")).unwrap(),
            big
        );
    });
}

#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fixture from scripts/test-sftp.py"]
fn sftp_copies_files_behind_links_and_keeps_links_to_folders() {
    use std::os::unix::fs::symlink;
    let served = tempfile::tempdir_in(backing()).unwrap();
    let backing = served.path();
    served_folder(backing, "real");
    let big: Vec<u8> = (0..2 * 1024 * 1024).map(|i| (i % 241) as u8).collect();
    std::fs::write(backing.join("app-1.2.iso"), &big).unwrap();
    std::fs::write(backing.join("small.txt"), b"small").unwrap();
    symlink("app-1.2.iso", backing.join("latest.iso")).unwrap();
    symlink("small.txt", backing.join("small-link.txt")).unwrap();
    symlink("real", backing.join("current")).unwrap();
    std::fs::create_dir(backing.join("target")).unwrap();
    with_mounted_folder(&served, |mounted, vfs, _| {
        let local = tempfile::tempdir().unwrap();
        let (engine, _) = app_engine(local.path().join("jobs"));
        let at = |name: &str| VPath::from(mounted.as_path().join(name));
        let copy = |sources: Vec<VPath>, destination: VPath| {
            let summary = finish(
                engine.spawn_copy(
                    sources,
                    destination,
                    ScanOptions::default(),
                    transfer_options(),
                ),
                |_| {},
            );
            assert_eq!(summary.state, JobState::Done, "{summary:?}");
            assert!(summary.outcome.errors.is_empty(), "{summary:?}");
            summary
        };
        let links = ["latest.iso", "small-link.txt", "current"].map(at);
        let here = local.path().join("here");
        std::fs::create_dir(&here).unwrap();
        // A file the link's target names must not be touched by the copy.
        std::fs::write(here.join("app-1.2.iso"), b"mine").unwrap();
        for destination in [VPath::from(here.as_path()), at("target")] {
            copy(links.to_vec(), destination);
        }
        assert_eq!(std::fs::read(here.join("app-1.2.iso")).unwrap(), b"mine");
        for copied in [here, backing.join("target")] {
            for (name, contents) in [
                ("latest.iso", big.as_slice()),
                ("small-link.txt", b"small".as_slice()),
            ] {
                let path = copied.join(name);
                assert!(path.symlink_metadata().unwrap().is_file(), "{path:?}");
                assert_eq!(std::fs::read(&path).unwrap(), contents);
            }
            assert_eq!(
                std::fs::read_link(copied.join("current")).unwrap(),
                std::path::Path::new("real")
            );
        }

        // An opened link shows its folder, which files can be copied into.
        assert_eq!(listed(vfs, &at("current"), SortKey::Name).len(), 2);
        std::fs::write(local.path().join("new.txt"), b"new").unwrap();
        copy(
            vec![local.path().join("new.txt").as_path().into()],
            at("current"),
        );
        assert_eq!(std::fs::read(backing.join("real/new.txt")).unwrap(), b"new");
        let added = finish(
            engine.spawn_delete_permanently(vec![at("current/new.txt")], 1),
            |_| {},
        );
        assert_eq!(added.state, JobState::Done, "{added:?}");
        assert!(!backing.join("real/new.txt").exists());

        // Links from this computer arrive as links, also where the server has
        // the item they name, and can be replaced without harm to it.
        let upload = local.path().join("upload");
        std::fs::create_dir(&upload).unwrap();
        for name in ["folder-link", "file-link"] {
            let target = if name == "folder-link" {
                "real"
            } else {
                "small.txt"
            };
            symlink(target, upload.join(name)).unwrap();
        }
        let before = std::fs::metadata(backing.join("real"))
            .unwrap()
            .modified()
            .unwrap();
        for _ in 0..2 {
            let uploaded = copy(
                vec![
                    VPath::from(upload.join("folder-link")),
                    VPath::from(upload.join("file-link")),
                ],
                mounted.clone(),
            );
            crate::app::fileops::discard_remote_backups(vfs.as_ref(), &uploaded.outcome.backups);
            assert_eq!(
                std::fs::read_link(backing.join("folder-link")).unwrap(),
                std::path::Path::new("real")
            );
            assert_eq!(
                std::fs::read_link(backing.join("file-link")).unwrap(),
                std::path::Path::new("small.txt")
            );
        }
        let after = std::fs::metadata(backing.join("real"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(before, after, "a link's time is not its target's");
        crate::features::links::retarget_symlink(
            vfs.as_ref(),
            &at("folder-link"),
            &VPath::from("target"),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_link(backing.join("folder-link")).unwrap(),
            std::path::Path::new("target")
        );
        assert_eq!(
            server_tree(&backing.join("real")),
            ["keep.txt", "sub", "sub/deep.txt"]
        );
        assert!(
            server_tree(backing)
                .iter()
                .all(|path| !path.contains(".commander-") && !path.contains(".dualpane-")),
            "{:?}",
            server_tree(backing)
        );
    });
}

/// No name service knows the alias, so only ssh's own settings lead to the server.
#[test]
#[ignore = "requires the isolated OpenSSH/GVfs fixture from scripts/test-sftp.py"]
fn sftp_alias_from_the_ssh_config_connects_with_its_settings() {
    use crate::features::ssh_config::{discover_hosts_from, parse_gvfs_sftp_target};
    let control = std::env::var_os("COMMANDER_SFTP_CONTROL").unwrap();
    let hosts = discover_hosts_from(&std::path::Path::new(&control).join("ssh_config"));
    let uri = hosts[0].to_sftp_uri();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let connection = RemoteConnection::parse(&uri).unwrap();
                let mounted = mount_connection(connection, None).await.unwrap();
                let vfs = GvfsFs::default();
                let entries = vfs.read_dir(&mounted, &CancelToken::new()).unwrap();
                assert!(entries.count() > 0);
                let target = parse_gvfs_sftp_target(&mounted).unwrap();
                assert_eq!(target.host, "commander-fixture");
                assert_eq!(target.user, hosts[0].user);
                let mount = gio::File::for_uri(&uri)
                    .find_enclosing_mount(gio::Cancellable::NONE)
                    .unwrap();
                let _ = mount
                    .unmount_with_operation_future(
                        gio::MountUnmountFlags::FORCE,
                        gio::MountOperation::NONE,
                    )
                    .await;
            })
        })
        .unwrap();
}
