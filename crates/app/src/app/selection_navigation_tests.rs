use super::*;
use relm4::ComponentController;

type App = relm4::Controller<AppModel>;

/// A drive on which chosen paths do not answer for now.
#[derive(Default)]
struct SlowFs(std::sync::Mutex<HashSet<VPath>>);

impl SlowFs {
    fn block(&self, path: &std::path::Path) {
        self.0.lock().unwrap().insert(path.into());
    }

    fn release(&self) {
        self.0.lock().unwrap().clear();
    }

    fn wait(&self, path: &VPath, cancel: &CancelToken) {
        while self.0.lock().unwrap().contains(path) && !cancel.is_cancelled() {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Vfs for SlowFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> dualpane_vfs::Result<
        Box<dyn Iterator<Item = dualpane_vfs::Result<dualpane_core::Entry>> + Send>,
    > {
        self.wait(path, cancel);
        LocalFs.read_dir(path, cancel)
    }

    fn stat(&self, path: &VPath, follow: bool) -> dualpane_vfs::Result<dualpane_core::Metadata> {
        if follow {
            self.wait(path, &CancelToken::new());
        }
        LocalFs.stat(path, follow)
    }

    fn open_read(&self, path: &VPath) -> dualpane_vfs::Result<Box<dyn dualpane_vfs::ReadSeek>> {
        LocalFs.open_read(path)
    }

    fn create_write(
        &self,
        path: &VPath,
        hint: SizeHint,
    ) -> dualpane_vfs::Result<Box<dyn dualpane_vfs::WriteSeek>> {
        LocalFs.create_write(path, hint)
    }

    fn read_link(&self, path: &VPath) -> dualpane_vfs::Result<std::path::PathBuf> {
        LocalFs.read_link(path)
    }

    fn rename(&self, from: &VPath, to: &VPath) -> dualpane_vfs::Result<()> {
        LocalFs.rename(from, to)
    }

    fn remove(&self, path: &VPath, kind: EntryKind) -> dualpane_vfs::Result<()> {
        LocalFs.remove(path, kind)
    }

    fn capabilities(&self) -> dualpane_core::Capabilities {
        LocalFs.capabilities()
    }
}

fn slow_drive(app: &App) -> Arc<SlowFs> {
    let slow = Arc::new(SlowFs::default());
    app.state().get_mut().model.vfs = slow.clone();
    slow
}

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

fn folder(names: &[&str]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for name in names {
        std::fs::write(folder.path().join(name), name).unwrap();
    }
    folder
}

fn relisted(app: &App) {
    for _ in 0..3 {
        ux_tests::wait(|| {
            let model = app.model();
            let mut panes = model.panes.iter();
            panes.all(|pane| !pane.loading && !pane.filtering)
        });
        settle();
    }
}

fn click_file(app: &App, name: &str) {
    let row = model(app).listing().unwrap().row_of(OsStr::new(name));
    click(app, row.unwrap(), false, false);
    assert_eq!(cursor_name(app), name);
    assert_follows(app);
}

fn cursor_name(app: &App) -> String {
    let path = path(app, cursor(app));
    path.file_name().unwrap().to_str().unwrap().to_owned()
}

fn targets(app: &App) -> Vec<String> {
    let sources = app.model().operation_sources(PaneId::Left);
    let name = |path: &VPath| path.file_name().unwrap().to_str().unwrap().to_owned();
    sources.iter().map(name).collect()
}

fn show(app: &App, folder: &std::path::Path, mode: PaneViewMode) {
    app.emit(AppMsg::SetViewMode(mode));
    app.emit(AppMsg::NavigateExact(PaneId::Left, folder.into()));
    relisted(app);
    assert_eq!(app.model().pane(PaneId::Left).view_mode, mode);
}

const VIEWS: [PaneViewMode; 3] = [
    PaneViewMode::List,
    PaneViewMode::Grid,
    PaneViewMode::Columns,
];

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_keyboard_cursor_stays_on_its_file_when_rows_move() {
    let start = folder(&[]);
    let app = ux_tests::launch(start.path());
    for mode in VIEWS {
        let files = folder(&["a.txt", "b.txt", "c.txt", "d.txt", ".x"]);
        show(&app, files.path(), mode);
        let sort = |direction| {
            app.emit(AppMsg::SortBy(PaneId::Left, SortKey::Name, direction));
            relisted(&app);
        };
        click_file(&app, "c.txt");
        for _ in 0..2 {
            app.emit(AppMsg::ToggleHiddenActive);
            relisted(&app);
            assert_eq!(cursor_name(&app), "c.txt", "{mode:?}: hidden files");
            assert_follows(&app);
        }
        for direction in [SortDirection::Descending, SortDirection::Ascending] {
            sort(direction);
            assert_eq!(cursor_name(&app), "c.txt", "{mode:?}: sorted");
            assert_follows(&app);
        }
        app.emit(AppMsg::RenamePath(
            files.path().join("c.txt").as_path().into(),
            "z.txt".into(),
        ));
        relisted(&app);
        assert_eq!(cursor_name(&app), "z.txt", "{mode:?}: renamed");
        assert_follows(&app);

        // The rest of the range starts at the same file after sorting.
        click_file(&app, "b.txt");
        app.emit(AppMsg::MoveCursor(1, true));
        settle();
        assert_eq!(targets(&app), ["b.txt", "d.txt"]);
        sort(SortDirection::Descending);
        assert_eq!(targets(&app), ["d.txt", "b.txt"]);
        assert_eq!(cursor_name(&app), "d.txt");
        app.emit(AppMsg::MoveCursor(-1, true));
        settle();
        assert_eq!(targets(&app), ["z.txt", "d.txt", "b.txt"], "{mode:?}");
        sort(SortDirection::Ascending);

        // Typing leads to the best match, and leaving the filter keeps that file.
        click_file(&app, "z.txt");
        app.emit(AppMsg::SetPaneFilter(PaneId::Left, "txt".into()));
        relisted(&app);
        if mode != PaneViewMode::Columns {
            assert_eq!(cursor(&app), 0);
        }
        let shown = cursor_name(&app);
        assert_follows(&app);
        app.emit(AppMsg::SetPaneFilter(PaneId::Left, String::new()));
        relisted(&app);
        assert_eq!(cursor_name(&app), shown, "{mode:?}: filter cleared");
        assert_follows(&app);

        // Without its file, the cursor takes the next one.
        click_file(&app, "b.txt");
        std::fs::remove_file(files.path().join("b.txt")).unwrap();
        app.emit(AppMsg::RefreshActive);
        relisted(&app);
        assert_eq!(cursor_name(&app), "d.txt", "{mode:?}: next file");
        assert_eq!(targets(&app), ["d.txt"]);
        click_file(&app, "z.txt");
        command(&app, CommandId::Trash);
        ux_tests::wait(|| !files.path().join("z.txt").exists());
        relisted(&app);
        assert_eq!(cursor_name(&app), "d.txt", "{mode:?}: last file");
        assert_eq!(targets(&app), ["d.txt"]);
    }
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_selecting_one_file_never_takes_its_hard_link_or_loses_a_saved_one() {
    let start = folder(&[]);
    let app = ux_tests::launch(start.path());
    for mode in VIEWS {
        let files = folder(&["one.txt", "other.txt"]);
        let at = |name: &str| files.path().join(name);
        std::fs::hard_link(at("one.txt"), at("two.txt")).unwrap();
        show(&app, files.path(), mode);
        click_file(&app, "one.txt");
        assert_eq!(targets(&app), ["one.txt"]);

        // Editors save by replacing the file.
        click(&app, 1, true, false);
        assert_eq!(targets(&app), ["one.txt", "other.txt"]);
        std::fs::write(at(".new"), "saved").unwrap();
        std::fs::rename(at(".new"), at("other.txt")).unwrap();
        app.emit(AppMsg::RefreshActive);
        relisted(&app);
        assert_eq!(targets(&app), ["one.txt", "other.txt"], "{mode:?}");

        // A live update follows a rename only where the file is unmistakable.
        std::fs::rename(at("other.txt"), at("moved.txt")).unwrap();
        ux_tests::wait(|| targets(&app) == ["moved.txt", "one.txt"]);
        std::fs::remove_file(at("one.txt")).unwrap();
        ux_tests::wait(|| targets(&app) == ["moved.txt"]);

        click_file(&app, "two.txt");
        std::fs::hard_link(at("two.txt"), at("three.txt")).unwrap();
        ux_tests::wait(|| model(&app).listing().unwrap().len() == 3);
        command(&app, CommandId::Trash);
        ux_tests::wait(|| !at("two.txt").exists());
        relisted(&app);
        assert!(at("three.txt").exists() && at("moved.txt").exists());
    }
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_expanded_folders_keep_their_actions_order_and_speed() {
    let start = folder(&["b.txt", "z.txt"]);
    let inner = start.path().join("inner");
    std::fs::create_dir_all(inner.join("Sub")).unwrap();
    for name in ["Item 10.txt", "item 2.txt", "Zed", "a.zip", "b.txt"] {
        std::fs::write(inner.join(name), name).unwrap();
    }
    let app = ux_tests::launch(start.path());
    let expand = |path: &std::path::Path| {
        app.emit(AppMsg::ToggleExpandFolder(PaneId::Left, path.into()));
        ux_tests::wait(|| app.model().pane(PaneId::Left).uses_tree_rows());
        settle();
    };
    let below = || {
        let model = app.model();
        let rows = model.pane(PaneId::Left).all_display_rows();
        let below = rows.iter().filter(|row| row.source_index.is_none());
        below
            .map(|row| row.name.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    // The order is the one the folder has when it is opened.
    for (key, direction) in [
        (SortKey::Name, SortDirection::Ascending),
        (SortKey::Name, SortDirection::Descending),
        (SortKey::Kind, SortDirection::Ascending),
        (SortKey::Size, SortDirection::Descending),
    ] {
        app.emit(AppMsg::NavigateExact(PaneId::Left, inner.as_path().into()));
        relisted(&app);
        app.emit(AppMsg::SortBy(PaneId::Left, key, direction));
        relisted(&app);
        let listing = model(&app).listing().unwrap();
        let opened: Vec<_> = listing
            .rows()
            .map(|entry| entry.name().to_str().unwrap().to_owned())
            .collect();
        app.emit(AppMsg::NavigateExact(PaneId::Left, start.path().into()));
        relisted(&app);
        app.emit(AppMsg::SortBy(PaneId::Left, key, direction));
        relisted(&app);
        expand(&inner);
        assert_eq!(below(), opened, "{key:?} {direction:?}");
    }

    // Rows below the folder's own count are files like any other.
    app.emit(AppMsg::ClearSelectionActive);
    app.emit(AppMsg::MoveCursorTo(CursorTarget::Last, false));
    app.emit(AppMsg::ClearSelectionActive);
    settle();
    let model = app.model();
    let pane = model.pane(PaneId::Left);
    assert!(pane.cursor_row as usize >= pane.active().listing.as_ref().unwrap().len());
    assert!(pane.selection.is_empty());
    for command in [CommandId::Rename, CommandId::Trash, CommandId::Copy] {
        assert!(model.action_context(PaneId::Left).action(command).enabled());
    }
    drop(model);

    let many = tempfile::tempdir().unwrap();
    std::fs::create_dir(many.path().join("folder")).unwrap();
    std::fs::write(many.path().join("folder/file"), "").unwrap();
    for index in 0..4_000 {
        std::fs::write(many.path().join(format!("{index}")), "").unwrap();
    }
    app.emit(AppMsg::NavigateExact(PaneId::Left, many.path().into()));
    relisted(&app);
    expand(&many.path().join("folder"));
    app.emit(AppMsg::MoveCursorTo(CursorTarget::First, false));
    settle();
    let started = Instant::now();
    app.emit(AppMsg::MoveCursorTo(CursorTarget::Last, true));
    settle();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(app.model().pane(PaneId::Left).selection.len(), 4_002);
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_links_to_folders_open_in_the_pane() {
    let start = folder(&["note.txt"]);
    let at = |name: &str| start.path().join(name);
    std::fs::create_dir(at("real")).unwrap();
    std::fs::write(at("real/inside.txt"), "x").unwrap();
    for (target, link) in [
        ("real", "link"),
        ("nowhere", "broken"),
        ("note.txt", "to-note"),
    ] {
        std::os::unix::fs::symlink(target, at(link)).unwrap();
    }
    let app = ux_tests::launch(start.path());
    let slow = slow_drive(&app);
    let folder = || {
        let model = app.model();
        let path = model.pane(PaneId::Left).current_directory();
        path.as_path().to_path_buf()
    };
    let right = || app.emit(AppMsg::MoveCursorHorizontal(1, false));
    let open = || app.emit(AppMsg::ExecuteCommand(CommandId::Open));
    for mode in [PaneViewMode::List, PaneViewMode::Grid] {
        show(&app, start.path(), mode);
        click_file(&app, "link");
        // Right leads to the next tile in the grid.
        let ways: &[&dyn Fn()] = match mode {
            PaneViewMode::List => &[&open, &right],
            _ => &[&open],
        };
        for enter in ways {
            enter();
            ux_tests::wait(|| folder() == at("link"));
            relisted(&app);
            assert_eq!(cursor_name(&app), "inside.txt");
            // Changes show up behind the link as well.
            let rows = |count| {
                model(&app)
                    .listing()
                    .is_some_and(|rows| rows.len() == count)
            };
            std::fs::write(at("real/new.txt"), "").unwrap();
            ux_tests::wait(|| rows(2));
            std::fs::remove_file(at("real/new.txt")).unwrap();
            ux_tests::wait(|| rows(1));
            app.emit(AppMsg::Back(PaneId::Left));
            relisted(&app);
            assert_eq!((folder(), cursor_name(&app)), (at(""), "link".to_owned()));
        }
        click_file(&app, "broken");
        open();
        let message = "“broken” is a link to nowhere, which does not exist.";
        ux_tests::wait(|| notifications::test_messages().contains(&message.to_owned()));
        assert_eq!(folder(), at(""));

        // A drive that does not answer leaves the window and other folders usable.
        slow.block(&at("link"));
        click_file(&app, "link");
        open();
        settle();
        app.emit(AppMsg::NavigateExact(
            PaneId::Left,
            at("real").as_path().into(),
        ));
        relisted(&app);
        slow.release();
        settle();
        assert_eq!(folder(), at("real"));
    }

    // A search result leads there too, and closes the search.
    show(&app, start.path(), PaneViewMode::List);
    app.emit(AppMsg::OpenSearch(false));
    app.emit(AppMsg::RunSearch(crate::features::SearchOptions {
        query: "link".into(),
        ..Default::default()
    }));
    ux_tests::wait(|| {
        let model = app.model();
        !model.search_loading && !model.search_results.hits.is_empty()
    });
    let hits = app.model().search_results.hits.clone();
    let hit = hits.iter().find(|hit| hit.path.as_path() == at("link"));
    app.emit(AppMsg::SearchAction(search_actions::Request {
        command: CommandId::Open,
        hits: vec![hit.unwrap().clone()],
        pane: PaneId::Left,
        destination: start.path().into(),
    }));
    ux_tests::wait(|| folder() == at("link") && !app.model().search_open);
    relisted(&app);

    show(&app, start.path(), PaneViewMode::Columns);
    let columns = || {
        let model = app.model();
        let columns = model.pane(PaneId::Left).miller_columns.iter();
        columns
            .map(|column| column.path.as_path().to_path_buf())
            .collect::<Vec<_>>()
    };
    let row = |name| {
        let listing = model(&app).listing().unwrap();
        listing.row_of(OsStr::new(name)).unwrap()
    };
    let active = || app.model().pane(PaneId::Left).active_miller_column();
    for name in ["to-note", "broken"] {
        app.emit(AppMsg::MillerOpen(PaneId::Left, 0, row(name)));
        relisted(&app);
        assert_eq!(columns(), [at("")]);
    }
    app.emit(AppMsg::MillerOpen(PaneId::Left, 0, row("link")));
    ux_tests::wait(|| columns() == [at(""), at("link")]);
    relisted(&app);
    assert_eq!(active(), Some(0));
    // The open column belongs to its link, and Left and Right move between them.
    app.emit(AppMsg::RefreshActive);
    relisted(&app);
    assert_eq!(columns(), [at(""), at("link")]);
    app.emit(AppMsg::MoveCursorHorizontal(-1, false));
    settle();
    assert_eq!((columns(), active()), (vec![at("")], Some(0)));
    assert_eq!(cursor_name(&app), "link");
    for enter in [&right as &dyn Fn(), &open] {
        enter();
        ux_tests::wait(|| columns().len() == 2);
        relisted(&app);
        assert_eq!(active(), Some(1));
        assert_eq!(targets(&app), ["inside.txt"]);
        app.emit(AppMsg::MoveCursorHorizontal(-1, false));
        settle();
    }
    // Another click counts, not a link that is still being followed.
    slow.block(&at("link"));
    app.emit(AppMsg::MillerOpen(PaneId::Left, 0, row("link")));
    settle();
    app.emit(AppMsg::MillerOpen(PaneId::Left, 0, row("note.txt")));
    slow.release();
    relisted(&app);
    assert_eq!(columns(), [at("")]);
    assert_eq!(cursor_name(&app), "note.txt");
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_columns_finish_loading_after_leaving_a_slow_folder() {
    let start = folder(&["a.txt", "b.txt"]);
    let slow_folder = start.path().join("slow");
    std::fs::create_dir(&slow_folder).unwrap();
    let app = ux_tests::launch(start.path());
    let slow = slow_drive(&app);
    show(&app, start.path(), PaneViewMode::Columns);
    let open = |name: &str| {
        let row = model(&app).listing().unwrap().row_of(OsStr::new(name));
        app.emit(AppMsg::MillerOpen(PaneId::Left, 0, row.unwrap()));
        settle();
    };
    let sort = |direction| {
        app.emit(AppMsg::SortBy(PaneId::Left, SortKey::Name, direction));
        settle();
        assert!(app.model().pane(PaneId::Left).loading);
    };
    let first = |name: &str| {
        relisted(&app);
        let model = app.model();
        let columns = &model.pane(PaneId::Left).miller_columns;
        assert_eq!(columns.len(), 1);
        assert!(!columns[0].loading);
        let listing = columns[0].listing.as_ref().unwrap();
        assert_eq!(listing.row(1).unwrap().name(), name);
    };
    open("slow");
    slow.block(&slow_folder);
    sort(SortDirection::Descending);
    app.emit(AppMsg::MoveCursorHorizontal(-1, false));
    first("b.txt");

    slow.release();
    open("slow");
    relisted(&app);
    slow.block(&slow_folder);
    sort(SortDirection::Ascending);
    open("b.txt");
    first("a.txt");
    assert_eq!(cursor_name(&app), "b.txt");
    slow.release();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_folder_sizes_reach_the_last_folder() {
    let start = folder(&[]);
    for index in 0..70 {
        let folder = start.path().join(format!("folder {index}"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("file"), "12345").unwrap();
    }
    let app = ux_tests::launch(start.path());
    app.emit(AppMsg::UpdateListColumns(
        crate::session::ListColumnSettings {
            inline_folder_sizes: true,
            ..Default::default()
        },
    ));
    let measured = |count: usize| {
        let model = app.model();
        model
            .folder_sizes
            .values()
            .filter(|&&size| size == 5)
            .count()
            == count
            && model.folder_size_runs.iter().all(Option::is_none)
    };
    ux_tests::wait(|| measured(70));
    std::fs::create_dir(start.path().join("new")).unwrap();
    std::fs::write(start.path().join("new/file"), "12345").unwrap();
    ux_tests::wait(|| measured(71));
}
