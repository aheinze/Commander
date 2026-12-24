use super::*;

fn operation(state: JobState) -> OperationStatus {
    OperationStatus {
        recovery: RetryState {
            ready: true,
            ..RetryState::default()
        },
        phase: JobPhase::Copying,
        kind: OperationKind::Files(JobKind::Copy),
        state,
        progress: JobProgress {
            bytes_done: 256 * 1024,
            bytes_total: 1024 * 1024,
            items_done: 1,
            items_total: 4,
            current_path: Some(VPath::from("/source/report.pdf")),
            throughput_bytes_per_second: 128.0 * 1024.0,
            eta: Some(Duration::from_secs(6)),
        },
        control: JobControl::new(),
        commands: std::sync::mpsc::channel().0,
        retry: OperationRetry::Copy {
            pane: PaneId::Left,
            sources: vec![VPath::from("/source/report.pdf")],
            destination: VPath::from("/destination"),
        },
        waiting_for_conflict: false,
        error: None,
    }
}

#[test]
fn preparing_has_no_invented_percentage() {
    let mut operation = operation(JobState::Scanning);
    operation.progress = JobProgress::default();
    let view = JobPresentation::new(&operation);
    assert_eq!(view.fraction, None);
    assert_eq!(view.status, "Preparing…");
    assert!(view.busy);
    assert_eq!(view.source, "/source/report.pdf");
    assert_eq!(view.destination.as_deref(), Some("/destination"));
    assert!(view.timing.is_empty());
}

#[test]
fn archives_show_activity_counts_paths_and_terminal_states() {
    let mut operation = operation(JobState::Running);
    operation.kind = OperationKind::CreateArchive;
    operation.progress.bytes_total = 0;
    operation.progress.items_total = 0;
    operation.retry = OperationRetry::Archive {
        pane: PaneId::Left,
        sources: vec![VPath::from("/source/report.pdf")],
        destination: VPath::from("/destination/backup.zip"),
        format: Some(ArchiveFormat::Zip),
        password: None,
    };
    let view = JobPresentation::new(&operation);
    assert_eq!(view.title, "Creating archive");
    assert_eq!(view.fraction, None);
    assert!(view.busy && view.can_cancel && view.can_pause);
    assert!(view.detail.contains("processed"));
    assert!(!view.detail.contains("remaining"));
    assert_eq!(view.destination.as_deref(), Some("/destination/backup.zip"));
    operation.phase = JobPhase::Finishing;
    assert_eq!(JobPresentation::new(&operation).status, "Finishing…");
    operation.state = JobState::Done;
    assert_eq!(JobPresentation::new(&operation).status, "Completed");
    operation.state = JobState::Cancelled;
    assert!(JobPresentation::new(&operation).can_retry);
    operation.kind = OperationKind::ExtractArchive;
    assert!(!JobPresentation::new(&operation).can_retry);
}

#[test]
fn progress_reports_bytes_speed_eta_and_finishing_separately() {
    let mut operation = operation(JobState::Running);
    let view = JobPresentation::new(&operation);
    assert_eq!(view.fraction, Some(0.25));
    assert_eq!(view.title, "Copying");
    assert!(view.detail.contains("/s"));
    assert!(view.detail.ends_with("6s remaining"));
    assert_eq!(view.timing, "128.0 KiB/s · 6s remaining");
    operation.progress.bytes_done = operation.progress.bytes_total;
    let view = JobPresentation::new(&operation);
    assert_eq!(view.status, "Finishing…");
    assert!(view.busy && !view.finished);
    assert!(!view.detail.contains("remaining"));
    operation.state = JobState::Done;
    let view = JobPresentation::new(&operation);
    assert_eq!(view.status, "Completed");
    assert!(view.finished && !view.busy);
}

#[test]
fn trash_delete_and_empty_files_use_item_progress() {
    for kind in [JobKind::Trash, JobKind::DeletePermanent, JobKind::Copy] {
        let mut operation = operation(JobState::Running);
        operation.kind = OperationKind::Files(kind);
        operation.progress.bytes_done = 0;
        if kind == JobKind::Copy {
            operation.progress.bytes_total = 0;
        }
        let view = JobPresentation::new(&operation);
        assert_eq!(view.fraction, Some(0.25));
        assert_eq!(view.detail, "1 / 4 items");
    }
}

#[test]
fn secure_delete_has_progress_and_controls_but_never_a_blind_retry() {
    let mut job = operation(JobState::Running);
    job.kind = OperationKind::SecureDelete;
    job.retry = OperationRetry::SecureDelete {
        sources: vec![VPath::from("/source/report.pdf")],
    };
    let view = JobPresentation::new(&job);
    assert_eq!(view.title, "Overwriting files");
    assert_eq!(view.fraction, Some(0.25));
    assert!(view.can_cancel && view.can_pause);
    job.phase = JobPhase::Verifying;
    assert_eq!(JobPresentation::new(&job).status, "Verifying…");
    for state in [JobState::Cancelled, JobState::Failed] {
        job.state = state;
        assert!(!JobPresentation::new(&job).can_retry);
    }
}

#[test]
fn pause_cancel_and_conflicts_do_not_show_stale_speed_or_eta() {
    let mut operation = operation(JobState::Scanning);
    operation.control.pause();
    // A queued engine transition must not erase the user's pause request.
    operation.state = JobState::Running;
    let view = JobPresentation::new(&operation);
    assert_eq!(view.status, "Paused");
    assert!(view.paused && view.can_pause);
    assert!(!view.busy && !view.detail.contains("remaining"));
    assert!(!view.detail.contains("/s"));
    operation.control.resume();
    operation.waiting_for_conflict = true;
    let view = JobPresentation::new(&operation);
    assert_eq!(view.status, "Needs a decision");
    assert!(!view.busy && !view.can_pause && view.can_cancel);
    operation.control.cancel();
    let view = JobPresentation::new(&operation);
    assert_eq!(view.status, "Cancelling…");
    assert!(!view.can_cancel && !view.can_pause && !view.finished);
}

#[test]
fn failed_and_cancelled_jobs_keep_progress_and_allow_retry() {
    for state in [JobState::Failed, JobState::Cancelled] {
        let mut operation = operation(state);
        operation.error = Some("Disk full".to_owned());
        let view = JobPresentation::new(&operation);
        assert_eq!(view.fraction, Some(0.25));
        assert_eq!(view.error.as_deref(), Some("Disk full"));
        assert!(view.can_retry && view.finished);
        assert!(!view.can_pause && !view.can_cancel && !view.busy);
    }
}

#[test]
fn trash_and_delete_only_repeat_what_is_still_there() {
    let (gone, open) = (VPath::from("/source/gone"), VPath::from("/source/open"));
    let sources = vec![gone.clone(), open.clone()];
    for (kind, retry) in [
        (
            JobKind::Trash,
            OperationRetry::Trash {
                pane: PaneId::Left,
                sources: sources.clone(),
            },
        ),
        (
            JobKind::DeletePermanent,
            OperationRetry::Delete {
                pane: PaneId::Left,
                sources: sources.clone(),
            },
        ),
    ] {
        let mut operation = operation(JobState::Failed);
        operation.kind = OperationKind::Files(kind);
        operation.retry = retry;
        operation.recovery.denied = true;
        operation.recovery.removed.insert(gone.clone());
        let (OperationRetry::Trash { sources, .. } | OperationRetry::Delete { sources, .. }) =
            operation.open_retry()
        else {
            panic!("the kind of job stays the same");
        };
        assert_eq!(sources, std::slice::from_ref(&open));
        let view = JobPresentation::new(&operation);
        assert!(view.can_retry && view.administrator.is_some());
        // Nothing is left to do, neither again nor as administrator.
        operation.recovery.removed.insert(open.clone());
        let view = JobPresentation::new(&operation);
        assert!(!view.can_retry && view.administrator.is_none());
    }
}

#[test]
fn active_jobs_take_precedence_over_completed_history_and_cancelling_jobs() {
    let old = JobId::next();
    let active = JobId::next();
    let recent = JobId::next();
    let mut operations = BTreeMap::from([
        (old, operation(JobState::Done)),
        (active, operation(JobState::Running)),
        (recent, operation(JobState::Done)),
    ]);
    assert_eq!(featured_operation(&operations), Some(active));
    assert_eq!(first_active_operation(&operations), Some(active));
    operations[&active].control.cancel();
    assert_eq!(first_active_operation(&operations), None);
    assert_eq!(featured_operation(&operations), Some(active));
    operations.get_mut(&active).unwrap().state = JobState::Cancelled;
    assert_eq!(featured_operation(&operations), Some(recent));
    operations.clear();
    assert_eq!(featured_operation(&operations), None);
}

#[test]
fn incomplete_metrics_are_bounded_and_never_render_nan_or_infinity() {
    let mut operation = operation(JobState::Running);
    operation.progress.bytes_done = u64::MAX;
    assert_eq!(JobPresentation::new(&operation).fraction, Some(1.0));
    operation.progress.bytes_done = 1;
    for rate in [f64::NAN, f64::INFINITY, -1.0, 0.0] {
        operation.progress.throughput_bytes_per_second = rate;
        assert!(!JobPresentation::new(&operation).detail.contains("/s"));
    }
    operation.progress.bytes_total = 0;
    operation.progress.items_total = 0;
    assert_eq!(JobPresentation::new(&operation).fraction, None);
    operation.state = JobState::Done;
    assert_eq!(JobPresentation::new(&operation).fraction, Some(1.0));
}

#[test]
#[ignore = "requires a GTK display; run alone with --ignored --test-threads=1"]
fn gtk_activity_controls_and_rows_survive_progress_updates() {
    adw::init().unwrap();
    crate::icons::install(&gdk::Display::default().unwrap());
    install_styles(AppearanceMode::Dark);
    let (input, receiver) = relm4::channel();
    let widgets = JobActivityWidgets::new(&input);
    let shell = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let files = gtk::Box::new(gtk::Orientation::Vertical, 0);
    files.set_vexpand(true);
    shell.append(&files);
    shell.append(&widgets.root);
    let window = gtk::Window::builder()
        .title("Commander job indicator test")
        .default_width(700)
        .default_height(150)
        .child(&shell)
        .build();
    let mut operations = BTreeMap::new();
    widgets.render(&operations);
    assert!(!widgets.root.is_visible());
    let id = JobId::next();
    operations.insert(id, operation(JobState::Running));
    widgets.render(&operations);
    window.present();
    drain_frames();
    assert!(widgets.root.is_visible());
    assert_eq!(widgets.progress.fraction(), 0.25);
    assert!(!widgets.spinner.is_spinning());
    assert!(widgets.title.tooltip_text().unwrap().contains("remaining"));
    assert!(widgets.metrics.is_mapped());
    assert_eq!(widgets.metrics.text(), "128.0 KiB/s · 6s remaining");
    window.set_default_size(360, 150);
    drain_frames();
    assert!(!widgets.metrics.is_mapped());
    assert!(widgets.title.is_mapped() && widgets.cancel.is_mapped());
    snapshot(&widgets.root, "running-narrow");
    window.set_default_size(700, 150);
    drain_frames();
    assert!(widgets.metrics.is_mapped());
    let row_before = widgets.list.rows.borrow()[&id].root.clone();
    operations.get_mut(&id).unwrap().progress.bytes_done *= 2;
    widgets.render(&operations);
    assert_eq!(widgets.list.rows.borrow()[&id].root, row_before);
    assert_eq!(widgets.progress.fraction(), 0.5);
    widgets.pause.emit_clicked();
    assert!(matches!(receiver.recv_sync(), Some(AppMsg::TogglePauseOperation(job)) if job == id));
    operations[&id].control.pause();
    widgets.render(&operations);
    assert_eq!(
        widgets.pause.tooltip_text().as_deref(),
        Some("Resume operation")
    );
    assert!(!widgets.spinner.is_spinning());
    assert_eq!(
        widgets.list.rows.borrow()[&id].pause.icon_name().as_deref(),
        Some("commander-play-symbolic")
    );
    assert_eq!(
        widgets.list.rows.borrow()[&id]
            .pause
            .tooltip_text()
            .as_deref(),
        Some("Resume operation")
    );
    widgets.list.rows.borrow()[&id].pause.emit_clicked();
    assert!(matches!(receiver.recv_sync(), Some(AppMsg::TogglePauseOperation(job)) if job == id));
    operations[&id].control.resume();
    widgets.render(&operations);
    widgets.menu.popup();
    drain_frames();
    assert!(
        widgets.root.width() <= 700,
        "activity strip widened the window"
    );
    assert!(
        widgets.root.height() <= 34,
        "activity strip must fit on a single compact row"
    );
    assert!(widgets.root.measure(gtk::Orientation::Horizontal, -1).0 <= 360);
    assert!(
        widgets.progress.width() <= 90,
        "progress stays short: {}px",
        widgets.progress.width()
    );
    snapshot(&widgets.root, "running");
    let popover = widgets.menu.popover().unwrap();
    snapshot(&popover.child().unwrap(), "jobs");
    apply_appearance(AppearanceMode::Light);
    drain_frames();
    snapshot(&widgets.root, "running-light");
    snapshot(&popover.child().unwrap(), "jobs-light");
    apply_appearance(AppearanceMode::Dark);
    widgets.menu.popdown();
    operations.get_mut(&id).unwrap().state = JobState::Done;
    widgets.render(&operations);
    assert!(!widgets.progress.is_visible());
    assert!(!widgets.spinner.is_spinning());
    assert_eq!(
        widgets.state_icon.icon_name().as_deref(),
        Some("commander-circle-check-symbolic")
    );
    drain_frames();
    snapshot(&widgets.root, "completed");
    operations.get_mut(&id).unwrap().state = JobState::Running;
    widgets.render(&operations);
    widgets.cancel.emit_clicked();
    assert!(matches!(receiver.recv_sync(), Some(AppMsg::CancelOperation(job)) if job == id));
    operations[&id].control.cancel();
    widgets.render(&operations);
    assert!(!widgets.cancel.is_sensitive());
    let failed = operations.get_mut(&id).unwrap();
    failed.state = JobState::Failed;
    failed.error = Some("Could not write report.pdf: No space left on device".to_owned());
    widgets.render(&operations);
    assert!(widgets.dismiss.is_visible());
    assert!(!widgets.cancel.is_visible());
    assert!(!widgets.progress.is_visible());
    assert!(widgets.root.has_css_class("job-failed"));
    assert!(
        widgets
            .title
            .tooltip_text()
            .unwrap()
            .contains("No space left")
    );
    widgets.menu.popup();
    drain_frames();
    {
        let rows = widgets.list.rows.borrow();
        let card = &rows[&id];
        assert!(card.error.is_mapped());
        assert_eq!(
            card.error.label(),
            "Could not write report.pdf\nNo space left on device."
        );
        // Nothing is left out here, so there is nothing more to open.
        assert!(!card.details.is_visible());
        assert_eq!(card.source.label(), "/source/report.pdf");
        assert_eq!(card.destination.label(), "/destination");
        assert_eq!(card.retry.label().as_deref(), Some("Retry"));
        card.retry.emit_clicked();
    }
    assert!(matches!(receiver.recv_sync(), Some(AppMsg::RetryOperation(job)) if job == id));
    drain_frames();
    snapshot(&widgets.root, "failed");
    widgets.menu.popdown();
    widgets.dismiss.emit_clicked();
    assert!(matches!(receiver.recv_sync(), Some(AppMsg::DismissOperation(job)) if job == id));
    operations.clear();
    widgets.render(&operations);
    assert!(!widgets.root.is_visible());
    assert!(widgets.list.rows.borrow().is_empty());
    let mut archive = operation(JobState::Running);
    archive.kind = OperationKind::CreateArchive;
    archive.progress.bytes_total = 0;
    archive.progress.items_total = 0;
    archive.progress.bytes_done = 935_120_076;
    archive.progress.items_done = 1135;
    archive.retry = OperationRetry::Archive {
        pane: PaneId::Left,
        sources: vec![VPath::from("/source/report.pdf")],
        destination: VPath::from("/destination/backup.zip"),
        format: Some(ArchiveFormat::Zip),
        password: None,
    };
    operations.insert(id, archive);
    widgets.render(&operations);
    drain_frames();
    assert!(widgets.root.is_visible() && widgets.spinner.is_spinning());
    assert_eq!(widgets.title.label(), "Creating archive");
    assert!(!widgets.progress.is_visible());
    snapshot(&widgets.root, "archive-running");
    widgets.menu.popup();
    drain_frames();
    snapshot(
        &widgets.menu.popover().unwrap().child().unwrap(),
        "archive-jobs",
    );
    widgets.menu.popdown();
    // Inspect the same job card at the narrow width used by the inspector.
    let compact = JobListWidgets::new(&input);
    compact.root.add_css_class("inspector-page");
    compact.render(&operations);
    let compact_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .min_content_width(246)
        .max_content_width(246)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Start)
        .child(&compact.root)
        .build();
    let compact_window = gtk::Window::builder()
        .title("Commander compact job cards")
        .default_width(246)
        .child(&compact_scroll)
        .build();
    compact_window.present();
    drain_frames();
    assert_eq!(compact_scroll.width(), 246);
    assert!(compact.root.width() <= 246);
    snapshot(&compact.root, "archive-card-narrow");
    apply_appearance(AppearanceMode::Light);
    drain_frames();
    snapshot(&compact.root, "archive-card-narrow-light");
    apply_appearance(AppearanceMode::Dark);
    let another = JobId::next();
    operations.insert(another, operation(JobState::Running));
    compact.render(&operations);
    drain_frames();
    snapshot(&compact.root, "multiple-cards-narrow");
    operations.remove(&another);
    for (state, message, name) in [
        (
            JobState::Cancelled,
            "Archive operation cancelled",
            "cancelled-card",
        ),
        (
            JobState::Failed,
            "Not enough space to finish the archive",
            "failed-card",
        ),
    ] {
        let job = operations.get_mut(&id).unwrap();
        job.state = state;
        job.error = Some(message.to_owned());
        compact.render(&operations);
        drain_frames();
        assert_eq!(compact.rows.borrow()[&id].error.text(), message);
        assert!(compact.root.measure(gtk::Orientation::Horizontal, -1).0 <= 246);
        snapshot(&compact.root, name);
        apply_appearance(AppearanceMode::Light);
        drain_frames();
        snapshot(&compact.root, &format!("{name}-light"));
        apply_appearance(AppearanceMode::Dark);
    }
    let job = operations.get_mut(&id).unwrap();
    job.state = JobState::Running;
    job.error = None;
    compact_window.close();
    operations[&id].control.pause();
    widgets.render(&operations);
    assert!(!widgets.spinner.is_spinning());
    assert!(widgets.title.label().contains("Paused"));
    drain_frames();
    snapshot(&widgets.root, "archive-paused");
    widgets.list.rows.borrow()[&id].cancel.emit_clicked();
    assert!(matches!(receiver.recv_sync(), Some(AppMsg::CancelOperation(job)) if job == id));
    operations.clear();
    widgets.render(&operations);
    window.close();
}

fn drain_frames() {
    let context = glib::MainContext::default();
    let until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < until {
        while context.pending() {
            context.iteration(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn snapshot(widget: &impl IsA<gtk::Widget>, name: &str) {
    let Some(directory) = std::env::var_os("COMMANDER_JOB_SNAPSHOT_DIR") else {
        return;
    };
    let widget = widget.as_ref();
    assert!(
        widget.width() > 0 && widget.height() > 0,
        "{name} is allocated"
    );
    // A live AppModel can queue a fresh allocation between frames. Capture the
    // paintable's rendered frame instead of snapshotting a dirty widget tree.
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    drain_frames();
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(
        &snapshot,
        f64::from(widget.width()),
        f64::from(widget.height()),
    );
    let node = snapshot
        .to_node()
        .expect("visible widget has a render node");
    let texture = widget
        .native()
        .unwrap()
        .renderer()
        .unwrap()
        .render_texture(&node, None);
    texture
        .save_to_png(std::path::Path::new(&directory).join(format!("{name}.png")))
        .unwrap();
}

#[test]
fn verification_has_its_own_phase_without_copy_eta() {
    let mut job = operation(JobState::Running);
    job.phase = JobPhase::Verifying;
    job.progress.bytes_total = 100;
    job.progress.bytes_done = 100;
    job.progress.throughput_bytes_per_second = 10_000.0;
    job.progress.eta = Some(Duration::from_secs(2));
    let view = JobPresentation::new(&job);
    assert_eq!(view.status, "Verifying…");
    assert!(!view.detail.contains("remaining"));
    assert!(view.can_pause && view.can_cancel);
}

#[test]
fn retry_waits_for_the_final_summary_and_cannot_be_started_twice() {
    let mut job = operation(JobState::Failed);
    job.recovery.ready = false;
    let pending = JobPresentation::new(&job);
    assert!(!pending.can_retry && !pending.finished);
    assert_eq!(pending.status, "Finishing…");
    job.recovery.ready = true;
    assert!(JobPresentation::new(&job).can_retry);
    job.recovery.retried = true;
    assert!(!JobPresentation::new(&job).can_retry);
}

use crate::fault_fs;

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_low_space_explains_pause_and_supports_recheck_override_and_cancel() {
    use crate::app::ux_tests::{launch, wait};
    use relm4::ComponentController;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };
    let fixture = tempfile::tempdir().unwrap();
    let destination = fixture.path().join("destination");
    fs::create_dir(&destination).unwrap();
    let free = Arc::new(AtomicU64::new(0));
    let mut vfs = fault_fs::FaultFs::new(
        fixture.path().join("unused").into(),
        fixture.path().join("trash"),
    );
    vfs.available_bytes = Some(free.clone());
    let app = launch(fixture.path());
    app.state().get_mut().model.operation_engine = OperationEngine::new(Arc::new(vfs));
    for action in ["recheck", "override", "cancel"] {
        let source = fixture.path().join(action);
        fs::write(&source, vec![7; 8192]).unwrap();
        free.store(0, Ordering::SeqCst);
        app.emit(AppMsg::DropFiles {
            sources: vec![source.into()],
            destination: destination.clone().into(),
            action: FileDropAction::Copy,
        });
        wait(|| {
            app.model()
                .operations
                .values()
                .any(|job| job.control.space_issue().is_some())
        });
        let id = *app.model().operations.keys().next_back().unwrap();
        wait(|| app.widgets().jobs.pause.label().as_deref() == Some("Resume anyway"));
        let state = app.model();
        let view = JobPresentation::new(&state.operations[&id]);
        assert_eq!(view.status, "Not enough space");
        assert!(view.detail.contains("needed") && view.detail.contains("available"));
        assert!(view.paused && view.can_cancel && view.can_pause);
        drop(state);
        assert!(app.widgets().jobs.recheck.is_visible());
        assert!(!destination.join(action).exists());
        match action {
            "recheck" => {
                app.widgets().jobs.menu.popup();
                drain_frames();
                let activity = app.widgets().jobs.root.clone();
                let list = app.widgets().jobs.list.root.clone();
                snapshot(&activity, "low-space-activity");
                snapshot(&list, "low-space-jobs");
                app.widgets().jobs.menu.popdown();
                free.store(1024, Ordering::SeqCst);
                app.widgets().jobs.recheck.emit_clicked();
                wait(|| {
                    app.model().operations[&id]
                        .control
                        .space_issue()
                        .is_some_and(|space| !space.checking && space.available_bytes == Some(1024))
                });
                assert_eq!(app.model().active_operations, 1);
                assert!(!destination.join(action).exists());
                free.store(8192, Ordering::SeqCst);
                app.widgets().jobs.recheck.emit_clicked();
            }
            "override" => app.widgets().jobs.pause.emit_clicked(),
            _ => app.widgets().jobs.cancel.emit_clicked(),
        }
        wait(|| app.model().active_operations == 0);
        assert_eq!(
            app.model().operations[&id].state,
            if action == "cancel" {
                JobState::Cancelled
            } else {
                JobState::Done
            }
        );
        if action == "cancel" {
            assert!(!destination.join(action).exists());
        } else {
            assert_eq!(fs::read(destination.join(action)).unwrap(), vec![7; 8192]);
        }
        assert!(!app.widgets().jobs.recheck.is_visible());
    }
    app.widget().close();
    wait(|| !app.widget().is_visible());
}

#[test]
fn single_target_jobs_and_paused_transfers_omit_irrelevant_fields() {
    let mut job = operation(JobState::Running);
    job.control.pause();
    let paused = JobPresentation::new(&job);
    assert_eq!(paused.status, "Paused");
    assert!(paused.timing.is_empty());
    job.control.resume();
    job.kind = OperationKind::Files(JobKind::Trash);
    job.retry = OperationRetry::Trash {
        pane: PaneId::Left,
        sources: vec![VPath::from("/source/name → other")],
    };
    job.progress.current_path = None;
    let trash = JobPresentation::new(&job);
    assert_eq!(trash.source, "/source/name → other");
    assert!(trash.destination.is_none());
    assert!(trash.timing.is_empty());
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_jobs_and_work_group_rows_and_clear_only_reviewed_finished_jobs() {
    use crate::app::ux_tests::{button, launch, wait};
    use relm4::ComponentController;
    let fixture = tempfile::tempdir().unwrap();
    let app = launch(fixture.path());
    app.widget().set_default_size(1280, 850);
    let running = JobId::next();
    let cancelled = JobId::next();
    let complete = JobId::next();
    let failed = JobId::next();
    {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        let mut failure = operation(JobState::Failed);
        failure.error =
            Some("Not enough space to write report.pdf on the destination drive.".into());
        failure.progress.current_path = Some(VPath::from(
            "/work/Design and research/Annual report/Final exports/report.pdf",
        ));
        model.operations = BTreeMap::from([
            (running, operation(JobState::Running)),
            (cancelled, operation(JobState::Cancelled)),
            (complete, operation(JobState::Done)),
            (failed, failure),
        ]);
        model.push_operation_log(
            OperationLogTopic::Files,
            OperationLogStatus::Success,
            "Test operation completed".into(),
        );
        model.undo_stack.push(HistoryEntry::Move {
            records: Vec::new(),
        });
    }
    app.emit(AppMsg::TogglePreview);
    app.emit(AppMsg::SetInspectorPage(InspectorPage::Work));
    wait(|| app.widgets().preview.work_scroll.is_mapped());
    drain_frames();
    let work = app.widgets().preview.work_scroll.clone();
    app.widgets().jobs.menu.popup();
    drain_frames();
    {
        let widgets = app.widgets();
        for list in [&widgets.jobs.list, &widgets.preview.work_list] {
            let rows = list.rows.borrow();
            assert_eq!(list.active.label(), "Active (1)");
            assert_eq!(list.finished.label(), "Finished (3)");
            assert_eq!(list.active.next_sibling().unwrap(), rows[&running].root);
            assert_eq!(
                list.finished_header.next_sibling().unwrap(),
                rows[&failed].root
            );
            assert!(!rows[&complete].retry.is_visible());
            assert!(rows[&cancelled].retry.is_visible());
            assert!(rows[&failed].error.text().contains("Not enough space"));
        }
    }
    snapshot(&work, "work-mixed-dark");
    let popover = app.widgets().jobs.menu.popover().unwrap();
    snapshot(&popover.child().unwrap(), "jobs-mixed-dark");
    apply_appearance(AppearanceMode::Light);
    drain_frames();
    snapshot(&popover.child().unwrap(), "jobs-mixed-light");
    snapshot(&work, "work-mixed-light");
    let clear = button(&app.widgets().jobs.list.root, "Clear finished").unwrap();
    assert!(clear.grab_focus());
    clear.emit_clicked();
    wait(|| app.model().operations.len() == 1);
    assert!(app.model().operations.contains_key(&running));
    assert!(!app.model().operation_log.is_empty());
    assert!(!app.widgets().preview.work_list.finished_header.is_visible());
    app.widgets().jobs.menu.popdown();
    // Reject a stale dismissal of a still-active row. Then move that same
    // widget into Finished, keeping a newer job out of the earlier clear.
    app.emit(AppMsg::ClearFinishedOperations(vec![failed, running]));
    drain_frames();
    assert!(app.model().operations.contains_key(&running));
    {
        let mut state = app.state().get_mut();
        let pending = state.model.operations.get_mut(&running).unwrap();
        pending.state = JobState::Done;
        pending.recovery.ready = false;
    }
    app.emit(AppMsg::ClearFinishedOperations(vec![running]));
    wait(|| app.widgets().jobs.title.label().contains("Finishing"));
    assert!(app.model().operations.contains_key(&running));
    let before = app.widgets().preview.work_list.rows.borrow()[&running]
        .root
        .clone();
    app.state()
        .get_mut()
        .model
        .operations
        .get_mut(&running)
        .unwrap()
        .recovery
        .ready = true;
    app.emit(AppMsg::ClearFinishedOperations(vec![
        failed, cancelled, complete,
    ]));
    wait(|| app.widgets().preview.work_list.finished_header.is_visible());
    assert_eq!(
        app.widgets().preview.work_list.rows.borrow()[&running].root,
        before
    );
    assert!(!app.widgets().preview.work_list.active.is_visible());
    button(&work, "Clear finished").unwrap().emit_clicked();
    wait(|| app.model().operations.is_empty());
    assert!(!app.widgets().jobs.root.is_visible());
    assert!(app.widgets().preview.work_empty.is_visible());
    assert!(!app.model().operation_log.is_empty());
    assert_eq!(app.model().undo_stack.len(), 1);
    app.widget().close();
}

#[test]
fn archive_extraction_shows_the_archive_as_source_and_current_output_as_destination() {
    let mut job = operation(JobState::Running);
    job.kind = OperationKind::ExtractArchive;
    job.retry = OperationRetry::Archive {
        pane: PaneId::Left,
        sources: vec![VPath::from("/input/bundle.zip")],
        destination: VPath::from("/out"),
        format: None,
        password: None,
    };
    job.progress.current_path = Some(VPath::from("/out/nested/file.txt"));
    let view = JobPresentation::new(&job);
    assert_eq!(view.source, "/input/bundle.zip");
    assert_eq!(view.destination.as_deref(), Some("/out/nested/file.txt"));
    job.progress.current_path = None;
    assert_eq!(
        JobPresentation::new(&job).destination.as_deref(),
        Some("/out")
    );
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_retry_deletes_what_is_left_and_moves_report_lost_attributes() {
    use super::ux_tests::{launch, wait};
    use relm4::ComponentController as _;
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = tempfile::tempdir().unwrap();
    let (free, locked) = (fixture.path().join("free"), fixture.path().join("locked"));
    std::fs::write(&free, "x").unwrap();
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("item"), "x").unwrap();
    let lock = |mode| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let app = launch(fixture.path());
    let mut first = operation(JobState::Failed);
    first.kind = OperationKind::Files(JobKind::DeletePermanent);
    first.retry = OperationRetry::Delete {
        pane: PaneId::Left,
        sources: vec![free.as_path().into(), locked.join("item").into()],
    };
    let mut previous = JobId::next();
    app.state()
        .get_mut()
        .model
        .operations
        .insert(previous, first);
    lock(0o500);
    for expected in [JobState::Failed, JobState::Done] {
        app.emit(AppMsg::RetryOperation(previous));
        wait(|| {
            let model = app.model();
            let (id, last) = model.operations.iter().next_back().unwrap();
            *id != previous && last.is_finished()
        });
        let model = app.model();
        let (id, last) = model.operations.iter().next_back().unwrap();
        assert_eq!(last.state, expected, "{:?}", last.error);
        assert!(!free.exists());
        previous = *id;
        lock(0o700);
    }
    assert!(!locked.join("item").exists());

    let lost = |kind| {
        let metadata = LocalFs.stat(&locked.as_path().into(), false).unwrap();
        app.emit(AppMsg::OperationFinished(FinishedOperation {
            backups: Vec::new(),
            remote_backups_discarded: false,
            completed_items: 2,
            id: JobId::next(),
            source_pane: PaneId::Left,
            kind,
            state: JobState::Done,
            errors: Vec::new(),
            trash_records: Vec::new(),
            transfers: vec![TransferRecord {
                source: free.as_path().into(),
                destination: locked.as_path().into(),
                metadata,
                created: true,
                source_removed: kind == JobKind::Move,
                fingerprint: None,
                source_metadata: None,
            }],
            deleted: Vec::new(),
            incomplete_items: 2,
        }));
        let context = glib::MainContext::default();
        while context.pending() {
            context.iteration(false);
        }
        notifications::test_messages()
            .iter()
            .any(|message| message.starts_with("2 moved items lost some attributes"))
    };
    assert!(!lost(JobKind::Copy));
    assert!(lost(JobKind::Move));
    app.widget().close();
    wait(|| !app.widget().is_visible());
}
