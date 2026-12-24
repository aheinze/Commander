use relm4::ComponentController as _;

use super::*;
use crate::app::ux_tests::{button, descendant, has_text, launch, wait};

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_disk_usage_drops_trashed_items_in_every_folder_and_rounds_percentages() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("Everything");
    let folder = root.join("folder");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, size) in [("large", 70_000), ("middle", 20_000), ("small", 7_000)] {
        std::fs::write(folder.join(name), vec![1; size]).unwrap();
    }
    std::fs::write(root.join("other"), vec![1; 30_000]).unwrap();
    let app = launch(fixture.path());
    app.emit(AppMsg::ContextTarget(
        PaneId::Left,
        Some((root.as_path().into(), EntryKind::Directory)),
    ));
    app.emit(AppMsg::ExecuteCommand(CommandId::AnalyzeDiskUsage));
    wait(|| app.widget().visible_dialog().is_some());
    let dialog = app.widget().visible_dialog().unwrap();
    let list = descendant::<gtk::ListBox>(&dialog).unwrap();
    let row = |index| list.row_at_index(index);
    let shows = |names: &[&str]| {
        row(names.len() as i32).is_none()
            && (0..)
                .zip(names)
                .all(|(index, name)| row(index).is_some_and(|row| has_text(&row, name)))
    };
    let open = |index| list.emit_by_name::<()>("row-activated", &[&row(index).unwrap()]);
    wait(|| shows(&["folder", "other"]));
    open(0);
    assert!(shows(&["large", "middle", "small"]));

    let chart = descendant::<gtk::DrawingArea>(&dialog).unwrap();
    let motion = chart
        .observe_controllers()
        .into_iter()
        .find_map(|controller| {
            let controller = controller.unwrap();
            controller.downcast::<gtk::EventControllerMotion>().ok()
        })
        .unwrap();
    wait(|| {
        motion.emit_by_name::<()>("motion", &[&5.0_f64, &5.0_f64]);
        has_text(&dialog, "large — 68.4 KiB (72.2%)")
    });

    list.select_row(row(0).as_ref());
    button(&dialog, "Move to Trash").unwrap().emit_clicked();
    assert!(shows(&["middle", "small"]));
    // The names above the chart lead back up.
    button(&dialog, "Everything").unwrap().emit_clicked();
    assert!(shows(&["other", "folder"]));
    open(1);
    assert!(shows(&["middle", "small"]));
    wait(|| !folder.join("large").exists());
    dialog.close();
    app.widget().close();
}
