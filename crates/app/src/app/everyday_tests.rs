//! Small things people meet every day: taking an action back, telling files
//! apart by time, seeing what is cut, and dragging into closed folders.

use relm4::ComponentController as _;

use super::job_history::UndoMark;
use super::*;
use crate::app::ux_tests::{button, has_text, launch, wait, window_texture};

type App = relm4::Controller<AppModel>;

fn settle(millis: u64) {
    let until = Instant::now() + Duration::from_millis(millis);
    wait(|| Instant::now() >= until);
}

fn capture(app: &App, name: &str) {
    if let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") {
        let file = std::path::Path::new(&directory)
            .join("snapshots")
            .join(format!("{name}.png"));
        window_texture(app.widget()).save_to_png(file).unwrap();
    }
}

fn all(root: &gtk::Widget, wanted: &impl Fn(&gtk::Widget) -> bool, found: &mut Vec<gtk::Widget>) {
    if wanted(root) {
        found.push(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        all(&widget, wanted, found);
        child = widget.next_sibling();
    }
}

fn find(root: &impl IsA<gtk::Widget>, wanted: impl Fn(&gtk::Widget) -> bool) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    all(root.as_ref(), &wanted, &mut found);
    found
}

/// The part of a pane's rows that shows `path`: a cell, card or column row.
fn cells(app: &App, pane: PaneId, path: &std::path::Path) -> Vec<gtk::Widget> {
    let widgets = app.widgets();
    let state = widgets.panes[pane.index()].pane_drag.borrow();
    state
        .bound
        .values()
        .filter(|file| file.path.as_path() == path)
        .filter_map(|file| file.widget.upgrade())
        .filter(gtk::prelude::WidgetExt::is_mapped)
        .collect()
}

/// The name cell of a file in the left pane, once lists stopped moving it.
/// A pointer cannot reach a cell earlier: GTK finds widgets by their layout.
fn settled_cell(app: &App, path: &std::path::Path) -> gtk::Widget {
    let place = || {
        let cell = cells(app, PaneId::Left, path)
            .into_iter()
            .find(|cell| cell.is::<gtk::Box>() && cell.height() > 0)?;
        let origin = cell.compute_point(app.widget(), &gtk::graphene::Point::zero())?;
        Some((cell, origin.x(), origin.y()))
    };
    steady(place)
        .unwrap_or_else(|| panic!("{} has no steady place", path.display()))
        .0
}

/// What `look` finds once it finds the same twice. Updates replace widgets.
fn steady<T: PartialEq>(look: impl Fn() -> Option<T>) -> Option<T> {
    (0..100).find_map(|_| {
        let before = look();
        settle(150);
        look().filter(|after| before.as_ref() == Some(after))
    })
}

fn operate(app: &App, command: CommandId, names: &[&std::path::Path]) {
    let count = app.model().operations.len();
    app.state().get_mut().model.active_pane = PaneId::Left;
    {
        let mut state = app.state().get_mut();
        let state = state.model.pane_mut(PaneId::Left);
        let keys: Vec<_> = (0..state.active().listing.as_ref().unwrap().len())
            .filter_map(|row| state.display_row_info(row as u32))
            .filter(|row| names.contains(&row.path.as_path()))
            .map(|row| row.key)
            .collect();
        assert_eq!(keys.len(), names.len());
        state.selection.replace(keys);
        state.selection_revision += 1;
    }
    app.emit(AppMsg::ExecuteCommand(command));
    if matches!(
        command,
        CommandId::Copy | CommandId::Move | CommandId::Trash
    ) {
        wait(|| {
            let model = app.model();
            model.operations.len() == count + 1
                && model.operations.values().all(OperationStatus::is_finished)
                && model.panes.iter().all(|pane| !pane.loading)
        });
        settle(60);
    }
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_undo_is_offered_where_an_action_finishes() {
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("Reports");
    let backup = fixture.path().join("Backup");
    for folder in [&source, &backup] {
        std::fs::create_dir(folder).unwrap();
    }
    for name in ["april.txt", "may.txt"] {
        std::fs::write(source.join(name), name).unwrap();
    }
    let app = launch(&source);
    app.emit(AppMsg::NavigateExact(
        PaneId::Right,
        backup.as_path().into(),
    ));
    wait(|| {
        app.model()
            .pane(PaneId::Right)
            .current_directory()
            .as_path()
            == backup
    });
    let (april, may) = (source.join("april.txt"), source.join("may.txt"));
    let bar = find(app.widget(), |w| w.widget_name() == "job-activity")[0].clone();
    let marks = || -> Vec<UndoMark> {
        let model = app.model();
        model
            .operations
            .values()
            .map(|job| job.recovery.undo)
            .collect()
    };
    let shown = |label: &str| button(&bar, label).is_some_and(|button| button.is_visible());

    operate(&app, CommandId::Copy, &[&april]);
    operate(&app, CommandId::Copy, &[&may]);
    // Only the latest action can be taken back without disturbing a later one.
    assert_eq!(marks(), [UndoMark::None, UndoMark::Offered]);
    assert!(shown("Undo") && has_text(&bar, "Copy · Completed"));
    capture(&app, "undo-offered");

    button(&bar, "Undo").unwrap().emit_clicked();
    wait(|| marks() == [UndoMark::Offered, UndoMark::Undone]);
    settle(60);
    assert!(!backup.join("may.txt").exists() && backup.join("april.txt").exists());
    assert!(!shown("Undo") && has_text(&bar, "Copy · Undone"));
    capture(&app, "undo-done");

    app.emit(AppMsg::ExecuteCommand(CommandId::Redo));
    wait(|| marks() == [UndoMark::None, UndoMark::Offered]);
    settle(60);
    assert!(backup.join("may.txt").exists());
    assert!(shown("Undo") && has_text(&bar, "Copy · Completed"));

    // The second job's card can go back too, then a new action ends the timeline.
    app.emit(AppMsg::ExecuteCommand(CommandId::Undo));
    wait(|| marks() == [UndoMark::Offered, UndoMark::Undone]);
    wait(|| app.model().panes.iter().all(|pane| !pane.loading));
    app.emit(AppMsg::RenamePath(
        april.as_path().into(),
        "april 2026.txt".into(),
    ));
    wait(|| marks() == [UndoMark::None, UndoMark::Undone]);
    let toast = || {
        find(app.widget(), |widget| widget.css_name() == "toast")
            .into_iter()
            .find(|toast| has_text(toast, "Renamed to “april 2026.txt”"))
    };
    wait(|| toast().is_some());
    settle(300);
    capture(&app, "undo-rename");
    button(&toast().unwrap(), "Undo").unwrap().emit_clicked();
    wait(|| april.exists());
    wait(|| toast().is_none());
    assert!(!source.join("april 2026.txt").exists());

    // Trash is reversible from the same place.
    wait(|| app.model().panes.iter().all(|pane| !pane.loading));
    operate(&app, CommandId::Trash, &[&may]);
    if !may.exists() {
        assert!(shown("Undo"));
        button(&bar, "Undo").unwrap().emit_clicked();
        wait(|| may.exists());
    }
    app.widget().close();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_cut_files_fade_and_dates_show_the_time() {
    let fixture = tempfile::tempdir().unwrap();
    let new = fixture.path().join("new.txt");
    let old = fixture.path().join("old.txt");
    std::fs::write(&new, "new").unwrap();
    std::fs::write(&old, "old").unwrap();
    // 1 February 2001
    let past = std::time::UNIX_EPOCH + Duration::from_secs(981_000_000);
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(past)
        .unwrap();
    // On Wayland, the desktop reports its empty clipboard once the window shows. A cut
    // before that would seem to be replaced by another copy.
    adw::init().unwrap();
    let reported = Rc::new(Cell::new(false));
    let report = Rc::clone(&reported);
    let clipboard = gdk::Display::default().unwrap().clipboard();
    clipboard.connect_changed(move |_| report.set(true));
    let app = launch(fixture.path());
    let latest = Instant::now() + Duration::from_secs(2);
    wait(|| reported.get() || Instant::now() > latest);
    let faded = |path: &std::path::Path| {
        let cells = cells(&app, PaneId::Left, path);
        let faded = cells.iter().filter(|it| it.has_css_class("cut-file"));
        (!cells.is_empty()).then(|| faded.count() == cells.len())
    };

    // The time tells apart files of the same day; the year matters for old ones.
    let date = |path: &std::path::Path| {
        cells(&app, PaneId::Left, path)
            .into_iter()
            .find_map(|cell| {
                let label = cell.downcast::<gtk::Label>().ok()?;
                let text = label.text().to_string();
                (text.contains(':') || text.contains("20")).then_some((text, label))
            })
    };
    let fits = |(_, label): (String, gtk::Label)| !label.layout().is_ellipsized();
    wait(|| date(&new).is_some_and(fits) && date(&old).is_some());
    let (text, _) = date(&new).unwrap();
    assert!(text.starts_with("Today, "), "{text}");
    let (text, label) = date(&old).unwrap();
    assert!(text.ends_with(" 2001"), "{text}");
    assert!(label.tooltip_text().unwrap().contains(':'));

    operate(&app, CommandId::Cut, &[&new]);
    for mode in [
        PaneViewMode::List,
        PaneViewMode::Grid,
        PaneViewMode::Columns,
    ] {
        app.emit(AppMsg::SetViewMode(mode));
        wait(|| faded(&new) == Some(true) && faded(&old) == Some(false));
        settle(250);
        capture(&app, &format!("cut-{mode:?}"));
    }
    apply_appearance(AppearanceMode::Light);
    settle(250);
    capture(&app, "cut-light");
    apply_appearance(AppearanceMode::Dark);
    app.emit(AppMsg::SetViewMode(PaneViewMode::List));
    wait(|| faded(&new) == Some(true));

    // Copying something else, here or in another application, drops the cut.
    operate(&app, CommandId::CopyClipboard, &[&old]);
    wait(|| faded(&new) == Some(false) && faded(&old) == Some(false));
    operate(&app, CommandId::Cut, &[&new]);
    wait(|| faded(&new) == Some(true));
    gtk::prelude::WidgetExt::display(app.widget())
        .clipboard()
        .set_text("something else");
    wait(|| faded(&new) == Some(false));

    // A new day turns "Today" into a date without reopening the folder.
    let label = date(&new).unwrap().1;
    label.set_label("stale");
    app.emit(AppMsg::DayChanged(0));
    wait(|| date(&new).is_some_and(|(text, _)| text.starts_with("Today, ")));
    app.widget().close();
}

/// Moves files over `widget` the way GTK reports a drag to its drop target.
fn drag_over(widget: &gtk::Widget, x: f64) {
    let controllers = widget.observe_controllers();
    let target = (0..controllers.n_items())
        .find_map(|index| controllers.item(index).and_downcast::<gtk::DropTarget>())
        .expect("accepts dropped files");
    target.emit_by_name::<gdk::DragAction>("motion", &[&x, &4.0_f64]);
}

fn drag_out(widget: &gtk::Widget) {
    let controllers = widget.observe_controllers();
    if let Some(target) = (0..controllers.n_items())
        .find_map(|index| controllers.item(index).and_downcast::<gtk::DropTarget>())
    {
        target.emit_by_name::<()>("leave", &[]);
    }
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_dragged_files_open_the_folder_they_rest_on() {
    let fixture = tempfile::tempdir().unwrap();
    let first = fixture.path().join("Archive");
    let second = first.join("Archive");
    std::fs::create_dir_all(&second).unwrap();
    std::fs::write(fixture.path().join("report.txt"), "report").unwrap();
    let app = launch(fixture.path());
    let left = || app.model().pane(PaneId::Left).current_directory().clone();
    let idle = || app.model().panes.iter().all(|pane| !pane.loading);
    let cell = |path: &std::path::Path| settled_cell(&app, path);

    // Passing over a folder leaves it closed, and so does a file.
    let row = cell(&first);
    let file = cell(&fixture.path().join("report.txt"));
    drag_over(&row, 20.0);
    assert!(row.has_css_class("file-drop-opening"));
    drag_out(&row);
    assert!(!row.has_css_class("file-drop-opening"));
    drag_over(&file, 20.0);
    settle(1_000);
    assert_eq!(left().as_path(), fixture.path());

    for (appearance, name) in [
        (AppearanceMode::Light, "drag-opening-light"),
        (AppearanceMode::Dark, "drag-opening"),
    ] {
        apply_appearance(appearance);
        settle(200);
        let row = cell(&first);
        drag_over(&row, 20.0);
        settle(300);
        capture(&app, name);
        drag_out(&row);
        // On a busy computer the picture takes long enough for the folder to open.
        app.emit(AppMsg::NavigateExact(PaneId::Left, fixture.path().into()));
        wait(|| left().as_path() == fixture.path() && idle());
    }
    let row = cell(&first);

    // Resting on it opens it, but not the folder that then appears below.
    drag_over(&row, 20.0);
    drag_over(&row, 24.0);
    wait(|| left().as_path() == first && idle());
    let inner = cell(&second);
    drag_over(&inner, 24.0);
    settle(1_000);
    assert_eq!(left().as_path(), first, "opened without a new movement");
    drag_over(&inner, 60.0);
    wait(|| left().as_path() == second && idle());
    drag_out(&inner);

    // The same works on the path, in the sidebar, and on tabs.
    let crumb = |name: &str| {
        find(&app.widgets().panes[0].breadcrumb_box.clone(), |widget| {
            widget.has_css_class("breadcrumb-button") && has_text(widget, name)
        })
        .pop()
    };
    let top = fixture.path().file_name().unwrap().to_str().unwrap();
    let parent = steady(|| crumb(top)).unwrap();
    drag_over(&parent, 10.0);
    wait(|| left().as_path() == fixture.path() && idle());

    app.emit(AppMsg::NewTab(PaneId::Left));
    wait(|| app.model().pane(PaneId::Left).tabs.len() == 2 && idle());
    app.emit(AppMsg::NavigateExact(PaneId::Left, first.as_path().into()));
    wait(|| left().as_path() == first && idle());
    let pills = steady(|| {
        let pills = find(&app.widgets().panes[0].tab_bar.clone(), |w| {
            w.has_css_class("pane-tab")
        });
        Some(pills).filter(|pills| pills.len() == 2)
    })
    .unwrap();
    drag_over(&pills[1], 14.0);
    assert!(!pills[1].has_css_class("file-drop-opening"), "already open");
    drag_over(&pills[0], 14.0);
    wait(|| left().as_path() == fixture.path() && idle());

    // Column view opens beside the parent, like a click.
    app.emit(AppMsg::SetViewMode(PaneViewMode::Columns));
    wait(|| app.model().pane(PaneId::Left).view_mode == PaneViewMode::Columns && idle());
    let row = cell(&first);
    drag_over(&row, 40.0);
    drag_over(&row, 80.0);
    wait(|| app.model().pane(PaneId::Left).miller_columns.len() == 2);
    assert_eq!(
        app.model().pane(PaneId::Left).miller_columns[0]
            .path
            .as_path(),
        fixture.path()
    );
    app.widget().close();
}

/// A mouse and keyboard for the test compositor, from GNOME's remote desktop interface.
struct Mouse {
    bus: gio::DBusConnection,
    session: String,
}

impl Mouse {
    const NAME: &'static str = "org.gnome.Mutter.RemoteDesktop";

    fn new() -> Option<Self> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let reply = bus
            .call_sync(
                Some(Self::NAME),
                "/org/gnome/Mutter/RemoteDesktop",
                Self::NAME,
                "CreateSession",
                None,
                None,
                gio::DBusCallFlags::NONE,
                3_000,
                gio::Cancellable::NONE,
            )
            .ok()?;
        let session = reply.child_value(0).str()?.to_owned();
        let mouse = Self { bus, session };
        mouse.send("Start", None);
        Some(mouse)
    }

    fn send(&self, method: &str, arguments: Option<&glib::Variant>) {
        self.bus
            .call_sync(
                Some(Self::NAME),
                &self.session,
                "org.gnome.Mutter.RemoteDesktop.Session",
                method,
                arguments,
                None,
                gio::DBusCallFlags::NONE,
                3_000,
                gio::Cancellable::NONE,
            )
            .unwrap();
    }

    fn by(&self, x: f64, y: f64) {
        self.send("NotifyPointerMotionRelative", Some(&(x, y).to_variant()));
        settle(12);
    }

    /// Moves in small steps, because a drag starts after some distance.
    fn travel(&self, from: (f64, f64), to: (f64, f64)) {
        const STEPS: i32 = 24;
        for _ in 0..STEPS {
            let step = f64::from(STEPS);
            self.by((to.0 - from.0) / step, (to.1 - from.1) / step);
        }
    }

    fn press(&self, down: bool) {
        const LEFT: i32 = 0x110;
        self.send("NotifyPointerButton", Some(&(LEFT, down).to_variant()));
        settle(60);
    }
}

/// Opening a folder replaces the row a drag started from. The drag itself, its
/// files and the final drop must survive that.
#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_real_drag_drops_into_a_folder_opened_on_the_way() {
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("Archive");
    let inner = folder.join("2026");
    std::fs::create_dir_all(&inner).unwrap();
    let report = fixture.path().join("report.txt");
    std::fs::write(&report, "report").unwrap();
    let app = launch(fixture.path());
    if !gtk::prelude::WidgetExt::display(app.widget())
        .type_()
        .name()
        .contains("Wayland")
    {
        println!("Skipped: only the Wayland test compositor offers a mouse");
        return;
    }
    let mouse = Mouse::new().expect("mouse of the test compositor");
    app.widget().fullscreen();
    wait(|| app.widget().is_fullscreen() && app.widget().width() >= 1_700);
    settle(300);
    let center = |path: &std::path::Path| {
        let cell = settled_cell(&app, path);
        let point = gtk::graphene::Point::new(90.0, cell.height() as f32 / 2.0);
        let point = cell.compute_point(app.widget(), &point).unwrap();
        (f64::from(point.x()), f64::from(point.y()))
    };
    let left = || app.model().pane(PaneId::Left).current_directory().clone();

    let (start, target) = (center(&report), center(&folder));
    mouse.by(-5_000.0, -5_000.0);
    mouse.by(start.0, start.1);
    settle(100);
    mouse.press(true);
    mouse.travel(start, target);
    capture(&app, "drag-real");
    assert!(
        app.widgets().file_drag_ui.internal_active.get(),
        "no drag began"
    );
    // Only the folder lights up, not the pane around it.
    let marked = || {
        find(app.widget(), |widget| {
            widget.has_css_class("file-drop-target")
        })
    };
    assert_eq!(marked(), [settled_cell(&app, &folder)]);
    wait(|| left().as_path() == folder);
    wait(|| app.model().panes.iter().all(|pane| !pane.loading));
    settle(200);
    assert!(report.exists());
    // Below the rows, so that the files land in the folder just opened.
    mouse.travel(target, (target.0, target.1 + 300.0));
    let pane = marked();
    assert_eq!(pane.len(), 1);
    assert!(pane[0].height() > 300, "the free space belongs to the pane");
    mouse.press(false);
    wait(|| folder.join("report.txt").exists() && !report.exists());
    wait(|| !app.widgets().file_drag_ui.internal_active.get());
    assert!(app.widgets().file_drag_ui.hover.dragged.borrow().is_empty());
    assert!(marked().is_empty());
    app.widget().close();
}

const NOTIFICATIONS: &str = r#"<node><interface name="org.freedesktop.Notifications">
<method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/>
<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
<arg type="u" direction="out"/></method>
<method name="CloseNotification"><arg type="u" direction="in"/></method>
<method name="GetCapabilities"><arg type="as" direction="out"/></method>
<signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
</interface></node>"#;

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_background_jobs_notify_the_desktop() {
    // Stands in for the desktop's notification service on the test's own bus.
    let sent = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    let closed = Rc::new(Cell::new(0_u32));
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let interface = gio::DBusNodeInfo::for_xml(NOTIFICATIONS)
        .unwrap()
        .lookup_interface("org.freedesktop.Notifications")
        .unwrap();
    let (log, withdrawn) = (Rc::clone(&sent), Rc::clone(&closed));
    bus.register_object("/org/freedesktop/Notifications", &interface)
        .method_call(move |_, _, _, _, method, arguments, invocation| {
            let reply = match method {
                "Notify" => {
                    let text = |index| arguments.child_value(index).str().unwrap().to_owned();
                    log.borrow_mut().push((text(3), text(4)));
                    Some((log.borrow().len() as u32,).to_variant())
                }
                "GetCapabilities" => Some((vec!["body", "actions"],).to_variant()),
                _ => {
                    withdrawn.set(withdrawn.get() + 1);
                    None
                }
            };
            invocation.return_value(reply.as_ref());
        })
        .build()
        .unwrap();
    let owned = Rc::new(Cell::new(false));
    let acquired = Rc::clone(&owned);
    gio::bus_own_name_on_connection(
        &bus,
        "org.freedesktop.Notifications",
        gio::BusNameOwnerFlags::NONE,
        move |_, _| acquired.set(true),
        |_, _| panic!("another notification service is running"),
    );
    wait(|| owned.get());

    let application = relm4::main_adw_application();
    application.set_application_id(Some(crate::APP_ID));
    application.set_flags(gio::ApplicationFlags::NON_UNIQUE);
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("Photos");
    let backup = fixture.path().join("Backup");
    for folder in [&source, &backup] {
        std::fs::create_dir(folder).unwrap();
    }
    let photo = source.join("beach.jpg");
    std::fs::write(&photo, "beach").unwrap();
    let app = launch(&source);
    app.emit(AppMsg::NavigateExact(
        PaneId::Right,
        backup.as_path().into(),
    ));
    wait(|| {
        app.model()
            .pane(PaneId::Right)
            .current_directory()
            .as_path()
            == backup
    });
    // The test compositor gives no window the focus until it has a keyboard.
    let Some(mouse) = Mouse::new() else {
        println!("Skipped: only the Wayland test compositor offers a keyboard");
        return;
    };
    for down in [true, false] {
        const SHIFT: u32 = 42;
        mouse.send("NotifyKeyboardKeycode", Some(&(SHIFT, down).to_variant()));
        settle(60);
    }
    wait(|| app.widget().is_active());

    // In front of the user: nothing, however long the job took.
    app.state().get_mut().model.job_notices.long_job = Duration::ZERO;
    operate(&app, CommandId::Copy, &[&photo]);
    settle(300);
    assert_eq!(*sent.borrow(), []);

    let other = gtk::Window::builder().title("Another application").build();
    other.present();
    wait(|| !app.widget().is_active());
    // In the background: a name conflict waits for an answer.
    app.emit(AppMsg::ExecuteCommand(CommandId::Copy));
    wait(|| sent.borrow().len() == 1);
    assert_eq!(sent.borrow()[0].0, "Copy needs a decision");
    app.widget().visible_dialog().unwrap().close();
    wait(|| {
        app.model()
            .operations
            .values()
            .all(OperationStatus::is_finished)
    });
    // Closing the question skips the file, and the message must not claim more.
    wait(|| sent.borrow().len() == 2);
    assert_eq!(sent.borrow()[1].0, "Copy finished");
    assert!(sent.borrow()[1].1.contains("nothing changed"));

    std::fs::remove_file(backup.join("beach.jpg")).unwrap();
    operate(&app, CommandId::Copy, &[&photo]);
    wait(|| sent.borrow().len() == 3);
    assert_eq!(
        sent.borrow()[2],
        ("Copied “beach.jpg”".to_owned(), "To “Backup”".to_owned())
    );

    // Short jobs end before anyone turned away.
    app.state().get_mut().model.job_notices.long_job = Duration::from_secs(60);
    std::fs::remove_file(backup.join("beach.jpg")).unwrap();
    operate(&app, CommandId::Copy, &[&photo]);
    settle(300);
    assert_eq!(sent.borrow().len(), 3);

    // Clicking a message brings Commander back, which clears what is left.
    let epoch = app.model().present_window_epoch;
    relm4::main_application().activate_action(job_notices::SHOW_WINDOW, None);
    wait(|| app.model().present_window_epoch == epoch + 1);
    other.close();
    app.widget().present();
    wait(|| app.widget().is_active());
    wait(|| closed.get() >= 2);
    app.widget().close();
}
