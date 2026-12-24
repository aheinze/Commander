use std::fs;
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use super::*;
use crate::admin_fs::administrator;
use crate::admin_fs::tests::{FakeAdministrator, Protected, install};
use crate::app::editor_view::{load_editable_text, save_editable_text};

fn path(path: impl AsRef<Path>) -> VPath {
    VPath::from(path.as_ref())
}

fn text(file: impl AsRef<Path>) -> String {
    fs::read_to_string(file).unwrap()
}

fn elevated(attributes: Attributes) -> Arc<dyn Vfs> {
    Arc::new(ProtectedFs::elevated(Arc::new(LocalFs), attributes))
}

fn options(conflict_policy: ConflictPolicy) -> TransferOptions {
    TransferOptions {
        conflict_policy,
        verify: true,
        durable: true,
        parallel: true,
    }
}

#[track_caller]
fn finished(handle: JobHandle) -> dualpane_engine::JobSummary {
    let summary = handle.join();
    assert_eq!(
        (summary.state, &summary.outcome.errors),
        (JobState::Done, &Vec::new())
    );
    summary
}

fn copy(files: &Arc<dyn Vfs>, sources: &[VPath], to: &VPath) -> dualpane_engine::JobSummary {
    finished(OperationEngine::new(Arc::clone(files)).spawn_copy(
        sources.to_vec(),
        to.clone(),
        ScanOptions::default(),
        options(ConflictPolicy::Overwrite),
    ))
}

fn hidden_leftovers(folder: &Path) -> Vec<OsString> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| {
            let name = name.to_string_lossy();
            name.starts_with(".commander") || name.contains("dualpane-tmp")
        })
        .collect()
}

#[test]
fn transfers_deletions_edits_and_undo_finish_with_an_administrator() {
    let Some(folder) = Protected::new(0o555) else {
        return;
    };
    let own = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("settings"), "old\n").unwrap();
    fs::write(own.path().join("settings"), "new\n").unwrap();
    fs::create_dir(own.path().join("tree")).unwrap();
    fs::write(own.path().join("tree/file"), "tree file\n").unwrap();
    folder.lock();
    let _installed = install(Arc::new(FakeAdministrator::default()));
    let target = path(folder.path());
    let sources = [
        path(own.path().join("settings")),
        path(own.path().join("tree")),
    ];

    // The user alone is refused, and nothing is left behind.
    let refused = OperationEngine::new(Arc::new(LocalFs))
        .spawn_copy(
            sources.to_vec(),
            target.clone(),
            ScanOptions::default(),
            options(ConflictPolicy::Overwrite),
        )
        .join();
    assert_eq!(refused.state, JobState::Failed);
    assert!(refused.outcome.errors.iter().any(|error| {
        error.kind == dualpane_engine::JobErrorKind::PermissionDenied
            && crate::admin_fs::helps_with(&error.path)
    }));

    let journal = tempfile::tempdir().unwrap();
    let files = elevated(Attributes::Folder);
    let engine = OperationEngine::new(Arc::clone(&files))
        .with_journal_directory(journal.path().to_path_buf());
    let summary = finished(engine.spawn_copy(
        sources.to_vec(),
        target.clone(),
        ScanOptions::default(),
        options(ConflictPolicy::Overwrite),
    ));
    assert_eq!(text(folder.path().join("settings")), "new\n");
    assert_eq!(text(folder.path().join("tree/file")), "tree file\n");
    // Nobody could remove a hidden original from there without asking again.
    assert!(summary.outcome.backups.is_empty());
    assert!(hidden_leftovers(folder.path()).is_empty());

    let edited = target.join_name(OsStr::new("settings"));
    let (loaded, version) = load_editable_text(files.as_ref(), &edited).unwrap();
    assert_eq!(loaded, "new\n");
    let originals = elevated(Attributes::Original);
    let probe = ProtectedFs::probing(Arc::new(LocalFs));
    assert!(save_editable_text(&probe, &edited, version, "x", Access::User).is_err());
    assert!(probe.denied(), "the refused save is offered again");
    let saved = save_editable_text(
        originals.as_ref(),
        &edited,
        version,
        "edited\n",
        Access::Administrator,
    )
    .unwrap();
    assert_eq!(text(edited.as_path()), "edited\n");
    // An older version of the file never overwrites a newer one.
    assert_ne!(saved, version);
    assert!(
        save_editable_text(
            originals.as_ref(),
            &edited,
            version,
            "stale\n",
            Access::Administrator
        )
        .is_err()
    );
    assert_eq!(text(edited.as_path()), "edited\n");
    assert!(hidden_leftovers(folder.path()).is_empty());

    // Undoing a copy deletes it: the user's trash can't hold protected files.
    let copied = copy(
        &files,
        &[path(own.path().join("tree/file"))],
        &target.clone(),
    );
    let mut entry = HistoryEntry::Copy {
        records: copied.outcome.transfers,
        trashed: Vec::new(),
    };
    let probe = Arc::new(ProtectedFs::probing(Arc::new(LocalFs)));
    let undo = HistoryDirection::Undo;
    assert!(
        apply_history(
            OperationEngine::new(probe.clone()),
            probe.as_ref(),
            &mut entry,
            undo
        )
        .is_err()
    );
    assert!(probe.denied(), "the refused undo is offered again");
    assert!(folder.path().join("file").exists());
    assert_eq!(
        apply_history(
            OperationEngine::new(Arc::clone(&originals)),
            originals.as_ref(),
            &mut entry,
            undo
        ),
        Ok(fileops::Reversal::Unavailable { leftovers: 0 })
    );
    assert!(!folder.path().join("file").exists());

    // A move out of the folder, and a permanent deletion of the rest.
    finished(OperationEngine::new(originals).spawn_move(
        vec![edited.clone()],
        path(own.path().join("tree")),
        ScanOptions::default(),
        options(ConflictPolicy::Skip),
    ));
    assert_eq!(text(own.path().join("tree/settings")), "edited\n");
    let tree = target.join_name(OsStr::new("tree"));
    finished(OperationEngine::new(files).spawn_delete_permanently(vec![tree], 1));
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn permission_changes_only_touch_what_was_edited() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("file");
    fs::write(&file, "x").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    let metadata = fs::metadata(&file).unwrap();
    let change = |owner: Option<String>, group: Option<String>, mode| fileops::PermissionChange {
        path: path(folder.path()),
        mode,
        owner,
        group,
        recursive: true,
    };
    let run = |change| change_permissions(&LocalFs, &change, &CancelToken::new());
    // The user's own account is the only one they may always choose.
    let own = change(
        Some(metadata.uid().to_string()),
        Some(metadata.gid().to_string()),
        None,
    );
    assert_eq!(run(own), Ok(2));
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o640);
    // A misspelled name changes nothing, not even the mode.
    let wrong = change(Some("no such user".into()), None, Some(0o600));
    assert!(run(wrong).unwrap_err().contains("no such user"));
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o640);
}

/// Runs in a container prepared by `scripts/test-admin.py`, as an ordinary user
/// next to the real GVfs and PolicyKit services.
#[test]
#[ignore = "requires the container from scripts/test-admin.py"]
fn live_admin_service_handles_protected_files() {
    let mode = std::env::var("COMMANDER_ADMIN_TEST").expect("COMMANDER_ADMIN_TEST");
    let access = administrator();
    assert!(access.available(), "GVfs offers admin://");
    let folder = Path::new("/srv/box");
    let target = path(folder);
    let own = tempfile::tempdir().unwrap();
    let files = elevated(Attributes::Folder);
    if mode != "grant" {
        // "refuse" dismisses the prompt that starts the service, "revoke" the
        // later one that each step needs.
        assert!(!access.unlocked());
        let error = access.unlock(&CancelToken::new()).unwrap_err();
        assert_eq!(error, "Administrator access was not granted");
        let started = Instant::now();
        let new = target.join_name(OsStr::new("new"));
        for _ in 0..200 {
            assert!(files.create_dir(&new).is_err());
        }
        // The first refusal stands for the rest of the action.
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(!new.as_path().exists());
        return;
    }
    assert!(access.unlocked(), "the test policy asks no questions");
    access.unlock(&CancelToken::new()).unwrap();
    access.unlock(&CancelToken::new()).expect("a second time");
    let admin = access.files(Attributes::Folder);

    // GVfs crashes when the last file of a connection goes away on one thread
    // while another thread opens one, so Commander must always hold one.
    thread::scope(|threads| {
        for _ in 0..8 {
            threads.spawn(|| {
                for _ in 0..250 {
                    admin.stat(&target, false).unwrap();
                }
            });
        }
    });

    // Both views describe a file identically, down to the nanosecond.
    for name in ["conf", "tool", "link", "secret", "owned"] {
        let file = target.join_name(OsStr::new(name));
        let (native, through) = (
            LocalFs.stat(&file, false).unwrap(),
            admin.stat(&file, false).unwrap(),
        );
        assert_eq!(native.identity, through.identity, "{name}");
        assert_eq!(native.modified, through.modified, "{name}");
        assert_eq!(
            (native.kind, native.size, native.allocated_size, native.mode),
            (
                through.kind,
                through.size,
                through.allocated_size,
                through.mode
            )
        );
        assert_eq!(
            (native.owner, native.group, native.hard_links),
            (through.owner, through.group, through.hard_links)
        );
    }
    assert!(
        admin
            .stat(&target.join_name(OsStr::new("missing")), false)
            .is_err_and(|error| error.io_kind() == Some(std::io::ErrorKind::NotFound))
    );
    assert_eq!(
        admin.canonicalize(&path("/srv/box/owned/../link")).unwrap(),
        path("/srv/box/secret/file")
    );

    // Folders opened to look at stay readable, and unchangeable.
    let browsing = ProtectedFs::browsing(Arc::new(LocalFs));
    let secret = path("/srv/box/secret");
    let list = || {
        browsing
            .read_dir(&secret, &CancelToken::new())
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().name().to_owned())
                    .collect::<Vec<_>>()
            })
    };
    assert!(list().is_err());
    crate::admin_fs::open_folder(secret.clone());
    assert_eq!(list().unwrap(), ["file"]);
    assert!(
        browsing
            .create_dir(&secret.join_name(OsStr::new("x")))
            .is_err()
    );

    // Copying in: contents, times and modes arrive, ownership and set-user-ID
    // rights do not, and odd names survive.
    let odd = OsString::from("odd \u{fc} %41 #?");
    let tree = own.path().join("tree");
    fs::create_dir(&tree).unwrap();
    let big: Vec<u8> = (0..5_000_000_u32).map(|n| (n % 251) as u8).collect();
    fs::write(tree.join("big"), &big).unwrap();
    fs::write(tree.join("empty"), "").unwrap();
    fs::write(tree.join(&odd), "odd").unwrap();
    fs::write(tree.join("script"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(tree.join("script"), fs::Permissions::from_mode(0o6755)).unwrap();
    std::os::unix::fs::symlink("big", tree.join("link")).unwrap();
    fs::File::create(tree.join("sparse"))
        .unwrap()
        .set_len(3_000_000)
        .unwrap();
    copy(&files, &[path(&tree)], &target);
    let copied = folder.join("tree");
    assert_eq!(fs::read(copied.join("big")).unwrap(), big);
    assert_eq!(
        fs::metadata(copied.join("sparse")).unwrap().len(),
        3_000_000
    );
    assert_eq!(text(copied.join(&odd)), "odd");
    assert_eq!(
        fs::read_link(copied.join("link")).unwrap(),
        Path::new("big")
    );
    for name in ["big", "empty", "script", "link", "sparse"] {
        let metadata = fs::symlink_metadata(copied.join(name)).unwrap();
        assert_eq!((metadata.uid(), metadata.gid()), (0, 0), "{name}");
        if name == "link" {
            continue;
        }
        let source = fs::symlink_metadata(tree.join(name)).unwrap();
        assert_eq!(
            (metadata.mtime(), metadata.mtime_nsec()),
            (source.mtime(), source.mtime_nsec()),
            "{name}"
        );
    }
    assert_eq!(
        fs::metadata(copied.join("script")).unwrap().mode() & 0o7777,
        0o755
    );
    assert_eq!(fs::metadata(&copied).unwrap().uid(), 0);

    // Replacing a system file keeps who may read it.
    fs::write(own.path().join("conf"), "replaced\n").unwrap();
    copy(&files, &[path(own.path().join("conf"))], &target);
    let conf = fs::metadata(folder.join("conf")).unwrap();
    assert_eq!(
        (conf.uid(), conf.gid(), conf.mode() & 0o7777),
        (12, 34, 0o640)
    );
    // New contents never inherit the right to run as root.
    fs::write(own.path().join("special"), "replaced\n").unwrap();
    copy(&files, &[path(own.path().join("special"))], &target);
    assert_eq!(text(folder.join("special")), "replaced\n");
    let special = fs::metadata(folder.join("special")).unwrap();
    assert_eq!((special.uid(), special.mode() & 0o7777), (0, 0o755));
    let conf = target.join_name(OsStr::new("conf"));
    let read = |file: &VPath| {
        let mut text = String::new();
        admin
            .open_read(file)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        text
    };
    assert_eq!(read(&conf), "replaced\n");

    // New items belong to whoever owns the folder.
    let owned = path("/srv/box/owned");
    files
        .create_dir(&owned.join_name(OsStr::new("folder")))
        .unwrap();
    drop(
        files
            .create_write(&owned.join_name(OsStr::new("file")), SizeHint::Exact(0))
            .unwrap(),
    );
    crate::features::links::create_symlink(files.as_ref(), &conf, &owned, OsStr::new("link"))
        .unwrap();
    for name in ["folder", "file", "link"] {
        let metadata = fs::symlink_metadata(owned.as_path().join(name)).unwrap();
        assert_eq!((metadata.uid(), metadata.gid()), (50, 51), "{name}");
    }
    crate::features::links::retarget_symlink(
        files.as_ref(),
        &owned.join_name(OsStr::new("link")),
        &path("/etc"),
    )
    .unwrap();
    assert_eq!(
        fs::read_link("/srv/box/owned/link").unwrap(),
        Path::new("/etc")
    );

    // Renaming never replaces, and keeps owner and mode.
    let originals = elevated(Attributes::Original);
    let renamed = target.join_name(OsStr::new("renamed"));
    let error = originals.rename_noreplace(&conf, &owned).unwrap_err();
    assert_eq!(error.io_kind(), Some(std::io::ErrorKind::AlreadyExists));
    originals.rename_noreplace(&conf, &renamed).unwrap();
    originals.rename_noreplace(&renamed, &conf).unwrap();

    // Quick Edit keeps owner, mode, access list and everything else.
    let acl = target.join_name(OsStr::new("acl"));
    let access_list = |file: &VPath| {
        gio::File::for_uri(&format!("admin://{file}"))
            .query_info(
                "xattr-sys::*",
                gio::FileQueryInfoFlags::NONE,
                gio::Cancellable::NONE,
            )
            .unwrap()
            .attribute_string("xattr-sys::system.posix_acl_access")
    };
    // Owner rw, user 7 r, group r, mask r, others nothing: the kernel's format.
    let entries: [(u16, u16, u32); 5] = [
        (0x01, 6, u32::MAX),
        (0x02, 4, 7),
        (0x04, 4, u32::MAX),
        (0x10, 4, u32::MAX),
        (0x20, 0, u32::MAX),
    ];
    let mut bytes = 2_u32.to_le_bytes().to_vec();
    for (tag, rights, id) in entries {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(rights.to_le_bytes());
        bytes.extend(id.to_le_bytes());
    }
    let escaped: String = bytes.iter().map(|byte| format!("\\x{byte:02x}")).collect();
    gio::File::for_uri(&format!("admin://{acl}"))
        .set_attribute_string(
            "xattr-sys::system.posix_acl_access",
            &escaped,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .unwrap();
    let before = access_list(&acl);
    assert!(before.is_some());
    for file in [&conf, &acl] {
        let owner = LocalFs.stat(file, false).unwrap();
        let (_, version) = load_editable_text(originals.as_ref(), file).unwrap();
        save_editable_text(
            originals.as_ref(),
            file,
            version,
            "edited\n",
            Access::Administrator,
        )
        .unwrap();
        let saved = LocalFs.stat(file, false).unwrap();
        assert_eq!(read(file), "edited\n");
        assert_eq!(
            (saved.owner, saved.group, saved.mode),
            (owner.owner, owner.group, owner.mode)
        );
        assert_ne!(saved.modified, owner.modified);
    }
    assert_eq!(access_list(&acl), before);

    // Moves to another filesystem keep owner and special rights.
    let other = path("/mnt/other");
    let device = |folder: &str| fs::metadata(folder).unwrap().dev();
    assert_ne!(device("/mnt/other"), device("/srv/box"));
    finished(OperationEngine::new(Arc::clone(&originals)).spawn_move(
        vec![
            target.join_name(OsStr::new("tool")),
            conf.clone(),
            secret.clone(),
        ],
        other.clone(),
        ScanOptions::default(),
        options(ConflictPolicy::Skip),
    ));
    let tool = fs::metadata("/mnt/other/tool").unwrap();
    assert_eq!((tool.uid(), tool.mode() & 0o7777), (0, 0o4755));
    let moved = fs::metadata("/mnt/other/conf").unwrap();
    assert_eq!(
        (moved.uid(), moved.gid(), moved.mode() & 0o777),
        (12, 34, 0o640)
    );
    assert_eq!(read(&path("/mnt/other/secret/file")), "secret\n");
    assert!(!folder.join("secret").exists() && !conf.as_path().exists());

    // A protected file copied to the user's own folder becomes theirs.
    copy(
        &files,
        &[path("/mnt/other/conf")],
        &path(own.path().join("tree")),
    );
    let mine = fs::metadata(tree.join("conf")).unwrap();
    assert_eq!(mine.uid(), dualpane_platform::current_user());
    assert_eq!(text(tree.join("conf")), "edited\n");

    // Owner, group and mode through the permissions dialog's worker.
    let change = fileops::PermissionChange {
        path: path(&copied),
        mode: Some(0o750),
        owner: Some("games".into()),
        group: Some("77".into()),
        recursive: true,
    };
    let changed = change_permissions(originals.as_ref(), &change, &CancelToken::new()).unwrap();
    assert_eq!(changed, 7);
    let shown = admin.stat(&path(copied.join("big")), false).unwrap();
    assert_eq!(
        (
            shown.owner,
            shown.group,
            shown.mode.map(|mode| mode & 0o7777)
        ),
        (Some(12), Some(77), Some(0o750))
    );

    // Deleting the folder the user can no longer even open.
    assert!(fs::read_dir(&copied).is_err());
    finished(OperationEngine::new(files).spawn_delete_permanently(vec![path(&copied)], 1));
    assert!(!copied.exists());
    assert!(hidden_leftovers(folder).is_empty());
}

fn snapshot(app: &relm4::Controller<AppModel>, name: &str) {
    use relm4::ComponentController as _;
    let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") else {
        return;
    };
    let node = crate::app::ux_tests::snapshot_node(
        &gtk::prelude::GtkWindowExt::child(app.widget()).unwrap(),
    );
    app.widget()
        .renderer()
        .unwrap()
        .render_texture(node, None)
        .save_to_png(Path::new(&directory).join(format!("snapshots/{name}.png")))
        .unwrap();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_refused_actions_are_offered_as_administrator() {
    use relm4::{Component as _, ComponentController as _};
    use std::sync::atomic::Ordering;

    use crate::app::ux_tests::{dialog_opening, track_dialog_presentation};

    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    let Some(folder) = Protected::new(0o555) else {
        return;
    };
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fake = Arc::new(FakeAdministrator::default());
    let _installed = install(fake.clone());
    let own = tempfile::tempdir().unwrap();
    fs::write(own.path().join("report"), "report\n").unwrap();
    fs::write(folder.path().join("old"), "old\n").unwrap();
    fs::create_dir(folder.path().join("private")).unwrap();
    fs::write(folder.path().join("private/key"), "key\n").unwrap();
    let private = folder.path().join("private");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
    folder.lock();

    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(path(folder.path())),
                right: Some(path(own.path())),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(SessionState {
                dual_pane: true,
                preview_visible: true,
                window_width: 1500,
                window_height: 900,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    track_dialog_presentation(app.widget());
    app.widget().present();
    let wait = |what: &str, condition: &dyn Fn() -> bool| {
        let context = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(8);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "timed out: {what}; errors: {:?}; steps: {}; folder: {:?}",
                [PaneId::Left, PaneId::Right].map(|pane| app.model().pane(pane).error.clone()),
                fake.steps.load(Ordering::SeqCst),
                fs::read_dir(folder.path()).map(|entries| entries
                    .flatten()
                    .map(|entry| entry.file_name())
                    .collect::<Vec<_>>())
            );
            if !context.iteration(false) {
                thread::sleep(Duration::from_millis(5));
            }
        }
    };
    let find = |root: &gtk::Widget, matches: &dyn Fn(&gtk::Widget) -> bool| {
        let mut pending = vec![root.clone()];
        while let Some(widget) = pending.pop() {
            if widget.is_mapped() && matches(&widget) {
                return Some(widget);
            }
            let mut child = widget.last_child();
            while let Some(widget) = child {
                child = widget.prev_sibling();
                pending.push(widget);
            }
        }
        None
    };
    let button_in = |root: &gtk::Widget, label: &str| {
        find(root, &|widget| {
            widget
                .downcast_ref::<gtk::Button>()
                .is_some_and(|button| button.label().as_deref() == Some(label))
        })
        .and_downcast::<gtk::Button>()
    };
    // A dialog that is closing stays in the window until it has faded out, so
    // only the open one counts.
    let offered = |label: &str| {
        let dialog = app.widget().visible_dialog()?;
        let button = button_in(dialog.upcast_ref(), label)?;
        Some((dialog, button))
    };
    // Pictures show dialogs at rest, not halfway through their animation.
    let picture = |name: &str| {
        let until = Instant::now() + Duration::from_millis(600);
        wait("a still window", &|| {
            Instant::now() > until && !dialog_opening()
        });
        snapshot(&app, name);
    };
    let click = |label: &str| {
        let button = || button_in(app.widget().upcast_ref(), label);
        wait(label, &|| {
            app.widget().visible_dialog().is_none() && button().is_some()
        });
        button().unwrap().emit_clicked();
    };
    let answer = |label: &str| {
        wait(label, &|| offered(label).is_some() && !dialog_opening());
        let (dialog, button) = offered(label).unwrap();
        button.emit_clicked();
        wait("the dialog closes", &|| {
            app.widget().visible_dialog().as_ref() != Some(&dialog)
        });
    };
    let select = |name: &str| {
        let row = || {
            let model = app.model();
            let listing = model.pane(PaneId::Left).active().listing.as_ref()?;
            let row = listing
                .rows()
                .position(|entry| entry.name() == OsStr::new(name))?;
            let entry = listing.rows().nth(row)?;
            let mut selection = Selection::new();
            selection.select(SelectionKey::for_entry(listing.parent(), entry));
            Some((selection, u32::try_from(row).ok()?))
        };
        wait(name, &|| row().is_some());
        let (selection, row) = row().unwrap();
        app.emit(AppMsg::SelectionChanged(PaneId::Left, selection, Some(row)));
        wait("the selection", &|| {
            app.model().pane(PaneId::Left).selection.len() == 1
        });
    };
    let left = path(folder.path());
    wait("the folder loads", &|| {
        !app.model().pane(PaneId::Left).loading && !app.model().pane(PaneId::Right).loading
    });

    // A refused prompt changes nothing.
    fake.refuses.store(true, Ordering::SeqCst);
    app.emit(AppMsg::CreateDirectory("made".into()));
    wait("the offer", &|| {
        offered("Continue as Administrator").is_some()
    });
    picture("administrator-create");
    answer("Continue as Administrator");
    wait("the refusal", &|| {
        app.model()
            .pane(PaneId::Left)
            .error
            .as_deref()
            .is_some_and(|error| error.contains("not granted. Nothing was changed"))
    });
    assert!(!folder.path().join("made").exists());
    assert_eq!(fake.steps.load(Ordering::SeqCst), 0);
    fake.refuses.store(false, Ordering::SeqCst);

    // Cancelling the offer never reaches the system's prompt.
    let unlocks = fake.unlocks.load(Ordering::SeqCst);
    app.emit(AppMsg::CreateFile("made".into()));
    answer("Cancel");
    assert_eq!(fake.unlocks.load(Ordering::SeqCst), unlocks);

    for (message, made) in [
        (AppMsg::CreateDirectory("folder".into()), "folder"),
        (AppMsg::CreateFile("file".into()), "file"),
        (
            AppMsg::RenamePath(left.join_name(OsStr::new("old")), "renamed".into()),
            "renamed",
        ),
        (
            AppMsg::CreateLink {
                pane: PaneId::Left,
                target: path("/etc"),
                destination: left.clone(),
                name: "link".into(),
                symbolic: true,
            },
            "link",
        ),
    ] {
        app.emit(message);
        answer("Continue as Administrator");
        let made = folder.path().join(made);
        wait(&format!("{}", made.display()), &|| {
            made.symlink_metadata().is_ok()
        });
    }

    // A failed copy offers itself, and its card offers it again later.
    app.emit(AppMsg::DropFiles {
        sources: vec![path(own.path().join("report"))],
        destination: left.clone(),
        action: FileDropAction::Copy,
    });
    wait("the copy offer", &|| {
        offered("Continue as Administrator").is_some()
    });
    picture("administrator-copy");
    answer("Cancel");
    let failed = *app.model().operations.keys().next_back().unwrap();
    assert!(app.model().operations[&failed].recovery.denied);
    app.emit(AppMsg::ExecuteCommand(CommandId::InspectorWork));
    click("Continue as Administrator…");
    answer("Continue as Administrator");
    wait("the copy finishes", &|| {
        app.model().active_operations == 0 && folder.path().join("report").exists()
    });
    assert_eq!(text(folder.path().join("report")), "report\n");
    assert!(app.model().operations[&failed].recovery.retried);
    picture("administrator-jobs");

    // Undo runs into the same wall and is offered the same way.
    wait("history", &|| app.model().undo_stack.len() == 2);
    app.emit(AppMsg::ExecuteCommand(CommandId::Undo));
    wait("the undo offer", &|| {
        offered("Continue as Administrator").is_some()
    });
    picture("administrator-undo");
    answer("Continue as Administrator");
    wait("the undo", &|| {
        !app.model().history_busy && !folder.path().join("report").exists()
    });
    assert_eq!(app.model().undo_stack.len(), 1);

    // What can't go to the trash asks for a permanent deletion instead.
    select("file");
    app.emit(AppMsg::ExecuteCommand(CommandId::Trash));
    answer("Delete as Administrator");
    wait("the deletion", &|| !folder.path().join("file").exists());

    // A folder the user can't open can be opened to look at.
    app.emit(AppMsg::Navigate(PaneId::Left, path(&private)));
    wait("the locked folder", &|| {
        button_in(app.widget().upcast_ref(), "Open as Administrator…").is_some()
    });
    picture("administrator-folder");
    click("Open as Administrator…");
    wait("the contents", &|| {
        let model = app.model();
        let state = model.pane(PaneId::Left);
        !state.loading
            && state
                .active()
                .listing
                .as_ref()
                .is_some_and(|listing| listing.len() == 1)
    });
    picture("administrator-folder-opened");

    // Quick Edit opens and saves a file that only an administrator may touch.
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(private.join("key"), fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o555)).unwrap();
    select("key");
    app.emit(AppMsg::ExecuteCommand(CommandId::QuickEdit));
    let editor = || {
        let root = app.widget().visible_dialog()?.upcast();
        find(&root, &|widget| widget.is::<gtk::TextView>()).and_downcast::<gtk::TextView>()
    };
    wait("the editor", &|| {
        editor().is_some_and(|view| view.is_editable())
    });
    editor().unwrap().buffer().set_text("changed\n");
    offered("Save").unwrap().1.emit_clicked();
    answer("Save as Administrator");
    wait("the save", &|| text(private.join("key")) == "changed\n");
    assert_eq!(
        fs::metadata(private.join("key")).unwrap().mode() & 0o777,
        0o444
    );
    wait("the editor returns", &|| editor().is_some());
    picture("administrator-editor");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
}
