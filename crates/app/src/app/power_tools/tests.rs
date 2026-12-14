use super::*;
use relm4::{Component, ComponentController};

fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let context = glib::MainContext::default();
    while crate::app::ux_tests::dialog_opening() || !ready() {
        assert!(Instant::now() < deadline, "Power tool UI timed out");
        while context.pending() {
            context.iteration(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
}
fn children(root: &impl IsA<gtk::Widget>) -> Vec<gtk::Widget> {
    let mut result = vec![root.as_ref().clone()];
    let mut child = root.as_ref().first_child();
    while let Some(widget) = child {
        result.extend(children(&widget));
        child = widget.next_sibling();
    }
    result
}
fn button(dialog: &adw::Dialog, text: &str) -> gtk::Button {
    children(dialog)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| b.label().as_deref() == Some(text))
        .unwrap_or_else(|| panic!("Missing button {text}"))
}
fn entry(dialog: &adw::Dialog, prefix: &str) -> gtk::Entry {
    children(dialog)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Entry>().ok())
        .find(|e| e.placeholder_text().is_some_and(|s| s.starts_with(prefix)))
        .unwrap()
}
fn text(dialog: &adw::Dialog, part: &str) -> bool {
    children(dialog)
        .iter()
        .filter_map(|w| w.downcast_ref::<gtk::Label>())
        .any(|l| l.text().contains(part))
}
fn table(dialog: &adw::Dialog) -> gtk::ColumnView {
    children(dialog)
        .into_iter()
        .find_map(|w| w.downcast::<gtk::ColumnView>().ok())
        .unwrap()
}
fn capture(window: &adw::ApplicationWindow, name: &str) {
    let deadline = Instant::now() + Duration::from_millis(250);
    let context = glib::MainContext::default();
    while Instant::now() < deadline {
        while context.pending() {
            context.iteration(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
    let snapshot = gtk::Snapshot::new();
    window.snapshot_child(
        &gtk::prelude::GtkWindowExt::child(window).unwrap(),
        &snapshot,
    );
    window
        .renderer()
        .unwrap()
        .render_texture(snapshot.to_node().unwrap(), None)
        .save_to_png(
            std::path::Path::new(&std::env::var_os("COMMANDER_TEST_ARTIFACTS").unwrap())
                .join(format!("snapshots/{name}.png")),
        )
        .unwrap();
}
fn snapshot(window: &adw::ApplicationWindow, name: &str) {
    let dialog = window.visible_dialog().unwrap();
    let nodes = children(&dialog);
    assert!(dialog.has_css_class("utility-dialog"));
    assert!(nodes.iter().any(
        |widget| widget.has_css_class("window-close") && widget.has_css_class("window-action")
    ));
    let body = nodes
        .iter()
        .find(|widget| widget.has_css_class("dialog-body"))
        .unwrap();
    let footer = nodes
        .iter()
        .find(|widget| widget.has_css_class("dialog-actions"))
        .unwrap();
    assert_eq!(
        body.parent(),
        footer.parent(),
        "Footer must sit outside the inset body"
    );
    assert!(!table(&dialog).shows_column_separators());
    let width = dialog.content_width();
    capture(window, name);
    theme::apply_appearance(AppearanceMode::Light);
    dialog.set_content_width(620);
    capture(window, &format!("{name}-compact-light"));
    for widget in children(&dialog) {
        if widget.is_mapped()
            && (widget.has_css_class("dialog-button") || widget.is::<gtk::Entry>())
        {
            let bounds = widget.compute_bounds(&dialog).unwrap();
            assert!(
                bounds.x() >= 0.0 && bounds.x() + bounds.width() <= dialog.width() as f32 + 1.0,
                "Control overflow in {}",
                dialog.title()
            );
        }
    }
    dialog.set_content_width(width);
    theme::apply_appearance(AppearanceMode::Dark);
}

fn launch_pair(left: &std::path::Path, right: &std::path::Path) -> relm4::Controller<AppModel> {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(left.into()),
                right: Some(right.into()),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(SessionState {
                sidebar_visible: false,
                preview_visible: false,
                window_width: 1160,
                window_height: 860,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    wait(|| !app.model().pane(PaneId::Left).loading && !app.model().pane(PaneId::Right).loading);
    app.emit(AppMsg::ExecuteCommand(CommandId::SelectAll));
    wait(|| app.model().pane(PaneId::Left).selection.len() == 2);
    app
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_power_tools_preview_duplicates_and_compare() {
    let fixture = tempfile::tempdir().unwrap();
    let left = fixture.path().join("left");
    let right = fixture.path().join("right");
    std::fs::create_dir(&left).unwrap();
    std::fs::create_dir(&right).unwrap();
    std::fs::write(left.join("a.txt"), "first\nlast\n").unwrap();
    std::fs::write(left.join("b.txt"), "first\nlast\n").unwrap();
    std::fs::write(right.join("a.txt"), "first\nnew line\nlast\n").unwrap();
    let app = launch_pair(&left, &right);
    app.emit(AppMsg::ExecuteCommand(CommandId::BatchRename));
    wait(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    assert!(!button(&dialog, "Rename items").is_sensitive());
    // Item kinds and existing names are read off the GTK thread.
    wait(|| text(&dialog, "Items: 2"));
    let regex = children(&dialog)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::CheckButton>().ok())
        .find(|b| b.label().as_deref() == Some("Regular expression"))
        .unwrap();
    regex.set_active(true);
    entry(&dialog, "Text to find").set_text("[");
    assert!(!button(&dialog, "Rename items").is_sensitive());
    assert!(entry(&dialog, "Text to find").has_css_class("error"));
    wait(|| {
        notifications::test_messages()
            .iter()
            .any(|message| message.contains("Invalid regular expression"))
    });
    assert!(
        children(&dialog)
            .iter()
            .filter(|w| w.has_css_class("file-tool-summary"))
            .filter_map(|w| w.downcast_ref::<gtk::Label>())
            .all(|label| !label.text().contains("Invalid regular expression"))
    );
    regex.set_active(false);
    entry(&dialog, "Text to find").set_text("a");
    entry(&dialog, "Replacement").set_text("b");
    assert!(!button(&dialog, "Rename items").is_sensitive());
    assert!(text(&dialog, "Conflicts: 1") || text(&dialog, "Conflicts: 2"));
    entry(&dialog, "Replacement").set_text("renamed");
    assert!(button(&dialog, "Rename items").is_sensitive());
    // Capture the settled preview after the transient validation toast expires.
    wait(|| !text(&dialog, "Invalid regular expression"));
    snapshot(app.widget(), "rename-live-preview");
    button(&dialog, "Rename items").emit_clicked();
    wait(|| left.join("renamed.txt").exists() && app.widget().visible_dialog().is_none());
    app.emit(AppMsg::ExecuteCommand(CommandId::Undo));
    wait(|| left.join("a.txt").exists());

    duplicates(
        PaneId::Left,
        Arc::clone(&app.model().vfs),
        VPath::from(left.as_path()),
        app.sender().clone(),
    );
    wait(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    button(&dialog, "Scan folder").emit_clicked();
    wait(|| text(&dialog, "1 duplicate group"));
    assert_eq!(table(&dialog).model().unwrap().n_items(), 2);
    let selection = table(&dialog).model().unwrap();
    let trash = button(&dialog, "Move to Trash");
    assert!(!trash.is_sensitive());
    button(&dialog, "Select extras").emit_clicked();
    assert_eq!(selection.selection().size(), 1);
    assert!(trash.is_sensitive());
    assert!(text(&dialog, "11 B of 11 B reclaimable"));
    snapshot(app.widget(), "duplicate-groups");
    assert_eq!(action_labels(&dialog).len(), 2);
    assert!(action_labels(&dialog).contains(&"Keep".to_string()));
    assert!(action_labels(&dialog).contains(&"Move to Trash".to_string()));
    button(&dialog, "Clear").emit_clicked();
    assert!(text(&dialog, "0 B of 11 B reclaimable"));
    assert!(!trash.is_sensitive());
    wait(|| action_labels(&dialog) == ["Keep", "Keep"]);
    selection.select_all();
    assert!(!trash.is_sensitive());
    assert!(text(&dialog, "Keep at least one copy in group #1"));
    selection.select_item(0, true);
    button(&dialog, "Preview").emit_clicked();
    wait(|| {
        app.widget()
            .visible_dialog()
            .is_some_and(|d| d.has_css_class("quick-look-dialog"))
    });
    app.widget().visible_dialog().unwrap().close();
    wait(|| app.widget().visible_dialog().as_ref() == Some(&dialog));
    trash.emit_clicked();
    wait(|| app.widget().visible_dialog().is_some_and(|d| d != dialog));
    let review = app.widget().visible_dialog().unwrap();
    wait(|| action_labels(&review).len() == 2);
    assert_eq!(action_labels(&review), ["Move to Trash", "Keep"]);
    assert!(text(&review, "1 file · 11 B · 1 group"));
    capture(app.widget(), "duplicate-confirm-dark");
    button(&review, "Cancel").emit_clicked();
    wait(|| app.widget().visible_dialog().as_ref() == Some(&dialog));
    assert!(left.join("a.txt").exists());
    button(&dialog, "Scan folder").emit_clicked();
    wait(|| text(&dialog, "1 duplicate group"));
    assert!(!trash.is_sensitive());
    assert_eq!(selection.selection().size(), 0);
    selection.select_item(1, true);
    trash.emit_clicked();
    wait(|| app.widget().visible_dialog().is_some_and(|d| d != dialog));
    button(&app.widget().visible_dialog().unwrap(), "Move to Trash").emit_clicked();
    wait(|| {
        app.widget().visible_dialog().is_none()
            && !left.join("b.txt").exists()
            && app.model().active_operations == 0
    });
    assert_eq!(
        std::fs::read_to_string(left.join("a.txt")).unwrap(),
        "first\nlast\n"
    );
    app.emit(AppMsg::ExecuteCommand(CommandId::Undo));
    wait(|| left.join("b.txt").exists() && !app.model().history_busy);

    compare(
        Arc::clone(&app.model().vfs),
        VPath::from(left.join("a.txt")),
        VPath::from(right.join("a.txt")),
    );
    wait(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    wait(|| text(&dialog, "Difference groups: 1"));
    button(&dialog, "Next difference").emit_clicked();
    assert_eq!(table(&dialog).model().unwrap().n_items(), 3);
    snapshot(app.widget(), "file-differences");
    dialog.close();
    wait(|| app.widget().visible_dialog().is_none());

    app.widget().close();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_power_tools_batch_rename_chains_presets_and_manual_order() {
    use crate::app::ux_tests::{button as named, descendant};
    use std::fs;
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fs::write(dir.join("a.txt"), "A").unwrap();
    fs::write(dir.join("b.txt"), "BB").unwrap();
    let app = launch_pair(dir, dir);
    let open = || {
        app.emit(AppMsg::ExecuteCommand(CommandId::BatchRename));
        wait(|| {
            app.widget()
                .visible_dialog()
                .is_some_and(|d| d.is_mapped() && d.width() > 0 && text(&d, "Items: 2"))
        });
        app.widget().visible_dialog().unwrap()
    };
    let menu = |dialog: &adw::Dialog, title: &str| {
        let button = children(dialog)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::MenuButton>().ok())
            .find(|b| b.label().as_deref() == Some(title))
            .unwrap();
        button.grab_focus();
        button.popup();
        let popup = button.popover().unwrap();
        wait(|| popup.is_mapped() && popup.width() > 0);
        popup
    };
    let names = |dialog: &adw::Dialog| {
        let model = table(dialog).model().unwrap();
        (0..model.n_items())
            .map(|i| {
                let item = model
                    .item(i)
                    .unwrap()
                    .downcast::<glib::BoxedAnyObject>()
                    .unwrap();
                item.borrow::<Vec<String>>()[1].clone()
            })
            .collect::<Vec<_>>()
    };
    let dialog = open();
    let method = |label: &str| {
        children(&dialog)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::ToggleButton>().ok())
            .find(|b| b.label().as_deref() == Some(label))
            .unwrap()
            .set_active(true);
    };
    let step = |label: &str| {
        children(&dialog)
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Button>().ok())
            .find(|b| b.tooltip_text().as_deref() == Some(label))
            .unwrap()
            .emit_clicked();
    };
    let selector = children(&dialog)
        .into_iter()
        .find(|w| w.widget_name() == "rename-step")
        .unwrap()
        .downcast::<gtk::DropDown>()
        .unwrap();
    method("Add Text");
    entry(&dialog, "Text before").set_text("photo-");
    button(&dialog, "Add step").emit_clicked();
    method("Number & Fields");
    let template = entry(&dialog, "Template");
    template.set_text("{n}-{name}-{date}");
    snapshot(app.widget(), "rename-chain");
    template.select_region(11, -1);
    let picker = menu(&dialog, "Insert field");
    named(&picker, "insert-{size}").unwrap().emit_clicked();
    wait(|| !picker.is_visible());
    assert_eq!(names(&dialog), ["01-photo-a-1.txt", "02-photo-b-2.txt"]);
    step("Move step earlier");
    assert_eq!(names(&dialog), ["photo-01-a-1.txt", "photo-02-b-2.txt"]);
    step("Move step later");
    template.set_text("{unknown}");
    selector.set_selected(0);
    assert!(!button(&dialog, "Rename items").is_sensitive());
    assert!(text(&dialog, "Check step 2"));
    selector.set_selected(1);
    assert!(template.has_css_class("error"));
    template.set_text("{n}-{name}-{size}");
    button(&dialog, "Add step").emit_clicked();
    step("Remove step");
    assert_eq!(selector.selected(), 1);
    assert_eq!(names(&dialog), ["01-photo-a-1.txt", "02-photo-b-2.txt"]);
    let pop = menu(&dialog, "Presets");
    descendant::<gtk::Entry>(&pop)
        .unwrap()
        .set_text("Photos v1.2");
    named(&pop, "Save").unwrap().emit_clicked();
    wait(|| !pop.is_visible() && app.model().rename_presets.contains_key("Photos v1.2"));
    dialog.close();
    wait(|| app.widget().visible_dialog().is_none());

    let dialog = open();
    button(&dialog, "Move down").emit_clicked();
    assert_eq!(names(&dialog), ["b.txt", "a.txt"]);
    button(&dialog, "Reset order").emit_clicked();
    assert_eq!(names(&dialog), ["a.txt", "b.txt"]);
    let controllers = table(&dialog).observe_controllers();
    let keys = (0..controllers.n_items())
        .filter_map(|i| {
            controllers
                .item(i)
                .and_downcast::<gtk::EventControllerKey>()
        })
        .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .unwrap();
    assert!(keys.emit_by_name::<bool>(
        "key-pressed",
        &[&gdk::Key::Down, &0_u32, &gdk::ModifierType::ALT_MASK]
    ));
    assert!(button(&dialog, "Move up").is_sensitive());
    let pop = menu(&dialog, "Presets");
    named(&pop, "load-rename-preset").unwrap().emit_clicked();
    wait(|| !pop.is_visible());
    assert_eq!(names(&dialog), ["01-photo-b-2.txt", "02-photo-a-1.txt"]);
    assert!(dir.join("a.txt").is_file() && dir.join("b.txt").is_file());
    button(&dialog, "Rename items").emit_clicked();
    wait(|| app.widget().visible_dialog().is_none() && dir.join("02-photo-a-1.txt").is_file());
    assert_eq!(fs::read(dir.join("01-photo-b-2.txt")).unwrap(), b"BB");
    assert_eq!(fs::read(dir.join("02-photo-a-1.txt")).unwrap(), b"A");
    app.emit(AppMsg::ExecuteCommand(CommandId::Undo));
    wait(|| dir.join("a.txt").is_file() && dir.join("b.txt").is_file());
    assert_eq!(fs::read(dir.join("a.txt")).unwrap(), b"A");
    assert_eq!(fs::read(dir.join("b.txt")).unwrap(), b"BB");

    // Reuse the pane preset on search hits with identical names in different folders.
    let other = dir.join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("a.txt"), "CCC").unwrap();
    let hits = [dir.join("a.txt"), other.join("a.txt")]
        .into_iter()
        .map(|path| SearchHit {
            path: VPath::from(path),
            kind: EntryKind::File,
            size: 0,
            path_match: None,
            content_match: None,
        })
        .collect();
    app.emit(AppMsg::SearchAction(search_actions::Request {
        command: CommandId::BatchRename,
        hits,
        pane: PaneId::Left,
        destination: VPath::from(dir),
    }));
    wait(|| {
        app.widget()
            .visible_dialog()
            .is_some_and(|d| d.is_mapped() && d.width() > 0 && text(&d, "Items: 2"))
    });
    let dialog = app.widget().visible_dialog().unwrap();
    let second = table(&dialog)
        .model()
        .unwrap()
        .item(1)
        .unwrap()
        .downcast::<glib::BoxedAnyObject>()
        .unwrap();
    assert!(second.borrow::<Vec<String>>()[0].ends_with("/other/a.txt"));
    let pop = menu(&dialog, "Presets");
    named(&pop, "load-rename-preset").unwrap().emit_clicked();
    wait(|| !pop.is_visible());
    assert_eq!(names(&dialog), ["01-photo-a-1.txt", "02-photo-a-3.txt"]);
    let pop = menu(&dialog, "Presets");
    named(&pop, "remove-rename-preset").unwrap().emit_clicked();
    wait(|| !pop.is_visible() && app.model().rename_presets.is_empty());
    dialog.close();
    wait(|| app.widget().visible_dialog().is_none());
    assert!(other.join("a.txt").is_file());
    app.widget().close();
}

fn action_labels(dialog: &adw::Dialog) -> Vec<String> {
    children(dialog)
        .iter()
        .filter(|widget| widget.is_mapped() && widget.has_css_class("duplicate-action"))
        .filter_map(|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .map(|label| label.text().to_string())
        })
        .collect()
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_power_tools_duplicate_review_keeps_original_group_numbers_and_totals() {
    let root = tempfile::tempdir().unwrap();
    for (name, data) in [
        ("first.txt", "abcdefghij"),
        ("copy.txt", "abcdefghij"),
        ("second.txt", "abc"),
        ("second-copy.txt", "abc"),
        ("second-other.txt", "abc"),
    ] {
        std::fs::write(root.path().join(name), data).unwrap();
    }
    let app = ux_tests::launch(root.path());
    duplicates(
        PaneId::Left,
        Arc::clone(&app.model().vfs),
        VPath::from(root.path()),
        app.sender().clone(),
    );
    wait(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    button(&dialog, "Scan folder").emit_clicked();
    wait(|| text(&dialog, "2 duplicate groups"));
    let selection = table(&dialog).model().unwrap();
    selection.select_item(3, true);
    assert!(text(&dialog, "3 B of 16 B reclaimable"));
    selection.select_item(4, false);
    assert!(text(
        &dialog,
        "6 B of 16 B reclaimable · 2 selected in 1 group"
    ));
    let trash = button(&dialog, "Move to Trash");
    trash.emit_clicked();
    wait(|| app.widget().visible_dialog().is_some_and(|d| d != dialog));
    let review = app.widget().visible_dialog().unwrap();
    wait(|| action_labels(&review).len() == 3);
    assert_eq!(
        action_labels(&review),
        ["Keep", "Move to Trash", "Move to Trash"]
    );
    assert!(text(&review, "#2"));
    assert!(!text(&review, "#1"));
    apply_appearance(AppearanceMode::Light);
    capture(app.widget(), "duplicate-review-light");
    button(&review, "Cancel").emit_clicked();
    wait(|| app.widget().visible_dialog().as_ref() == Some(&dialog));
    assert_eq!(selection.selection().size(), 2);
    selection.select_item(1, false);
    assert!(text(
        &dialog,
        "16 B of 16 B reclaimable · 3 selected in 2 groups"
    ));
    dialog.set_content_width(620);
    dialog.set_content_height(510);
    // The alert leaves visible_dialog() before its closing transition ends.
    // The parent can take keyboard focus once it owns input again.
    wait(|| !review.is_mapped() && trash.is_sensitive());
    app.widget().set_focus_visible(true);
    assert!(trash.grab_focus());
    assert_eq!(
        dialog.focus().as_ref(),
        Some(trash.upcast_ref()),
        "keyboard target in the duplicate dialog"
    );
    capture(app.widget(), "duplicate-partial-compact-light");
    for widget in children(&dialog)
        .iter()
        .filter(|w| w.is_mapped() && w.has_css_class("duplicate-action"))
    {
        assert!(
            !widget
                .downcast_ref::<gtk::Label>()
                .unwrap()
                .layout()
                .is_ellipsized()
        );
    }
    selection.select_item(0, false);
    assert!(!trash.is_sensitive());
    assert!(text(&dialog, "Keep at least one copy in group #1"));
    button(&dialog, "Clear").emit_clicked();
    assert!(text(&dialog, "0 B of 16 B reclaimable"));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 5);
    dialog.close();
    app.widget().close();
}
