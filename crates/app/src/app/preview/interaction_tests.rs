use super::*;
use crate::app::ux_tests::{launch, wait};
use relm4::ComponentController;

type App = relm4::Controller<AppModel>;

fn showing(app: &App, name: &str) -> bool {
    app.model()
        .preview_state
        .content
        .as_ref()
        .is_some_and(|p| p.path.file_name() == Some(OsStr::new(name)))
}

fn press(app: &App, key: gdk::Key) {
    let controllers = app.widgets().quick_look.dialog.observe_controllers();
    assert!(
        (0..controllers.n_items()).any(|i| {
            controllers
                .item(i)
                .and_downcast::<gtk::EventControllerKey>()
                .is_some_and(|keys| {
                    keys.emit_by_name::<bool>(
                        "key-pressed",
                        &[&key, &0_u32, &gdk::ModifierType::empty()],
                    )
                })
        }),
        "Quick Look did not handle {key:?}"
    );
}

fn action(app: &App, label: &str) -> gtk::Button {
    let mut child = app.widgets().preview.actions.root.first_child();
    while let Some(widget) = child {
        if widget.tooltip_text().as_deref() == Some(label) {
            return widget.downcast().unwrap();
        }
        child = widget.next_sibling();
    }
    panic!("missing inspector action {label}");
}

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_inspector_follows_cursor_and_quick_look_reviews_only_marks() {
    let fixture = tempfile::tempdir().unwrap();
    let names = ["April.txt", "August.txt", "December.txt", "June.txt"];
    for name in names {
        std::fs::write(fixture.path().join(name), "Monthly report\n").unwrap();
    }
    let app = launch(fixture.path());
    app.widget().set_default_size(1200, 820);
    if app.model().dual_pane {
        app.emit(AppMsg::ToggleDualPane);
    }
    app.emit(AppMsg::TogglePreview);
    for mode in [
        PaneViewMode::List,
        PaneViewMode::Grid,
        PaneViewMode::Columns,
    ] {
        eprintln!("checking {mode:?}");
        app.emit(AppMsg::SetViewMode(mode));
        wait(|| app.model().panes[0].view_mode == mode && !app.model().panes[0].loading);
        app.emit(AppMsg::ClearSelectionActive);
        app.emit(AppMsg::MoveCursorTo(CursorTarget::First, false));
        wait(|| showing(&app, names[0]) && !app.model().panes[0].selection.is_marked());
        let stale = app.model().preview_state.generation;
        app.emit(AppMsg::ToggleCursor);
        wait(|| showing(&app, names[1]));
        assert!(!app.model().preview_state.in_selection);
        assert!(app.widgets().preview.meta.label().starts_with("Plain text"));
        assert!(app.widgets().preview.meta.label().contains("Not marked"));
        let targets = [0, 2].map(|i| VPath::from(fixture.path().join(names[i])));
        assert_eq!(app.model().operation_sources(PaneId::Left), &targets[..1]);
        app.emit(AppMsg::MoveCursor(1, false));
        app.emit(AppMsg::ToggleCursor);
        wait(|| showing(&app, names[3]) && app.model().panes[0].selection_size.result.is_some());
        let generation = app.model().panes[0].selection_size.generation;
        assert_eq!(app.model().operation_sources(PaneId::Left), targets);
        assert_eq!(app.widgets().preview.marked_kinds.label(), "2 files");
        assert!(
            app.widgets()
                .preview
                .marked_total
                .label()
                .contains(&app.model().panes[0].selection_size_label())
        );
        if mode == PaneViewMode::List {
            miller_tests::snapshot(app.widget(), "inspector-marks");
            app.emit(AppMsg::PreviewAction(stale, Action::Properties));
            action(&app, "Copy path").emit_clicked();
            wait(|| gdk::Display::default().unwrap().clipboard().is_local());
            let text = glib::MainContext::default()
                .block_on(
                    gdk::Display::default()
                        .unwrap()
                        .clipboard()
                        .read_text_future(),
                )
                .unwrap()
                .unwrap();
            assert_eq!(text, fixture.path().join(names[3]).to_str().unwrap());
            assert!(app.widget().visible_dialog().is_none());
            action(&app, "Properties").emit_clicked();
            wait(|| app.widget().visible_dialog().is_some());
            let dialog = app.widget().visible_dialog().unwrap();
            assert!(ux_tests::button(&dialog, "Copy Path").is_some());
            miller_tests::snapshot(app.widget(), "inspector-properties");
            dialog.close();
            wait(|| app.widget().visible_dialog().is_none());
        }
        app.widgets().preview.general_section.set_expanded(false);
        app.emit(AppMsg::ToggleQuickLook);
        wait(|| showing(&app, names[0]) && app.model().quick_look_open);
        assert_eq!(app.widgets().quick_look.position.label(), "1 of 2 marked");
        assert!(!app.widgets().preview.general_section.is_expanded());
        press(&app, gdk::Key::Left);
        wait(|| showing(&app, names[2]));
        assert_eq!(app.widgets().quick_look.position.label(), "2 of 2 marked");
        if mode == PaneViewMode::List {
            miller_tests::snapshot(app.widget(), "quick-look-marks");
        }
        app.widgets().quick_look.next.emit_clicked();
        wait(|| showing(&app, names[0]));
        press(&app, gdk::Key::End);
        wait(|| showing(&app, names[2]));
        press(&app, gdk::Key::Home);
        wait(|| showing(&app, names[0]));
        assert_eq!(app.model().panes[0].selection_size.generation, generation);
        assert_eq!(app.model().operation_sources(PaneId::Left), targets);
        press(&app, gdk::Key::space);
        wait(|| !app.model().quick_look_open && app.widget().visible_dialog().is_none());
        app.emit(AppMsg::ClearSelectionActive);
        wait(|| !app.model().panes[0].selection.is_marked());
        app.emit(AppMsg::ToggleQuickLook);
        wait(|| app.model().quick_look_open);
        assert!(!app.widgets().quick_look.previous.is_sensitive());
        press(&app, gdk::Key::Right);
        wait(|| showing(&app, names[1]));
        assert_eq!(app.widgets().quick_look.position.label(), "2 of 4");
        if mode == PaneViewMode::Columns {
            assert!(app.widgets().quick_look.edit_button.is_visible());
            app.widgets().quick_look.edit_button.emit_clicked();
            wait(|| {
                app.widget()
                    .visible_dialog()
                    .is_some_and(|d| d.title().contains(names[1]))
            });
            assert!(!app.model().quick_look_open);
            app.widget().visible_dialog().unwrap().close();
        } else {
            app.emit(AppMsg::ToggleQuickLook);
        }
        wait(|| app.widget().visible_dialog().is_none());
    }
}

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_inspector_uses_footer_measurement_for_selected_folders() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path().join("Reports");
    std::fs::create_dir_all(dir.join("nested")).unwrap();
    std::fs::write(dir.join("nested/.hidden"), b"123456").unwrap();
    std::fs::write(fixture.path().join("other.txt"), b"1234").unwrap();
    let app = launch(fixture.path());
    app.emit(AppMsg::MoveCursorTo(CursorTarget::First, false));
    app.emit(AppMsg::SelectAllActive);
    app.emit(AppMsg::TogglePreview);
    wait(|| showing(&app, "Reports") && app.model().panes[0].selection_size.result.is_some());
    let generation = app.model().panes[0].selection_size.generation;
    assert!(app.model().preview_state.in_selection);
    assert!(!app.model().folder_measure.loading && app.model().folder_measure.result.is_none());
    assert_eq!(
        app.widgets().preview.marked_kinds.label(),
        "1 file · 1 folder"
    );
    assert_eq!(
        app.widgets().preview.size_value.label(),
        format!("{} · 2 items", format_size(6, EntryKind::File))
    );
    assert_eq!(
        app.model().panes[0].selection_size_label(),
        format_size(10, EntryKind::File)
    );
    app.emit(AppMsg::MoveCursor(1, false));
    wait(|| showing(&app, "other.txt"));
    app.emit(AppMsg::MoveCursor(-1, false));
    wait(|| showing(&app, "Reports"));
    assert_eq!(app.model().panes[0].selection_size.generation, generation);
    assert!(!app.model().folder_measure.loading && app.model().folder_measure.result.is_none());
    miller_tests::snapshot(app.widget(), "inspector-folder");
    app.emit(AppMsg::ClearLayered);
    wait(|| app.model().panes[0].selection.is_empty());
    assert!(!app.model().preview_state.in_selection);
    assert!(!app.widgets().preview.marked.is_visible());
    assert_eq!(app.widgets().preview.size_value.label(), "6 B · 2 items");

    // A folder menu can preview another tab while the active file pane
    // remains on Reports. Browsing and opening must not target its rows.
    let target = context_menu::TabFolderTarget {
        pane: PaneId::Left,
        path: VPath::from(dir.join("nested")),
    };
    for open in [false, true] {
        app.emit(target.message(AppMsg::ToggleQuickLook));
        wait(|| app.model().quick_look_open && showing(&app, "nested"));
        assert!(!app.widgets().quick_look.navigation.is_visible());
        press(&app, gdk::Key::Right);
        if open {
            press(&app, gdk::Key::Return);
            wait(|| {
                !app.model().quick_look_open
                    && app.model().panes[0].current_directory() == &target.path
            });
        } else {
            press(&app, gdk::Key::space);
            wait(|| app.widget().visible_dialog().is_none() && showing(&app, "Reports"));
        }
    }
}

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_inspector_and_quick_look_recover_from_errors_and_unsupported_files() {
    let fixture = tempfile::tempdir().unwrap();
    std::fs::write(fixture.path().join("a.svg"), b"<broken").unwrap();
    std::fs::write(fixture.path().join("b.bin"), b"\0\x01").unwrap();
    std::fs::write(fixture.path().join("c.txt"), b"hello").unwrap();
    let app = launch(fixture.path());
    app.emit(AppMsg::TogglePreview);
    app.emit(AppMsg::ToggleQuickLook);
    wait(|| app.model().preview_state.error.is_some() && app.model().quick_look_open);
    assert!(app.widgets().preview.feedback.retry.is_visible());
    let generation = app.model().preview_state.generation;
    app.widgets().quick_look.feedback.retry.emit_clicked();
    wait(|| {
        app.model().preview_state.generation != generation
            && app.model().preview_state.error.is_some()
    });
    miller_tests::snapshot(app.widget(), "quick-look-error");
    app.widgets().quick_look.next.emit_clicked();
    wait(|| showing(&app, "b.bin"));
    assert!(!app.widgets().preview.feedback.retry.is_visible());
    assert!(!action(&app, "Quick Edit").is_visible());
    assert!(action(&app, "Open with…").is_visible());
    assert_eq!(
        app.widgets()
            .quick_look
            .stack
            .visible_child_name()
            .as_deref(),
        Some("status")
    );
    miller_tests::snapshot(app.widget(), "quick-look-unsupported");
    app.widgets().quick_look.next.emit_clicked();
    wait(|| showing(&app, "c.txt"));
    assert_eq!(
        app.widgets()
            .quick_look
            .stack
            .visible_child_name()
            .as_deref(),
        Some("text")
    );
    assert!(action(&app, "Quick Edit").is_visible());
}
