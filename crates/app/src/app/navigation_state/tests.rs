use super::*;
use relm4::{Component, ComponentController};

#[test]
fn going_to_the_same_folder_adds_no_step_back() {
    let mut tab = TabState::new(VPath::from("/a"));
    tab.navigate(VPath::from("/b"));
    tab.navigate(VPath::from("/b"));
    assert!(tab.back());
    assert_eq!(tab.path, VPath::from("/a"));
    assert!(!tab.back());
    // Nor does it lose the way forward.
    tab.navigate(VPath::from("/a"));
    assert!(tab.forward());
    assert_eq!(tab.path, VPath::from("/b"));
}

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_fresh_folder_navigation_clears_selection_but_history_restores_it() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let start = VPath::from(fixture.path());
    let folder = start.join_name(OsStr::new("Commander"));
    std::fs::create_dir_all(folder.as_path().join(".cargo")).unwrap();
    std::fs::write(folder.as_path().join("LICENSE"), "MIT License\n").unwrap();
    std::fs::write(folder.as_path().join("README.md"), "# Commander\n").unwrap();
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(start.clone()),
                right: Some(start.clone()),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(SessionState {
                left: PaneSession {
                    folders: BTreeMap::from([(
                        folder.to_string(),
                        FolderViewSession {
                            show_hidden: true,
                            cursor_name: Some("LICENSE".into()),
                            ..FolderViewSession::default()
                        },
                    )]),
                    locations: BTreeMap::from([(
                        folder.to_string(),
                        NavigationSession {
                            selected_names: vec!["LICENSE".into()],
                            ..NavigationSession::default()
                        },
                    )]),
                    ..PaneSession::default()
                },
                bookmarks: vec![folder.to_string()],
                sidebar_visible: true,
                preview_visible: false,
                dual_pane: false,
                window_width: 1040,
                window_height: 760,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    wait(|| ready(&app, &start));

    for mode in [
        PaneViewMode::List,
        PaneViewMode::Grid,
        PaneViewMode::Columns,
    ] {
        app.emit(AppMsg::SetViewMode(mode));
        wait(|| app.model().pane(PaneId::Left).view_mode == mode && ready(&app, &start));
        // Start with LICENSE remembered from a previous visit (including persisted state).
        app.emit(AppMsg::Navigate(PaneId::Left, folder.clone()));
        wait(|| ready(&app, &folder));
        assert_clear(&app, mode);
        if mode == PaneViewMode::List {
            let window = app.widget();
            let node = crate::app::ux_tests::snapshot_node(
                &gtk::prelude::GtkWindowExt::child(window).unwrap(),
            );
            window
                .renderer()
                .unwrap()
                .render_texture(node, None)
                .save_to_png(
                    std::path::Path::new(&std::env::var_os("COMMANDER_TEST_ARTIFACTS").unwrap())
                        .join("snapshots/folder-with-no-selection.png"),
                )
                .unwrap();
        }

        for entry in ["folder", "breadcrumb", "sidebar", "new tab"] {
            select_license(&app, &folder);
            app.emit(AppMsg::Navigate(PaneId::Left, start.clone()));
            wait(|| ready(&app, &start));
            match entry {
                "folder" => app.emit(AppMsg::OpenRow(PaneId::Left, 0)),
                "breadcrumb" => app.emit(AppMsg::NavigateExact(PaneId::Left, folder.clone())),
                "sidebar" => app.widgets().sidebar_bookmark_rows[0].1.emit_clicked(),
                _ => app.emit(AppMsg::SidebarLocation {
                    path: folder.clone(),
                    action: sidebar::menus::LocationAction::NewTab,
                }),
            }
            wait(|| ready(&app, &folder));
            assert_clear(&app, mode);
        }

        select_license(&app, &folder);
        app.emit(AppMsg::Navigate(PaneId::Left, start.clone()));
        wait(|| ready(&app, &start));
        assert_clear(&app, mode);
        app.emit(AppMsg::Back(PaneId::Left));
        wait(|| ready(&app, &folder));
        assert_eq!(
            app.model().operation_sources(PaneId::Left),
            vec![folder.join_name(OsStr::new("LICENSE"))]
        );
        assert_eq!(
            app.model().pane(PaneId::Left).selection.len(),
            1,
            "{mode:?}: Back did not restore the selection"
        );
        app.emit(AppMsg::Forward(PaneId::Left));
        wait(|| ready(&app, &start));
        assert_clear(&app, mode);

        // Duplicating the current location into a new tab must start unmarked, too.
        app.emit(AppMsg::Navigate(PaneId::Left, folder.clone()));
        wait(|| ready(&app, &folder));
        select_license(&app, &folder);
        let tabs = app.model().pane(PaneId::Left).tabs.len();
        app.emit(AppMsg::NewTab(PaneId::Left));
        wait(|| app.model().pane(PaneId::Left).tabs.len() == tabs + 1 && ready(&app, &folder));
        assert_clear(&app, mode);
        app.emit(AppMsg::Navigate(PaneId::Left, start.clone()));
        wait(|| ready(&app, &start));
    }
    app.widget().destroy();
}

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_tabs_follow_renamed_folders_and_keep_their_place() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let base = VPath::from(fixture.path());
    let under = |names: &[&str]| {
        names
            .iter()
            .fold(base.clone(), |path, name| path.join_name(OsStr::new(name)))
    };
    let source = under(&["project", "src"]);
    std::fs::create_dir_all(source.as_path()).unwrap();
    // A sibling whose name only starts the same way must not follow.
    std::fs::create_dir(under(&["project-notes"]).as_path()).unwrap();
    for name in ["AUTHORS", "LICENSE", "README.md"] {
        std::fs::write(source.as_path().join(name), name).unwrap();
    }
    let license = |folder: &VPath| folder.join_name(OsStr::new("LICENSE"));
    let tabs = [
        base.clone(),
        under(&["project"]),
        source.clone(),
        under(&["project-notes"]),
    ];
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions::default(),
            session_worker,
            session: Some(SessionState {
                left: PaneSession {
                    tabs: tabs.iter().map(VPath::to_storage_string).collect(),
                    active_tab: 2,
                    ..PaneSession::default()
                },
                right: PaneSession {
                    tabs: vec![source.to_storage_string()],
                    ..PaneSession::default()
                },
                tags: BTreeMap::from([
                    (source.to_storage_string(), "blue".to_owned()),
                    (license(&source).to_storage_string(), "red".to_owned()),
                ]),
                dual_pane: true,
                sidebar_visible: false,
                preview_visible: false,
                window_width: 1040,
                window_height: 760,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();

    // Both panes and every tab show the folder where it is now.
    let follows = |project: &str, folder: &str| {
        let source = under(&[project, folder]);
        wait(|| ready(&app, &source) && !app.model().pane(PaneId::Right).loading);
        let model = app.model();
        let paths = |pane: PaneId| {
            let tabs = &model.pane(pane).tabs;
            tabs.iter().map(|tab| tab.path.clone()).collect::<Vec<_>>()
        };
        assert_eq!(
            paths(PaneId::Left),
            [
                base.clone(),
                under(&[project]),
                source.clone(),
                under(&["project-notes"])
            ]
        );
        assert_eq!(paths(PaneId::Right), std::slice::from_ref(&source));
        for pane in &model.panes {
            assert_eq!((&pane.listing_error, &pane.error), (&None, &None));
        }
        assert_eq!(
            model.selection_listing(PaneId::Right).unwrap().parent(),
            &source
        );
        assert_eq!(
            model.tags,
            BTreeMap::from([
                (source.to_storage_string(), "blue".to_owned()),
                (license(&source).to_storage_string(), "red".to_owned()),
            ])
        );
        drop(model);
        let mut pill = app.widgets().panes[0].tab_bar.first_child();
        for _ in 0..2 {
            pill = pill.and_then(|pill| pill.next_sibling());
        }
        assert!(pill.unwrap().has_css_class("pane-tab-tag-blue"));
    };
    let keeps_place = |folder: &VPath| {
        wait(|| app.model().focused_path(PaneId::Left) == Some(license(folder)));
        assert_eq!(
            app.model().operation_sources(PaneId::Left),
            [license(folder)]
        );
    };
    let history = |command: CommandId, steps: usize| {
        app.emit(AppMsg::ExecuteCommand(command));
        wait(|| !app.model().history_busy && app.model().undo_stack.len() == steps);
    };

    for mode in [
        PaneViewMode::List,
        PaneViewMode::Grid,
        PaneViewMode::Columns,
    ] {
        app.emit(AppMsg::SetViewMode(mode));
        wait(|| app.model().pane(PaneId::Left).view_mode == mode);
        follows("project", "src");
        select_license(&app, &source);

        // A folder above the open one, and then the open folder itself.
        app.emit(AppMsg::RenamePath(under(&["project"]), "renamed".into()));
        wait(|| app.model().undo_stack.len() == 1);
        follows("renamed", "src");
        keeps_place(&under(&["renamed", "src"]));
        app.emit(AppMsg::RenamePath(under(&["renamed", "src"]), "lib".into()));
        wait(|| app.model().undo_stack.len() == 2);
        follows("renamed", "lib");
        keeps_place(&under(&["renamed", "lib"]));

        // Back and Forward lead to the new places too.
        app.emit(AppMsg::Navigate(PaneId::Left, base.clone()));
        wait(|| ready(&app, &base));
        app.emit(AppMsg::Back(PaneId::Left));
        follows("renamed", "lib");
        keeps_place(&under(&["renamed", "lib"]));

        history(CommandId::Undo, 1);
        history(CommandId::Undo, 0);
        follows("project", "src");
        keeps_place(&source);
        history(CommandId::Redo, 1);
        follows("renamed", "src");
        history(CommandId::Undo, 0);
        follows("project", "src");

        // Tabs in the background follow a batch rename and open without an error.
        app.emit(AppMsg::SelectTab(PaneId::Left, 0));
        wait(|| ready(&app, &base));
        app.emit(AppMsg::BatchRename(vec![
            (under(&["project"]), "batch".into()),
            (under(&["project-notes"]), "project".into()),
        ]));
        wait(|| app.model().undo_stack.len() == 1);
        app.emit(AppMsg::SelectTab(PaneId::Left, 3));
        wait(|| ready(&app, &under(&["project"])));
        app.emit(AppMsg::SelectTab(PaneId::Left, 2));
        wait(|| ready(&app, &under(&["batch", "src"])));
        keeps_place(&under(&["batch", "src"]));
        history(CommandId::Undo, 0);
        follows("project", "src");
    }

    // The columns opened beside a renamed folder stay open.
    app.emit(AppMsg::SelectTab(PaneId::Left, 1));
    wait(|| ready(&app, &under(&["project"])));
    app.emit(AppMsg::MillerOpen(PaneId::Left, 0, 0));
    let columns = |project: &str| {
        let model = app.model();
        let columns = &model.pane(PaneId::Left).miller_columns;
        columns
            .iter()
            .map(|column| &column.path)
            .eq([&under(&[project]), &under(&[project, "src"])])
            && columns
                .iter()
                .all(|column| !column.loading && column.error.is_none() && column.listing.is_some())
    };
    wait(|| columns("project"));
    app.emit(AppMsg::RenamePath(under(&["project"]), "renamed".into()));
    wait(|| columns("renamed"));
    app.widget().destroy();
}

fn select_license(app: &relm4::Controller<AppModel>, folder: &VPath) {
    let (row, selection, column) = {
        let model = app.model();
        let state = model.pane(PaneId::Left);
        let listing = model.selection_listing(PaneId::Left).unwrap();
        let (row, entry) = listing
            .rows()
            .enumerate()
            .find(|(_, entry)| entry.name() == "LICENSE")
            .unwrap();
        let mut selection = Selection::new();
        selection.select(SelectionKey::for_entry(listing.parent(), entry));
        (
            row as u32,
            selection,
            state.miller_columns.len().saturating_sub(1),
        )
    };
    if app.model().pane(PaneId::Left).view_mode == PaneViewMode::Columns {
        app.emit(AppMsg::MillerSelectionChanged {
            pane: PaneId::Left,
            column,
            path: folder.clone(),
            selection,
            row: Some(row),
        });
    } else {
        app.emit(AppMsg::SelectionChanged(PaneId::Left, selection, Some(row)));
    }
    wait(|| app.model().pane(PaneId::Left).selection.len() == 1);
}

fn ready(app: &relm4::Controller<AppModel>, folder: &VPath) -> bool {
    let model = app.model();
    let pane = model.pane(PaneId::Left);
    pane.current_directory() == folder
        && !pane.loading
        && !pane.filtering
        && model
            .selection_listing(PaneId::Left)
            .is_some_and(|listing| listing.parent() == folder && listing.is_complete())
}

fn assert_clear(app: &relm4::Controller<AppModel>, mode: PaneViewMode) {
    // Let native row binding/focus run as well, so this detects ghost GTK highlights.
    let deadline = Instant::now() + Duration::from_millis(100);
    while Instant::now() < deadline {
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        app.model().pane(PaneId::Left).selection.is_empty(),
        "{mode:?}: fresh navigation restored a selection"
    );
    let first = app
        .model()
        .selection_listing(PaneId::Left)
        .and_then(|listing| {
            listing
                .row(0)
                .map(|entry| listing.parent().join_name(entry.name()))
        });
    assert_eq!(
        app.model().focused_path(PaneId::Left),
        first,
        "{mode:?}: fresh keyboard cursor must start at the first item"
    );
    let widgets = app.widgets();
    let pane = &widgets.panes[0];
    if let Some(name) = first.as_ref().and_then(|path| path.file_name()) {
        assert!(
            pane.status
                .text()
                .ends_with(&format!("Focus on {}", display_name(name)))
        );
    } else {
        assert_eq!(pane.status.text(), "0 items");
    }
    if mode == PaneViewMode::Columns {
        for model in pane
            .miller_columns
            .iter()
            .filter_map(|column| column.model.as_ref())
        {
            assert!(model.selection().is_empty());
        }
    } else {
        assert!(pane.model.selection().is_empty());
    }
}

#[track_caller]
fn wait(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !condition() {
        assert!(Instant::now() < deadline, "navigation timed out");
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn native_paths_and_selections_survive_session_save_and_restore() {
    use std::os::unix::ffi::OsStringExt;
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture
        .path()
        .join(OsString::from_vec(b"folder-\xff".to_vec()));
    std::fs::create_dir(&folder).unwrap();
    let names = [
        OsString::from_vec(b"file-\xff".to_vec()),
        OsString::from_vec(b"file-\xfe".to_vec()),
    ];
    for name in &names {
        std::fs::write(folder.join(name), b"payload").unwrap();
    }
    let native = VPath::from(folder);
    let task = ListingTask::spawn(
        Arc::new(dualpane_vfs::LocalFs),
        ListingRequest::new(native.clone()),
    )
    .unwrap();
    let listing = loop {
        match task.next_event().unwrap() {
            ListingEvent::Complete { listing, .. } => break listing,
            ListingEvent::Snapshot { .. } => {}
            event => panic!("Unexpected listing event: {event:?}"),
        }
    };
    let selected_row = listing
        .rows()
        .position(|entry| entry.name() == names[1])
        .unwrap() as u32;
    for mode in [
        PaneViewMode::List,
        PaneViewMode::Grid,
        PaneViewMode::Columns,
    ] {
        for marked in [false, true] {
            let mut pane = PaneState::from_session(
                &PaneSession {
                    view_mode: mode,
                    ..PaneSession::default()
                },
                native.clone(),
            );
            pane.active_mut().listing = Some(Arc::clone(&listing));
            pane.cursor_row = selected_row;
            pane.selection.replace([SelectionKey::for_entry(
                &native,
                listing.row(selected_row as usize).unwrap(),
            )]);
            if mode == PaneViewMode::Columns {
                pane.miller_columns[0].listing = Some(Arc::clone(&listing));
                pane.miller_columns[0].selected_row = Some(selected_row);
            }
            if marked {
                pane.selection.mark();
            }
            let saved = pane.to_session();
            // Exercise the real on-disk serializer, including encoded map keys and names.
            let text = toml_edit::ser::to_string_pretty(&saved).unwrap();
            let decoded: PaneSession = toml_edit::de::from_str(&text).unwrap();
            assert_eq!(saved, decoded);
            let mut restored = PaneState::from_session(&decoded, VPath::from("/tmp"));
            assert_eq!(restored.active().path, native);
            restored.active_mut().listing = Some(Arc::clone(&listing));
            if mode == PaneViewMode::Columns {
                assert_eq!(restored.miller_columns[0].path, native);
                assert_eq!(
                    restored.miller_columns[0].restore_name.as_ref(),
                    Some(&names[1])
                );
                restored.miller_columns[0].listing = Some(Arc::clone(&listing));
            }
            restored.restore_selection();
            assert_eq!(restored.cursor_row, selected_row);
            assert_eq!(restored.selection.is_marked(), marked);
            assert_eq!(restored.selection.len(), 1);
            assert!(restored.selection.contains(&SelectionKey::for_entry(
                &native,
                listing.row(selected_row as usize).unwrap()
            )));
        }
    }
}
