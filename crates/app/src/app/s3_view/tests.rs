use relm4::ComponentController as _;

use super::*;
use crate::app::dialog_tests::{Gallery, find};
use crate::app::ux_tests::{button, launch, wait};
use crate::features::s3::test_server::Server;

fn fill(dialog: &adw::Dialog, placeholder: &str, text: &str) {
    find(dialog.upcast_ref(), &|widget| {
        widget
            .downcast_ref::<gtk::Entry>()
            .is_some_and(|entry| entry.placeholder_text().as_deref() == Some(placeholder))
    })
    .and_downcast::<gtk::Entry>()
    .unwrap()
    .set_text(text);
}

/// Whether a label that can be seen now starts with `text`.
fn shows(dialog: &adw::Dialog, text: &str) -> bool {
    find(dialog.upcast_ref(), &|widget| {
        widget.is_mapped()
            && widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text().starts_with(text))
    })
    .is_some()
}

fn select(dialog: &adw::Dialog, index: i32) {
    let list = find(dialog.upcast_ref(), &|widget| widget.is::<gtk::ListBox>())
        .and_downcast::<gtk::ListBox>()
        .unwrap();
    list.select_row(list.row_at_index(index).as_ref());
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_s3_asks_before_replacing_and_acts_on_the_shown_bucket() {
    let server = Server::start("", 1_000);
    for key in ["docs/deep.txt", "report.txt", "x.txt"] {
        server.put(key, "from the bucket");
    }
    let fixture = tempfile::tempdir().unwrap();
    let mine = fixture.path().join("report.txt");
    std::fs::write(&mine, "my own work").unwrap();
    let gallery = Gallery {
        app: launch(fixture.path()),
    };
    gallery.app.widget().set_default_size(1100, 820);
    gallery.app.emit(AppMsg::ContextTarget(
        PaneId::Left,
        Some((mine.as_path().into(), EntryKind::File)),
    ));
    gallery
        .app
        .emit(AppMsg::ExecuteCommand(CommandId::ConnectS3));
    let dialog = gallery.check("s3-empty");
    fill(
        &dialog,
        "Blank for AWS S3, or https://…",
        &server.config.endpoint,
    );
    fill(&dialog, "my-bucket", "b");
    fill(&dialog, "us-east-1", &server.config.region);
    fill(&dialog, "Access Key ID", &server.config.access_key);
    find(dialog.upcast_ref(), &|widget| {
        widget.is::<gtk::PasswordEntry>()
    })
    .and_downcast::<gtk::PasswordEntry>()
    .unwrap()
    .set_text(&server.config.secret_key);
    let click = |label: &str| button(&dialog, label).unwrap().emit_clicked();
    let idle = || button(&dialog, "Browse").unwrap().is_sensitive();
    // Answers the question in front of the dialog.
    let answer = |name: &str, label: &str| {
        wait(|| gallery.visible().is_some_and(|sheet| sheet != dialog));
        let sheet = gallery.check(name);
        button(&sheet, label).unwrap().emit_clicked();
        wait(|| gallery.visible().as_ref() == Some(&dialog));
    };
    click("Browse");
    wait(|| shows(&dialog, "3 items"));

    // What is typed after browsing does not move the actions elsewhere.
    fill(&dialog, "my-bucket", "another-bucket");
    select(&dialog, 1);
    click("Download");
    answer("s3-download-exists", "Cancel");
    wait(|| shows(&dialog, "3 items") && idle());
    assert_eq!(std::fs::read(&mine).unwrap(), b"my own work");
    click("Download");
    answer("s3-download-again", "Keep Both");
    wait(|| shows(&dialog, "Downloaded report (2).txt"));
    assert_eq!(std::fs::read(&mine).unwrap(), b"my own work");
    assert_eq!(
        std::fs::read(fixture.path().join("report (2).txt")).unwrap(),
        b"from the bucket"
    );

    // An error stays visible although the listing is read again after it.
    server.state.lock().unwrap().refuse = vec!["DELETE x.txt".to_owned()];
    select(&dialog, 2);
    click("Delete");
    answer("s3-delete", "Delete");
    let listed_again = || {
        let state = server.state.lock().unwrap();
        state
            .requests
            .ends_with(&["DELETE x.txt".into(), "GET ".into()])
    };
    wait(|| listed_again() && idle());
    gallery.settle(200);
    assert!(shows(&dialog, "S3 delete failed"));
    gallery.capture("s3-error");

    click("Upload 1 File");
    answer("s3-upload-exists", "Replace");
    wait(|| server.get("report.txt").unwrap() == b"my own work");
    wait(|| shows(&dialog, "3 items"));
    assert!(!shows(&dialog, "S3 delete failed"));

    // Other folders wait until an upload is done, instead of ending it.
    server.state.lock().unwrap().objects.remove("report.txt");
    let held = server.state.lock().unwrap();
    click("Upload 1 File");
    let top = button(&dialog, "/").unwrap();
    assert!(!top.is_sensitive());
    top.emit_clicked();
    gallery.settle(200);
    drop(held);
    wait(|| server.get("report.txt").is_some());
    wait(|| top.root().is_none() && shows(&dialog, "3 items"));
    gallery.close(&dialog);
}
