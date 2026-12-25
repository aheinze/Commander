use super::*;
use relm4::{Component, ComponentController};

#[test]
fn everyday_actions_lead_and_specialist_tools_follow_the_target() {
    let file = (VPath::from("/tmp/document.PDF"), EntryKind::File);
    let groups = menu::sections(Some(&file), 1);
    assert_eq!(groups[0].1[0].command, CommandId::Open);
    let common: Vec<_> = groups
        .iter()
        .filter(|(more, _)| !more)
        .flat_map(|(_, rows)| rows.iter().map(|row| row.command))
        .collect();
    assert!(common.contains(&CommandId::CopyClipboard) && common.contains(&CommandId::Trash));
    assert!(
        !common.contains(&CommandId::Checksum) && !common.contains(&CommandId::DeletePermanent)
    );
    assert!(
        !common.contains(&CommandId::Paste),
        "Pasting into a file has no useful meaning"
    );
    assert!(
        groups
            .iter()
            .flat_map(|(_, rows)| rows)
            .any(|row| row.command == CommandId::PdfTools)
    );
    let fifo = (file.0.clone(), EntryKind::Fifo);
    assert!(
        !menu::sections(Some(&fifo), 1)
            .iter()
            .flat_map(|(_, rows)| rows)
            .any(|row| matches!(
                row.command,
                CommandId::PdfTools | CommandId::Checksum | CommandId::ConvertImage
            ))
    );
    let multi: Vec<_> = menu::sections(Some(&file), 3)
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .map(|row| row.command)
        .collect();
    assert!(multi.contains(&CommandId::BatchRename));
    assert!(!multi.contains(&CommandId::Rename) && !multi.contains(&CommandId::OpenWith));
    let folder = (VPath::from("/tmp/notes.txt"), EntryKind::Directory);
    let open: Vec<_> = menu::sections(Some(&folder), 1)[0]
        .1
        .iter()
        .map(|row| row.command)
        .collect();
    assert_eq!(
        open,
        [
            CommandId::Open,
            CommandId::OpenInNewTab,
            CommandId::OpenWith
        ]
    );
    let background: Vec<_> = menu::sections(None, 0)
        .into_iter()
        .flat_map(|(_, rows)| rows)
        .map(|row| row.command)
        .collect();
    assert!(background.contains(&CommandId::Paste));
    assert!(!background.contains(&CommandId::Trash));
}

#[test]
#[ignore = "requires an isolated GTK session; run alone with --ignored --test-threads=1"]
fn gtk_context_menu_search_keyboard_selection_and_paste_destination() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    // The runner gives each test its own data home, so these are the only
    // user applications GIO finds besides the system's. GIO indexes them
    // once, so they must exist before anything asks for applications.
    let applications = glib::user_data_dir().join("applications");
    std::fs::create_dir_all(&applications).unwrap();
    for (id, name, exec, types) in [
        (
            "folders",
            "Commander Test Folders",
            "true %F",
            "inode/directory;",
        ),
        ("editor", "Commander Test Editor", "true %F", ""),
        ("service", "Commander Test Service", "true", ""),
    ] {
        std::fs::write(
            applications.join(format!("commander-test-{id}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nMimeType={types}\n"
            ),
        )
        .unwrap();
    }
    // GIO maps types to applications through this cache, as
    // update-desktop-database would write it.
    std::fs::write(
        applications.join("mimeinfo.cache"),
        "[MIME Cache]\ninode/directory=commander-test-folders.desktop;\n",
    )
    .unwrap();
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let name = format!(
        "Design review {}.pdf",
        "with a long descriptive file name ".repeat(3)
    );
    let document = fixture.path().join(&name);
    let folder = fixture.path().join("Destination");
    std::fs::write(&document, b"Context menu paste fixture").unwrap();
    std::fs::create_dir(&folder).unwrap();
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(VPath::from(fixture.path())),
                right: Some(VPath::from(fixture.path())),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(SessionState {
                sidebar_visible: false,
                preview_visible: false,
                dual_pane: false,
                window_width: 900,
                window_height: 720,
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
    let target = (VPath::from(document.as_path()), EntryKind::File);
    let popover = open(&app, Some(&target));
    let search = find::<gtk::SearchEntry>(popover.upcast_ref()).unwrap();
    wait_until(|| focused_label(&app).as_deref() == Some("Open"));
    assert!(visible_button(&popover, "Verify checksum…").is_none());
    assert!(visible_button(&popover, "Delete permanently…").is_none());
    let old_cursor = app.model().pane(PaneId::Left).cursor_row;
    key(&app, &popover, gdk::Key::Down);
    assert_eq!(focused_label(&app).as_deref(), Some("Quick Look"));
    assert_eq!(app.model().pane(PaneId::Left).cursor_row, old_cursor);
    app.widget().set_focus_visible(true);
    snapshot(&app, &popover, "context-common-dark");
    apply_appearance(AppearanceMode::Light);
    snapshot(&app, &popover, "context-common-light");
    apply_appearance(AppearanceMode::Dark);
    visible_button(&popover, "More actions")
        .unwrap()
        .emit_clicked();
    assert!(visible_button(&popover, "Verify checksum…").is_some());
    assert!(visible_button(&popover, "Back").is_some());
    snapshot(&app, &popover, "context-more");
    key(&app, &popover, gdk::Key::Left);
    assert!(visible_button(&popover, "More actions").is_some());
    key(&app, &popover, gdk::Key::c);
    assert_eq!(search.text(), "c", "Typing in the menu starts searching");
    assert!(app.model().pane(PaneId::Left).filter_query.is_empty());
    search.set_text("CHECKSUM");
    assert!(visible_button(&popover, "Verify checksum…").is_some());
    assert!(visible_button(&popover, "Open").is_none());
    snapshot(&app, &popover, "context-search");
    search.set_text("no action has this name");
    key(&app, &popover, gdk::Key::Return);
    assert!(
        popover.is_visible(),
        "Enter on an empty result must do nothing"
    );
    search.set_text("blue");
    assert!(visible_button(&popover, "Set blue tag").is_some());
    assert!(visible_button(&popover, "Set red tag").is_none());
    search.set_text("copy path");
    key(&app, &popover, gdk::Key::Return);
    wait_until(|| popover.parent().is_none());
    let copied = glib::MainContext::default()
        .block_on(app.widget().clipboard().read_text_future())
        .unwrap()
        .unwrap();
    assert_eq!(copied.as_str(), document.to_str().unwrap());
    let weak = popover.downgrade();
    drop(search);
    drop(popover);
    wait_until(|| weak.upgrade().is_none());

    let folder_target = (VPath::from(folder.as_path()), EntryKind::Directory);
    let popover = open(&app, Some(&folder_target));
    let paste = visible_button(&popover, "Paste into folder").unwrap();
    assert!(
        !paste.is_sensitive(),
        "Plain text cannot be pasted as files"
    );
    let provider =
        super::super::clipboard::provider(std::slice::from_ref(&target.0), false).unwrap();
    app.widget()
        .clipboard()
        .set_content(Some(&provider))
        .unwrap();
    wait_until(|| paste.is_sensitive());
    snapshot(&app, &popover, "context-folder");
    paste.emit_clicked();
    wait_until(|| folder.join(&name).is_file() && app.model().active_operations == 0);
    assert_eq!(
        std::fs::read(folder.join(&name)).unwrap(),
        b"Context menu paste fixture"
    );
    // Folders open with applications for folders, not ones guessed from the name.
    let popover = open(&app, Some(&folder_target));
    visible_button(&popover, "Open with…")
        .unwrap()
        .emit_clicked();
    wait_until(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    let intro = labelled(dialog.upcast_ref(), "open-with-intro").unwrap();
    assert_eq!(
        intro.text(),
        format!(
            "Destination · {}",
            gio::content_type_get_description("inode/directory")
        )
    );
    let offered = |dialog: &adw::Dialog| {
        let mut rows = Vec::new();
        with_class(dialog.upcast_ref(), "open-with-row", &mut rows);
        rows.iter()
            .filter_map(|row| find::<gtk::Label>(row).map(|label| label.text().to_string()))
            .collect::<Vec<_>>()
    };
    let before = offered(&dialog);
    assert!(
        before.iter().any(|name| name == "Commander Test Folders"),
        "{before:?}"
    );
    assert!(!before.iter().any(|name| name == "Commander Test Editor"));
    let more = button(dialog.upcast_ref(), "Show all applications").unwrap();
    snapshot_dialog(&dialog, "open-with-folder");
    more.emit_clicked();
    assert!(button(dialog.upcast_ref(), "Show all applications").is_none());
    let after = offered(&dialog);
    assert_eq!(
        after[..before.len()],
        before[..],
        "earlier rows stay in place"
    );
    let added = &after[before.len()..];
    assert!(added.iter().any(|name| name == "Commander Test Editor"));
    assert!(
        !after.iter().any(|name| name == "Commander Test Service"),
        "applications that cannot take a folder are not offered"
    );
    assert_eq!(
        after
            .iter()
            .filter(|name| *name == "Commander Test Folders")
            .count(),
        1
    );
    let mut sorted = added.to_vec();
    sorted.sort_by_key(|name| name.to_lowercase());
    assert_eq!(added, sorted);
    let focus = gtk::prelude::RootExt::focus(app.widget()).unwrap();
    assert_eq!(
        find::<gtk::Label>(&focus).map(|label| label.text().to_string()),
        added.first().cloned(),
        "keyboard focus moves to the first added application"
    );
    snapshot_dialog(&dialog, "open-with-all");
    dialog.close();
    wait_until(|| app.widget().visible_dialog().is_none());

    app.emit(AppMsg::SelectAllActive);
    wait_until(|| app.model().pane(PaneId::Left).selection.len() == 2);
    let popover = open(&app, Some(&target));
    assert!(visible_button(&popover, "Rename selected items…").is_some());
    assert!(visible_button(&popover, "Rename…").is_none());
    snapshot(&app, &popover, "context-multiple");
    key(&app, &popover, gdk::Key::Escape);
    wait_until(|| popover.parent().is_none());
    assert_eq!(
        app.model().pane(PaneId::Left).selection.len(),
        2,
        "Escape dismisses the menu without clearing selection"
    );
    let popover = open(&app, None);
    assert!(visible_button(&popover, "New folder…").is_some());
    assert!(visible_button(&popover, "Move to Trash").is_none());
    snapshot(&app, &popover, "context-background");
    popover.popdown();

    app.widget().set_default_size(720, 480);
    wait_until(|| app.widget().height() == 480);
    let popover = open(&app, Some(&target));
    visible_button(&popover, "More actions")
        .unwrap()
        .emit_clicked();
    snapshot(&app, &popover, "context-compact");
    key(&app, &popover, gdk::Key::End);
    assert_eq!(focused_label(&app).as_deref(), Some("Secure delete…"));
    let scroll = find::<gtk::ScrolledWindow>(popover.upcast_ref()).unwrap();
    assert!(
        scroll.vadjustment().value() > 0.0,
        "Keyboard focus must scroll into view"
    );
    // Tags are on the main page, directly before More actions.
    key(&app, &popover, gdk::Key::Left);
    key(&app, &popover, gdk::Key::End);
    assert_eq!(focused_label(&app).as_deref(), Some("More actions"));
    key(&app, &popover, gdk::Key::Up);
    assert_eq!(focused_label(&app).as_deref(), Some("Clear tag"));
    popover.popdown();
    app.widget().close();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_tab_folder_menu_targets_inactive_tabs_and_preserves_selection() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("Inactive tab folder");
    let other = fixture.path().join("Other pane");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let document = fixture.path().join("keep.txt");
    std::fs::write(&document, "keep this file").unwrap();
    std::fs::write(other.join("also-keep.txt"), "keep other pane").unwrap();
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions::default(),
            session_worker,
            session: Some(SessionState {
                left: PaneSession {
                    tabs: vec![
                        fixture.path().display().to_string(),
                        folder.display().to_string(),
                    ],
                    ..PaneSession::default()
                },
                right: PaneSession {
                    tabs: vec![other.display().to_string()],
                    ..PaneSession::default()
                },
                sidebar_visible: false,
                preview_visible: false,
                window_width: 1100,
                window_height: 800,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    wait_until(|| !app.model().panes.iter().any(|pane| pane.loading));
    app.emit(AppMsg::SelectAllActive);
    wait_until(|| app.model().pane(PaneId::Left).selection.len() == 3);
    let selection = app.model().pane(PaneId::Left).selection.clone();
    let sources = app.model().operation_sources(PaneId::Left);

    let popover = open_tab(&app, PaneId::Left, 1, false);
    assert!(visible_button(&popover, "Paste into folder").is_some());
    assert!(visible_button(&popover, "Rename…").is_some());
    assert!(visible_button(&popover, "Rename selected items…").is_none());
    assert_eq!(app.model().pane(PaneId::Left).active_tab, 0);
    snapshot(&app, &popover, "tab-folder-dark");
    apply_appearance(AppearanceMode::Light);
    snapshot(&app, &popover, "tab-folder-light");
    apply_appearance(AppearanceMode::Dark);
    find::<gtk::SearchEntry>(popover.upcast_ref())
        .unwrap()
        .set_text("copy path");
    visible_button(&popover, "Copy path")
        .unwrap()
        .emit_clicked();
    wait_until(|| popover.parent().is_none());
    wait_until(|| app.model().folder_action_target.is_none());
    // Drain the action forwarder before checking the clipboard.
    wait_until(|| {
        glib::MainContext::default()
            .block_on(app.widget().clipboard().read_text_future())
            .ok()
            .flatten()
            .as_deref()
            == folder.to_str()
    });
    assert_eq!(app.model().operation_sources(PaneId::Left), sources);
    assert_eq!(app.model().pane(PaneId::Left).selection, selection);

    let popover = open_tab(&app, PaneId::Left, 1, true);
    find::<gtk::SearchEntry>(popover.upcast_ref())
        .unwrap()
        .set_text("blue");
    visible_button(&popover, "Set blue tag")
        .unwrap()
        .emit_clicked();
    wait_until(|| {
        app.model()
            .tags
            .get(&folder.display().to_string())
            .map(String::as_str)
            == Some("blue")
    });
    assert!(
        !app.model()
            .tags
            .contains_key(&document.display().to_string())
    );
    // The menu marks the color that the tab shows, like the menu of a file does.
    for (tab, marked) in [(1, true), (0, false)] {
        let popover = open_tab(&app, PaneId::Left, tab, false);
        let swatch = visible_button(&popover, "Set blue tag").unwrap();
        assert_eq!(swatch.has_css_class("tag-swatch-active"), marked);
        if marked {
            snapshot(&app, &popover, "tab-folder-tagged");
        }
    }
    assert!(app.model().folder_action_target.is_none());

    let provider =
        super::super::clipboard::provider(&[VPath::from(document.as_path())], false).unwrap();
    app.widget()
        .clipboard()
        .set_content(Some(&provider))
        .unwrap();
    let popover = open_tab(&app, PaneId::Left, 1, false);
    let paste = visible_button(&popover, "Paste into folder").unwrap();
    wait_until(|| paste.is_sensitive());
    paste.emit_clicked();
    wait_until(|| folder.join("keep.txt").is_file() && app.model().active_operations == 0);
    assert!(!other.join("keep.txt").exists());

    let popover = open_tab(&app, PaneId::Left, 1, false);
    visible_button(&popover, "Rename…").unwrap().emit_clicked();
    wait_until(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    assert_eq!(
        find::<gtk::Entry>(dialog.upcast_ref()).unwrap().text(),
        "Inactive tab folder"
    );
    dialog.close();
    wait_until(|| app.widget().visible_dialog().is_none());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode() & 0o7777;
        let popover = open_tab(&app, PaneId::Left, 1, false);
        find::<gtk::SearchEntry>(popover.upcast_ref())
            .unwrap()
            .set_text("permissions");
        visible_button(&popover, "Permissions…")
            .unwrap()
            .emit_clicked();
        wait_until(|| app.widget().visible_dialog().is_some());
        let dialog = app.widget().visible_dialog().unwrap();
        assert_eq!(
            find::<gtk::Entry>(dialog.upcast_ref()).unwrap().text(),
            format!("{mode:04o}")
        );
        dialog.close();
        wait_until(|| app.widget().visible_dialog().is_none());
    }

    let popover = open_tab(&app, PaneId::Left, 1, false);
    find::<gtk::SearchEntry>(popover.upcast_ref())
        .unwrap()
        .set_text("quick look");
    visible_button(&popover, "Quick Look")
        .unwrap()
        .emit_clicked();
    wait_until(|| {
        app.model().quick_look_open
            && app.model().preview_state.path.as_ref() == Some(&VPath::from(folder.as_path()))
    });
    app.emit(AppMsg::ToggleQuickLook);
    wait_until(|| !app.model().quick_look_open && app.widget().visible_dialog().is_none());

    let popover = open_tab(&app, PaneId::Left, 1, false);
    find::<gtk::SearchEntry>(popover.upcast_ref())
        .unwrap()
        .set_text("create archive");
    visible_button(&popover, "Create archive…")
        .unwrap()
        .emit_clicked();
    wait_until(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    find::<gtk::Entry>(dialog.upcast_ref())
        .unwrap()
        .set_text("Tab archive");
    app.emit(AppMsg::ActivatePane(PaneId::Right));
    wait_until(|| app.model().active_pane == PaneId::Right);
    dialog_response(&dialog, "Create").emit_clicked();
    let archive_path = fixture.path().join("Tab archive.zip");
    wait_until(|| archive_path.is_file() && app.model().active_operations == 0);
    let mut archive = zip::ZipArchive::new(std::fs::File::open(archive_path).unwrap()).unwrap();
    assert!(archive.by_name("Inactive tab folder/keep.txt").is_ok());
    assert!(archive.by_name("keep.txt").is_err());

    let popover = open_tab(&app, PaneId::Right, 0, false);
    find::<gtk::SearchEntry>(popover.upcast_ref())
        .unwrap()
        .set_text("copy path");
    visible_button(&popover, "Copy path")
        .unwrap()
        .emit_clicked();
    wait_until(|| {
        glib::MainContext::default()
            .block_on(app.widget().clipboard().read_text_future())
            .ok()
            .flatten()
            .as_deref()
            == other.to_str()
    });

    let popover = open_tab(&app, PaneId::Left, 1, false);
    visible_button(&popover, "Open in new tab")
        .unwrap()
        .emit_clicked();
    wait_until(|| {
        app.model().pane(PaneId::Left).tabs.len() == 3 && !app.model().pane(PaneId::Left).loading
    });
    assert_eq!(
        app.model().pane(PaneId::Left).active().path,
        VPath::from(folder.as_path())
    );
    app.emit(AppMsg::CloseTabAt(PaneId::Left, 2));
    app.emit(AppMsg::SelectTab(PaneId::Left, 0));
    wait_until(|| {
        app.model().pane(PaneId::Left).active_tab == 0 && !app.model().pane(PaneId::Left).loading
    });

    let popover = open_tab(&app, PaneId::Left, 1, false);
    find::<gtk::SearchEntry>(popover.upcast_ref())
        .unwrap()
        .set_text("delete permanently");
    visible_button(&popover, "Delete permanently…")
        .unwrap()
        .emit_clicked();
    wait_until(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    app.emit(AppMsg::ActivatePane(PaneId::Right));
    wait_until(|| app.model().active_pane == PaneId::Right);
    dialog_response(&dialog, "Delete").emit_clicked();
    wait_until(|| !folder.exists() && app.model().active_operations == 0);
    assert!(document.is_file());
    assert!(other.join("also-keep.txt").is_file());
    assert!(app.model().folder_action_target.is_none());

    // Remote Trash uses the same permanent-delete review, with an explanation.
    // Exercise it on disposable files, never a user's connected server.
    let remote_folder = fixture.path().join("remote folder");
    let remote_file = fixture.path().join("remote file.txt");
    std::fs::create_dir_all(remote_folder.join("nested")).unwrap();
    std::fs::write(remote_folder.join("nested/child.txt"), "child").unwrap();
    std::fs::write(&remote_file, "file").unwrap();
    let sources = vec![
        VPath::from(remote_folder.as_path()),
        VPath::from(remote_file.as_path()),
    ];
    wait_until(|| app.widget().visible_dialog().is_none());
    for confirm in [false, true] {
        show_permanent_delete_dialog(PaneId::Left, sources.clone(), true, app.sender().clone());
        wait_until(|| app.widget().visible_dialog().is_some());
        let dialog = app.widget().visible_dialog().unwrap();
        // The warning, prompt and reviewed paths are separate visible labels.
        let mut labels = Vec::new();
        visible_labels(dialog.upcast_ref(), &mut labels);
        for expected in [
            "Delete 2 items permanently?",
            "Trash isn’t available here, so you can’t undo this.",
        ] {
            assert!(labels.iter().any(|text| text == expected), "{labels:?}");
        }
        assert!(labels.contains(&remote_folder.display().to_string()));
        assert!(labels.contains(&remote_file.display().to_string()));
        assert_eq!(
            dialog.default_widget().unwrap(),
            dialog_response(&dialog, "Cancel").upcast::<gtk::Widget>()
        );
        assert!(remote_folder.join("nested/child.txt").is_file());
        assert!(remote_file.is_file());
        assert_eq!(app.model().active_operations, 0);

        // Changing the active pane/target while reviewing must not replace the
        // captured selection. Cancelling must leave both reviewed items intact.
        app.emit(AppMsg::ContextTarget(
            PaneId::Right,
            Some((VPath::from(other.join("also-keep.txt")), EntryKind::File)),
        ));
        wait_until(|| app.model().active_pane == PaneId::Right);
        dialog_response(&dialog, if confirm { "Delete" } else { "Cancel" }).emit_clicked();
        wait_until(|| app.widget().visible_dialog().is_none());
        if confirm {
            wait_until(|| {
                !remote_folder.exists()
                    && !remote_file.exists()
                    && app.model().active_operations == 0
            });
        } else {
            assert!(remote_folder.join("nested/child.txt").is_file());
            assert!(remote_file.is_file());
            assert_eq!(app.model().active_operations, 0);
        }
    }
    assert!(document.is_file());
    assert!(other.join("also-keep.txt").is_file());
    assert!(app.model().operations.values().all(|op| op.error.is_none()));
    app.widget().close();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_open_in_terminal_inspector_duplicates_and_trash_use_the_clicked_folder() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let current = fixture.path().join("current");
    let row = current.join("row folder");
    let tab = fixture.path().join("tab folder");
    let other = fixture.path().join("other pane");
    let trash = crate::features::trash::ensure_trash_files_dir().unwrap();
    // Restoring renames, so the original place shares the Trash's file system.
    let restored = trash.as_path().with_file_name("restored folder");
    let trashed = trash.as_path().join("trashed folder");
    for folder in [&row, &tab, &other, &trashed] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(
        trash
            .as_path()
            .with_file_name("info")
            .join("trashed folder.trashinfo"),
        format!(
            "[Trash Info]\nPath={}\nDeletionDate=2026-01-01T00:00:00\n",
            restored.display().to_string().replace(' ', "%20")
        ),
    )
    .unwrap();
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions::default(),
            session_worker,
            session: Some(SessionState {
                left: PaneSession {
                    tabs: [&current, &tab, &trashed]
                        .map(|folder| folder.display().to_string())
                        .to_vec(),
                    ..PaneSession::default()
                },
                right: PaneSession {
                    tabs: vec![other.display().to_string()],
                    ..PaneSession::default()
                },
                sidebar_visible: false,
                preview_visible: false,
                window_width: 1100,
                window_height: 800,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    wait_until(|| !app.model().panes.iter().any(|pane| pane.loading));

    // Each choice opens another terminal, whether the panel is hidden or already
    // shows a terminal in a different folder.
    let mut expected: Vec<String> = Vec::new();
    let mut choose = |popover: gtk::Popover, folder: &std::path::Path| {
        visible_button(&popover, "Open in terminal")
            .unwrap()
            .emit_clicked();
        expected.push(folder.display().to_string());
        wait_until(|| {
            let model = app.model();
            model.terminal_tabs.len() == expected.len()
                && model.terminal_tabs.iter().all(|tab| !tab.starting)
        });
        // Typing goes to the new terminal once the menu is gone.
        wait_until(|| popover.parent().is_none() && app.widgets().terminal.surface.is_mapped());
        wait_until(|| app.widgets().terminal.surface.is_focus());
        let model = app.model();
        let opened: Vec<_> = model.terminal_tabs.iter().map(|tab| &tab.cwd).collect();
        assert_eq!(opened, expected.iter().collect::<Vec<_>>());
        assert_eq!(
            model.active_terminal,
            model.terminal_tabs.last().map(|tab| tab.id)
        );
        assert!(model.terminal_visible);
        assert!(model.terminal_tabs.iter().all(|tab| !tab.exited));
        assert_eq!(model.pane(PaneId::Left).active_tab, 0);
        assert!(model.folder_action_target.is_none());
    };
    choose(open_tab(&app, PaneId::Left, 1, false), &tab);
    choose(open_tab(&app, PaneId::Left, 0, true), &current);
    choose(open_tab(&app, PaneId::Right, 0, false), &other);
    let folder = (VPath::from(row.as_path()), EntryKind::Directory);
    choose(open(&app, Some(&folder)), &row);
    // The row stays under the cursor, but empty space means the current folder.
    choose(open(&app, None), &current);
    app.emit(AppMsg::ToggleTerminal);
    wait_until(|| !app.model().terminal_visible);
    choose(open_tab(&app, PaneId::Left, 1, false), &tab);
    snapshot(
        &app,
        &open_tab(&app, PaneId::Left, 1, false),
        "tab-terminal",
    );
    app.emit(AppMsg::CloseAllTerminals);

    let popover = open_tab(&app, PaneId::Left, 1, false);
    find::<gtk::SearchEntry>(popover.upcast_ref())
        .unwrap()
        .set_text("inspector");
    visible_button(&popover, "Inspector")
        .unwrap()
        .emit_clicked();
    wait_until(|| {
        app.model().preview_visible
            && app.model().preview_state.path.as_ref() == Some(&VPath::from(tab.as_path()))
    });

    // The duplicate search starts in the clicked tab, otherwise in the active folder.
    for (from_tab, folder) in [(true, &tab), (false, &current)] {
        if from_tab {
            let popover = open_tab(&app, PaneId::Left, 1, false);
            find::<gtk::SearchEntry>(popover.upcast_ref())
                .unwrap()
                .set_text("duplicate");
            visible_button(&popover, "Find duplicate files…")
                .unwrap()
                .emit_clicked();
        } else {
            app.emit(AppMsg::ExecuteCommand(CommandId::FindDuplicates));
        }
        wait_until(|| app.widget().visible_dialog().is_some());
        let dialog = app.widget().visible_dialog().unwrap();
        assert_eq!(
            find::<gtk::Entry>(dialog.upcast_ref()).unwrap().text(),
            folder.display().to_string()
        );
        dialog.close();
        wait_until(|| app.widget().visible_dialog().is_none());
    }

    let popover = open_tab(&app, PaneId::Left, 2, false);
    visible_button(&popover, "Empty Trash…")
        .unwrap()
        .emit_clicked();
    wait_until(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    let mut labels = Vec::new();
    visible_labels(dialog.upcast_ref(), &mut labels);
    assert!(
        labels.iter().any(|text| text == "Empty Trash?"),
        "{labels:?}"
    );
    dialog.close();
    wait_until(|| app.widget().visible_dialog().is_none());
    assert!(trashed.is_dir());

    // Only the clicked folder is restored, never the pane's own selection.
    let popover = open_tab(&app, PaneId::Left, 2, false);
    visible_button(&popover, "Restore from Trash")
        .unwrap()
        .emit_clicked();
    wait_until(|| restored.is_dir() && !trashed.exists());
    assert!(row.is_dir());
    app.widget().destroy();
}

fn visible_labels(widget: &gtk::Widget, labels: &mut Vec<String>) {
    if !widget.is_visible() {
        return;
    }
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        labels.push(label.text().to_string());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        visible_labels(&widget, labels);
    }
}

fn dialog_response(dialog: &adw::Dialog, label: &str) -> gtk::Button {
    fn visit(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && button.label().as_deref() == Some(label)
        {
            return Some(button.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if let Some(button) = visit(&widget, label) {
                return Some(button);
            }
        }
        None
    }
    visit(dialog.upcast_ref(), label).unwrap()
}

fn open_tab(
    app: &relm4::Controller<AppModel>,
    pane: PaneId,
    tab: usize,
    keyboard: bool,
) -> gtk::Popover {
    let parent = app.widgets().panes[pane.index()].root.clone();
    let mut pill = app.widgets().panes[pane.index()]
        .tab_bar
        .first_child()
        .unwrap();
    for _ in 0..tab {
        pill = pill.next_sibling().unwrap();
    }
    wait_until(|| pill.width() > 0);
    let controllers = pill.observe_controllers();
    for index in 0..controllers.n_items() {
        let controller = controllers.item(index).unwrap();
        if keyboard {
            if let Some(keys) = controller.downcast_ref::<gtk::EventControllerKey>() {
                assert!(keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[&gdk::Key::F10, &0_u32, &gdk::ModifierType::SHIFT_MASK]
                ));
            }
        } else if let Some(gesture) = controller.downcast_ref::<gtk::GestureClick>()
            && gesture.button() == 3
        {
            gesture.emit_by_name::<()>("pressed", &[&1_i32, &12.0_f64, &12.0_f64]);
        }
    }
    let popover = parent.last_child().and_downcast::<gtk::Popover>().unwrap();
    assert!(popover.has_css_class("file-context-menu"));
    wait_until(|| popover.is_mapped());
    popover
}

fn open(app: &relm4::Controller<AppModel>, target: Option<&(VPath, EntryKind)>) -> gtk::Popover {
    let view = app.widgets().panes[0].column_view.clone();
    wait_until(|| view.height() > 0);
    let mut y = None;
    wait_until(|| {
        y = (10..view.height())
            .find(|y| context_target_at(view.upcast_ref(), 60.0, f64::from(*y)).as_ref() == target);
        y.is_some()
    });
    let y = y.unwrap();
    let controllers = view.observe_controllers();
    for index in 0..controllers.n_items() {
        if let Some(gesture) = controllers.item(index).and_downcast::<gtk::GestureClick>()
            && gesture.button() == 3
        {
            gesture.emit_by_name::<()>("pressed", &[&1_i32, &60.0_f64, &f64::from(y)]);
        }
    }
    let mut child = view.first_child();
    let popover = loop {
        let widget = child.expect("opened context menu");
        child = widget.next_sibling();
        if let Ok(popover) = widget.downcast::<gtk::Popover>() {
            break popover;
        }
    };
    wait_until(|| popover.is_mapped());
    popover
}

fn find<T: IsA<gtk::Widget> + glib::object::IsClass>(widget: &gtk::Widget) -> Option<T> {
    if let Ok(found) = widget.clone().downcast::<T>() {
        return Some(found);
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(found) = find(&widget) {
            return Some(found);
        }
    }
    None
}

fn with_class(widget: &gtk::Widget, class: &str, found: &mut Vec<gtk::Widget>) {
    if widget.has_css_class(class) {
        found.push(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        with_class(&widget, class, found);
    }
}

fn button(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
    let mut buttons = Vec::new();
    with_class(widget, "flat", &mut buttons);
    buttons
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some(label))
}

fn labelled(widget: &gtk::Widget, class: &str) -> Option<gtk::Label> {
    if let Some(label) = widget.downcast_ref::<gtk::Label>()
        && label.has_css_class(class)
    {
        return Some(label.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(found) = labelled(&widget, class) {
            return Some(found);
        }
    }
    None
}

fn button_label(button: &gtk::Button) -> Option<String> {
    find::<gtk::Label>(button.upcast_ref())
        .map(|label| label.text().to_string())
        .or_else(|| button.tooltip_text().map(|text| text.to_string()))
}

fn visible_button(popover: &gtk::Popover, label: &str) -> Option<gtk::Button> {
    fn visit(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if !widget.is_visible() {
            return None;
        }
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && (button_label(button).as_deref() == Some(label)
                || (button.has_css_class("context-quick-action")
                    && button.widget_name().as_str() == label))
        {
            return Some(button.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            if let Some(found) = visit(&widget, label) {
                return Some(found);
            }
        }
        None
    }
    visit(popover.upcast_ref(), label)
}

fn focused_label(app: &relm4::Controller<AppModel>) -> Option<String> {
    gtk::prelude::GtkWindowExt::focus(app.widget())
        .and_downcast::<gtk::Button>()
        .and_then(|button| button_label(&button))
}

fn key(app: &relm4::Controller<AppModel>, popover: &gtk::Popover, key: gdk::Key) {
    // Exercise window capture first: it must leave menu keys to the popover.
    for widget in [
        app.widget().upcast_ref::<gtk::Widget>(),
        popover.upcast_ref(),
    ] {
        let controllers = widget.observe_controllers();
        for index in 0..controllers.n_items() {
            if let Some(controller) = controllers
                .item(index)
                .and_downcast::<gtk::EventControllerKey>()
            {
                let stopped = controller.emit_by_name::<bool>(
                    "key-pressed",
                    &[&key, &0_u32, &gdk::ModifierType::empty()],
                );
                if stopped {
                    assert_eq!(
                        widget,
                        popover.upcast_ref::<gtk::Widget>(),
                        "Window shortcut consumed a context-menu key"
                    );
                    return;
                }
            }
        }
    }
}

#[track_caller]
fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    let context = glib::MainContext::default();
    while crate::app::ux_tests::dialog_opening() || !condition() {
        assert!(
            Instant::now() < deadline,
            "context-menu condition timed out"
        );
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn snapshot_dialog(dialog: &adw::Dialog, name: &str) {
    let deadline = Instant::now() + Duration::from_millis(160);
    let context = glib::MainContext::default();
    while Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
    let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") else {
        return;
    };
    let window = dialog.root().and_downcast::<gtk::Window>().unwrap();
    let child = gtk::prelude::GtkWindowExt::child(&window).unwrap();
    let node = crate::app::ux_tests::snapshot_node(&child);
    window
        .renderer()
        .unwrap()
        .render_texture(node, None)
        .save_to_png(
            std::path::Path::new(&directory)
                .join("snapshots")
                .join(format!("{name}.png")),
        )
        .unwrap();
}

fn snapshot(app: &relm4::Controller<AppModel>, popover: &gtk::Popover, name: &str) {
    let deadline = Instant::now() + Duration::from_millis(160);
    let context = glib::MainContext::default();
    while Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        popover.width() <= 410,
        "Menu must not expand around long names or shortcuts: {}px",
        popover.width()
    );
    assert!(
        popover.height() <= app.widget().height(),
        "Menu height {} must fit the {}px window",
        popover.height(),
        app.widget().height()
    );
    let directory = std::env::var_os("COMMANDER_CONTEXT_SNAPSHOT_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("COMMANDER_TEST_ARTIFACTS")
                .map(|path| std::path::PathBuf::from(path).join("snapshots"))
        });
    let Some(directory) = directory else {
        return;
    };
    let child = popover.first_child().unwrap();
    let node = crate::app::ux_tests::snapshot_node(&child);
    popover
        .renderer()
        .unwrap()
        .render_texture(&node, None)
        .save_to_png(std::path::Path::new(&directory).join(format!("{name}.png")))
        .unwrap();
}

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_context_target_preserves_native_bytes_and_updates_recycled_rows() {
    use std::os::unix::ffi::OsStringExt;
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    let window = gtk::Window::new();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.append(&gtk::Label::new(Some("file")));
    window.set_child(Some(&row));
    window.set_default_size(200, 100);
    window.present();
    wait_until(|| row.width() > 0 && row.is_mapped());
    for (bytes, kind) in [
        (b"/tmp/file-\xff".as_slice(), EntryKind::File),
        (b"/tmp/file-\xfe", EntryKind::Directory),
        (b"/tmp/plain", EntryKind::Symlink),
    ] {
        let path = VPath::from(std::path::PathBuf::from(OsString::from_vec(bytes.to_vec())));
        pane_view::set_context_target_metadata(&row, &path, kind);
        assert_eq!(
            context_target_at(row.upcast_ref(), 10.0, 10.0),
            Some((path.clone(), kind))
        );
        assert_eq!(
            row.tooltip_text().as_deref(),
            Some(path.to_string().as_str())
        );
    }
    window.close();
}
