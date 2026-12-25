use super::*;
use relm4::{Component, ComponentController};

// AdwDialog 1.5 opens its sheet on the second frame after mapping. A click
// or close sent before then can be lost even though visible_dialog() is set.
// Track only the top dialog and let the usual bounded test waits drive GTK.
thread_local! {
    static OPENING: RefCell<Option<glib::WeakRef<adw::Dialog>>> = const { RefCell::new(None) };
}

pub(super) fn track_dialog_presentation(window: &adw::ApplicationWindow) {
    if adw::minor_version() >= 6 {
        return;
    }
    window.connect_visible_dialog_notify(|window| {
        let dialog = window.visible_dialog();
        OPENING.replace(dialog.as_ref().map(|d| d.downgrade()));
        if let Some(dialog) = dialog {
            let ticks = Cell::new(0);
            dialog.add_tick_callback(move |dialog, _| {
                ticks.set(ticks.get() + 1);
                if ticks.get() < 3 {
                    return glib::ControlFlow::Continue;
                }
                OPENING.with_borrow_mut(|pending| {
                    if pending.as_ref().and_then(glib::WeakRef::upgrade).as_ref() == Some(dialog) {
                        *pending = None;
                    }
                });
                glib::ControlFlow::Break
            });
        }
    });
}

pub(super) fn dialog_opening() -> bool {
    OPENING.with_borrow(|pending| pending.as_ref().and_then(glib::WeakRef::upgrade).is_some())
}

// A model update can finish before GTK allocates the next frame. Keep the
// requested widget and let the main loop render it before saving the image.
#[track_caller]
pub(super) fn snapshot_node(child: &impl IsA<gtk::Widget>) -> gtk::gsk::RenderNode {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snapshot = gtk::Snapshot::new();
        child
            .parent()
            .expect("attached snapshot target")
            .snapshot_child(child, &snapshot);
        if let Some(node) = snapshot.to_node() {
            return node;
        }
        assert!(
            Instant::now() < deadline,
            "No rendered frame for {}",
            child.type_()
        );
        child.queue_draw();
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(5));
    }
}

#[track_caller]
pub(super) fn window_texture(window: &adw::ApplicationWindow) -> gdk::Texture {
    let child = gtk::prelude::GtkWindowExt::child(window).unwrap();
    window
        .renderer()
        .unwrap()
        .render_texture(snapshot_node(&child), None)
}

pub(super) fn launch(path: &std::path::Path) -> relm4::Controller<AppModel> {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(path.into()),
                right: Some(path.into()),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(SessionState {
                preview_visible: false,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    wait(|| app.model().panes.iter().all(|pane| !pane.loading));
    app
}
#[track_caller]
pub(super) fn wait(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while crate::app::ux_tests::dialog_opening() || !check() {
        assert!(Instant::now() < deadline, "UI condition timed out");
        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
}
/// Waits until the settings file has this line. Saves wait for the disk, which can take
/// long while it still writes something large, such as a fresh copy of the tests.
pub(super) fn wait_until_saved(line: &str) {
    let file = crate::session::state_directory()
        .unwrap()
        .join("session.toml");
    let deadline = Instant::now() + Duration::from_secs(60);
    let saved = || std::fs::read_to_string(&file).is_ok_and(|text| text.contains(line));
    while !saved() {
        assert!(Instant::now() < deadline, "{line} was not saved");
        thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn button(widget: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
    let widget = widget.as_ref();
    if let Some(button) = widget.downcast_ref::<gtk::Button>()
        && (button.label().as_deref() == Some(label) || button.widget_name().as_str() == label)
    {
        return Some(button.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(found) = button(&widget, label) {
            return Some(found);
        }
    }
    None
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_transfer_retry_keeps_previous_error_and_only_copies_remaining_files() {
    let fixture = tempfile::tempdir().unwrap();
    let destination = fixture.path().join("destination");
    std::fs::create_dir(&destination).unwrap();
    let completed = fixture.path().join("completed");
    let remaining = fixture.path().join("remaining");
    std::fs::write(&completed, b"already transferred").unwrap();
    std::fs::write(&remaining, b"still to transfer").unwrap();
    let first = OperationEngine::default()
        .spawn_copy(
            vec![completed.clone().into()],
            destination.clone().into(),
            ScanOptions::default(),
            TransferOptions::default(),
        )
        .join();
    assert_eq!(first.state, JobState::Done);
    let copied: VPath = destination.join("completed").into();
    let identity = LocalFs.stat(&copied, false).unwrap().identity;
    let app = launch(fixture.path());
    let previous = first.id;
    app.state().get_mut().model.operations.insert(
        previous,
        OperationStatus {
            recovery: RetryState {
                records: first.outcome.transfers,
                ready: true,
                retried: false,
                ..RetryState::default()
            },
            phase: JobPhase::Copying,
            kind: OperationKind::Files(JobKind::Copy),
            state: JobState::Failed,
            progress: JobProgress::default(),
            control: JobControl::new(),
            commands: std::sync::mpsc::channel().0,
            retry: OperationRetry::Copy {
                pane: PaneId::Left,
                sources: vec![completed.into(), remaining.into()],
                destination: destination.clone().into(),
            },
            waiting_for_conflict: false,
            error: Some("Server disconnected during the previous attempt".into()),
        },
    );
    app.emit(AppMsg::RetryOperation(previous));
    app.emit(AppMsg::RetryOperation(previous));
    wait(|| app.model().operations.len() == 2 && app.model().active_operations == 0);
    assert_eq!(
        app.model().operations[&previous].error.as_deref(),
        Some("Server disconnected during the previous attempt")
    );
    assert!(app.model().operations[&previous].recovery.retried);
    assert_eq!(
        app.model()
            .operations
            .iter()
            .find(|(id, _)| **id != previous)
            .unwrap()
            .1
            .state,
        JobState::Done
    );
    assert!(
        app.widget().visible_dialog().is_none(),
        "retry should not ask to overwrite verified completed files"
    );
    assert_eq!(LocalFs.stat(&copied, false).unwrap().identity, identity);
    assert_eq!(
        std::fs::read(destination.join("remaining")).unwrap(),
        b"still to transfer"
    );
    app.widget().close();
    wait(|| !app.widget().is_visible());
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_double_click_beside_tabs_opens_a_new_tab() {
    let fixture = tempfile::tempdir().unwrap();
    let app = launch(fixture.path());
    let bar = app.widgets().panes[0].tab_bar.clone();
    wait(|| bar.width() > 0 && bar.first_child().is_some());
    let gesture = bar
        .observe_controllers()
        .into_iter()
        .filter_map(|controller| controller.ok()?.downcast::<gtk::GestureClick>().ok())
        .next()
        .unwrap();
    let double_click = |x: f64| gesture.emit_by_name::<()>("pressed", &[&2i32, &x, &4.0f64]);
    let tabs = || app.model().pane(PaneId::Left).tabs.len();
    assert_eq!(tabs(), 1);

    // On a tab, a double-click stays the tab's own.
    let tab = bar.first_child().unwrap().compute_bounds(&bar).unwrap();
    double_click(f64::from(tab.x() + tab.width() / 2.0));
    wait(|| !glib::MainContext::default().pending());
    assert_eq!(tabs(), 1);

    double_click(f64::from(bar.width() - 4));
    wait(|| tabs() == 2);
    assert_eq!(app.model().pane(PaneId::Left).active_tab, 1);
    app.widget().close();
    wait(|| !app.widget().is_visible());
}

pub(super) fn has_text(widget: &impl IsA<gtk::Widget>, text: &str) -> bool {
    let widget = widget.as_ref();
    if widget
        .downcast_ref::<gtk::Label>()
        .is_some_and(|label| label.text() == text)
    {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(w) = child {
        if has_text(&w, text) {
            return true;
        }
        child = w.next_sibling();
    }
    false
}

pub(super) fn descendant<T: IsA<gtk::Widget> + glib::object::IsClass>(
    root: &impl IsA<gtk::Widget>,
) -> Option<T> {
    let mut child = root.as_ref().first_child();
    while let Some(w) = child {
        if let Ok(found) = w.clone().downcast::<T>() {
            return Some(found);
        }
        if let Some(found) = descendant::<T>(&w) {
            return Some(found);
        }
        child = w.next_sibling();
    }
    None
}

pub(super) fn open_quick_edit(
    app: &relm4::Controller<AppModel>,
    file: &std::path::Path,
) -> (adw::Dialog, gtk::TextView) {
    app.emit(AppMsg::ContextTarget(
        PaneId::Left,
        Some((file.into(), EntryKind::File)),
    ));
    app.emit(AppMsg::ExecuteCommand(CommandId::QuickEdit));
    wait(|| app.widget().visible_dialog().is_some());
    let dlg = app.widget().visible_dialog().unwrap();
    let view = descendant::<gtk::TextView>(&dlg).unwrap();
    wait(|| view.is_editable());
    (dlg, view)
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_quick_edit_preserves_edits_made_while_saving() {
    let f = tempfile::tempdir().unwrap();
    let file = f.path().join("note.txt");
    std::fs::write(&file, "first").unwrap();
    let app = launch(f.path());
    let (dlg, view) = open_quick_edit(&app, &file);
    let save = button(&dlg, "Save").unwrap();
    view.buffer().set_text("saved");
    save.emit_clicked();
    view.buffer().set_text("typed later");
    wait(|| std::fs::read_to_string(&file).as_deref().ok() == Some("saved"));
    wait(|| save.is_sensitive());
    assert!(dlg.title().starts_with('●'));
    save.emit_clicked();
    wait(|| !dlg.title().starts_with('●'));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "typed later");
    assert!(!save.is_sensitive());
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_quick_edit_find_handles_unicode_case_expansion() {
    let f = tempfile::tempdir().unwrap();
    let file = f.path().join("note.txt");
    std::fs::write(&file, "İä").unwrap();
    let app = launch(f.path());
    let (dlg, view) = open_quick_edit(&app, &file);
    let search = descendant::<gtk::SearchEntry>(&dlg).unwrap();
    search.set_text("ä");
    search.emit_by_name::<()>("activate", &[]);
    let buffer = view.buffer();
    let (start, end) = buffer.selection_bounds().unwrap();
    assert_eq!(buffer.text(&start, &end, true).as_str(), "ä");
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_overlapping_batch_rename_preserves_tags() {
    let f = tempfile::tempdir().unwrap();
    let a: VPath = f.path().join("a.txt").into();
    let b: VPath = f.path().join("aa.txt").into();
    let c: VPath = f.path().join("aaa.txt").into();
    std::fs::write(a.as_path(), "first").unwrap();
    std::fs::write(b.as_path(), "second").unwrap();
    let app = launch(f.path());
    app.state()
        .get_mut()
        .model
        .tags
        .insert(a.to_storage_string(), "red".to_string());
    app.state()
        .get_mut()
        .model
        .tags
        .insert(b.to_storage_string(), "blue".to_string());
    let moves = batch_rename(
        &LocalFs,
        &[(a.clone(), "aa.txt".into()), (b.clone(), "aaa.txt".into())],
        &CancelToken::new(),
    )
    .unwrap();
    app.emit(AppMsg::BatchRenameFinished(Ok(moves)));
    wait(|| !app.model().undo_stack.is_empty());
    let check = |red: &VPath, blue: &VPath| {
        let model = app.model();
        assert_eq!(model.tags.len(), 2);
        assert_eq!(
            model.tags.get(&red.to_storage_string()).map(String::as_str),
            Some("red")
        );
        assert_eq!(
            model
                .tags
                .get(&blue.to_storage_string())
                .map(String::as_str),
            Some("blue")
        );
    };
    check(&b, &c);
    app.emit(AppMsg::ExecuteCommand(CommandId::Undo));
    wait(|| !app.model().redo_stack.is_empty());
    check(&a, &b);
    app.emit(AppMsg::ExecuteCommand(CommandId::Redo));
    wait(|| !app.model().undo_stack.is_empty());
    check(&b, &c);
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_rename_preserves_tag_filtered_search_results() {
    let f = tempfile::tempdir().unwrap();
    let source: VPath = f.path().join("before.txt").into();
    let destination: VPath = f.path().join("after.txt").into();
    std::fs::write(source.as_path(), "first").unwrap();
    let app = launch(f.path());
    app.state()
        .get_mut()
        .model
        .tags
        .insert(source.to_storage_string(), "red".to_string());
    app.emit(AppMsg::OpenSearch(false));
    wait(|| app.model().search_open);
    app.emit(AppMsg::RunSearch(SearchOptions {
        query: ".txt".into(),
        tag: Some("red".into()),
        ..Default::default()
    }));
    wait(|| !app.model().search_loading && app.model().search_results.hits.len() == 1);
    let generation = app.model().search_generation;
    app.emit(AppMsg::RenamePath(source, "after.txt".into()));
    wait(|| app.model().search_generation != generation && !app.model().search_loading);
    assert_eq!(
        app.model()
            .tags
            .get(&destination.to_storage_string())
            .map(String::as_str),
        Some("red")
    );
    assert_eq!(
        app.model().search_results.hits.first().map(|hit| &hit.path),
        Some(&destination),
        "search error: {:?}",
        app.model().search_error
    );
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_quick_edit_replace_highlight_external_change_and_close_guard() {
    let f = tempfile::tempdir().unwrap();
    let file = f.path().join("demo.rs");
    std::fs::write(&file, "fn main() { /* café café */ }\n").unwrap();
    let app = launch(f.path());
    let (dlg, view) = open_quick_edit(&app, &file);
    let buffer = view.buffer();
    wait(|| !buffer.start_iter().tags().is_empty());
    assert!(view.gutter(gtk::TextWindowType::Left).is_some());
    let search = descendant::<gtk::SearchEntry>(&dlg).unwrap();
    search.set_text("café");
    let replacement = descendant::<gtk::Entry>(&dlg).unwrap();
    replacement.set_text("tea");
    button(&dlg, "Replace all").unwrap().emit_clicked();
    assert_eq!(
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false),
        "fn main() { /* tea tea */ }\n"
    );
    buffer.undo();
    assert!(
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .contains("café café")
    );
    std::fs::write(&file, "external").unwrap();
    wait(|| {
        let mut w = view.parent();
        while let Some(node) = w {
            if let Some(b) = node.downcast_ref::<gtk::Box>() {
                let mut c = b.first_child();
                while let Some(child) = c {
                    if child.is_visible() && child.has_css_class("warning") {
                        return true;
                    }
                    c = child.next_sibling();
                }
            }
            w = node.parent();
        }
        false
    });
    assert!(!dlg.close());
    wait(|| {
        app.widget()
            .visible_dialog()
            .is_some_and(|d| d.has_css_class("alert-sheet"))
    });
    button(&app.widget().visible_dialog().unwrap(), "Cancel")
        .unwrap()
        .emit_clicked();
    wait(|| app.widget().visible_dialog().as_ref() == Some(&dlg));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "external");
    assert!(!dlg.can_close());
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_quick_edit_quit_guards_unsaved_text_and_saves_before_shutdown() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("draft.txt");
    std::fs::write(&file, "x".repeat(1025)).unwrap();
    let app = launch(fixture.path());
    let (dlg, view) = open_quick_edit(&app, &file);
    let search = descendant::<gtk::SearchEntry>(&dlg).unwrap();
    let replacement = descendant::<gtk::Entry>(&dlg).unwrap();
    search.set_text("x");
    replacement.set_text(&"y".repeat(4096));
    button(&dlg, "Replace all").unwrap().emit_clicked();
    assert_eq!(view.buffer().char_count(), 1025);
    assert!(dlg.can_close());
    replacement.set_text("Y");
    view.buffer().place_cursor(&view.buffer().start_iter());
    button(&dlg, "Replace next").unwrap().emit_clicked();
    let expected = format!("Y{}", "x".repeat(1024));
    assert_eq!(
        view.buffer().text(
            &view.buffer().start_iter(),
            &view.buffer().end_iter(),
            false
        ),
        expected
    );
    app.emit(AppMsg::RequestClose);
    wait(|| {
        app.widget()
            .visible_dialog()
            .is_some_and(|d| d.has_css_class("alert-sheet"))
    });
    assert!(app.model().shutdown.started.is_none());
    button(&app.widget().visible_dialog().unwrap(), "Cancel")
        .unwrap()
        .emit_clicked();
    wait(|| app.widget().visible_dialog().as_ref() == Some(&dlg));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x".repeat(1025));
    app.emit(AppMsg::RequestClose);
    wait(|| {
        app.widget()
            .visible_dialog()
            .is_some_and(|d| d.has_css_class("alert-sheet"))
    });
    button(&app.widget().visible_dialog().unwrap(), "Save")
        .unwrap()
        .emit_clicked();
    wait(|| !app.widget().is_visible());
    assert_eq!(std::fs::read_to_string(file).unwrap(), expected);
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_unreadable_settings_are_announced_once() {
    let folder = crate::session::state_directory().unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("session.toml"), "bookmarks = damaged").unwrap();
    let start = tempfile::tempdir().unwrap();
    let app = launch(start.path());
    let announced = || {
        let messages = notifications::test_messages();
        let warnings = messages
            .iter()
            .filter(|text| text.contains("The saved settings could not be read"));
        warnings.count()
    };
    wait(|| announced() == 1);
    app.emit(AppMsg::ShowRecovery);
    wait(|| app.widget().visible_dialog().is_some());
    assert_eq!(announced(), 1);
    assert!(app.model().recovery_errors.is_empty());
}
