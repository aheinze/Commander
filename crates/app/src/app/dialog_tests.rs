//! Opens the shared dialogs in the running app, checks how they are laid out and
//! captures them in both appearances.

use relm4::ComponentController as _;

use super::*;
use crate::app::ux_tests::{button, descendant, has_text, launch, wait, window_texture};
use dualpane_engine::journal::{BackupRecord, RecoveryRecord};

pub(super) struct Gallery {
    pub(super) app: relm4::Controller<AppModel>,
}

impl Gallery {
    pub(super) fn visible(&self) -> Option<adw::Dialog> {
        self.app.widget().visible_dialog()
    }

    pub(super) fn settle(&self, millis: u64) {
        let until = Instant::now() + Duration::from_millis(millis);
        wait(|| Instant::now() >= until);
    }

    pub(super) fn capture(&self, name: &str) {
        if let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") {
            window_texture(self.app.widget())
                .save_to_png(
                    std::path::Path::new(&directory)
                        .join("snapshots")
                        .join(format!("{name}.png")),
                )
                .unwrap();
        }
    }

    /// Waits for the dialog, checks its shape and keeps a picture.
    pub(super) fn check(&self, name: &str) -> adw::Dialog {
        // Its first frame can take a while on a busy computer.
        wait(|| {
            self.visible()
                .filter(gtk::prelude::WidgetExt::is_mapped)
                .and_then(|dialog| dialog.child())
                .is_some_and(|sheet| sheet.width() > 0)
        });
        self.settle(280);
        let dialog = self.visible().unwrap();
        let sheet = dialog.child().unwrap();
        let close = by_class(&sheet, "window-close").unwrap_or_else(|| {
            panic!("{name} has no close button");
        });
        let bounds = close.compute_bounds(&sheet).unwrap();
        let gap = sheet.width() as f32 - bounds.x() - bounds.width();
        assert!((0.0..=30.0).contains(&gap), "{name}: close is {gap} px in");
        if dialog.has_css_class("alert-sheet") {
            assert!(
                (400..=540).contains(&sheet.width()),
                "{name} is {} px wide",
                sheet.width()
            );
        }
        let window = self.app.widget();
        let area = sheet.compute_bounds(window).unwrap();
        assert!(
            area.y() >= 0.0 && area.y() + area.height() <= window.height() as f32,
            "{name} is cut off: {area:?}"
        );
        self.capture(name);
        dialog
    }

    pub(super) fn close(&self, dialog: &adw::Dialog) {
        dialog.close();
        wait(|| self.visible().is_none());
    }
}

pub(super) fn find(
    root: &gtk::Widget,
    wanted: &impl Fn(&gtk::Widget) -> bool,
) -> Option<gtk::Widget> {
    if wanted(root) {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find(&widget, wanted) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn by_class(root: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
    find(root, &|widget| widget.has_css_class(class))
}

pub(super) fn by_name(root: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    find(root, &|widget| widget.css_name() == name)
}

pub(super) fn record(
    state: Option<JobState>,
    errors: Vec<String>,
    folder: &std::path::Path,
) -> RecoveryRecord {
    let metadata = dualpane_vfs::LocalFs
        .stat(&folder.join("report.txt").as_path().into(), false)
        .unwrap();
    RecoveryRecord {
        path: folder.join("journal"),
        kind: dualpane_engine::JobKind::Copy,
        sources: (1..7)
            .map(|index| VPath::from(folder.join(format!("Photos/2026/Summer/{index}.jpg"))))
            .collect(),
        destination: Some(folder.join("Backup").as_path().into()),
        state,
        completed_items: 4,
        transfers: Vec::new(),
        trash: Vec::new(),
        backups: vec![BackupRecord {
            original: folder.join("Backup/1.jpg").as_path().into(),
            backup: folder.join("Backup/.old").as_path().into(),
            metadata,
            directory_fingerprint: None,
        }],
        pending: Vec::new(),
        applied: Vec::new(),
        errors,
        reviewed: false,
        incomplete_tail: false,
        archive: None,
        retry: None,
    }
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_an_alert_is_answered_once_and_shortcuts_are_listed_in_german() {
    let fixture = tempfile::tempdir().unwrap();
    let gallery = Gallery {
        app: launch(fixture.path()),
    };
    let app = &gallery.app;
    let names = || {
        app.model()
            .workspaces
            .iter()
            .map(|workspace| workspace.name.clone())
            .collect::<Vec<_>>()
    };
    for name in ["one", "two", "three"] {
        app.emit(AppMsg::SaveWorkspace(name.to_owned()));
    }
    wait(|| names().len() == 3);
    // The dialog names what it deletes, wherever that is in the list by then.
    app.emit(AppMsg::RemoveWorkspace("one".to_owned()));
    dialogs::show_delete_workspace_dialog("two", app.sender().clone());
    let dialog = gallery.check("workspace-delete");
    button(&dialog, "Delete").unwrap().emit_clicked();
    wait(|| gallery.visible().is_none() && names() == ["three"]);

    // The buttons still work while the sheet fades out.
    let answers = Rc::new(Cell::new(0));
    let count = Rc::clone(&answers);
    let alert = AlertSheet::new(Some("Twice"), None);
    alert.add_response("yes", "Yes");
    alert.connect_response(None, move |_, _| count.set(count.get() + 1));
    alert.present(Some(app.widget()));
    let dialog = gallery.check("answered-once");
    let yes = button(&dialog, "Yes").unwrap();
    yes.emit_clicked();
    gallery.settle(60);
    yes.emit_clicked();
    wait(|| gallery.visible().is_none());
    assert_eq!(answers.get(), 1);

    // Answers that do not fit side by side go below each other.
    let rows = |name: &str, labels: [&str; 3]| {
        let alert = AlertSheet::new(Some("Which one?"), None);
        for label in labels {
            alert.add_response(label, label);
        }
        alert.set_default_response(Some(labels[2]));
        alert.present(Some(app.widget()));
        let dialog = gallery.check(name);
        let focused = button(&dialog, labels[2]).unwrap();
        assert!(
            focused.is_focus(),
            "{name}: the default answer has no focus"
        );
        let tops = labels.map(|label| {
            let bounds = button(&dialog, label).unwrap().compute_bounds(&dialog);
            bounds.unwrap().y() as i32
        });
        gallery.close(&dialog);
        tops.iter().collect::<std::collections::HashSet<_>>().len()
    };
    assert_eq!(rows("answers-short", ["Close", "Skip", "Replace"]), 1);
    let long = [
        "Close without changing anything",
        "Restore every original file",
        "Retry all of the remaining items",
    ];
    assert_eq!(rows("answers-long", long), 3);

    assert!(i18n::use_language("de"));
    dialogs::show_shortcut_reference(&app.model().keymap);
    let dialog = gallery.check("shortcuts-german");
    let pill = by_class(&dialog.child().unwrap(), "dialog-pill-muted")
        .and_downcast::<gtk::Label>()
        .unwrap();
    let available = COMMANDS.iter().filter(|command| command.available).count();
    assert_eq!(pill.label(), available.to_string());
    i18n::use_language("en");
    gallery.close(&dialog);
    app.widget().close();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_dialogs_share_one_layout_and_explain_errors() {
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("Project files");
    std::fs::create_dir_all(folder.join("Backup")).unwrap();
    let file = folder.join("report.txt");
    std::fs::write(&file, "new report\n").unwrap();
    std::fs::write(folder.join("Backup/report.txt"), "the older report\n").unwrap();
    let gallery = Gallery {
        app: launch(&folder),
    };
    let app = &gallery.app;
    app.widget().set_default_size(1100, 820);
    let target = |path: &std::path::Path, kind| {
        app.emit(AppMsg::ContextTarget(
            PaneId::Left,
            Some((path.into(), kind)),
        ));
    };

    for (appearance, theme) in [
        (AppearanceMode::Dark, "dark"),
        (AppearanceMode::Light, "light"),
    ] {
        apply_appearance(appearance);
        for (command, name) in [
            (CommandId::NewDirectory, "new-folder"),
            (CommandId::Rename, "rename"),
            (CommandId::CreateSymlink, "symbolic-link"),
            (CommandId::Permissions, "permissions"),
            (CommandId::ConfigureColumns, "columns"),
            (CommandId::DeletePermanent, "delete"),
            (CommandId::SecureDelete, "secure-delete"),
            (CommandId::Checksum, "checksum"),
        ] {
            target(&file, EntryKind::File);
            app.emit(AppMsg::ExecuteCommand(command));
            let dialog = gallery.check(&format!("{name}-{theme}"));
            if name == "delete" {
                assert!(has_text(&dialog, "Delete “report.txt” permanently?"));
            }
            gallery.close(&dialog);
        }
        app.emit(AppMsg::ConfirmEmptyTrash);
        gallery.close(&gallery.check(&format!("empty-trash-{theme}")));

        let sheet = administrator::editor_sheet(&"/etc/hosts".into(), true);
        sheet.present(Some(app.widget()));
        gallery.close(&gallery.check(&format!("administrator-{theme}")));

        for (state, errors, name) in [
            (None, Vec::new(), "recovery-interrupted"),
            (
                Some(JobState::Failed),
                vec![
                    "create reflink failed for /srv/Backup/5.jpg.dualpane-tmp-0000000000000001: No space left on device (os error 28)".to_owned(),
                ],
                "recovery-failed",
            ),
        ] {
            recovery::details_sheet(&record(state, errors, &folder)).present(Some(app.widget()));
            let dialog = gallery.check(&format!("{name}-{theme}"));
            if name == "recovery-failed" {
                assert!(has_text(
                    &dialog,
                    "Could not copy “5.jpg”\nThere isn’t enough free space. Free some space, then try again."
                ));
            }
            gallery.close(&dialog);
        }

        // Copying over an existing file asks once, with the rare answers folded away.
        app.emit(AppMsg::DropFiles {
            sources: vec![file.as_path().into()],
            destination: folder.join("Backup").as_path().into(),
            action: FileDropAction::Copy,
        });
        let dialog = gallery.check(&format!("conflict-{theme}"));
        assert!(has_text(&dialog, "“report.txt” already exists"));
        let more = descendant::<gtk::MenuButton>(&dialog).unwrap();
        more.popup();
        let popover = more.popover().unwrap();
        wait(|| popover.is_mapped());
        gallery.settle(200);
        gallery.capture(&format!("conflict-more-{theme}"));
        assert!(button(&popover, "Replace if Newer").is_some());
        more.popdown();
        button(&dialog, "Skip").unwrap().emit_clicked();
        wait(|| gallery.visible().is_none());

        // An error says what happened first and keeps the original text.
        let raw = "create reflink failed for /srv/Backup/report.txt.dualpane-tmp-0000000000000001: Permission denied (os error 13)";
        notifications::error(raw);
        gallery.settle(400);
        let shown =
            "Could not copy “report.txt”\nYour account isn’t allowed to change this location.";
        assert!(notifications::test_messages().contains(&shown.to_owned()));
        gallery.capture(&format!("toast-{theme}"));
        let toast = by_name(app.widget().upcast_ref(), "toast").unwrap();
        button(&toast, "Details").unwrap().emit_clicked();
        let dialog = gallery.check(&format!("error-details-{theme}"));
        assert!(has_text(&dialog, raw));
        let copy = button(&dialog, "Copy Details").unwrap();
        copy.emit_clicked();
        assert_eq!(copy.label().as_deref(), Some("Copied"));
        assert!(gallery.visible().is_some());
        gallery.close(&dialog);
        notifications::dismiss_all();
        notifications::error("Enter a valid port between 1 and 65535.");
        gallery.settle(400);
        gallery.capture(&format!("toast-simple-{theme}"));
        notifications::dismiss_all();
    }

    // The same sheets stay inside a small window.
    app.widget().set_default_size(640, 560);
    gallery.settle(200);
    target(&file, EntryKind::File);
    app.emit(AppMsg::ExecuteCommand(CommandId::Permissions));
    gallery.close(&gallery.check("permissions-narrow"));
    app.emit(AppMsg::DropFiles {
        sources: vec![file.as_path().into()],
        destination: folder.join("Backup").as_path().into(),
        action: FileDropAction::Copy,
    });
    let dialog = gallery.check("conflict-narrow");
    button(&dialog, "Skip").unwrap().emit_clicked();
    wait(|| gallery.visible().is_none());
    recovery::details_sheet(&record(None, Vec::new(), &folder)).present(Some(app.widget()));
    gallery.close(&gallery.check("recovery-narrow"));
    app.widget().close();
}
