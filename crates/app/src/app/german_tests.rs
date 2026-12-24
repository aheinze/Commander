//! Runs the app in German, whose words are longer than the English ones, and
//! looks for texts that are cut off or were left out of the translation.

use relm4::ComponentController as _;

use super::*;
use crate::app::dialog_tests::{Gallery, by_name, find, record};
use crate::app::ux_tests::{has_text, launch, snapshot_node, wait};

#[derive(Default)]
struct Look {
    cut: BTreeSet<String>,
    english: BTreeSet<String>,
    texts: BTreeSet<String>,
}

impl Look {
    /// Finds labels that are cut off and texts whose translation is not shown.
    fn at(&mut self, place: &str, root: &impl IsA<gtk::Widget>) {
        let look = RefCell::new(self);
        find(root.upcast_ref(), &|widget| {
            if !widget.is_mapped() {
                return false;
            }
            let mut look = look.borrow_mut();
            let mut texts = vec![widget.tooltip_text().map(String::from)];
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                texts.push(Some(label.text().into()));
                if cut_off(label) && !in_file_list(label) && !label.text().starts_with('/') {
                    look.cut.insert(format!("{place}: {}", label.text()));
                }
            }
            for text in texts.into_iter().flatten() {
                let known: &'static str = Box::leak(text.clone().into_boxed_str());
                if tr(known) != known {
                    look.english.insert(format!("{place}: {text}"));
                }
                look.texts.insert(text);
            }
            false
        });
    }
}

/// Names, dates and permissions are shortened to the width of their column.
fn in_file_list(label: &gtk::Label) -> bool {
    std::iter::successors(label.parent(), gtk::Widget::parent)
        .any(|widget| widget.css_name() == "cell")
}

fn cut_off(label: &gtk::Label) -> bool {
    if label.layout().is_ellipsized() {
        return true;
    }
    // Column titles are not shortened but end at the edge of their column.
    label
        .ancestor(gtk::Widget::static_type())
        .filter(|parent| parent.css_name() == "button")
        .or_else(|| label.parent().and_then(|parent| parent.parent()))
        .filter(|button| {
            button
                .parent()
                .is_some_and(|row| row.css_name() == "header")
        })
        .and_then(|button| Some((label.compute_bounds(&button)?, button.width())))
        .is_some_and(|(bounds, width)| bounds.x() + bounds.width() > width as f32 + 0.5)
}

fn capture_popover(popover: &gtk::Popover, name: &str) {
    let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") else {
        return;
    };
    let node = snapshot_node(&popover.first_child().unwrap());
    popover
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

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_german_texts_fit_the_window_and_dialogs() {
    assert!(i18n::use_language("de"));
    i18n::use_decimal_comma(true);
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("Projekt");
    for name in ["Backup", "Rechnungen", "Urlaubsfotos"] {
        std::fs::create_dir_all(folder.join(name)).unwrap();
    }
    for (name, size) in [("Angebot.txt", 1500), ("Notizen.md", 320), ("Foto.png", 90)] {
        std::fs::write(folder.join(name), "x\n".repeat(size)).unwrap();
    }
    std::fs::write(folder.join("report.txt"), "new report\n").unwrap();
    std::fs::write(folder.join("Backup/report.txt"), "older\n").unwrap();
    let file = folder.join("report.txt");
    let gallery = Gallery {
        app: launch(&folder),
    };
    let app = &gallery.app;
    let window = app.widget();
    window.set_default_size(1280, 820);
    // The toolbar follows a new size after a moment.
    wait(|| {
        window.width() == 1280 && app.model().window_width == window.surface().unwrap().width()
    });
    gallery.settle(500);
    let mut look = Look::default();
    gallery.capture("main");
    look.at("main", window);
    app.emit(AppMsg::UpdateListColumns(
        crate::session::ListColumnSettings {
            kind: true,
            permissions: true,
            owner: true,
            symlink_target: true,
            ..crate::session::ListColumnSettings::default()
        },
    ));
    app.emit(AppMsg::ToggleDualPane);
    gallery.settle(500);
    gallery.capture("all-columns");
    look.at("all-columns", window);
    app.emit(AppMsg::ToggleDualPane);
    app.emit(AppMsg::UpdateListColumns(
        crate::session::ListColumnSettings::default(),
    ));
    app.emit(AppMsg::ExecuteCommand(CommandId::TogglePreview));
    app.emit(AppMsg::ContextTarget(
        PaneId::Left,
        Some((file.as_path().into(), EntryKind::File)),
    ));
    gallery.settle(700);
    gallery.capture("inspector");
    look.at("inspector", window);
    app.emit(AppMsg::ExecuteCommand(CommandId::TogglePreview));

    let menus = {
        let topbar = &app.widgets().topbar;
        [
            (topbar.new_menu.clone(), "menu-new"),
            (topbar.view_menu.clone(), "menu-view"),
            (topbar.layout_menu.clone(), "menu-layout"),
            (topbar.more_menu.clone(), "menu-more"),
        ]
    };
    for (button, name) in menus {
        button.popup();
        gallery.settle(300);
        let popover = button.popover().unwrap();
        capture_popover(&popover, name);
        look.at(name, &popover);
        popover.popdown();
        gallery.settle(100);
    }

    let target = || {
        app.emit(AppMsg::ContextTarget(
            PaneId::Left,
            Some((file.as_path().into(), EntryKind::File)),
        ));
    };
    for (command, name) in [
        (CommandId::NewDirectory, "new-folder"),
        (CommandId::NewFile, "new-file"),
        (CommandId::Rename, "rename"),
        (CommandId::CreateSymlink, "symbolic-link"),
        (CommandId::CreateArchive, "archive"),
        (CommandId::Permissions, "permissions"),
        (CommandId::ConfigureColumns, "columns"),
        (CommandId::DeletePermanent, "delete"),
        (CommandId::SecureDelete, "secure-delete"),
        (CommandId::Checksum, "checksum"),
        (CommandId::SaveWorkspace, "workspace"),
        (CommandId::NewFavoriteGroup, "favorites"),
        (CommandId::ShortcutReference, "shortcuts"),
        (CommandId::BatchRename, "batch-rename"),
        (CommandId::CompareDirectories, "compare-folders"),
        (CommandId::CompareFiles, "compare-files"),
        (CommandId::FindDuplicates, "duplicates"),
        (CommandId::AnalyzeDiskUsage, "disk-usage"),
        (CommandId::ConnectRemote, "server"),
        (CommandId::ConnectS3, "s3"),
        (CommandId::QuickEdit, "editor"),
        (CommandId::UnifiedSearch, "search"),
        (CommandId::CommandPalette, "palette"),
        (CommandId::QuickLook, "quick-look"),
        (CommandId::Settings, "settings"),
    ] {
        target();
        app.emit(AppMsg::ExecuteCommand(command));
        gallery.settle(900);
        gallery.capture(name);
        look.at(name, window);
        if name == "settings"
            && let Some(dialog) = gallery.visible()
        {
            let stack = find(dialog.upcast_ref(), &|widget| {
                widget
                    .downcast_ref::<gtk::Stack>()
                    .is_some_and(|stack| stack.child_by_name("keyboard").is_some())
            })
            .and_downcast::<gtk::Stack>()
            .unwrap();
            for page in ["keyboard", "appearance", "privacy", "about"] {
                stack.set_visible_child_name(page);
                gallery.settle(400);
                gallery.capture(&format!("settings-{page}"));
                look.at(page, &dialog);
            }
        }
        if let Some(dialog) = gallery.visible() {
            gallery.close(&dialog);
        }
        for other in gtk::Window::list_toplevels() {
            if let Some(other) = other.downcast_ref::<gtk::Window>()
                && other.is_visible()
                && other != window.upcast_ref::<gtk::Window>()
            {
                other.close();
            }
        }
        gallery.settle(100);
    }

    // The menus of a file and of the empty part of a pane.
    let view = app.widgets().panes[0].column_view.clone();
    for (y, name) in [
        (250.0_f64, "menu-file"),
        (f64::from(view.height()) - 20.0, "menu-pane"),
    ] {
        let controllers = view.observe_controllers();
        for index in 0..controllers.n_items() {
            if let Some(gesture) = controllers.item(index).and_downcast::<gtk::GestureClick>()
                && gesture.button() == 3
            {
                gesture.emit_by_name::<()>("pressed", &[&1_i32, &60.0_f64, &y]);
            }
        }
        let popover = view.last_child().and_downcast::<gtk::Popover>().unwrap();
        wait(|| popover.is_mapped());
        gallery.settle(300);
        capture_popover(&popover, name);
        look.at(name, &popover);
        popover.popdown();
        gallery.settle(100);
    }

    app.emit(AppMsg::ConfirmEmptyTrash);
    gallery.settle(400);
    gallery.capture("empty-trash");
    look.at("empty-trash", window);
    gallery.close(&gallery.visible().unwrap());
    app.emit(AppMsg::ShowRecovery);
    gallery.settle(600);
    gallery.capture("recovery");
    look.at("recovery", window);
    if let Some(dialog) = gallery.visible() {
        gallery.close(&dialog);
    }
    app.emit(AppMsg::ManageCustomTools);
    gallery.settle(600);
    gallery.capture("custom-tools");
    look.at("custom-tools", window);
    gallery.close(&gallery.visible().unwrap());
    for (sheet, name) in [
        (
            administrator::editor_sheet(&"/etc/hosts".into(), true),
            "administrator",
        ),
        (
            recovery::details_sheet(&record(
                Some(JobState::Failed),
                vec!["create reflink failed for /srv/Backup/5.jpg.dualpane-tmp-0000000000000001: No space left on device (os error 28)".to_owned()],
                &folder,
            )),
            "recovery-details",
        ),
    ] {
        sheet.present(Some(window));
        look.at(name, &gallery.check(name));
        gallery.close(&gallery.visible().unwrap());
    }
    app.emit(AppMsg::DropFiles {
        sources: vec![file.as_path().into()],
        destination: folder.join("Backup").as_path().into(),
        action: FileDropAction::Copy,
    });
    let dialog = gallery.check("conflict");
    look.at("conflict", &dialog);
    assert!(has_text(&dialog, "„report.txt“ ist bereits vorhanden"));
    crate::app::ux_tests::button(&dialog, "Überspringen")
        .unwrap()
        .emit_clicked();
    wait(|| gallery.visible().is_none());
    gallery.settle(500);
    gallery.capture("skipped");
    look.at("skipped", window);
    notifications::dismiss_all();

    // Errors are explained in German, whoever wrote them.
    for (raw, shown) in [
        (
            "create reflink failed for /srv/Backup/report.txt.dualpane-tmp-0000000000000001: Permission denied (os error 13)".to_owned(),
            "„report.txt“ konnte nicht kopiert werden\nIhr Konto darf an diesem Ort nichts ändern.",
        ),
        (
            tr!("Could not save {path}: {error}", path = "/srv/a/report.txt", error = "die Datei ist gesperrt"),
            "„report.txt“ konnte nicht gespeichert werden\nDie Datei ist gesperrt.",
        ),
    ] {
        notifications::error(&raw);
        gallery.settle(400);
        let messages = notifications::test_messages();
        assert!(messages.contains(&shown.to_owned()), "{messages:#?}");
        let toast = by_name(window.upcast_ref(), "toast").unwrap();
        look.at("toast", &toast);
        gallery.capture("toast");
        notifications::dismiss_all();
    }

    if let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") {
        let texts: Vec<_> = look.texts.iter().map(String::as_str).collect();
        std::fs::write(
            std::path::Path::new(&directory).join("texts.txt"),
            texts.join("\n"),
        )
        .unwrap();
    }
    assert!(look.cut.is_empty(), "cut off: {:#?}", look.cut);
    assert!(
        look.english.is_empty(),
        "not translated: {:#?}",
        look.english
    );
}
