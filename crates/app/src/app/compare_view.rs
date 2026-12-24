//! Reviewed, virtualized folder synchronization with cancellable background work.
use super::*;
use crate::features::compare::{
    Exclusions, Filter, Review, ReviewKind, SyncDirection, SyncRecord, compare_filtered,
    execute_recorded,
};
use crate::session::SyncProfile;

mod profiles;
mod rows;

pub(super) struct Comparison {
    vfs: Arc<dyn Vfs>,
    engine: OperationEngine,
    roots: RefCell<(VPath, VPath)>,
    endpoints: [gtk::Label; 2],
    profiles: RefCell<BTreeMap<String, SyncProfile>>,
    input: relm4::Sender<AppMsg>,
    options: gtk::Box,
    direction: gtk::DropDown,
    swap: gtk::Button,
    mirror: gtk::CheckButton,
    verify: gtk::CheckButton,
    exclude: gtk::Entry,
    profile_menu: gtk::MenuButton,
    filter: gtk::DropDown,
    select: gtk::CheckButton,
    clear: gtk::Button,
    refresh: gtk::Button,
    apply: gtk::Button,
    stop: gtk::Button,
    status: notifications::Feedback,
    route: gtk::Label,
    summary: gtk::Label,
    empty: gtk::Label,
    space: gtk::Label,
    store: gio::ListStore,
    list: gtk::ListView,
    checks: RefCell<Vec<rows::BoundCheck>>,
    review: RefCell<Option<Review>>,
    available: Cell<[Option<u64>; 2]>,
    cancel: RefCell<CancelToken>,
    closed: Cell<bool>,
    busy: Cell<bool>,
    updating: Cell<bool>,
}

impl Drop for Comparison {
    fn drop(&mut self) {
        self.cancel.get_mut().cancel();
    }
}

fn endpoint(title: &str, path: &VPath) -> (gtk::Box, gtk::Label) {
    let endpoint = gtk::Box::new(gtk::Orientation::Vertical, 3);
    endpoint.add_css_class("compare-endpoint");
    endpoint.set_hexpand(true);
    let head = gtk::Label::new(Some(title));
    head.set_xalign(0.0);
    head.add_css_class("compare-endpoint-eyebrow");
    let label = gtk::Label::new(Some(&path.to_string()));
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_width_chars(1);
    label.set_tooltip_text(Some(&path.to_string()));
    label.set_selectable(true);
    label.set_can_focus(false);
    label.add_css_class("compare-endpoint-path");
    endpoint.append(&head);
    endpoint.append(&label);
    (endpoint, label)
}

pub(super) fn show(
    vfs: Arc<dyn Vfs>,
    engine: OperationEngine,
    left: VPath,
    right: VPath,
    profiles: BTreeMap<String, SyncProfile>,
    input: relm4::Sender<AppMsg>,
) -> Option<Rc<Comparison>> {
    let parent = relm4::main_application()
        .active_window()
        .or_else(|| relm4::main_application().windows().first().cloned())?;
    let (dialog, view) = dialogs::utility_dialog(
        tr("Compare and Sync Folders"),
        900,
        700,
        "compare-sync-dialog",
    );
    let (root, footer) = power_tools::layout(&view);
    let route_card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    route_card.add_css_class("compare-route-card");
    let (left_box, left_label) = endpoint(tr("Left folder"), &left);
    let (right_box, right_label) = endpoint(tr("Right folder"), &right);
    let swap = gtk::Button::with_label("→");
    swap.add_css_class("compare-swap-button");
    swap.set_valign(gtk::Align::Center);
    swap.set_tooltip_text(Some(tr("Swap sync direction")));
    route_card.append(&left_box);
    route_card.append(&swap);
    route_card.append(&right_box);
    root.append(&route_card);

    let options = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    options.add_css_class("compare-options-bar");
    let direction = gtk::DropDown::from_strings(&[tr("Left → Right"), tr("Right → Left")]);
    direction.set_tooltip_text(Some(tr("Choose which folder supplies the changes")));
    let verify = gtk::CheckButton::with_label(tr("Compare file contents"));
    verify.set_tooltip_text(Some(tr(
        "Read SHA-256 hashes, including files with matching size and timestamps",
    )));
    let mirror = gtk::CheckButton::with_label(tr("Mirror destination"));
    mirror.set_tooltip_text(Some(tr(
        "Include destination-only items in the plan as Move to Trash",
    )));
    let profile_menu = gtk::MenuButton::builder()
        .label(tr("Profiles"))
        .hexpand(true)
        .halign(gtk::Align::End)
        .build();
    options.append(&direction);
    options.append(&verify);
    options.append(&mirror);
    options.append(&profile_menu);
    root.append(&options);
    let exclude = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text(tr("For example, *.log, .git, node_modules"))
        .tooltip_text(tr(
            "Separate names or wildcard patterns with commas. Press Enter to compare again.",
        ))
        .build();
    let excludes = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let title = gtk::Label::new(Some(tr("Exclude")));
    title.set_mnemonic_widget(Some(&exclude));
    exclude.update_property(&[gtk::accessible::Property::Label(tr("Exclude patterns"))]);
    excludes.append(&title);
    excludes.append(&exclude);
    root.append(&excludes);

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let select = gtk::CheckButton::with_label(tr("Select shown"));
    select.set_tooltip_text(Some(tr("Check or uncheck all changes in this view")));
    let clear = power_tools::button(tr("Clear all"));
    clear.set_tooltip_text(Some(tr("Uncheck all changes, including hidden rows")));
    let filter = gtk::DropDown::from_strings(&Filter::OPTIONS.map(|(_, label)| tr(label)));
    filter.set_tooltip_text(Some(tr("Filter results without changing the selection")));
    let route = gtk::Label::new(None);
    route.add_css_class("compare-route-summary");
    route.set_xalign(0.0);
    route.set_hexpand(true);
    route.set_width_chars(1);
    route.set_ellipsize(gtk::pango::EllipsizeMode::End);
    toolbar.append(&select);
    toolbar.append(&filter);
    toolbar.append(&clear);
    toolbar.append(&route);
    root.append(&toolbar);
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let list = gtk::ListView::new(
        Some(gtk::NoSelection::new(Some(store.clone()))),
        None::<gtk::SignalListItemFactory>,
    );
    list.add_css_class("compare-action-list");
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .min_content_height(120)
        .child(&list)
        .build();
    scroll.add_css_class("power-tools-table-card");
    let results = gtk::Overlay::new();
    results.set_child(Some(&scroll));
    let empty = gtk::Label::new(None);
    empty.add_css_class("dim-label");
    empty.set_can_target(false);
    empty.set_visible(false);
    results.add_overlay(&empty);
    root.append(&results);
    let totals = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let summary = power_tools::summary(None);
    let space = power_tools::summary(None);
    totals.append(&summary);
    totals.append(&space);
    root.append(&totals);
    let refresh = power_tools::button(tr("Compare again"));
    let stop = power_tools::button(tr("Stop"));
    let apply = power_tools::button(tr("Apply reviewed changes"));
    apply.add_css_class("suggested-action");
    footer.prepend(&stop);
    footer.prepend(&refresh);
    footer.append(&apply);

    let state = Rc::new(Comparison {
        vfs,
        engine,
        roots: RefCell::new((left, right)),
        endpoints: [left_label, right_label],
        profiles: RefCell::new(profiles),
        input,
        options,
        direction,
        swap,
        mirror,
        verify,
        exclude,
        profile_menu,
        filter,
        select,
        clear,
        refresh,
        apply,
        stop,
        status: notifications::Feedback::default(),
        route,
        summary,
        empty,
        space,
        store,
        list,
        checks: RefCell::new(Vec::new()),
        review: RefCell::new(None),
        available: Cell::new([None, None]),
        cancel: RefCell::new(CancelToken::new()),
        closed: Cell::new(false),
        busy: Cell::new(false),
        updating: Cell::new(false),
    });
    state.install_profiles();
    state.install_rows();
    state.connect();
    {
        let state = state.clone();
        dialog.connect_closed(move |_| {
            state.closed.set(true);
            state.cancel.borrow().cancel();
        });
    }
    dialog.present(Some(&parent));
    state.compare();
    Some(state)
}

impl Comparison {
    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.swap.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.direction
                    .set_selected(u32::from(s.direction.selected() == 0));
            }
        });
        let weak = Rc::downgrade(self);
        self.refresh.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.compare();
            }
        });
        let weak = Rc::downgrade(self);
        self.exclude.connect_activate(move |_| {
            if let Some(s) = weak.upgrade() {
                s.compare();
            }
        });
        let weak = Rc::downgrade(self);
        self.exclude.connect_changed(move |_| {
            if let Some(s) = weak.upgrade()
                && !s.updating.get()
            {
                s.invalidate();
                s.summary.set_text(tr(
                    "Exclusions changed. Press Enter or choose Compare again.",
                ));
            }
        });
        let weak = Rc::downgrade(self);
        self.verify.connect_toggled(move |_| {
            if let Some(s) = weak.upgrade()
                && !s.updating.get()
            {
                s.compare();
            }
        });
        let weak = Rc::downgrade(self);
        self.direction.connect_selected_notify(move |_| {
            if let Some(s) = weak.upgrade() {
                s.reconfigure();
            }
        });
        let weak = Rc::downgrade(self);
        self.mirror.connect_toggled(move |_| {
            if let Some(s) = weak.upgrade() {
                s.reconfigure();
            }
        });
        let weak = Rc::downgrade(self);
        self.stop.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.cancel.borrow().cancel();
                s.summary
                    .set_text(tr("Stopping after the current filesystem call…"));
            }
        });
        let weak = Rc::downgrade(self);
        self.apply.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.apply_plan();
            }
        });
    }

    fn direction(&self) -> SyncDirection {
        if self.direction.selected() == 0 {
            SyncDirection::LeftToRight
        } else {
            SyncDirection::RightToLeft
        }
    }
    fn reconfigure(&self) {
        let reverse = self.direction.selected() == 1;
        self.swap.set_label(if reverse { "←" } else { "→" });
        if self.busy.get() || self.updating.get() {
            return;
        }
        if let Some(review) = self.review.borrow_mut().as_mut() {
            review.configure(self.direction(), self.mirror.is_active());
        }
        // A direction or mirror change may add destructive actions. Reveal
        // them even when the previous view only showed one class of result.
        self.show_changes();
        self.render_rows();
    }
    fn show_changes(&self) {
        self.updating.set(true);
        self.filter.set_selected(0);
        self.updating.set(false);
    }
    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.refresh.set_sensitive(!busy);
        self.options.set_sensitive(!busy);
        self.exclude.set_sensitive(!busy);
        self.swap.set_sensitive(!busy);
        self.list.set_sensitive(!busy);
        self.stop.set_visible(busy);
        // Hiding Stop can leave the window without a focus target. Restore
        // keyboard navigation before opening menus in the new review.
        if !busy
            && self
                .direction
                .root()
                .is_some_and(|root| root.focus().is_none())
        {
            self.direction.grab_focus();
        }
        self.apply.set_sensitive(false);
        self.filter.set_sensitive(false);
        self.select.set_sensitive(false);
        self.clear.set_sensitive(false);
    }
    fn invalidate(&self) {
        self.review.take();
        self.store.remove_all();
        self.empty.set_visible(false);
        self.updating.set(true);
        self.select.set_active(false);
        self.select.set_inconsistent(false);
        self.updating.set(false);
        self.apply.set_sensitive(false);
        self.apply.set_label(tr("Apply reviewed changes"));
        self.select.set_sensitive(false);
        self.clear.set_sensitive(false);
        self.filter.set_sensitive(false);
        self.route.set_text("");
        self.space.set_text("");
        self.space.remove_css_class("warning");
        self.summary.remove_css_class("warning");
    }

    fn compare(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        self.invalidate();
        self.status.clear();
        let exclusions = match Exclusions::parse(&self.exclude.text()) {
            Ok(rules) => rules,
            Err(error) => {
                self.exclude.add_css_class("error");
                self.summary.set_text(&error);
                return;
            }
        };
        self.exclude.remove_css_class("error");
        self.set_busy(true);
        let token = CancelToken::new();
        self.cancel.replace(token.clone());
        let verified = self.verify.is_active();
        let direction = self.direction();
        let mirror = self.mirror.is_active();
        self.summary.set_text(if verified {
            tr("Comparing contents with SHA-256…")
        } else {
            tr("Comparing sizes and modification times…")
        });
        let vfs = self.vfs.clone();
        let (left, right) = self.roots.borrow().clone();
        let weak = Rc::downgrade(self);
        let check = token.clone();
        power_tools::background(
            token.clone(),
            move || {
                let entries =
                    compare_filtered(vfs.as_ref(), &left, &right, verified, &exclusions, &token)?;
                let available =
                    [&left, &right].map(|root| vfs.available_space(root).ok().flatten());
                let review = Review::new(
                    left, right, entries, direction, mirror, verified, exclusions,
                )?;
                Ok((review, available))
            },
            move |result| {
                let Some(state) = weak.upgrade().filter(|s| !s.closed.get()) else {
                    return;
                };
                state.set_busy(false);
                if check.is_cancelled() {
                    state.summary.set_text(tr("Comparison stopped."));
                    return;
                }
                match result {
                    Ok((review, available)) => {
                        state.review.replace(Some(review));
                        state.available.set(available);
                        state.show_changes();
                        state.render_rows();
                    }
                    Err(error) => {
                        state
                            .summary
                            .set_text(tr("Comparison failed. Check the folders and try again."));
                        state.status.error(&error);
                    }
                }
            },
        );
    }

    fn apply_plan(self: &Rc<Self>) {
        if self.busy.get() || !self.apply.is_sensitive() {
            return;
        }
        let Some(review) = self.review.take() else {
            return;
        };
        let plan = review.into_plan();
        if plan.actions.is_empty() || plan.blocked() {
            return;
        }
        self.set_busy(true);
        self.invalidate();
        self.summary.set_text(tr("Checking the reviewed folders…"));
        let cancel = CancelToken::new();
        self.cancel.replace(cancel.clone());
        let vfs = Arc::clone(&self.vfs);
        let engine = self.engine.clone();
        let input = self.input.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = thread::Builder::new()
            .name("commander-sync".into())
            .spawn(move || {
                let total = plan.actions.len();
                let mut record = SyncRecord::default();
                let result = execute_recorded(
                    vfs.as_ref(),
                    &engine,
                    &plan,
                    &cancel,
                    &mut record,
                    |done, message| {
                        let _ = tx.send(Err(format!("{done}/{total} · {message}")));
                    },
                );
                let history = undo_entries(vfs.as_ref(), record);
                let _ = input.send(AppMsg::SyncReady(result.clone(), history));
                let _ = tx.send(Ok(result));
            });
        if let Err(error) = worker {
            self.set_busy(false);
            self.summary
                .set_text(tr("Sync could not start. Compare again to retry."));
            self.status
                .error(&tr!("Could not start sync: {error}", error));
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(40), move || {
            let Some(state) = weak.upgrade().filter(|state| !state.closed.get()) else {
                return glib::ControlFlow::Break;
            };
            loop {
                match rx.try_recv() {
                    Ok(Err(progress)) => {
                        if !state.cancel.borrow().is_cancelled() {
                            state.summary.set_text(&progress);
                        }
                    }
                    Ok(Ok(result)) => {
                        state.set_busy(false);
                        match result {
                            Ok(count) => {
                                let message = tr_n!(
                                    count,
                                    "Applied {count} change. Compare again to review the updated folders.",
                                    "Applied {count} changes. Compare again to review the updated folders."
                                );
                                state.summary.set_text(&message);
                                state.status.success(&message);
                            }
                            Err(error) => {
                                state
                                    .summary
                                    .set_text(tr("Sync stopped. Compare again before retrying."));
                                state.status.error(&error);
                            }
                        }
                        return glib::ControlFlow::Break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        return glib::ControlFlow::Continue;
                    }
                    Err(_) => {
                        state.set_busy(false);
                        state.summary.set_text(tr(
                            "Sync stopped unexpectedly. Compare again before retrying.",
                        ));
                        state.status.error(&state.summary.text());
                        return glib::ControlFlow::Break;
                    }
                }
            }
        });
    }
}

/// Sync leaves the same history as the copy and trash jobs it consists of. Undo
/// first brings back what went to the Trash, then the replaced files.
fn undo_entries(vfs: &dyn Vfs, record: SyncRecord) -> Vec<HistoryEntry> {
    let SyncRecord {
        transfers,
        backups,
        trashed,
    } = record;
    let mut entries = Vec::new();
    if !transfers.is_empty() {
        let copies =
            fileops::transfer_history_with_backups(JobKind::Copy, transfers, backups.clone());
        if copies.is_none() {
            // As after any completed transfer without an undo entry.
            fileops::discard_backups(vfs, &backups);
        }
        entries.extend(copies);
    }
    if !trashed.is_empty() {
        entries.push(HistoryEntry::Trash { records: trashed });
    }
    entries
}

#[cfg(test)]
#[path = "compare_view_tests.rs"]
mod tests;
