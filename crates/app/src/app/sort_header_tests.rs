//! Sorting the list view from its column headers, clicked with a real pointer.
use super::ux_tests::{launch, wait};
use super::*;
use relm4::ComponentController;

const REMOTE_DESKTOP: &str = "org.gnome.Mutter.RemoteDesktop";

/// Pointer input through Mutter's remote-desktop API, which the native suite's
/// headless compositor offers on the test's private session bus. Column headers
/// sort only on a real primary-button release, which GTK cannot synthesize.
struct Pointer {
    bus: gio::DBusConnection,
    session: String,
}

impl Pointer {
    fn connect() -> Self {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
        let reply = bus
            .call_sync(
                Some(REMOTE_DESKTOP),
                "/org/gnome/Mutter/RemoteDesktop",
                REMOTE_DESKTOP,
                "CreateSession",
                None,
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            )
            .expect("run in the native suite's Wayland session (scripts/test-native.py --backend wayland)");
        let session = reply
            .child_value(0)
            .get::<glib::variant::ObjectPath>()
            .unwrap()
            .as_str()
            .to_owned();
        let pointer = Self { bus, session };
        pointer.call("Start", None);
        pointer
    }

    fn call(&self, method: &str, arguments: Option<glib::Variant>) {
        self.bus
            .call_sync(
                Some(REMOTE_DESKTOP),
                &self.session,
                "org.gnome.Mutter.RemoteDesktop.Session",
                method,
                arguments.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            )
            .unwrap();
    }

    /// Moves to window coordinates, correcting from the reported position so
    /// pointer acceleration cannot leave it off target.
    fn move_to(&self, position: &Cell<Option<(f64, f64)>>, x: f64, y: f64) {
        for _ in 0..40 {
            let (dx, dy) = match position.get() {
                Some((current_x, current_y)) => (x - current_x, y - current_y),
                None => (1.0, 1.0),
            };
            if position.get().is_some() && dx.abs() < 1.0 && dy.abs() < 1.0 {
                return;
            }
            self.call("NotifyPointerMotionRelative", Some((dx, dy).to_variant()));
            settle(Duration::from_millis(40));
        }
        panic!("pointer did not reach {x},{y}: {:?}", position.get());
    }

    fn click(&self) {
        const LEFT: i32 = 0x110;
        for pressed in [true, false] {
            self.call("NotifyPointerButton", Some((LEFT, pressed).to_variant()));
            settle(Duration::from_millis(40));
        }
    }
}

fn settle(duration: Duration) {
    let until = Instant::now() + duration;
    wait(|| Instant::now() >= until);
}

fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    let mut child = widget.first_child();
    while let Some(widget) = child {
        found.push(widget.clone());
        found.extend(descendants(&widget));
        child = widget.next_sibling();
    }
    found
}

/// The clickable title of a list column.
fn header_title(view: &gtk::ColumnView, title: &str) -> gtk::Widget {
    descendants(view.upcast_ref())
        .into_iter()
        .filter(|widget| {
            widget.css_name() == "button"
                && widget
                    .parent()
                    .is_some_and(|parent| parent.css_name() == "header")
        })
        .find(|widget| {
            descendants(widget).iter().any(|child| {
                child
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.label() == title)
            })
        })
        .unwrap_or_else(|| panic!("no {title} header"))
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_list_headers_sort_files_and_follow_the_sort_controls() {
    let fixture = tempfile::tempdir().unwrap();
    for (name, size) in [("a.txt", 300), ("b.txt", 10), ("c.txt", 100)] {
        std::fs::write(fixture.path().join(name), vec![b'x'; size]).unwrap();
    }
    let app = launch(fixture.path());
    // Fullscreen puts window coordinates at the screen origin.
    app.widget().fullscreen();
    let names = |app: &relm4::Controller<AppModel>| -> Vec<String> {
        app.model()
            .selection_listing(PaneId::Left)
            .map(|listing| {
                listing
                    .rows()
                    .map(|entry| entry.name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let sort = |app: &relm4::Controller<AppModel>| {
        let sort = app.model().pane(PaneId::Left).sort;
        (sort.key, sort.direction)
    };
    wait(|| names(&app) == ["a.txt", "b.txt", "c.txt"]);
    let view = app.widgets().panes[0].column_view.clone();
    let sorter = view
        .sorter()
        .and_downcast::<gtk::ColumnViewSorter>()
        .unwrap();
    let header = || {
        (
            sorter
                .primary_sort_column()
                .and_then(|column| column.id())
                .map(|id| id.to_string()),
            sorter.primary_sort_order(),
        )
    };
    wait(|| header() == (Some("name".to_owned()), gtk::SortType::Ascending));

    let position = Rc::new(Cell::new(None));
    let motion = gtk::EventControllerMotion::new();
    {
        let position = position.clone();
        motion.connect_motion(move |_, x, y| position.set(Some((x, y))));
    }
    app.widget().add_controller(motion);
    // The compositor applies fullscreen asynchronously; aim only once it has.
    wait(|| app.widget().is_fullscreen() && app.widget().width() >= 1800 && view.is_mapped());
    settle(Duration::from_millis(200));
    let pointer = Pointer::connect();
    let click = |title: &str| {
        let button = header_title(&view, title);
        // A newly enabled column can be mapped a frame before allocation.
        // Only aim the real pointer once the header has a hit area.
        wait(|| button.is_mapped() && button.width() > 0 && button.height() > 0);
        let bounds = button.compute_bounds(app.widget()).unwrap();
        pointer.move_to(
            &position,
            f64::from(bounds.x() + bounds.width() / 2.0),
            f64::from(bounds.y() + bounds.height() / 2.0),
        );
        pointer.click();
    };

    // A new column sorts ascending; clicking it again reverses the order.
    click("Size");
    wait(|| sort(&app) == (SortKey::Size, SortDirection::Ascending));
    wait(|| names(&app) == ["b.txt", "c.txt", "a.txt"]);
    click("Size");
    wait(|| sort(&app) == (SortKey::Size, SortDirection::Descending));
    wait(|| names(&app) == ["a.txt", "c.txt", "b.txt"]);
    assert_eq!(
        header(),
        (Some("size".to_owned()), gtk::SortType::Descending)
    );
    click("Name");
    wait(|| sort(&app) == (SortKey::Name, SortDirection::Ascending));
    wait(|| names(&app) == ["a.txt", "b.txt", "c.txt"]);
    assert_eq!(app.model().pane(PaneId::Right).sort.key, SortKey::Name);

    // The sort menu and commands keep the header arrows in step.
    let menu = descendants(app.widgets().panes[0].root.upcast_ref())
        .into_iter()
        .find(|widget| widget.has_css_class("sort-menu"))
        .and_downcast::<gtk::MenuButton>()
        .unwrap();
    let choose = |label: &str| {
        menu.popup();
        let popup = menu.popover().unwrap();
        let option = descendants(popup.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::ToggleButton>().ok())
            .find(|row| {
                descendants(row.upcast_ref()).iter().any(|child| {
                    child
                        .downcast_ref::<gtk::Label>()
                        .is_some_and(|text| text.text() == label)
                })
            })
            .unwrap();
        option.emit_clicked();
        wait(|| !popup.is_visible());
    };
    choose("Modified");
    wait(|| header() == (Some("modified".to_owned()), gtk::SortType::Ascending));
    choose("Descending");
    wait(|| header() == (Some("modified".to_owned()), gtk::SortType::Descending));
    // Type is a sortable column, hidden by default. Its arrow should be
    // correct when the user enables the column after sorting from the menu.
    choose("Type");
    wait(|| header() == (Some("kind".to_owned()), gtk::SortType::Descending));
    assert_eq!(sort(&app), (SortKey::Kind, SortDirection::Descending));
    let kind = sorter.primary_sort_column().unwrap();
    assert!(!kind.is_visible());
    let mut columns = app.model().list_columns.clone();
    columns.kind = true;
    app.emit(AppMsg::UpdateListColumns(columns));
    wait(|| kind.is_visible());
    assert_eq!(
        header(),
        (Some("kind".to_owned()), gtk::SortType::Descending)
    );
    click("Type");
    wait(|| sort(&app) == (SortKey::Kind, SortDirection::Ascending));
    click("Size");
    wait(|| sort(&app) == (SortKey::Size, SortDirection::Ascending));
    app.widget().close();
    wait(|| !app.widget().is_visible());
}
