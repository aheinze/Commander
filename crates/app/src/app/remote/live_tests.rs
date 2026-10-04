//! Protocol-independent round trips against the disposable SMB, AFP and WebDAV
//! servers started by scripts/test-remotes.py.
use super::*;

fn fixture_uri(variable: &str) -> String {
    let uri = std::env::var(variable).expect("disposable server address");
    assert!(
        uri.contains("@127.0.0.1:"),
        "live checks only run against the loopback fixture"
    );
    uri
}

#[test]
#[ignore = "requires the disposable SMB/AFP/WebDAV fixture from scripts/test-remotes.py"]
fn live_remote_rejects_bad_logins_and_round_trips_a_tree() {
    let uri = fixture_uri("COMMANDER_REMOTE_TEST_URI");
    let rejected = fixture_uri("COMMANDER_REMOTE_REJECTED_URI");
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            context.block_on(async {
                let refused =
                    mount_connection(RemoteConnection::parse(&rejected).unwrap(), None).await;
                assert!(refused.is_err(), "rejected credentials must not mount");
                let connection = RemoteConnection::parse(&uri).unwrap();
                let file = gio::File::for_uri(&connection.uri);
                let mounted = mount_connection(connection, None).await.unwrap();
                assert!(
                    !gio::File::for_path(mounted.as_path()).is_native(),
                    "the folder must come from the GVfs FUSE bridge"
                );

                let local = tempfile::tempdir().unwrap();
                let source = local.path().join("Round trip");
                std::fs::create_dir_all(source.join("nested folder")).unwrap();
                let payload: Vec<u8> = (0..3 * 1024 * 1024 + 17)
                    .map(|index| (index % 251) as u8)
                    .collect();
                std::fs::write(source.join("nested folder/large.bin"), &payload).unwrap();
                std::fs::write(source.join("small – ü.txt"), b"remote round trip\n").unwrap();
                // As the app builds it; only SFTP takes the GIO paths.
                let engine = OperationEngine::new(Arc::new(crate::gvfs_fs::GvfsFs::default()))
                    .with_journal_directory(local.path().join("jobs"));
                let options = TransferOptions {
                    conflict_policy: ConflictPolicy::Overwrite,
                    verify: true,
                    durable: true,
                    parallel: false,
                };
                // The second pass replaces every file through the backup-and-publish path.
                for pass in ["upload", "replace"] {
                    let summary = engine
                        .spawn_copy(
                            vec![VPath::from(source.as_path())],
                            mounted.clone(),
                            ScanOptions::default(),
                            options,
                        )
                        .join();
                    assert_eq!(summary.state, JobState::Done, "{pass}: {summary:?}");
                }

                let remote = mounted.join_name(OsStr::new("Round trip"));
                let listing =
                    ListingTask::spawn(Arc::new(LocalFs), ListingRequest::new(remote.clone()))
                        .unwrap()
                        .wait_complete()
                        .unwrap()
                        .0;
                // Replaced files stay recoverable through Undo until it is cleared.
                let mut names: Vec<_> = listing
                    .rows()
                    .map(|entry| entry.name().to_string_lossy().into_owned())
                    .filter(|name| !name.starts_with(".commander-undo-"))
                    .collect();
                names.sort();
                assert_eq!(names, ["nested folder", "small – ü.txt"]);

                let download = local.path().join("download");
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
                    std::fs::read(download.join("Round trip/nested folder/large.bin")).unwrap(),
                    payload
                );
                assert_eq!(
                    std::fs::read(download.join("Round trip/small – ü.txt")).unwrap(),
                    b"remote round trip\n"
                );

                let deleted = engine
                    .spawn_delete_permanently(vec![remote.clone()], 1)
                    .join();
                assert_eq!(deleted.state, JobState::Done, "{deleted:?}");
                assert!(!remote.as_path().exists());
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
