use super::*;
use relm4::{Component, ComponentController};

#[track_caller]
fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    let context = glib::MainContext::default();
    while crate::app::ux_tests::dialog_opening() || !ready() {
        assert!(
            Instant::now() < deadline,
            "comparison UI timed out at {}",
            std::panic::Location::caller()
        );
        while context.pending() {
            context.iteration(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn tree(root: &VPath) -> BTreeMap<std::path::PathBuf, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.as_path().to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let contents = if path.is_dir() {
                pending.push(path.clone());
                String::new()
            } else {
                std::fs::read_to_string(&path).unwrap()
            };
            found.insert(
                path.strip_prefix(root.as_path()).unwrap().to_owned(),
                contents,
            );
        }
    }
    found
}

#[test]
fn undo_reverses_a_sync_and_its_originals_never_stop_a_mirror() {
    use crate::fault_fs::FaultFs;
    let fixture = tempfile::tempdir().unwrap();
    let [left, right] = ["left", "right"].map(|name| VPath::from(fixture.path().join(name)));
    let write = |root: &VPath, name: &str, contents: &str| {
        let path = root.as_path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    };
    write(&left, "docs/report", "second version");
    write(&right, "docs/report", "first");
    write(&left, "new/folder/file", "new");
    write(&right, "extra/old", "old");
    // Its trash is in the folder of the test.
    let vfs = Arc::new(FaultFs::new(
        left.join_name(OsStr::new("none")),
        fixture.path().join("trash"),
    ));
    let engine =
        OperationEngine::new(vfs.clone()).with_journal_directory(fixture.path().join("jobs"));
    let sync = || {
        let cancel = CancelToken::new();
        let none = Exclusions::parse("").unwrap();
        let entries = compare_filtered(vfs.as_ref(), &left, &right, true, &none, &cancel).unwrap();
        let direction = SyncDirection::LeftToRight;
        let review = Review::new(
            left.clone(),
            right.clone(),
            entries,
            direction,
            true,
            true,
            none,
        );
        let mut record = SyncRecord::default();
        let plan = review.unwrap().into_plan();
        execute_recorded(
            vfs.as_ref(),
            &engine,
            &plan,
            &cancel,
            &mut record,
            |_, _| {},
        )
        .unwrap();
        undo_entries(vfs.as_ref(), record)
    };
    let hidden = || {
        tree(&right)
            .into_keys()
            .filter(|path| path.to_string_lossy().contains(".commander-undo-"))
            .count()
    };
    let before = tree(&right);
    let mut history = sync();
    assert_eq!(history.len(), 2);
    assert_eq!(hidden(), 1);
    let synced = tree(&right);
    let replay = |history: &mut Vec<HistoryEntry>, direction| {
        for entry in history.iter_mut().rev() {
            fileops::apply_history(engine.clone(), vfs.as_ref(), entry, direction).unwrap();
        }
        history.reverse();
    };
    replay(&mut history, HistoryDirection::Undo);
    assert_eq!(tree(&right), before);
    replay(&mut history, HistoryDirection::Redo);
    assert_eq!(tree(&right), synced);

    // A mirror takes the original along, and undoing both restores everything.
    std::fs::remove_dir_all(left.as_path().join("docs")).unwrap();
    let mut mirrored = sync();
    assert_eq!(mirrored.len(), 1);
    assert!(!right.as_path().join("docs").exists());
    replay(&mut mirrored, HistoryDirection::Undo);
    assert_eq!(tree(&right), synced);
    replay(&mut history, HistoryDirection::Undo);
    assert_eq!(tree(&right), before);

    // Once Undo no longer needs it, the original goes like that of any copy.
    write(&left, "docs/report", "third version");
    let history = sync();
    assert_eq!(hidden(), 1);
    let Some(HistoryEntry::Replaced { backups, .. }) = history.first() else {
        panic!("{history:?}");
    };
    assert_eq!(fileops::discard_backups(vfs.as_ref(), backups), 1);
    assert_eq!(hidden(), 0);
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_compare_reviews_directions_mirror_contents_and_rejects_stale_plans() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let left = fixture.path().join("Project");
    let right = fixture.path().join("Backup");
    std::fs::create_dir_all(left.join("new folder")).unwrap();
    std::fs::create_dir_all(right.join("extra folder")).unwrap();
    std::fs::write(left.join("new folder/readme.txt"), "new document").unwrap();
    std::fs::write(right.join("extra folder/keep.txt"), "extra document").unwrap();
    std::fs::write(left.join("notes.txt"), "AAAA").unwrap();
    std::fs::write(right.join("notes.txt"), "BBBB").unwrap();
    for path in [left.join("notes.txt"), right.join("notes.txt")] {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            .unwrap();
    }
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(left.clone().into()),
                right: Some(right.clone().into()),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(SessionState {
                sidebar_visible: false,
                preview_visible: false,
                window_width: 1000,
                window_height: 740,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    wait_until(|| !app.model().pane(PaneId::Left).loading);
    let state = show(
        Arc::clone(&app.model().vfs),
        app.model().operation_engine.clone(),
        left.clone().into(),
        right.clone().into(),
        app.model().sync_profiles.clone(),
        app.sender().clone(),
    )
    .unwrap();
    wait_until(|| !state.busy.get() && state.review.borrow().is_some());
    assert_eq!(state.store.n_items(), 2);
    assert!(!right.join("new folder").exists());
    assert!(state.space.text().contains("sizes and modification times"));
    state.mirror.set_active(true);
    assert_eq!(
        state.store.n_items(),
        4,
        "Mirror shows the folder and its child separately"
    );
    state.direction.set_selected(1);
    assert!(state.route.text().starts_with("Right → Left"));
    {
        let review = state.review.borrow();
        let review = review.as_ref().unwrap();
        assert_eq!(review.totals().trash, 1);
        assert!(
            review
                .rows
                .iter()
                .zip(&review.snapshot().entries)
                .any(|(row, e)| row.kind == ReviewKind::Trash
                    && e.relative_path == std::path::Path::new("new folder"))
        );
    }
    state.direction.set_selected(0);
    state.verify.set_active(true);
    wait_until(|| {
        !state.busy.get()
            && state
                .review
                .borrow()
                .as_ref()
                .is_some_and(|review| review.snapshot().verified)
    });
    assert_eq!(state.store.n_items(), 5);
    assert!(state.summary.text().contains("1 replacement"));
    snapshot(app.widget(), "compare-reviewed-plan");
    std::fs::write(right.join("arrived after review.txt"), "unreviewed").unwrap();
    state.apply.emit_clicked();
    wait_until(|| !state.busy.get() && state.status.text().contains("no changes were applied"));
    assert_eq!(std::fs::read(right.join("notes.txt")).unwrap(), b"BBBB");
    assert!(!right.join("new folder").exists());
    assert!(!state.apply.is_sensitive());
    state.mirror.set_active(false);
    state.refresh.emit_clicked();
    wait_until(|| !state.busy.get() && state.review.borrow().is_some());
    state.apply.emit_clicked();
    wait_until(|| !state.busy.get() && state.status.text().starts_with("Applied"));
    assert_eq!(std::fs::read(right.join("notes.txt")).unwrap(), b"AAAA");
    assert!(right.join("new folder/readme.txt").exists());
    assert!(right.join("extra folder/keep.txt").exists());
    assert!(right.join("arrived after review.txt").exists());
    assert!(!state.apply.is_sensitive());
    state.refresh.emit_clicked();
    wait_until(|| !state.busy.get() && state.review.borrow().is_some());
    assert_eq!(
        state.store.n_items(),
        0,
        "recovery backups must not become sync differences"
    );
    app.widget().visible_dialog().unwrap().close();
    wait_until(|| state.closed.get());
    assert_eq!(app.model().undo_stack.len(), 1);
    app.emit(AppMsg::ExecuteCommand(CommandId::Undo));
    wait_until(|| std::fs::read(right.join("notes.txt")).is_ok_and(|text| text == b"BBBB"));
    wait_until(|| !right.join("new folder").exists());
    assert!(right.join("extra folder/keep.txt").exists());
    wait_until(|| app.model().undo_stack.is_empty());
    app.widget().close();
}

fn snapshot(window: &adw::ApplicationWindow, name: &str) {
    let Some(directory) = std::env::var_os("COMMANDER_COMPARE_SNAPSHOT_DIR") else {
        return;
    };
    let deadline = Instant::now() + Duration::from_millis(350);
    let context = glib::MainContext::default();
    while Instant::now() < deadline {
        while context.pending() {
            context.iteration(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
    let child = gtk::prelude::GtkWindowExt::child(window).unwrap();
    let node = crate::app::ux_tests::snapshot_node(&child);
    window
        .renderer()
        .unwrap()
        .render_texture(node, None)
        .save_to_png(std::path::Path::new(&directory).join(format!("{name}.png")))
        .unwrap();
}

fn children(widget: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
    let mut nodes = vec![widget.as_ref().clone()];
    let mut child = widget.as_ref().first_child();
    while let Some(w) = child {
        child = w.next_sibling();
        nodes.extend(children(&w));
    }
    nodes
}
fn checked_row(state: &Comparison, name: &str) -> gtk::CheckButton {
    let find = || {
        children(&state.list)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .find(|l| l.text() == name && l.is_mapped())
            .and_then(|label| {
                super::super::ux_tests::descendant::<gtk::CheckButton>(&label.parent()?)
            })
    };
    wait_until(|| find().is_some());
    find().unwrap()
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_compare_selects_subtrees_and_restores_profiles_without_applying() {
    use crate::app::ux_tests::{button, descendant, launch};
    use std::fs;
    let fixture = tempfile::tempdir().unwrap();
    let left = fixture.path().join("Source");
    let right = fixture.path().join("Backup");
    fs::create_dir_all(left.join("docs")).unwrap();
    fs::create_dir_all(right.join("only")).unwrap();
    fs::write(left.join("docs/a.txt"), "alpha").unwrap();
    fs::write(left.join("docs/b.txt"), "second").unwrap();
    fs::write(left.join("docs/debug.log"), "excluded").unwrap();
    fs::write(right.join("only/keep.log"), "protected").unwrap();
    fs::write(right.join("only/delete.txt"), "old").unwrap();
    fs::write(left.join("readme.txt"), "new\n").unwrap();
    fs::write(right.join("readme.txt"), "previous\n").unwrap();
    for dir in [&left, &right] {
        fs::write(dir.join("unchanged.txt"), "same").unwrap();
    }
    let app = launch(&left);
    let open = |a: &std::path::Path, b: &std::path::Path| {
        let state = show(
            app.model().vfs.clone(),
            app.model().operation_engine.clone(),
            a.into(),
            b.into(),
            app.model().sync_profiles.clone(),
            app.sender().clone(),
        )
        .unwrap();
        wait_until(|| !state.busy.get() && state.review.borrow().is_some());
        state
    };
    let s = open(&left, &right);
    s.mirror.set_active(true);
    s.exclude.set_text("*.log, .git, node_modules");
    assert!(!s.apply.is_sensitive());
    assert_eq!(s.store.n_items(), 0);
    s.verify.set_active(true);
    wait_until(|| !s.busy.get() && s.review.borrow().is_some());
    assert!(s.space.text().contains("15 B required"));
    let menu = s.profile_menu.popover().unwrap();
    s.profile_menu.popup();
    wait_until(|| menu.is_mapped());
    descendant::<gtk::Entry>(&menu).unwrap().set_text("Backup");
    button(&menu, "Save").unwrap().emit_clicked();
    wait_until(|| !menu.is_visible() && app.model().sync_profiles.contains_key("Backup"));
    app.widget().visible_dialog().unwrap().close();
    wait_until(|| s.closed.get());

    let state = open(&right, &left);
    let menu = state.profile_menu.popover().unwrap();
    state.profile_menu.popup();
    wait_until(|| menu.is_mapped());
    button(&menu, "load-sync-profile").unwrap().emit_clicked();
    wait_until(|| !menu.is_visible() && !state.busy.get() && state.review.borrow().is_some());
    assert!(state.verify.is_active() && state.mirror.is_active());
    assert_eq!(state.roots.borrow().0.as_path(), left.as_path());
    assert_eq!(state.exclude.text(), "*.log, .git, node_modules");
    assert!(!right.join("docs").exists());
    assert!(right.join("only/delete.txt").exists());
    let filter = |which| {
        state.filter.set_selected(
            Filter::OPTIONS
                .iter()
                .position(|(f, _)| *f == which)
                .unwrap() as u32,
        )
    };
    filter(Filter::Conflicts);
    assert_eq!(state.store.n_items(), 0);
    assert!(state.empty.is_visible());
    filter(Filter::Identical);
    assert!(!state.empty.is_visible());
    assert_eq!(state.store.n_items(), 1);
    assert!(!state.select.is_sensitive());
    assert!(
        state
            .summary
            .text()
            .contains("selected outside this filter")
    );
    state.clear.emit_clicked();
    assert!(!state.apply.is_sensitive());
    filter(Filter::Modified);
    assert_eq!(state.store.n_items(), 1);
    let dialog = app.widget().visible_dialog().unwrap();
    wait_until(|| button(&state.list, "Compare files").is_some_and(|b| b.is_mapped()));
    button(&state.list, "Compare files").unwrap().emit_clicked();
    wait_until(|| {
        app.widget().visible_dialog().is_some_and(|d| {
            d.has_css_class("file-compare-dialog")
                && children(&d)
                    .iter()
                    .filter_map(|w| w.downcast_ref::<gtk::Label>())
                    .any(|l| l.text().contains("Difference groups: 1"))
        })
    });
    app.widget().visible_dialog().unwrap().close();
    wait_until(|| app.widget().visible_dialog().as_ref() == Some(&dialog));
    assert!(!state.apply.is_sensitive());
    filter(Filter::New);
    assert_eq!(state.store.n_items(), 3);
    checked_row(&state, "docs/").set_active(true);
    assert!(state.select.is_active());
    checked_row(&state, "docs/b.txt").set_active(false);
    assert!(state.select.is_inconsistent());
    assert!(checked_row(&state, "docs/").is_inconsistent());
    assert!(state.space.text().contains("5 B required"));
    assert_eq!(state.apply.label().unwrap(), "Apply 2 changes");
    filter(Filter::DestinationOnly);
    state.select.set_active(true);
    filter(Filter::Changes);
    assert_eq!(state.apply.label().unwrap(), "Apply 3 changes");
    snapshot(app.widget(), "selective-sync");
    dialog.set_content_width(620);
    theme::apply_appearance(AppearanceMode::Light);
    snapshot(app.widget(), "selective-sync-compact");
    for w in children(&dialog) {
        if w.is_mapped()
            && (w.is::<gtk::Button>() || w.is::<gtk::DropDown>() || w.is::<gtk::CheckButton>())
        {
            let bounds = w.compute_bounds(&dialog).unwrap();
            assert!(
                bounds.x() >= 0.0 && bounds.x() + bounds.width() <= dialog.width() as f32 + 1.0,
                "Control overflow in sync"
            );
        }
    }
    state.apply.emit_clicked();
    wait_until(|| !state.busy.get() && state.status.text().starts_with("Applied"));
    assert_eq!(fs::read(right.join("docs/a.txt")).unwrap(), b"alpha");
    assert!(!right.join("docs/b.txt").exists());
    assert!(!right.join("docs/debug.log").exists());
    assert!(right.join("only/keep.log").exists());
    assert!(!right.join("only/delete.txt").exists());
    assert_eq!(fs::read(right.join("readme.txt")).unwrap(), b"previous\n");
    state.profile_menu.popup();
    wait_until(|| menu.is_mapped());
    button(&menu, "remove-sync-profile").unwrap().emit_clicked();
    wait_until(|| app.model().sync_profiles.is_empty());
    dialog.close();
    wait_until(|| state.closed.get());
}

#[cfg(unix)]
#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_compare_previews_the_captured_native_path_when_its_label_is_lossy() {
    use std::{fs, os::unix::ffi::OsStrExt};
    let fixture = tempfile::tempdir().unwrap();
    let left = fixture.path().join("left");
    let right = fixture.path().join("right");
    let name = OsStr::from_bytes(b"notes-\xff.txt");
    for folder in [&left, &right] {
        fs::create_dir(folder).unwrap();
        fs::write(
            folder.join(name.to_string_lossy().as_ref()),
            "identical decoy",
        )
        .unwrap();
    }
    fs::write(left.join(name), "first").unwrap();
    fs::write(right.join(name), "second revision").unwrap();
    let app = crate::app::ux_tests::launch(&left);
    let state = show(
        app.model().vfs.clone(),
        app.model().operation_engine.clone(),
        left.into(),
        right.into(),
        BTreeMap::new(),
        app.sender().clone(),
    )
    .unwrap();
    wait_until(|| !state.busy.get());
    state.verify.set_active(true);
    wait_until(|| !state.busy.get() && state.store.n_items() == 1);
    state.list.emit_by_name::<()>("activate", &[&0u32]);
    wait_until(|| {
        app.widget().visible_dialog().is_some_and(|d| {
            d.has_css_class("file-compare-dialog")
                && children(&d)
                    .iter()
                    .filter_map(|w| w.downcast_ref::<gtk::Label>())
                    .any(|l| l.text().contains("Difference groups: 1"))
        })
    });
}
