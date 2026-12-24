//! Reviewed best-effort overwriting of local files, with independent job controls.
use super::*;
use dualpane_platform::secure_delete::{
    SecureDeletePlan, SecureDeleteProgress, review_secure_delete, secure_delete,
};

pub(super) struct Review {
    dialog: adw::Dialog,
    status_banner: gtk::Box,
    status_spinner: gtk::Spinner,
    status_icon: gtk::Image,
    status_label: gtk::Label,
    acknowledge: gtk::CheckButton,
    erase: gtk::Button,
    plan: RefCell<Option<SecureDeletePlan>>,
    cancel: CancelToken,
    closed: Cell<bool>,
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(68);
    label
}

fn show(pane: PaneId, paths: Vec<VPath>, input: relm4::Sender<AppMsg>) -> Option<Rc<Review>> {
    let parent = relm4::main_application()
        .active_window()
        .or_else(|| relm4::main_application().windows().first().cloned())?;
    let (dialog, view) =
        dialogs::utility_dialog(tr("Secure Delete"), 600, 0, "secure-delete-dialog");
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.add_css_class("dialog-body");

    root.append(&label(
        tr("Overwrites each file with zeros, checks the result, then deletes the file. These files skip Trash and can’t be restored with Undo."),
    ));
    root.append(&dialogs::dialog_banner(
        "commander-triangle-alert-symbolic",
        tr("Recovery may still be possible on SSDs, flash drives, and copy-on-write or snapshot filesystems. Backups and other copies are not erased."),
        "dialog-banner-warning",
    ));

    // Persistent inline review status banner (loading -> ready or error)
    let status_banner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    status_banner.add_css_class("dialog-status");
    let status_spinner = gtk::Spinner::new();
    status_spinner.start();
    let status_icon = gtk::Image::from_icon_name("commander-info-symbolic");
    status_icon.set_pixel_size(15);
    status_icon.set_valign(gtk::Align::Start);
    status_icon.set_margin_top(1);
    status_icon.set_visible(false);
    let status_label = gtk::Label::new(Some(tr("Reviewing selected files…")));
    status_label.set_xalign(0.0);
    status_label.set_hexpand(true);
    status_label.set_wrap(true);
    status_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    status_banner.append(&status_spinner);
    status_banner.append(&status_icon);
    status_banner.append(&status_label);
    root.append(&status_banner);

    let list_heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let list_eyebrow = gtk::Label::new(Some(tr("Files to overwrite")));
    list_eyebrow.set_xalign(0.0);
    list_eyebrow.set_hexpand(true);
    list_eyebrow.add_css_class("dialog-eyebrow");
    list_eyebrow.set_margin_top(0);
    list_heading.append(&list_eyebrow);
    root.append(&list_heading);

    let names: Vec<_> = paths.iter().map(ToString::to_string).collect();
    let strings = gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_margin_start(10);
        row.set_margin_end(10);
        row.set_margin_top(7);
        row.set_margin_bottom(7);
        let icon = gtk::Image::from_icon_name("commander-file-symbolic");
        icon.set_pixel_size(15);
        icon.add_css_class("dim-label");
        let name = gtk::Label::new(None);
        name.set_xalign(0.0);
        name.set_hexpand(true);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_width_chars(1);
        row.append(&icon);
        row.append(&name);
        item.set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let value = item.item().and_downcast::<gtk::StringObject>().unwrap();
        let row = item.child().and_downcast::<gtk::Box>().unwrap();
        if let Some(name) = row.last_child().and_downcast::<gtk::Label>() {
            name.set_label(&value.string());
            name.set_tooltip_text(Some(&value.string()));
        }
    });
    let list = gtk::ListView::new(Some(gtk::NoSelection::new(Some(strings))), Some(factory));
    list.add_css_class("dialog-card-list");
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(40)
        .max_content_height(180)
        .propagate_natural_height(true)
        .child(&list)
        .build();
    scroll.add_css_class("power-tools-table-card");
    root.append(&scroll);

    let note = label(tr(
        "Local regular files only. Folders, symbolic links, and files with hard links are not supported. Stopping cannot undo bytes already overwritten.",
    ));
    note.add_css_class("dialog-hint");
    root.append(&note);

    let acknowledge =
        gtk::CheckButton::with_label(tr("I understand that this cannot be undone in Commander"));
    if let Some(text) = acknowledge.child().and_downcast::<gtk::Label>() {
        text.set_wrap(true);
        text.set_xalign(0.0);
    }
    root.append(&acknowledge);
    outer.append(&root);

    let actions = dialogs::dialog_actions();
    let cancel = gtk::Button::with_label(tr("Cancel"));
    cancel.add_css_class("dialog-button");
    let erase = gtk::Button::with_label(tr("Overwrite and delete"));
    erase.add_css_class("dialog-button");
    erase.add_css_class("destructive-action");
    erase.set_sensitive(false);
    actions.append(&cancel);
    actions.append(&erase);
    outer.append(&actions);
    view.set_content(Some(&outer));
    dialog.set_default_widget(Some(&cancel));
    let state = Rc::new(Review {
        dialog,
        status_banner,
        status_spinner,
        status_icon,
        status_label,
        acknowledge,
        erase,
        plan: RefCell::new(None),
        cancel: CancelToken::new(),
        closed: Cell::new(false),
    });
    {
        let weak = Rc::downgrade(&state);
        state.acknowledge.connect_toggled(move |button| {
            if let Some(state) = weak.upgrade() {
                state
                    .erase
                    .set_sensitive(button.is_active() && state.plan.borrow().is_some());
            }
        });
    }
    {
        let weak = Rc::downgrade(&state);
        state.erase.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade()
                && state.acknowledge.is_active()
            {
                let plan = state.plan.borrow_mut().take();
                if let Some(plan) = plan {
                    let _ = input.send(AppMsg::SecureDeleteConfirmed { pane, plan });
                    state.dialog.close();
                }
            }
        });
    }
    {
        let dialog = state.dialog.clone();
        cancel.connect_clicked(move |_| {
            dialog.close();
        });
        let keep_alive = RefCell::new(Some(Rc::clone(&state)));
        state.dialog.connect_closed(move |_| {
            if let Some(state) = keep_alive.borrow_mut().take() {
                state.closed.set(true);
                state.cancel.cancel();
                state.plan.borrow_mut().take();
            }
        });
    }
    state.dialog.present(Some(&parent));
    cancel.grab_focus();
    let paths: Vec<_> = paths
        .iter()
        .map(|path| path.as_path().to_path_buf())
        .collect();
    let token = state.cancel.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = thread::Builder::new()
        .name("commander-erase-review".into())
        .spawn(move || {
            let result = review_secure_delete(&paths, &mut || {
                token
                    .check()
                    .map_err(|_| std::io::Error::other(tr("Review cancelled")))
            });
            let _ = tx.send(result);
        });
    let show_error = |state: &Review, msg: &str| {
        state.status_spinner.stop();
        state.status_spinner.set_visible(false);
        state
            .status_icon
            .set_icon_name(Some("commander-triangle-alert-symbolic"));
        state.status_icon.set_visible(true);
        state.status_banner.add_css_class("dialog-banner");
        state.status_banner.add_css_class("dialog-banner-error");
        problem::explain(msg).show_in(&state.status_label);
        state.status_label.set_tooltip_text(Some(msg));
        state.acknowledge.set_sensitive(false);
        state.erase.set_sensitive(false);
    };
    if let Err(error) = worker {
        show_error(&state, &tr!("Could not review files: {error}", error));
        return Some(state);
    }
    let weak = Rc::downgrade(&state);
    glib::timeout_add_local(Duration::from_millis(40), move || {
        let Some(state) = weak.upgrade().filter(|state| !state.closed.get()) else {
            return glib::ControlFlow::Break;
        };
        match rx.try_recv() {
            Ok(Ok(plan)) => {
                state.status_spinner.stop();
                state.status_spinner.set_visible(false);
                state
                    .status_icon
                    .set_icon_name(Some("commander-circle-check-symbolic"));
                state.status_icon.set_visible(true);
                state.status_label.set_label(&tr_n!(
                    count = plan.len(),
                    "{count} file · {size} · ready to overwrite",
                    "{count} files · {size} · ready to overwrite",
                    size = format_size(plan.bytes, EntryKind::File)
                ));
                state.plan.replace(Some(plan));
                state.erase.set_sensitive(state.acknowledge.is_active());
            }
            Ok(Err(error)) => {
                show_error(
                    &state,
                    &tr!("Cannot securely delete this selection: {error}", error),
                );
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
            Err(_) => {
                show_error(
                    &state,
                    tr("Review stopped unexpectedly. Close this dialog and try again."),
                );
            }
        }
        glib::ControlFlow::Break
    });
    Some(state)
}

impl AppModel {
    pub(super) fn review_secure_delete(&mut self, sender: &ComponentSender<Self>) {
        let paths = self.operation_sources(self.active_pane);
        if self.history_busy || self.active_operations > 0 {
            self.pane_mut(self.active_pane).error = Some(
                tr("Wait for current file operations to finish before securely deleting files")
                    .into(),
            );
            return;
        }
        if paths.is_empty()
            || paths
                .iter()
                .any(|path| self.is_archive_browse_path(path) || !path.as_path().is_absolute())
        {
            self.pane_mut(self.active_pane).error =
                Some(tr("Select local files outside archives to securely delete").into());
            return;
        }
        show(self.active_pane, paths, sender.input_sender().clone());
    }

    pub(super) fn start_secure_delete(
        &mut self,
        pane: PaneId,
        plan: SecureDeletePlan,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy || self.active_operations > 0 || plan.is_empty() {
            self.pane_mut(pane).error = Some(tr("File operations are active. Wait for them to finish, then review secure deletion again.").into());
            return;
        }
        let sources: Vec<_> = plan.paths().map(VPath::from).collect();
        if sources.iter().any(|path| self.is_archive_browse_path(path)) {
            self.pane_mut(pane).error = Some(
                tr("Secure delete is not available inside archives. Use Remove from archive instead.")
                    .into(),
            );
            return;
        }
        let id = JobId::next();
        let control = JobControl::new();
        self.operations.insert(
            id,
            OperationStatus {
                recovery: RetryState::default(),
                phase: JobPhase::Preparing,
                kind: OperationKind::SecureDelete,
                state: JobState::Running,
                progress: JobProgress {
                    bytes_total: plan.bytes.saturating_mul(2),
                    items_total: plan.len() as u64,
                    ..JobProgress::default()
                },
                control: control.clone(),
                commands: std::sync::mpsc::channel().0,
                retry: OperationRetry::SecureDelete { sources },
                waiting_for_conflict: false,
                error: None,
            },
        );
        self.active_operations = self.active_operations.saturating_add(1);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name(format!("commander-erase-{}", id.get()))
            .spawn(move || {
                let mut last = Instant::now();
                let mut previous_phase = None;
                let mut previous_count = 0;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    secure_delete(
                        &plan,
                        &mut || {
                            control
                                .checkpoint()
                                .map_err(|_| std::io::Error::other(tr("Secure deletion stopped")))
                        },
                        &mut |progress| {
                            if last.elapsed() >= Duration::from_millis(50)
                                || previous_phase != Some(progress.verifying)
                                || previous_count != progress.files_done
                            {
                                last = Instant::now();
                                previous_phase = Some(progress.verifying);
                                previous_count = progress.files_done;
                                let _ = input.send(AppMsg::SecureDeleteProgress { id, progress });
                            }
                        },
                    )
                    .map_err(|error| error.to_string())
                }))
                .unwrap_or_else(|_| Err(tr("Secure deletion stopped unexpectedly").into()));
                let _ = input.send(AppMsg::SecureDeleteReady { id, pane, result });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => self.on_secure_delete_ready(
                id,
                pane,
                Err(tr!("Could not start secure deletion: {error}", error)),
                sender,
            ),
        }
    }

    pub(super) fn on_secure_delete_progress(&mut self, id: JobId, progress: SecureDeleteProgress) {
        if let Some(operation) = self
            .operations
            .get_mut(&id)
            .filter(|operation| operation.is_active())
        {
            operation.phase = if progress.verifying {
                JobPhase::Verifying
            } else {
                JobPhase::Copying
            };
            operation.progress.bytes_done = progress.bytes_done;
            operation.progress.items_done = progress.files_done as u64;
            operation.progress.current_path = Some(VPath::from(progress.path));
        }
    }

    pub(super) fn on_secure_delete_ready(
        &mut self,
        id: JobId,
        pane: PaneId,
        result: Result<usize, String>,
        sender: &ComponentSender<Self>,
    ) {
        let Some(operation) = self
            .operations
            .get_mut(&id)
            .filter(|operation| operation.is_active())
        else {
            return;
        };
        let (status, message) = match result {
            Ok(count) => {
                operation.state = JobState::Done;
                operation.progress.items_done = count as u64;
                (
                    OperationLogStatus::Success,
                    tr_n!(
                        count,
                        "Secure delete: {count} file overwritten, verified, and deleted. Storage snapshots and other copies are not erased.",
                        "Secure delete: {count} files overwritten, verified, and deleted. Storage snapshots and other copies are not erased."
                    ),
                )
            }
            Err(error) => {
                operation.state = if operation.control.cancel_token().is_cancelled() {
                    JobState::Cancelled
                } else {
                    JobState::Failed
                };
                let message = tr!(
                    "Could not securely delete every file: {error}. {deleted} The remaining files may be partly overwritten, which can’t be undone. Review them before you try again.",
                    error = error.to_string().trim_end_matches('.'),
                    deleted = match operation.progress.items_done {
                        0 => tr("No files were deleted before this.").to_owned(),
                        count => tr_n!(
                            count,
                            "{count} file was deleted before this.",
                            "{count} files were deleted before this."
                        ),
                    }
                );
                operation.error = Some(message.clone());
                self.pane_mut(pane).error = Some(message.clone());
                (OperationLogStatus::Error, message)
            }
        };
        self.push_operation_log(OperationLogTopic::Files, status, message);
        self.active_operations = self.active_operations.saturating_sub(1);
        self.prune_finished_operations();
        self.start_listing(PaneId::Left, sender);
        self.start_listing(PaneId::Right, sender);
    }
}

#[cfg(test)]
mod tests;
