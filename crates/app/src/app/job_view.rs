use super::*;

impl OperationStatus {
    pub(super) fn is_active(&self) -> bool {
        matches!(
            self.state,
            JobState::Scanning | JobState::Running | JobState::Paused
        )
    }

    // The engine's terminal event arrives before the summary that updates
    // history, cut sources and retry records. Those still need this entry.
    pub(super) fn is_finished(&self) -> bool {
        !self.is_active() && (!matches!(self.kind, OperationKind::Files(_)) || self.recovery.ready)
    }

    fn display_paths(&self) -> (String, Option<String>) {
        let current = self
            .progress
            .current_path
            .as_ref()
            .filter(|path| !path.as_path().as_os_str().is_empty());
        let (source, destination) = match &self.retry {
            OperationRetry::Archive {
                sources,
                destination,
                format: None,
                ..
            } => {
                // Extraction reports the output entry as its current path.
                (sources.first(), Some(current.unwrap_or(destination)))
            }
            OperationRetry::Copy {
                sources,
                destination,
                ..
            }
            | OperationRetry::Move {
                sources,
                destination,
                ..
            } => {
                // Resuming can verify a previously published output.
                if self.phase == JobPhase::Verifying
                    && let Some(path) = current
                    && path.as_path().starts_with(destination.as_path())
                    && let Some(record) = self
                        .recovery
                        .records
                        .iter()
                        .find(|r| r.destination == *path)
                {
                    (Some(&record.source), Some(path))
                } else {
                    (current.or_else(|| sources.first()), Some(destination))
                }
            }
            OperationRetry::Archive {
                sources,
                destination,
                ..
            } => (current.or_else(|| sources.first()), Some(destination)),
            OperationRetry::Trash { sources, .. }
            | OperationRetry::Delete { sources, .. }
            | OperationRetry::SecureDelete { sources } => {
                (current.or_else(|| sources.first()), None)
            }
            OperationRetry::UpdateArchive { request, .. } => {
                (current.or(Some(&request.mount.source)), None)
            }
        };
        (
            source.map_or_else(String::new, ToString::to_string),
            destination.map(ToString::to_string),
        )
    }

    pub(super) fn can_control(&self) -> bool {
        self.is_active() && !self.control.cancel_token().is_cancelled()
    }
}

pub(super) fn first_active_operation(
    operations: &BTreeMap<JobId, OperationStatus>,
) -> Option<JobId> {
    operations
        .iter()
        .find_map(|(id, operation)| operation.can_control().then_some(*id))
}

fn featured_operation(operations: &BTreeMap<JobId, OperationStatus>) -> Option<JobId> {
    operations
        .iter()
        .find_map(|(id, operation)| operation.is_active().then_some(*id))
        .or_else(|| operations.keys().next_back().copied())
}

#[derive(Debug, PartialEq)]
struct JobPresentation {
    title: String,
    status: &'static str,
    detail: String,
    timing: String,
    source: String,
    destination: Option<String>,
    error: Option<String>,
    tone: &'static str,
    icon: &'static str,
    fraction: Option<f64>,
    busy: bool,
    paused: bool,
    can_pause: bool,
    can_cancel: bool,
    can_retry: bool,
    low_space: bool,
    checking_space: bool,
    finished: bool,
}

impl JobPresentation {
    fn new(operation: &OperationStatus) -> Self {
        let active = operation.is_active();
        let finished = operation.is_finished();
        let finalizing = !active && !finished;
        let cancelling = active && operation.control.cancel_token().is_cancelled();
        let paused = active && operation.control.is_paused();
        let space = operation.control.space_issue().filter(|_| active);
        let values = &operation.progress;
        // Trash and delete report items; their scanned byte totals are not bytes copied.
        let use_bytes = matches!(
            operation.kind,
            OperationKind::Files(JobKind::Copy | JobKind::Move) | OperationKind::SecureDelete
        ) && values.bytes_total > 0;
        let (done, total) = if use_bytes {
            (values.bytes_done, values.bytes_total)
        } else {
            (values.items_done, values.items_total)
        };
        let fraction = if operation.state == JobState::Done {
            Some(1.0)
        } else if operation.state == JobState::Scanning || total == 0 {
            None
        } else {
            Some((done as f64 / total as f64).clamp(0.0, 1.0))
        };
        let status = if finalizing {
            "Finishing…"
        } else if cancelling {
            "Cancelling…"
        } else if active && operation.waiting_for_conflict {
            "Needs a decision"
        } else if let Some(space) = &space {
            if space.checking {
                "Checking free space…"
            } else if space.available_bytes.is_none() {
                "Free space unavailable"
            } else {
                "Not enough space"
            }
        } else if paused {
            "Paused"
        } else {
            match operation.state {
                JobState::Scanning => "Preparing…",
                JobState::Running | JobState::Paused => match operation.phase {
                    JobPhase::Verifying => "Verifying…",
                    JobPhase::Finishing => "Finishing…",
                    _ if fraction == Some(1.0) => "Finishing…",
                    _ => "In progress",
                },
                JobState::Done => "Completed",
                JobState::Cancelled => "Cancelled",
                JobState::Failed => "Failed",
            }
        };
        let verb = match operation.kind {
            OperationKind::Files(JobKind::Copy) => "Copying",
            OperationKind::Files(JobKind::Move) => "Moving",
            OperationKind::Files(JobKind::Trash) => "Moving to Trash",
            OperationKind::Files(JobKind::DeletePermanent) => "Deleting",
            OperationKind::CreateArchive => "Creating archive",
            OperationKind::ExtractArchive => "Extracting archive",
            OperationKind::UpdateArchive => "Updating archive",
            OperationKind::SecureDelete => "Overwriting files",
        };
        let title = if status == "In progress" {
            verb.to_owned()
        } else {
            format!("{} · {status}", operation.kind.label())
        };
        let mut detail = if operation.state == JobState::Scanning {
            "Counting files and folders…".to_owned()
        } else if operation.kind.is_archive() {
            format!(
                "{} items · {} processed",
                values.items_done,
                format_size(values.bytes_done, EntryKind::File)
            )
        } else if use_bytes {
            format!(
                "{} / {}",
                format_size(values.bytes_done, EntryKind::File),
                format_size(values.bytes_total, EntryKind::File)
            )
        } else if total > 0 {
            format!("{done} / {total} items")
        } else {
            status.to_owned()
        };
        let mut timing = String::new();
        if status == "In progress"
            && use_bytes
            && values.throughput_bytes_per_second.is_finite()
            && values.throughput_bytes_per_second > 0.0
        {
            timing = format!(
                "{}/s",
                format_size(values.throughput_bytes_per_second as u64, EntryKind::File)
            );
            if let Some(eta) = values.eta {
                timing.push_str(&format!(" · {} remaining", format_eta(eta)));
            }
            detail.push_str(" · ");
            detail.push_str(&timing);
        }
        if let Some(space) = &space {
            detail = format!(
                "{} needed · {} available",
                format_size(space.required_bytes, EntryKind::File),
                space.available_bytes.map_or_else(
                    || "Unknown".into(),
                    |bytes| format_size(bytes, EntryKind::File)
                )
            );
            if let Some(error) = &space.error {
                detail.push_str(&format!(" — {error}"));
            }
        }
        let (source, destination) = operation.display_paths();
        let (tone, icon) = match operation.state {
            _ if finalizing => ("job-running", "commander-refresh-cw-symbolic"),
            JobState::Failed => ("job-failed", "commander-triangle-alert-symbolic"),
            JobState::Cancelled => ("job-cancelled", "commander-circle-x-symbolic"),
            JobState::Done => ("job-done", "commander-circle-check-symbolic"),
            _ if cancelling => ("job-cancelled", "commander-circle-x-symbolic"),
            _ if operation.waiting_for_conflict || space.is_some() => {
                ("job-attention", "commander-triangle-alert-symbolic")
            }
            _ if paused => ("job-paused", "commander-pause-symbolic"),
            _ => (
                "job-running",
                match operation.kind {
                    OperationKind::Files(JobKind::Copy) => "commander-copy-symbolic",
                    OperationKind::Files(JobKind::Move) => "commander-scissors-symbolic",
                    OperationKind::Files(JobKind::Trash | JobKind::DeletePermanent)
                    | OperationKind::SecureDelete => "commander-trash-symbolic",
                    _ => "commander-archive-symbolic",
                },
            ),
        };
        Self {
            title,
            status,
            detail,
            source,
            destination,
            timing,
            tone,
            icon,
            fraction,
            error: operation.error.clone(),
            low_space: space.is_some(),
            checking_space: space.as_ref().is_some_and(|space| space.checking),
            busy: finalizing
                || space.as_ref().is_some_and(|space| space.checking)
                || (active && !paused && !operation.waiting_for_conflict),
            paused,
            can_pause: operation.can_control() && !operation.waiting_for_conflict,
            can_cancel: operation.can_control(),
            can_retry: matches!(operation.state, JobState::Cancelled | JobState::Failed)
                && !operation.recovery.retried
                && finished
                && !matches!(
                    operation.kind,
                    OperationKind::ExtractArchive
                        | OperationKind::SecureDelete
                        | OperationKind::UpdateArchive
                ),
            finished,
        }
    }

    fn tooltip(&self) -> String {
        let mut text = format!("{}\n{}", self.detail, self.source);
        if let Some(destination) = &self.destination {
            text.push_str(&format!(" → {destination}"));
        }
        if let Some(error) = &self.error {
            text.push_str(&format!("\n{error}"));
        }
        text
    }

    fn percentage(&self) -> Option<String> {
        self.fraction
            .filter(|_| self.status == "In progress")
            .map(|value| format!("{:.0}%", (value * 100.0).floor()))
    }

    fn render_controls(&self, recheck: &gtk::Button, pause: &gtk::Button, cancel: &gtk::Button) {
        recheck.set_visible(self.low_space);
        recheck.set_sensitive(self.can_cancel && !self.checking_space);
        pause.set_visible(!self.finished);
        pause.set_sensitive(self.can_pause);
        let label = if self.low_space {
            if pause.label().as_deref() != Some("Resume anyway") {
                pause.set_label("Resume anyway");
            }
            "Resume anyway"
        } else if self.paused {
            pause.set_icon_name("commander-play-symbolic");
            "Resume operation"
        } else {
            pause.set_icon_name("commander-pause-symbolic");
            "Pause operation"
        };
        pause.set_tooltip_text(Some(label));
        pause.update_property(&[gtk::accessible::Property::Label(label)]);
        cancel.set_visible(!self.finished);
        cancel.set_sensitive(self.can_cancel);
    }
}

fn format_eta(eta: Duration) -> String {
    let seconds = eta.as_secs();
    if seconds < 60 {
        format!("{}s", seconds.max(1))
    } else if seconds < 3600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {}m", seconds / 3600, seconds % 3600 / 60)
    }
}

fn ellipsized_label(class: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    // Keep long paths and errors from increasing the window's minimum width.
    label.set_width_chars(1);
    label.add_css_class(class);
    label
}

fn connect_job_button(
    button: &gtk::Button,
    sender: &relm4::Sender<AppMsg>,
    id: JobId,
    message: fn(JobId) -> AppMsg,
) {
    let input = sender.clone();
    button.connect_clicked(move |_| {
        let _ = input.send(message(id));
    });
}

fn render_progress(progress: &gtk::ProgressBar, view: &JobPresentation) {
    progress.set_fraction(view.fraction.unwrap_or(0.0));
    progress.set_visible(view.fraction.is_some() && !view.finished && !view.low_space);
}

fn render_indicator(view: &JobPresentation, spinner: &gtk::Spinner, icon: &gtk::Image) {
    let indeterminate = view.busy && view.fraction.is_none();
    spinner.set_spinning(indeterminate);
    spinner.set_visible(indeterminate);
    icon.set_visible(!indeterminate);
    icon.set_icon_name(Some(view.icon));
}

fn path_line(caption: &str) -> (gtk::Box, gtk::Label) {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let key = gtk::Label::new(Some(caption));
    key.add_css_class("operation-key");
    key.set_xalign(0.0);
    key.set_width_chars(5);
    line.append(&key);
    let path = ellipsized_label("operation-path");
    path.set_single_line_mode(true);
    path.update_relation(&[gtk::accessible::Relation::LabelledBy(&[key.upcast_ref()])]);
    line.append(&path);
    (line, path)
}

fn wrapping_label(class: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_xalign(0.0);
    label.add_css_class(class);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(34);
    label
}

struct JobRowWidgets {
    root: gtk::Box,
    header: gtk::Box,
    controls: gtk::Box,
    title: gtk::Label,
    status: gtk::Label,
    detail: gtk::Label,
    source_line: gtk::Box,
    source: gtk::Label,
    destination_line: gtk::Box,
    destination: gtk::Label,
    error: gtk::Label,
    progress: gtk::ProgressBar,
    spinner: gtk::Spinner,
    state_icon: gtk::Image,
    recheck: gtk::Button,
    pause: gtk::Button,
    cancel: gtk::Button,
    retry: gtk::Button,
    dismiss: gtk::Button,
    rendered: Option<JobPresentation>,
}

impl JobRowWidgets {
    fn new(id: JobId, sender: &relm4::Sender<AppMsg>, operation: &OperationStatus) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        let title = ellipsized_label("operation-title");
        title.set_label(operation.kind.label());
        title.set_tooltip_text(Some(operation.kind.label()));
        let spinner = gtk::Spinner::new();
        spinner.set_size_request(14, 14);
        spinner.set_valign(gtk::Align::Center);
        let state_icon = gtk::Image::new();
        state_icon.set_pixel_size(14);
        state_icon.add_css_class("operation-icon");
        header.append(&spinner);
        header.append(&state_icon);
        header.append(&title);

        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        controls.set_halign(gtk::Align::End);
        let recheck = gtk::Button::with_label("Recheck space");
        recheck.add_css_class("operation-recheck");
        let pause = icon_button("commander-pause-symbolic", "Pause operation");
        let cancel = icon_button("commander-circle-x-symbolic", "Cancel operation");
        let retry = gtk::Button::with_label("Retry");
        retry.set_tooltip_text(Some("Retry unfinished items"));
        retry.update_property(&[gtk::accessible::Property::Label("Retry unfinished items")]);
        retry.add_css_class("operation-retry");
        let dismiss = icon_button("commander-x-symbolic", "Dismiss finished operation");
        for (button, message) in [
            (
                &recheck,
                AppMsg::RecheckOperationSpace as fn(JobId) -> AppMsg,
            ),
            (&pause, AppMsg::TogglePauseOperation),
            (&cancel, AppMsg::CancelOperation),
            (&retry, AppMsg::RetryOperation),
            (&dismiss, AppMsg::DismissOperation),
        ] {
            button.add_css_class("flat");
            button.add_css_class("operation-action");
            button.set_valign(gtk::Align::Center);
            connect_job_button(button, sender, id, message);
        }
        cancel.add_css_class("operation-action-danger");
        controls.append(&recheck);
        controls.append(&pause);
        header.append(&controls);
        header.append(&cancel);
        header.append(&retry);
        header.append(&dismiss);
        root.append(&header);

        let progress_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let status = gtk::Label::new(None);
        status.add_css_class("operation-state");
        let progress = gtk::ProgressBar::new();
        progress.set_hexpand(true);
        progress.set_valign(gtk::Align::Center);
        progress.add_css_class("operation-progress");
        progress_line.append(&status);
        progress_line.append(&progress);
        root.append(&progress_line);
        let detail = wrapping_label("operation-detail");
        root.append(&detail);

        let transfer = matches!(
            operation.retry,
            OperationRetry::Copy { .. }
                | OperationRetry::Move { .. }
                | OperationRetry::Archive { .. }
        );
        let (source_line, source) = path_line(if transfer { "From" } else { "Item" });
        let (destination_line, destination) = path_line("To");
        root.append(&source_line);
        root.append(&destination_line);
        let error = wrapping_label("operation-message");
        error.set_selectable(true);
        root.append(&error);
        Self {
            root,
            header,
            controls,
            title,
            status,
            detail,
            source_line,
            source,
            destination_line,
            destination,
            error,
            progress,
            spinner,
            state_icon,
            recheck,
            pause,
            cancel,
            retry,
            dismiss,
            rendered: None,
        }
    }

    fn render(&mut self, operation: &OperationStatus) {
        let view = JobPresentation::new(operation);
        if self.rendered.as_ref() == Some(&view) {
            return;
        }
        if self
            .rendered
            .as_ref()
            .is_none_or(|old| old.tone != view.tone)
        {
            self.root.set_css_classes(&["operation-card", view.tone]);
        }
        // Keep Cancel in the header. The two low-space actions fit together
        // below the message even in a narrow docked inspector.
        if self.rendered.as_ref().is_some_and(|old| old.low_space) != view.low_space {
            if view.low_space {
                self.header.remove(&self.controls);
                self.root.append(&self.controls);
            } else {
                self.root.remove(&self.controls);
                self.header
                    .insert_child_after(&self.controls, Some(&self.title));
            }
        }
        render_indicator(&view, &self.spinner, &self.state_icon);
        self.status
            .set_label(view.percentage().as_deref().unwrap_or(view.status));
        self.detail.set_label(&view.detail);
        self.detail.set_visible(view.detail != view.status);
        self.source_line.set_visible(!view.source.is_empty());
        self.source.set_label(&view.source);
        self.source.set_tooltip_text(Some(&view.source));
        self.destination_line
            .set_visible(view.destination.is_some());
        if let Some(destination) = &view.destination {
            self.destination.set_label(destination);
            self.destination.set_tooltip_text(Some(destination));
        }
        let message = view.error.as_deref().unwrap_or_default();
        if self.error.text() != message {
            self.error.set_label(message);
        }
        self.error.set_visible(!message.is_empty());
        view.render_controls(&self.recheck, &self.pause, &self.cancel);
        self.retry.set_visible(view.can_retry);
        self.dismiss.set_visible(view.finished);
        render_progress(&self.progress, &view);
        self.rendered = Some(view);
    }
}

fn section_title() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.add_css_class("operation-section");
    label
}

/// Both lists keep the same keyed rows during progress updates and transitions.
pub(super) struct JobListWidgets {
    pub(super) root: gtk::Box,
    active: gtk::Label,
    finished_header: gtk::Box,
    finished: gtk::Label,
    rows: Rc<RefCell<BTreeMap<JobId, JobRowWidgets>>>,
    sender: relm4::Sender<AppMsg>,
}

impl JobListWidgets {
    pub(super) fn new(sender: &relm4::Sender<AppMsg>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class("operation-list");
        let active = section_title();
        root.append(&active);
        let finished_header = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let finished = section_title();
        finished_header.append(&finished);
        let clear = gtk::Button::with_label("Clear finished");
        clear.add_css_class("flat");
        clear.add_css_class("operation-clear");
        clear.set_tooltip_text(Some("Dismiss completed, cancelled and failed jobs"));
        finished_header.append(&clear);
        root.append(&finished_header);
        let rows = Rc::new(RefCell::new(BTreeMap::<JobId, JobRowWidgets>::new()));
        let current = rows.clone();
        let input = sender.clone();
        clear.connect_clicked(move |_| {
            // Snapshot only the rows shown as finished. Jobs that finish while
            // this message is queued must remain available for review.
            let ids = current
                .borrow()
                .iter()
                .filter_map(|(&id, row)| {
                    row.rendered
                        .as_ref()
                        .is_some_and(|view| view.finished)
                        .then_some(id)
                })
                .collect();
            let _ = input.send(AppMsg::ClearFinishedOperations(ids));
        });
        Self {
            root,
            active,
            finished_header,
            finished,
            rows,
            sender: sender.clone(),
        }
    }

    pub(super) fn render(&self, operations: &BTreeMap<JobId, OperationStatus>) -> usize {
        let mut rows = self.rows.borrow_mut();
        rows.retain(|id, row| {
            if operations.contains_key(id) {
                true
            } else {
                self.root.remove(&row.root);
                false
            }
        });
        let mut active_count = 0;
        let mut active_tail = self.active.clone().upcast::<gtk::Widget>();
        let mut finished_tail = self.finished_header.clone().upcast::<gtk::Widget>();
        for (&id, operation) in operations.iter().rev() {
            let tail = if !operation.is_finished() {
                active_count += 1;
                &mut active_tail
            } else {
                &mut finished_tail
            };
            let row = rows.entry(id).or_insert_with(|| {
                let row = JobRowWidgets::new(id, &self.sender, operation);
                self.root.insert_child_after(&row.root, Some(&*tail));
                row
            });
            if row.root.prev_sibling().as_ref() != Some(&*tail) {
                self.root.reorder_child_after(&row.root, Some(&*tail));
            }
            *tail = row.root.clone().upcast();
            row.render(operation);
        }
        let finished_count = operations.len() - active_count;
        self.active.set_visible(active_count > 0);
        self.active.set_label(&format!("Active ({active_count})"));
        self.finished_header.set_visible(finished_count > 0);
        self.finished
            .set_label(&format!("Finished ({finished_count})"));
        active_count
    }
}

pub(super) struct JobActivityWidgets {
    pub(super) root: gtk::Box,
    title: gtk::Label,
    metrics: gtk::Label,
    spinner: gtk::Spinner,
    state_icon: gtk::Image,
    progress: gtk::ProgressBar,
    recheck: gtk::Button,
    pause: gtk::Button,
    cancel: gtk::Button,
    dismiss: gtk::Button,
    menu: gtk::MenuButton,
    list: JobListWidgets,
    featured: Rc<Cell<Option<JobId>>>,
}

impl JobActivityWidgets {
    pub(super) fn new(sender: &relm4::Sender<AppMsg>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.add_css_class("job-activity");
        root.set_widget_name("job-activity");
        root.set_visible(false);
        let spinner = gtk::Spinner::new();
        spinner.set_valign(gtk::Align::Center);
        spinner.set_size_request(12, 12);
        root.append(&spinner);
        let state_icon = gtk::Image::new();
        state_icon.set_pixel_size(14);
        state_icon.add_css_class("operation-icon");
        root.append(&state_icon);
        let title = ellipsized_label("job-activity-title");
        title.set_single_line_mode(true);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_hexpand(false);
        let text = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        text.append(&title);
        let metrics_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let metrics = ellipsized_label("job-activity-metrics");
        metrics.set_single_line_mode(true);
        metrics.set_ellipsize(gtk::pango::EllipsizeMode::End);
        metrics_slot.append(&metrics);
        text.append(&metrics_slot);
        // Measure the space left after the controls, including when a sidebar
        // or a docked panel takes up part of the window.
        let text_bin = adw::BreakpointBin::new();
        text_bin.set_size_request(50, 20);
        text_bin.set_hexpand(true);
        text_bin.set_child(Some(&text));
        let compact = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            310.0,
            adw::LengthUnit::Px,
        ));
        compact.add_setter(&metrics_slot, "visible", Some(&false.to_value()));
        text_bin.add_breakpoint(compact);
        root.append(&text_bin);
        let progress = gtk::ProgressBar::new();
        progress.add_css_class("job-activity-progress");
        progress.set_hexpand(false);
        progress.set_valign(gtk::Align::Center);
        root.append(&progress);
        let featured = Rc::new(Cell::new(None));
        let recheck = gtk::Button::with_label("Recheck space");
        recheck.add_css_class("operation-recheck");
        let pause = icon_button("commander-pause-symbolic", "Pause operation");
        let cancel = icon_button("commander-circle-x-symbolic", "Cancel operation");
        let dismiss = icon_button("commander-x-symbolic", "Dismiss finished operation");
        for (button, message) in [
            (
                &recheck,
                AppMsg::RecheckOperationSpace as fn(JobId) -> AppMsg,
            ),
            (&pause, AppMsg::TogglePauseOperation),
            (&cancel, AppMsg::CancelOperation),
            (&dismiss, AppMsg::DismissOperation),
        ] {
            button.add_css_class("flat");
            button.add_css_class("job-activity-action");
            button.set_valign(gtk::Align::Center);
            let selected = Rc::clone(&featured);
            let input = sender.clone();
            button.connect_clicked(move |_| {
                if let Some(id) = selected.get() {
                    let _ = input.send(message(id));
                }
            });
            root.append(button);
        }
        cancel.add_css_class("operation-action-danger");
        let list = JobListWidgets::new(sender);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .min_content_width(356)
            .max_content_height(440)
            .propagate_natural_height(true)
            .child(&list.root)
            .build();
        let popover = gtk::Popover::new();
        popover.add_css_class("job-popover");
        popover.set_has_arrow(false);
        popover.set_position(gtk::PositionType::Top);
        popover.set_child(Some(&scroll));
        let menu = gtk::MenuButton::new();
        menu.add_css_class("job-activity-menu");
        menu.set_valign(gtk::Align::Center);
        menu.set_label("Jobs");
        menu.set_tooltip_text(Some("Show active and recent file operations"));
        menu.update_property(&[gtk::accessible::Property::Label("File operations")]);
        menu.set_popover(Some(&popover));
        root.append(&menu);
        Self {
            root,
            title,
            metrics,
            spinner,
            state_icon,
            progress,
            recheck,
            pause,
            cancel,
            dismiss,
            menu,
            list,
            featured,
        }
    }

    pub(super) fn render(&self, operations: &BTreeMap<JobId, OperationStatus>) {
        let active = self.list.render(operations);
        let id = featured_operation(operations);
        self.featured.set(id);
        self.root.set_visible(id.is_some());
        let Some(id) = id else {
            self.menu.popdown();
            self.spinner.stop();
            return;
        };
        // Reuse the same snapshot as the popover, including its pause state.
        let rows = self.list.rows.borrow();
        let view = rows[&id].rendered.as_ref().unwrap();
        let title = if let Some(percent) = view.percentage() {
            format!("{} · {percent}", view.title)
        } else if view.low_space {
            format!("{} · {}", view.title, view.detail)
        } else {
            view.title.clone()
        };
        self.title.set_label(&title);
        let detail = view.error.as_deref().unwrap_or(&view.timing);
        self.metrics.set_label(detail);
        self.metrics.set_visible(!detail.is_empty());
        let tooltip = view.tooltip();
        self.title
            .set_tooltip_text(Some(&format!("{}\n{tooltip}", view.title)));
        self.title
            .update_property(&[gtk::accessible::Property::Description(&tooltip)]);
        render_indicator(view, &self.spinner, &self.state_icon);
        if !self.root.has_css_class(view.tone) {
            self.root.set_css_classes(&["job-activity", view.tone]);
        }
        view.render_controls(&self.recheck, &self.pause, &self.cancel);
        self.dismiss.set_visible(view.finished);
        self.menu.set_label(&if active > 0 {
            format!("Jobs ({active})")
        } else {
            format!("Recent ({})", operations.len())
        });
        render_progress(&self.progress, view);
    }
}

#[cfg(test)]
#[path = "job_view_tests.rs"]
mod tests;
