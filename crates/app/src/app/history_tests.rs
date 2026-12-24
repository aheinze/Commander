//! Undo bookkeeping: entries without a redo, and the backups of entries that
//! leave history.
use super::ux_tests::{launch, wait};
use super::*;
use relm4::ComponentController;

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_history_drops_unredoable_entries_and_discards_evicted_backups() {
    let fixture = tempfile::tempdir().unwrap();
    let app = launch(fixture.path());
    let rename = HistoryEntry::Rename(Box::new(crate::app::RenameRecord {
        metadata: None,
        from: VPath::from(fixture.path().join("before")),
        to: VPath::from(fixture.path().join("after")),
    }));
    let finish = |result: fileops::Reversal| {
        app.state().get_mut().model.history_busy = true;
        app.emit(AppMsg::HistoryFinished {
            entry: rename.clone(),
            direction: HistoryDirection::Undo,
            result: Ok(result),
            denied: false,
        });
        wait(|| !app.model().history_busy);
    };

    // An undo that deleted copies from storage without a trash offers no redo.
    finish(fileops::Reversal::Unavailable { leftovers: 0 });
    assert!(app.model().redo_stack.is_empty());
    wait(|| {
        notifications::test_messages()
            .iter()
            .any(|message| message.starts_with("Undone. Redo is not available"))
    });
    finish(fileops::Reversal::Unavailable { leftovers: 2 });
    assert!(app.model().redo_stack.is_empty());
    wait(|| {
        notifications::test_messages()
            .iter()
            .any(|message| message.contains("2 hidden copies"))
    });
    finish(fileops::Reversal::Available);
    assert_eq!(app.model().redo_stack.len(), 1);
    // A later operation waiting for redo was built on the copies just deleted.
    finish(fileops::Reversal::Unavailable { leftovers: 0 });
    assert!(app.model().redo_stack.is_empty());

    // Replacing keeps the originals as hidden backups for undo.
    let source = fixture.path().join("source");
    let destination = fixture.path().join("destination");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(destination.join("source")).unwrap();
    std::fs::write(source.join("file.txt"), b"new").unwrap();
    std::fs::write(destination.join("source/file.txt"), b"old").unwrap();
    let summary = OperationEngine::new(Arc::new(LocalFs))
        .with_journal_directory(fixture.path().join("jobs"))
        .spawn_copy(
            vec![VPath::from(source.as_path())],
            VPath::from(destination.as_path()),
            ScanOptions::default(),
            TransferOptions {
                conflict_policy: ConflictPolicy::Overwrite,
                verify: true,
                durable: true,
                parallel: false,
            },
        )
        .join();
    assert_eq!(
        summary.state,
        JobState::Done,
        "{:?}",
        summary.outcome.errors
    );
    let backup = summary.outcome.backups[0].backup.clone();
    assert_eq!(std::fs::read(backup.as_path()).unwrap(), b"old");
    let entry = fileops::transfer_history_with_backups(
        JobKind::Copy,
        summary.outcome.transfers,
        summary.outcome.backups,
    )
    .unwrap();

    // Once the entry leaves history, nothing can restore the backup: it goes.
    {
        let model = &mut app.state().get_mut().model;
        model.record_history(entry);
        for _ in 0..99 {
            model.record_history(rename.clone());
        }
    }
    assert!(backup.as_path().exists(), "the entry is still undoable");
    app.state().get_mut().model.record_history(rename.clone());
    wait(|| !backup.as_path().exists());
    assert_eq!(
        std::fs::read(destination.join("source/file.txt")).unwrap(),
        b"new"
    );
    app.widget().close();
    wait(|| !app.widget().is_visible());
}
