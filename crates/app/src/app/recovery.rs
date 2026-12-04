pub(super) mod retry;
use super::*;
use dualpane_engine::journal::{RecoveryRecord, read_journal, scan_journals};

pub(super) fn journal_directory() -> std::path::PathBuf {
    crate::session::state_directory()
        .unwrap_or_else(|| home_path().as_path().join(".local/state/dualpane"))
        .join("jobs")
}

fn state_label(state: JobState) -> &'static str {
    match state {
        JobState::Scanning => "Preparing",
        JobState::Running => "In progress",
        JobState::Paused => "Paused",
        JobState::Done => "Completed",
        JobState::Cancelled => "Cancelled",
        JobState::Failed => "Failed",
    }
}

fn record_label(record: &RecoveryRecord) -> &'static str {
    if record.archive.is_some()
        || record
            .pending
            .iter()
            .chain(record.applied.iter())
            .any(|step| step.action == "update archive")
    {
        "Update archive"
    } else {
        job_kind_label(record.kind)
    }
}

fn report(record: &RecoveryRecord) -> String {
    let status = record.state.map_or_else(
        || "Interrupted — completion was not recorded".to_owned(),
        |state| state_label(state).to_owned(),
    );
    let mut lines = vec![
        format!("{} · {status}", record_label(record)),
        format!("{} committed item(s)", record.completed_items),
    ];
    if let Some(destination) = &record.destination {
        lines.push(format!("Destination: {destination}"));
    }
    for source in record.sources.iter().take(12) {
        lines.push(format!("Source: {source}"));
    }
    for transfer in record.transfers.iter().take(30) {
        lines.push(format!(
            "Completed: {} → {}{}",
            transfer.source,
            transfer.destination,
            if transfer.source_removed {
                " (source removed)"
            } else {
                ""
            }
        ));
    }
    for backup in record.backups.iter().take(30) {
        lines.push(format!(
            "Retained original: {}\n  Backup: {}",
            backup.original, backup.backup
        ));
    }
    for trash in record.trash.iter().take(20) {
        lines.push(format!("Trash: {} → {}", trash.original, trash.trashed));
    }
    if record.state != Some(JobState::Done) {
        for intent in record.applied.iter().rev().take(20) {
            lines.push(format!(
                "Completed step: {} · {}",
                intent.action, intent.target
            ));
        }
    }
    for intent in record.pending.iter().take(20) {
        lines.push(format!(
            "Check unfinished step: {} · {}{}",
            intent.action,
            intent
                .source
                .as_ref()
                .map_or_else(String::new, |source| format!("{source} → ")),
            intent.target
        ));
    }
    if let Some(retry) = &record.retry {
        lines.push(format!("Retried in a newer operation: {}", retry.display()));
    }
    lines.extend(record.errors.iter().take(12).cloned());
    lines.push(format!("Full operation record: {}", record.path.display()));
    if record.archive.is_some() {
        lines.push("Restore archive replaces the current archive only if it still matches this saved update. A recovery copy of the current version is kept, and the restore can be undone.".into());
    }
    lines.push("Restore missing originals only fills absent paths. Existing files and temporary outputs remain available for inspection.".to_owned());
    lines.join("\n")
}

impl AppModel {
    pub(super) fn scan_recovery(&mut self, show: bool, sender: &ComponentSender<Self>) {
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-recovery".to_owned())
            .spawn(move || {
                let (records, errors) = scan_journals(&journal_directory());
                let _ = input.send(AppMsg::RecoveryReady {
                    records,
                    errors,
                    show,
                });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.pane_mut(self.active_pane).error =
                    Some(format!("Could not load recovery records: {error}"))
            }
        }
    }

    pub(super) fn show_recovery(&self, sender: &ComponentSender<Self>) {
        let Some(parent) = relm4::main_application()
            .active_window()
            .or_else(|| relm4::main_application().windows().first().cloned())
        else {
            return;
        };
        let (dialog, view) =
            dialogs::utility_dialog("Recovery & Saved Operations", 640, 560, "recovery-dialog");
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.add_css_class("dialog-body");
        body.set_vexpand(true);

        let intro = gtk::Label::new(Some(
            "Review completed work, interrupted steps, and retained originals. Originals from interrupted operations stay until you choose what to restore.",
        ));
        intro.set_xalign(0.0);
        intro.set_wrap(true);
        intro.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        intro.add_css_class("dialog-hint");
        body.append(&intro);

        if self.recovery_records.is_empty() {
            let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
            empty.add_css_class("dialog-card");
            empty.set_vexpand(true);
            empty.set_valign(gtk::Align::Center);
            let icon = gtk::Image::from_icon_name("commander-rotate-ccw-clock-symbolic");
            icon.set_pixel_size(28);
            icon.add_css_class("dim-label");
            let label = gtk::Label::new(Some("No saved file operations yet."));
            label.add_css_class("dim-label");
            empty.append(&icon);
            empty.append(&label);
            body.append(&empty);
        } else {
            let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
            card.add_css_class("dialog-card-list");
            for record in self.recovery_records.iter().rev().take(100) {
                let (state_text, pill_class) = match record.state {
                    None => ("Interrupted", "dialog-pill-warning"),
                    Some(JobState::Done) => ("Completed", "dialog-pill-match"),
                    Some(JobState::Failed) => ("Failed", "dialog-pill-differ"),
                    Some(state) => (state_label(state), "dialog-pill-muted"),
                };
                let destination = record
                    .destination
                    .as_ref()
                    .or_else(|| record.sources.first())
                    .map_or_else(String::new, ToString::to_string);
                let item_noun = if record.completed_items == 1 {
                    "item"
                } else {
                    "items"
                };
                let legacy_label = format!(
                    "{} · {state_text} · {} {item_noun}\n{destination}",
                    record_label(record),
                    record.completed_items
                );
                let button = gtk::Button::new();
                button.set_widget_name(&legacy_label);
                button.add_css_class("flat");
                button.add_css_class("open-with-row");
                button.set_tooltip_text(Some(&destination));

                let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                row_box.set_margin_top(4);
                row_box.set_margin_bottom(4);
                let text_col = gtk::Box::new(gtk::Orientation::Vertical, 2);
                text_col.set_hexpand(true);
                let top_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let kind_label = gtk::Label::new(Some(record_label(record)));
                kind_label.set_xalign(0.0);
                kind_label.add_css_class("open-with-name");
                let pill = gtk::Label::new(Some(state_text));
                pill.add_css_class("dialog-pill");
                pill.add_css_class(pill_class);
                let items_label =
                    gtk::Label::new(Some(&format!("{} {item_noun}", record.completed_items)));
                items_label.add_css_class("dialog-hint");
                top_line.append(&kind_label);
                top_line.append(&pill);
                top_line.append(&items_label);

                let dest_label = gtk::Label::new(Some(&destination));
                dest_label.set_xalign(0.0);
                dest_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                dest_label.add_css_class("open-with-description");

                text_col.append(&top_line);
                text_col.append(&dest_label);
                let chevron = gtk::Image::from_icon_name("commander-chevron-right-symbolic");
                chevron.set_pixel_size(14);
                chevron.add_css_class("dim-label");
                row_box.append(&text_col);
                row_box.append(&chevron);
                button.set_child(Some(&row_box));

                let record = record.clone();
                let input = sender.input_sender().clone();
                button.connect_clicked(move |button| {
                    let detail = AlertSheet::new(Some("Operation Details"), Some(&report(&record)));
                    detail.add_response("close", "Close");
                    detail.set_close_response("close");
                    let has_retry = dualpane_engine::recovery::can_retry(&record);
                    if has_retry {
                        detail.add_response("retry", "Retry remaining items…");
                        detail.set_response_appearance("retry", adw::ResponseAppearance::Suggested);
                        detail.set_default_response(Some("retry"));
                    } else {
                        detail.set_default_response(Some("close"));
                    }
                    if record.archive.is_some() {
                        detail.add_response("archive", "Restore archive");
                        detail.set_response_appearance(
                            "archive",
                            adw::ResponseAppearance::Destructive,
                        );
                    }
                    if !record.backups.is_empty() {
                        detail.add_response("restore", "Restore missing originals");
                    }
                    if !record.reviewed && record.state.is_none() {
                        detail.add_response("reviewed", "Mark reviewed");
                    }
                    let path = record.path.clone();
                    let input = input.clone();
                    detail.connect_response(None, move |_, response| match response {
                        "retry" => {
                            let _ = input.send(AppMsg::PrepareRecoveryRetry(path.clone()));
                        }
                        "archive" => {
                            let _ = input.send(AppMsg::RestoreArchive(path.clone()));
                        }
                        "restore" => {
                            let _ = input.send(AppMsg::RestoreMissingOriginals(path.clone()));
                        }
                        "reviewed" => {
                            let _ = input.send(AppMsg::ReviewRecovery(path.clone()));
                        }
                        _ => {}
                    });
                    detail.present(Some(button));
                });
                card.append(&button);
            }
            if self.recovery_records.len() > 100 {
                let more = gtk::Label::new(Some(&format!(
                    "Showing the 100 most recent of {} saved operations.",
                    self.recovery_records.len()
                )));
                more.set_xalign(0.0);
                more.set_margin_top(6);
                more.set_margin_bottom(6);
                more.set_margin_start(10);
                more.add_css_class("dialog-hint");
                card.append(&more);
            }
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vscrollbar_policy(gtk::PolicyType::Automatic)
                .vexpand(true)
                .child(&card)
                .build();
            body.append(&scroll);
        }
        outer.append(&body);

        let actions = dialogs::dialog_actions();
        let close = gtk::Button::with_label("Close");
        close.add_css_class("dialog-button");
        close.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        actions.append(&close);
        outer.append(&actions);
        view.set_content(Some(&outer));
        dialog.set_default_widget(Some(&close));
        dialog.present(Some(&parent));
        if !self.recovery_errors.is_empty() {
            notifications::error(&self.recovery_errors.join("\n"));
        }
    }

    pub(super) fn restore_missing_originals(
        &mut self,
        path: std::path::PathBuf,
        sender: &ComponentSender<Self>,
    ) {
        if !self
            .recovery_records
            .iter()
            .any(|record| record.path == path)
        {
            return;
        }
        let input = sender.input_sender().clone();
        let vfs = Arc::clone(&self.vfs);
        match thread::Builder::new()
            .name("commander-restore-originals".to_owned())
            .spawn(move || {
                let result = read_journal(&path)
                    .map_err(|error| error.to_string())
                    .and_then(|record| restore_absent_backups(vfs.as_ref(), &record));
                let _ = input.send(AppMsg::RecoveryFinished(result));
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => self.pane_mut(self.active_pane).error = Some(error.to_string()),
        }
    }

    pub(super) fn restore_archive(
        &mut self,
        path: std::path::PathBuf,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy || self.active_operations > 0 {
            notifications::error("Wait for file operations to finish before restoring an archive");
            return;
        }
        let Some(change) = self
            .recovery_records
            .iter()
            .find(|record| record.path == path)
            .and_then(|record| record.archive.as_ref())
        else {
            return;
        };
        let expected = change.clone();
        let source = change.source.clone();
        let input = sender.input_sender().clone();
        self.history_busy = true;
        match thread::Builder::new()
            .name("commander-restore-archive".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let record = read_journal(&path).map_err(|e| e.to_string())?;
                    let change = record
                        .archive
                        .ok_or("The archive recovery record is no longer available")?;
                    if change != expected {
                        return Err(
                            "The recovery record changed. Reopen Recovery to review it.".into()
                        );
                    }
                    restore_archive_recorded(&change)
                }))
                .unwrap_or_else(|_| Err("Archive recovery stopped unexpectedly".into()));
                let _ = input.send(AppMsg::ArchiveRestoreReady { source, result });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.history_busy = false;
                notifications::error(&error.to_string());
            }
        }
    }

    pub(super) fn on_archive_restore_ready(
        &mut self,
        source: VPath,
        result: Result<dualpane_engine::journal::ArchiveChange, String>,
        sender: &ComponentSender<Self>,
    ) {
        self.history_busy = false;
        match result {
            Ok(change) => {
                self.push_operation_log(format!(
                    "Restored {}. Recovery copy of previous version: {}",
                    change.source, change.backup
                ));
                self.record_history(HistoryEntry::Archive { change });
                notifications::success(
                    "Archive restored. Use Undo to return to the previous version.",
                );
            }
            Err(error) => notifications::error(&error),
        }
        self.on_archive_edited(source, sender);
    }

    pub(super) fn review_recovery(
        &mut self,
        path: std::path::PathBuf,
        sender: &ComponentSender<Self>,
    ) {
        if !self
            .recovery_records
            .iter()
            .any(|record| record.path == path)
        {
            return;
        }
        let input = sender.input_sender().clone();
        match thread::Builder::new().name("commander-review-recovery".to_owned()).spawn(move || {
            let result = dualpane_engine::journal::mark_reviewed(&path).map(|()| "Marked reviewed. The operation record and retained files are still available.".to_owned()).map_err(|error| error.to_string());
            let _ = input.send(AppMsg::RecoveryFinished(result));
        }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => self.pane_mut(self.active_pane).error = Some(error.to_string()),
        }
    }
}

pub(super) fn restore_absent_backups(
    vfs: &dyn Vfs,
    record: &RecoveryRecord,
) -> Result<String, String> {
    let mut restored = 0;
    let mut kept = 0;
    let mut errors = Vec::new();
    for backup in &record.backups {
        match vfs.stat(&backup.original, false) {
            Ok(_) => {
                kept += 1;
                continue;
            }
            Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => {}
            Err(error) => {
                errors.push(error.to_string());
                continue;
            }
        }
        let (actual, remote) = match fileops::current_metadata(vfs, &backup.backup) {
            Ok(current) => current,
            Err(error) => {
                errors.push(error);
                continue;
            }
        };
        if !fileops::same_object(&actual, &backup.metadata, remote) {
            errors.push(format!(
                "{} changed; inspect it before restoring",
                backup.backup
            ));
            continue;
        }
        match vfs.rename_noreplace(&backup.backup, &backup.original) {
            Ok(()) => {
                restored += 1;
                if let Some(parent) = backup.original.parent()
                    && let Err(error) = vfs.sync_file(&parent)
                {
                    errors.push(error.to_string());
                }
            }
            Err(error) => errors.push(error.to_string()),
        }
    }
    let mut message =
        format!("Restored {restored} original(s). Kept {kept} existing destination(s).");
    if !errors.is_empty() {
        message.push_str(&format!("\n{}", errors.join("\n")));
        return Err(message);
    }
    Ok(message)
}

/// Undo, redo, and manual recovery use the same verified, journaled transaction.
pub(super) fn restore_archive_recorded(
    change: &dualpane_engine::journal::ArchiveChange,
) -> Result<dualpane_engine::journal::ArchiveChange, String> {
    let journal = Arc::new(
        dualpane_engine::journal::JobJournal::create(
            &journal_directory(),
            JobKind::Copy,
            vec![change.source.clone()],
            Some(change.source.clone()),
        )
        .map_err(|e| e.message)?,
    );
    let cancel = CancelToken::new();
    let mut task = ArchiveTask::new(&cancel);
    task.set_journal(journal.clone());
    let result = crate::archive::edit::restore(change, &mut task);
    journal
        .append(&dualpane_engine::journal::JournalEvent::Finished {
            state: if result.is_ok() {
                JobState::Done
            } else {
                JobState::Failed
            },
            errors: result.as_ref().err().cloned().into_iter().collect(),
            completed_items: u64::from(result.is_ok()),
        })
        .map_err(|e| e.message)?;
    result
}
