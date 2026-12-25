use super::{shortcuts::shortcut_message, *};
use relm4::ComponentController;

type App = relm4::Controller<AppModel>;

const PLAIN: gdk::ModifierType = gdk::ModifierType::empty();
const CONTROL: gdk::ModifierType = gdk::ModifierType::CONTROL_MASK;
const SHIFT: gdk::ModifierType = gdk::ModifierType::SHIFT_MASK;

/// Asks the window handler directly: newer GTK does not show it the keys of a dialog.
fn window_takes(app: &App, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
    let controllers = app.widget().observe_controllers();
    (0..controllers.n_items())
        .filter_map(|index| {
            controllers
                .item(index)
                .and_downcast::<gtk::EventControllerKey>()
        })
        .any(|keys| keys.emit_by_name::<bool>("key-pressed", &[&key, &0_u32, &modifiers]))
}

fn press(widget: &impl IsA<gtk::Widget>, x: f64, y: f64) {
    let controllers = widget.observe_controllers();
    for index in 0..controllers.n_items() {
        if let Some(click) = controllers.item(index).and_downcast::<gtk::GestureClick>()
            && click.button() != gdk::BUTTON_SECONDARY
        {
            click.emit_by_name::<()>("pressed", &[&1_i32, &x, &y]);
        }
    }
}

fn by_class(root: &impl IsA<gtk::Widget>, class: &str) -> gtk::Button {
    fn find(widget: &gtk::Widget, class: &str) -> Option<gtk::Button> {
        if widget.has_css_class(class)
            && widget.is_mapped()
            && let Some(button) = widget.downcast_ref::<gtk::Button>()
        {
            return Some(button.clone());
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            if let Some(found) = find(&widget, class) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }
    ux_tests::wait(|| find(root.upcast_ref(), class).is_some());
    find(root.upcast_ref(), class).unwrap()
}

fn settle() {
    let until = Instant::now() + Duration::from_millis(150);
    ux_tests::wait(|| Instant::now() >= until);
}

fn files_focused(app: &App) -> bool {
    gtk::prelude::GtkWindowExt::focus(app.widget())
        .is_some_and(|focus| focus.is_ancestor(&app.widgets().panes[0].column_view))
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_focused_controls_and_dialogs_keep_their_keys() {
    let start = tempfile::tempdir().unwrap();
    let file = start.path().join("note.txt");
    std::fs::write(&file, "text").unwrap();
    let app = ux_tests::launch(start.path());
    app.emit(AppMsg::ExecuteCommand(CommandId::TogglePreview));
    app.emit(AppMsg::ExecuteCommand(CommandId::SelectAll));
    ux_tests::wait(|| app.model().pane(PaneId::Left).selection.len() == 1);
    ux_tests::wait(|| app.model().preview_visible && !app.model().preview_state.loading);
    let own = [
        (gdk::Key::Return, PLAIN),
        (gdk::Key::KP_Enter, PLAIN),
        (gdk::Key::space, PLAIN),
        (gdk::Key::Up, PLAIN),
        (gdk::Key::Down, PLAIN),
        (gdk::Key::Home, PLAIN),
        (gdk::Key::Page_Down, PLAIN),
        (gdk::Key::Tab, PLAIN),
        (gdk::Key::BackSpace, PLAIN),
        (gdk::Key::Insert, PLAIN),
        (gdk::Key::asterisk, PLAIN),
        (gdk::Key::a, PLAIN),
        (gdk::Key::Down, SHIFT),
        (gdk::Key::Delete, PLAIN),
        (gdk::Key::Delete, SHIFT),
        (gdk::Key::F8, PLAIN),
    ];
    for class in ["sidebar-row", "tab-select", "tab-close", "inspector-tab"] {
        assert!(by_class(app.widget(), class).grab_focus());
        for (key, modifiers) in own {
            assert!(!window_takes(&app, key, modifiers), "{class}: {key:?}");
        }
        assert!(by_class(app.widget(), class).is_focus());
        // Shortcuts of the window go on working from there.
        assert!(window_takes(&app, gdk::Key::a, CONTROL), "{class}");
        let model = app.model();
        for (key, command) in [
            (gdk::Key::F5, CommandId::Copy),
            (gdk::Key::F2, CommandId::Rename),
            (gdk::Key::Escape, CommandId::ClearLayered),
            (gdk::Key::Menu, CommandId::CommandPalette),
        ] {
            let focus = gtk::prelude::GtkWindowExt::focus(app.widget());
            let message = shortcut_message(&model.keymap, focus.as_ref(), key, PLAIN);
            let sidebar_menu = class == "sidebar-row" && key == gdk::Key::Menu;
            assert_eq!(
                matches!(message, Some(AppMsg::ExecuteCommand(found)) if found == command),
                !sidebar_menu,
                "{class}: {key:?}"
            );
        }
    }

    app.widgets().panes[0].focus_files(app.model().pane(PaneId::Left));
    let focus = gtk::prelude::GtkWindowExt::focus(app.widget());
    for (key, command) in [
        (gdk::Key::Delete, CommandId::Trash),
        (gdk::Key::Return, CommandId::Open),
        (gdk::Key::space, CommandId::QuickLook),
    ] {
        let message = shortcut_message(&app.model().keymap, focus.as_ref(), key, PLAIN);
        assert!(matches!(message, Some(AppMsg::ExecuteCommand(found)) if found == command));
    }

    let (dialog, text) = ux_tests::open_quick_edit(&app, &file);
    let sheet = AlertSheet::new(Some("Question"), None);
    sheet.add_response("no", "No");
    sheet.add_response("yes", "Yes");
    let dialog_keys = own.into_iter().chain([
        (gdk::Key::Escape, PLAIN),
        (gdk::Key::a, CONTROL),
        (gdk::Key::v, CONTROL),
        (gdk::Key::z, CONTROL),
        (gdk::Key::plus, CONTROL),
        (gdk::Key::F5, PLAIN),
    ]);
    assert!(text.grab_focus());
    for (key, modifiers) in dialog_keys.clone() {
        assert!(!window_takes(&app, key, modifiers), "editor: {key:?}");
    }
    dialog.force_close();
    ux_tests::wait(|| app.widget().visible_dialog().is_none());
    sheet.present(Some(app.widget()));
    ux_tests::wait(|| app.widget().visible_dialog().is_some());
    let alert = app.widget().visible_dialog().unwrap();
    for label in ["No", "Yes"] {
        assert!(ux_tests::button(&alert, label).unwrap().grab_focus());
        for (key, modifiers) in dialog_keys.clone() {
            assert!(!window_takes(&app, key, modifiers), "{label}: {key:?}");
        }
    }
    assert!(file.exists());
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_text_size_keys_work_in_files_fields_and_the_terminal() {
    const ALT: gdk::ModifierType = gdk::ModifierType::ALT_MASK;
    let start = tempfile::tempdir().unwrap();
    std::fs::write(start.path().join("note.txt"), "text").unwrap();
    let app = ux_tests::launch(start.path());
    let size = || app.model().text_size;
    let press_until = |key, modifiers, expected: u16| {
        let focus = gtk::prelude::GtkWindowExt::focus(app.widget());
        assert!(window_takes(&app, key, modifiers), "{key:?}");
        ux_tests::wait(|| size() == expected);
        settle();
        let after = gtk::prelude::GtkWindowExt::focus(app.widget());
        assert_eq!(focus, after, "{key:?} moved the focus");
    };
    // On many keyboards plus needs Shift.
    let round = || {
        press_until(gdk::Key::plus, CONTROL, 110);
        press_until(gdk::Key::plus, CONTROL | SHIFT, 125);
        press_until(gdk::Key::KP_Add, CONTROL, 150);
        press_until(gdk::Key::minus, CONTROL, 125);
        press_until(gdk::Key::KP_Subtract, CONTROL, 110);
        press_until(gdk::Key::_0, CONTROL, 100);
        press_until(gdk::Key::minus, CONTROL, 90);
        press_until(gdk::Key::KP_0, CONTROL, 100);
    };
    app.widgets().panes[0].focus_files(app.model().pane(PaneId::Left));
    ux_tests::wait(|| files_focused(&app));
    round();
    assert!(by_class(app.widget(), "tab-select").grab_focus());
    round();
    app.widgets().panes[0].focus_location();
    settle();
    let focus = gtk::prelude::GtkWindowExt::focus(app.widget()).unwrap();
    assert!(focus.is::<gtk::Editable>());
    round();

    app.emit(AppMsg::NewTerminal);
    ux_tests::wait(|| {
        let model = app.model();
        model.terminal_tabs.len() == 1 && model.terminal_tabs.iter().all(|tab| !tab.starting)
    });
    assert!(app.widgets().terminal.surface.grab_focus());
    let columns = || {
        let model = app.model();
        let screen = model.terminal_tabs[0].screen.borrow();
        screen.parser.screen().size().1
    };
    settle();
    let designed = columns();
    press_until(gdk::Key::plus, CONTROL, 110);
    ux_tests::wait(|| columns() < designed);
    press_until(gdk::Key::_0, CONTROL, 100);
    ux_tests::wait(|| columns() == designed);
    round();
    assert!(!window_takes(&app, gdk::Key::plus, PLAIN));
    assert!(!window_takes(&app, gdk::Key::c, CONTROL));

    // The ends of the range, and the size a new window starts with.
    for expected in [90, 80, 80] {
        press_until(gdk::Key::minus, CONTROL, expected);
    }
    ux_tests::wait_until_saved("text_size = 80");
    press_until(gdk::Key::_0, CONTROL, 100);

    // Modern selects by pattern with Ctrl+Plus, so the text size takes Alt as well there.
    app.emit(AppMsg::ExecuteCommand(CommandId::ModernKeymap));
    ux_tests::wait(|| app.model().keymap.profile() == KeymapProfile::Modern);
    let keymap = app.model().keymap.clone();
    assert_eq!(
        keymap.binding_label(CommandId::IncreaseTextSize),
        "Ctrl+Alt++ / Ctrl+Alt+Num +"
    );
    let pattern = keymap.command_for(gdk::Key::plus, CONTROL);
    assert_eq!(pattern, Some(CommandId::SelectGlob));
    press_until(gdk::Key::plus, CONTROL | ALT, 110);
    press_until(gdk::Key::minus, CONTROL | ALT, 100);
    press_until(gdk::Key::KP_Add, CONTROL | ALT, 110);
    press_until(gdk::Key::_0, CONTROL, 100);

    // A letter chosen for it is still typed into text fields and the terminal.
    keymap.assign(CommandId::IncreaseTextSize, Some("z"));
    assert!(!window_takes(&app, gdk::Key::z, PLAIN));
    app.widgets().panes[0].focus_location();
    settle();
    assert!(!window_takes(&app, gdk::Key::z, PLAIN));
    assert_eq!(size(), 100);

    app.emit(AppMsg::ExecuteCommand(CommandId::ClassicKeymap));
    ux_tests::wait(|| app.model().keymap.profile() == KeymapProfile::Classic);
    app.emit(AppMsg::ExecuteCommand(CommandId::ShortcutReference));
    ux_tests::wait(|| app.widget().visible_dialog().is_some());
    let focus = || gtk::prelude::GtkWindowExt::focus(app.widget());
    ux_tests::wait(|| focus().is_some_and(|focus| focus.is::<gtk::Text>()));
    focus()
        .and_downcast::<gtk::Text>()
        .unwrap()
        .set_text("text size");
    let shortcuts = app.widget().visible_dialog().unwrap();
    let all = COMMANDS.iter().filter(|command| command.available).count();
    ux_tests::wait(|| !ux_tests::has_text(&shortcuts, &all.to_string()));
    settle();
    if let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") {
        ux_tests::window_texture(app.widget())
            .save_to_png(std::path::Path::new(&directory).join("snapshots/text-size-keys.png"))
            .unwrap();
    }
    app.widget().visible_dialog().unwrap().force_close();
    app.emit(AppMsg::CloseAllTerminals);
    settle();
    app.widget().close();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_clicking_a_button_leaves_the_keyboard_with_the_files() {
    let start = tempfile::tempdir().unwrap();
    std::fs::write(start.path().join("note.txt"), "text").unwrap();
    let app = ux_tests::launch(start.path());
    let click = |button: &gtk::Button| {
        let at = || {
            let (x, y) = (button.width() as f32 / 2.0, button.height() as f32 / 2.0);
            let point = button.compute_point(app.widget(), &gtk::graphene::Point::new(x, y));
            point.map(|point| (f64::from(point.x()), f64::from(point.y())))
        };
        // The window needs a moment to lay out its parts.
        ux_tests::wait(|| {
            at().is_some_and(|(x, y)| {
                let hit = app.widget().pick(x, y, gtk::PickFlags::DEFAULT);
                hit.is_some_and(|hit| hit.is_ancestor(button) || &hit == button)
            })
        });
        let (x, y) = at().unwrap();
        press(app.widget(), x, y);
        press(button, 1.0, 1.0);
    };
    for class in [
        "sidebar-row",
        "tab-select",
        "topbar-search-button",
        "breadcrumb-button",
    ] {
        let button = by_class(app.widget(), class);
        app.widgets().panes[0].focus_files(app.model().pane(PaneId::Left));
        ux_tests::wait(|| files_focused(&app));
        click(&button);
        assert!(files_focused(&app), "{class}");
        assert!(window_takes(&app, gdk::Key::Down, PLAIN));
        // Elsewhere a click moves the focus as usual, so that text fields are left.
        app.widgets().panes[0].focus_location();
        click(&button);
        assert!(button.is_focus(), "{class}");
    }
}
