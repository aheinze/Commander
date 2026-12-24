use super::*;
use relm4::ComponentController;

type App = relm4::Controller<AppModel>;

fn settle() {
    let until = Instant::now() + Duration::from_millis(100);
    while Instant::now() < until {
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(2));
    }
}

fn command(app: &App, command: CommandId) {
    app.emit(AppMsg::ExecuteCommand(command));
    settle();
}

fn model(app: &App) -> ListingListModel {
    let widgets = app.widgets();
    if app.model().pane(PaneId::Left).view_mode == PaneViewMode::Columns {
        widgets.panes[0].miller_columns[0].model.clone().unwrap()
    } else {
        widgets.panes[0].model.clone()
    }
}

fn cursor(app: &App) -> u32 {
    let state = app.model();
    let pane = state.pane(PaneId::Left);
    if pane.view_mode == PaneViewMode::Columns {
        pane.miller_columns[0].selected_row.unwrap()
    } else {
        pane.cursor_row
    }
}

fn path(app: &App, row: u32) -> VPath {
    let listing = model(app).listing().unwrap();
    listing
        .parent()
        .join_name(listing.row(row as usize).unwrap().name())
}

fn click(app: &App, row: u32, modify: bool, extend: bool) {
    {
        let widgets = app.widgets();
        let pane = &widgets.panes[0];
        match app.model().pane(PaneId::Left).view_mode {
            PaneViewMode::List => {
                pane.column_view
                    .scroll_to(row, None, gtk::ListScrollFlags::FOCUS, None)
            }
            PaneViewMode::Grid => pane
                .grid_view
                .scroll_to(row, gtk::ListScrollFlags::FOCUS, None),
            PaneViewMode::Columns => pane.miller_columns[0].view.as_ref().unwrap().scroll_to(
                row,
                gtk::ListScrollFlags::FOCUS,
                None,
            ),
        }
    }
    settle();
    // Exercise GTK's real click/range action, not a synthetic app selection.
    gtk::prelude::GtkWindowExt::focus(app.widget())
        .unwrap()
        .activate_action("listitem.select", Some(&(modify, extend).to_variant()))
        .unwrap();
    settle();
}

#[track_caller]
fn assert_selection(app: &App, rows: &[u32], marked: bool) {
    let expected: Vec<_> = rows.iter().map(|&row| path(app, row)).collect();
    let state = app.model();
    let pane = state.pane(PaneId::Left);
    assert_eq!(
        pane.selection.len(),
        rows.len(),
        "{:?}: selection size",
        pane.view_mode
    );
    assert_eq!(
        pane.selection.is_marked(),
        marked,
        "{:?}: marking intent",
        pane.view_mode
    );
    assert_eq!(
        state.operation_sources(PaneId::Left),
        expected,
        "{:?}: operation targets",
        pane.view_mode
    );
    assert_eq!(
        app.widgets().panes[0].root.has_css_class("pane-marked"),
        marked
    );
    let selection = model(app).selection();
    assert_eq!(selection.size(), rows.len() as u64, "GTK selection size");
    for &row in rows {
        assert!(selection.contains(row), "GTK must highlight row {row}");
    }
}

#[track_caller]
fn assert_follows(app: &App) {
    let row = cursor(app);
    assert_selection(app, &[row], false);
    assert_eq!(app.model().focused_path(PaneId::Left), Some(path(app, row)));
    let focus = gtk::prelude::GtkWindowExt::focus(app.widget()).unwrap();
    let name = format!(
        "commander-context:{}",
        gio::File::for_path(path(app, row).as_path()).uri()
    );
    assert!(
        contains_widget(&focus, &name),
        "{:?}: GTK focus {focus:?} must be on selected file {name}",
        app.model().pane(PaneId::Left).view_mode
    );
}

fn contains_widget(widget: &gtk::Widget, name: &str) -> bool {
    if widget.widget_name() == name {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if contains_widget(&widget, name) {
            return true;
        }
    }
    false
}

fn snapshot(app: &App, name: &str) {
    // Let the previous row's focus transition fade before capturing the result.
    settle();
    settle();
    let directory = std::path::PathBuf::from(std::env::var_os("COMMANDER_TEST_ARTIFACTS").unwrap());
    let child = gtk::prelude::GtkWindowExt::child(app.widget()).unwrap();
    let node = crate::app::ux_tests::snapshot_node(&child);
    app.widget()
        .renderer()
        .unwrap()
        .render_texture(node, None)
        .save_to_png(directory.join(format!("snapshots/{name}.png")))
        .unwrap();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_selection_follows_navigation_and_preserves_marks_in_all_views() {
    let fixture = tempfile::tempdir().unwrap();
    for index in 0..30 {
        std::fs::write(
            fixture.path().join(format!("file-{index:02}.txt")),
            b"selection fixture",
        )
        .unwrap();
    }
    for name in ["zebra.txt", "zoo.txt"] {
        std::fs::write(fixture.path().join(name), b"type-ahead fixture").unwrap();
    }
    let other = tempfile::tempdir().unwrap();
    let app = ux_tests::launch(fixture.path());
    for pane in &app.widgets().panes {
        assert!(!pane.column_view.enables_rubberband());
        assert!(!pane.grid_view.enables_rubberband());
    }
    // Navigation history is keyed by folder. Set up a tab at another folder
    // before marking files so the new-tab entry does not replace that history.
    app.emit(AppMsg::NewTab(PaneId::Left));
    ux_tests::wait(|| {
        app.model().pane(PaneId::Left).active_tab == 1 && !app.model().pane(PaneId::Left).loading
    });
    app.emit(AppMsg::Navigate(PaneId::Left, other.path().into()));
    ux_tests::wait(|| {
        app.model().pane(PaneId::Left).active().path == VPath::from(other.path())
            && !app.model().pane(PaneId::Left).loading
    });
    app.emit(AppMsg::SelectTab(PaneId::Left, 0));
    ux_tests::wait(|| {
        app.model().pane(PaneId::Left).active_tab == 0 && !app.model().pane(PaneId::Left).loading
    });
    if app.model().dual_pane {
        app.emit(AppMsg::ToggleDualPane);
        settle();
    }
    for mode in [
        PaneViewMode::List,
        PaneViewMode::Grid,
        PaneViewMode::Columns,
    ] {
        app.emit(AppMsg::SetViewMode(mode));
        ux_tests::wait(|| {
            app.model().pane(PaneId::Left).view_mode == mode
                && !app.model().pane(PaneId::Left).loading
        });
        settle();
        if mode == PaneViewMode::Columns {
            let widgets = app.widgets();
            let view = widgets.panes[0].miller_columns[0].view.as_ref().unwrap();
            assert!(!view.enables_rubberband());
        }
        click(&app, 2, false, false);
        assert_selection(&app, &[2], false);
        let step = if mode == PaneViewMode::Grid {
            app.model().pane(PaneId::Left).grid_columns
        } else {
            1
        };
        command(&app, CommandId::CursorDown);
        assert_eq!(cursor(&app), 2 + step);
        assert_follows(&app);
        snapshot(&app, &format!("selection-follows-{mode:?}"));
        for action in [
            CommandId::CursorUp,
            CommandId::CursorLast,
            CommandId::CursorFirst,
            CommandId::CursorPageDown,
            CommandId::CursorPageUp,
        ] {
            command(&app, action);
            assert_follows(&app);
        }
        if mode == PaneViewMode::Grid {
            command(&app, CommandId::CursorRight);
            assert_follows(&app);
            command(&app, CommandId::CursorLeft);
            assert_follows(&app);
        }
        click(&app, 0, false, false);
        app.emit(AppMsg::AppendFilter('z'));
        settle();
        assert!(cursor(&app) >= 30);
        assert_follows(&app);

        // Insert/Shift+Space marks the current item even when it already has
        // the ordinary single-selection highlight; returning to it keeps the mark.
        click(&app, 2, false, false);
        command(&app, CommandId::ToggleSelection);
        assert_selection(&app, &[2], true);
        app.emit(AppMsg::MoveCursor(-1, false));
        settle();
        assert_eq!(cursor(&app), 2);
        command(&app, CommandId::CursorDown);
        assert_selection(&app, &[2], true);

        // Ctrl-click reduction to one item is still an intentional batch mark.
        click(&app, 0, false, false);
        click(&app, 2, true, false);
        assert_selection(&app, &[0, 2], true);
        click(&app, 0, true, false);
        assert_selection(&app, &[2], true);
        command(&app, CommandId::CursorLast);
        assert_selection(&app, &[2], true);
        // A plain click on the already-marked item returns to ordinary selection.
        click(&app, 2, false, false);
        assert_selection(&app, &[2], false);
        command(&app, CommandId::CursorDown);
        assert_follows(&app);

        click(&app, 1, false, false);
        click(&app, 4, false, true);
        snapshot(&app, &format!("marked-rows-{mode:?}"));
        if mode == PaneViewMode::List {
            apply_appearance(AppearanceMode::Light);
            settle();
            snapshot(&app, "marked-rows-light");
            apply_appearance(AppearanceMode::Dark);
            settle();
        }
        assert_selection(&app, &[1, 2, 3, 4], true);
        command(&app, CommandId::CursorLast);
        assert_selection(&app, &[1, 2, 3, 4], true);
        click(&app, 2, false, false);
        app.emit(AppMsg::MoveCursor(1, true));
        settle();
        assert_selection(&app, &[2, 3], true);
        app.emit(AppMsg::MoveCursor(-1, true));
        settle();
        assert_selection(&app, &[2], true);
        command(&app, CommandId::CursorLast);
        assert_selection(&app, &[2], true);

        let generation = app.model().pane(PaneId::Left).generation;
        app.emit(AppMsg::Refresh(PaneId::Left));
        ux_tests::wait(|| {
            app.model().pane(PaneId::Left).generation > generation
                && !app.model().pane(PaneId::Left).loading
        });
        settle();
        assert_selection(&app, &[2], true);
        command(&app, CommandId::CursorFirst);
        assert_selection(&app, &[2], true);
        let tab = app.model().pane(PaneId::Left).active_tab;
        app.emit(AppMsg::SelectTab(PaneId::Left, 1));
        ux_tests::wait(|| {
            app.model().pane(PaneId::Left).active_tab != tab
                && !app.model().pane(PaneId::Left).loading
        });
        app.emit(AppMsg::SelectTab(PaneId::Left, tab));
        ux_tests::wait(|| {
            app.model().pane(PaneId::Left).active_tab == tab
                && !app.model().pane(PaneId::Left).loading
        });
        settle();
        assert_selection(&app, &[2], true);
        command(&app, CommandId::CursorLast);
        assert_selection(&app, &[2], true);
        snapshot(&app, &format!("marked-selection-{mode:?}"));
        command(&app, CommandId::ClearSelection);
        command(&app, CommandId::CursorFirst);
        assert_follows(&app);
    }
    // Switching layouts must keep the ordinary highlight and focus together.
    click(&app, 2, false, false);
    for mode in [
        PaneViewMode::Grid,
        PaneViewMode::List,
        PaneViewMode::Columns,
    ] {
        app.emit(AppMsg::SetViewMode(mode));
        ux_tests::wait(|| {
            app.model().pane(PaneId::Left).view_mode == mode
                && !app.model().pane(PaneId::Left).loading
        });
        settle();
        assert_eq!(cursor(&app), 2, "{mode:?}: view switch cursor");
        snapshot(&app, &format!("view-switch-{mode:?}"));
        assert_follows(&app);
    }
    command(&app, CommandId::ToggleSelection);
    for mode in [
        PaneViewMode::List,
        PaneViewMode::Grid,
        PaneViewMode::Columns,
    ] {
        app.emit(AppMsg::SetViewMode(mode));
        ux_tests::wait(|| {
            app.model().pane(PaneId::Left).view_mode == mode
                && !app.model().pane(PaneId::Left).loading
        });
        settle();
        command(&app, CommandId::CursorLast);
        assert_selection(&app, &[2], true);
    }
    app.widget().close();
}

fn descendant(
    widget: &gtk::Widget,
    matches: &impl Fn(&gtk::Widget) -> bool,
) -> Option<gtk::Widget> {
    if matches(widget) {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = descendant(&widget, matches) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn by_class(root: &impl IsA<gtk::Widget>, class: &str) -> gtk::Widget {
    descendant(root.as_ref(), &|widget| widget.has_css_class(class)).unwrap()
}

fn footer_action(root: &impl IsA<gtk::Widget>, name: &str) {
    let button = descendant(root.as_ref(), &|widget| {
        widget.is::<gtk::Button>()
            && widget.tooltip_text().as_deref() == Some(name)
            && widget.is_mapped()
    })
    .unwrap_or_else(|| panic!("Missing {name}"));
    button.downcast::<gtk::Button>().unwrap().emit_clicked();
    settle();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_file_pane_density_and_selection_review() {
    let fixture = tempfile::tempdir().unwrap();
    let long = "01 – Art & design <draft> for the November exhibition in Copenhagen.tar.gz";
    std::fs::write(fixture.path().join(long), b"archive").unwrap();
    for index in 2..=90 {
        std::fs::write(
            fixture
                .path()
                .join(format!("{index:02} – exhibition notes.txt")),
            b"test",
        )
        .unwrap();
    }
    let app = ux_tests::launch(fixture.path());
    app.widget().set_default_size(1440, 800);
    let root = app.widgets().panes[0].root.clone();
    let other = app.widgets().panes[1].root.clone();
    let menu = by_class(&root, "pane-summary")
        .downcast::<gtk::MenuButton>()
        .unwrap();
    let view_menu = app.widgets().topbar.view_menu.clone();
    let view_options = view_menu.popover().unwrap();
    let review = menu.popover().unwrap();
    let list = by_class(&review, "selection-items")
        .downcast::<gtk::ListView>()
        .unwrap();
    for (mode, class) in [
        (PaneViewMode::List, "file-name-cell"),
        (PaneViewMode::Grid, "file-card"),
        (PaneViewMode::Columns, "column-browser-row"),
    ] {
        app.emit(AppMsg::SetViewMode(mode));
        ux_tests::wait(|| app.model().pane(PaneId::Left).view_mode == mode);
        settle();
        let first = || {
            descendant(root.upcast_ref(), &|w| {
                w.is_mapped() && w.has_css_class(class)
            })
            .unwrap()
        };
        let label = descendant(&first(), &|w| {
            w.downcast_ref::<gtk::Label>()
                .is_some_and(|l| l.label() == long)
        })
        .unwrap()
        .downcast::<gtk::Label>()
        .unwrap();
        assert_eq!(label.ellipsize(), gtk::pango::EllipsizeMode::Middle);
        assert!(label.attributes().is_some());
        let row_height = || {
            first()
                .parent()
                .unwrap()
                .compute_bounds(&root)
                .unwrap()
                .height()
        };
        let comfortable = row_height();
        view_menu.popup();
        settle();
        app.widgets().topbar.density_buttons[1].emit_clicked();
        settle();
        assert!(app.model().compact_rows);
        assert!(root.has_css_class("compact-files") && other.has_css_class("compact-files"));
        if mode == PaneViewMode::List {
            miller_tests::snapshot_popover(app.widget(), &view_options, "pane-density");
        }
        view_menu.popdown();
        settle();
        app.widgets().panes[0].focus_files(app.model().pane(PaneId::Left));
        settle();
        let compact = row_height();
        assert!(
            compact < comfortable,
            "{mode:?} compact height {compact}, comfortable {comfortable}"
        );
        click(&app, 0, false, false);
        click(&app, 4, true, false);
        click(&app, 80, true, false);
        assert_selection(&app, &[0, 4, 80], true);
        footer_action(&root, "Next marked item");
        assert_eq!(cursor(&app), 0);
        footer_action(&root, "Previous marked item");
        assert_eq!(cursor(&app), 80);
        assert_selection(&app, &[0, 4, 80], true);
        menu.popup();
        settle();
        assert!(list.is_mapped());
        assert_eq!(list.model().unwrap().n_items(), 3);
        if mode == PaneViewMode::List {
            miller_tests::snapshot_popover(app.widget(), &review, "pane-selection-review");
        }
        list.emit_by_name::<()>("activate", &[&1u32]);
        settle();
        assert!(!review.is_mapped());
        assert_eq!(cursor(&app), 4);
        assert_selection(&app, &[0, 4, 80], true);
        snapshot(&app, &format!("pane-compact-{mode:?}"));
        if mode == PaneViewMode::List {
            let paned = app.widgets().paned.clone();
            let position = paned.position();
            paned.set_position(270);
            ux_tests::wait(|| root.width() < 365);
            snapshot(&app, "pane-marks-narrow");
            assert!(!app.widgets().panes[0].status.layout().is_ellipsized());
            menu.popup();
            settle();
            footer_action(&review, "Next marked item");
            assert_eq!(cursor(&app), 80);
            menu.popup();
            settle();
            footer_action(&review, "Previous marked item");
            assert_eq!(cursor(&app), 4);
            paned.set_position(position);
            ux_tests::wait(|| root.width() > 365);
        }
        let stale = path(&app, 0);
        app.emit(AppMsg::ActivatePane(PaneId::Right));
        settle();
        footer_action(&root, "Clear selection");
        assert_eq!(app.model().active_pane, PaneId::Left);
        assert!(app.model().pane(PaneId::Left).selection.is_empty());
        assert_eq!(model(&app).selection().size(), 0);
        assert_eq!(
            app.model().operation_sources(PaneId::Left),
            vec![path(&app, 4)]
        );
        assert!(!menu.is_sensitive());
        app.emit(AppMsg::JumpSelection(
            PaneId::Left,
            SelectionJump::File(stale),
        ));
        settle();
        assert_eq!(cursor(&app), 4);
        assert!(app.model().pane(PaneId::Left).selection.is_empty());
        command(&app, CommandId::CursorFirst);
        app.widgets().topbar.density_buttons[0].emit_clicked();
        settle();
        assert!(!app.model().compact_rows);
        assert!(!root.has_css_class("compact-files") && !other.has_css_class("compact-files"));
    }
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_file_pane_recovery_and_filtered_empty_states() {
    let fixture = tempfile::tempdir().unwrap();
    let app = ux_tests::launch(fixture.path());
    let root = app.widgets().panes[0].root.clone();
    for mode in [
        PaneViewMode::List,
        PaneViewMode::Grid,
        PaneViewMode::Columns,
    ] {
        let path = fixture.path().join(format!("unavailable-{mode:?}"));
        app.emit(AppMsg::SetViewMode(mode));
        app.emit(AppMsg::NavigateExact(PaneId::Left, path.clone().into()));
        ux_tests::wait(|| app.model().pane(PaneId::Left).listing_error.is_some());
        settle();
        let error = app
            .model()
            .pane(PaneId::Left)
            .listing_error
            .clone()
            .unwrap();
        let placeholder = by_class(
            &root,
            if mode == PaneViewMode::Columns {
                "miller-placeholder"
            } else {
                "pane-empty-state"
            },
        );
        let retry = ux_tests::button(&placeholder, "Try Again").unwrap();
        assert!(retry.is_mapped());
        assert!(
            ux_tests::button(&placeholder, "Details")
                .unwrap()
                .is_mapped()
        );
        // The message replaces a shorter one and needs its own width.
        let title = by_class(&placeholder, "pane-empty-title")
            .downcast::<gtk::Label>()
            .unwrap();
        ux_tests::wait(|| title.layout().line_count() == 1);
        snapshot(&app, &format!("pane-error-{mode:?}"));
        assert!(!notifications::test_messages().contains(&error));
        std::fs::create_dir(&path).unwrap();
        retry.emit_clicked();
        ux_tests::wait(|| {
            let model = app.model();
            let pane = model.pane(PaneId::Left);
            !pane.loading && pane.listing_error.is_none() && pane.active().listing.is_some()
        });
        settle();
        assert_eq!(app.widgets().panes[0].status.text(), "0 items");
        assert!(!retry.is_mapped());
        assert!(!notifications::test_messages().contains(&error));
        let generation = app.model().pane(PaneId::Left).generation;
        retry.emit_clicked();
        settle();
        assert_eq!(app.model().pane(PaneId::Left).generation, generation);
        app.emit(AppMsg::SetPaneFilter(PaneId::Left, "nonexistent".into()));
        ux_tests::wait(|| {
            descendant(root.upcast_ref(), &|w| {
                w.has_css_class("pane-empty-action") && w.is_mapped()
            })
            .is_some()
        });
        let clear = descendant(root.upcast_ref(), &|w| {
            w.has_css_class("pane-empty-action") && w.is_mapped()
        })
        .unwrap();
        clear.downcast::<gtk::Button>().unwrap().emit_clicked();
        ux_tests::wait(|| app.model().pane(PaneId::Left).filter_query.is_empty());
    }
}
