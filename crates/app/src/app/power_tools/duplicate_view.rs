//! Review duplicate groups. Selection only marks candidates. No change is
//! dispatched until a confirmed, immutable plan is verified on a worker.
use super::*;
use crate::features::duplicates::{AffectedGroup, DuplicateResults, Keep};

fn rows(selection: &gtk::MultiSelection) -> BTreeSet<usize> {
    let set = selection.selection();
    (0..set.size())
        .map(|i| set.nth(i as u32) as usize)
        .collect()
}

// GTK recycles cells. Read the current row on bind and on selection changes,
// while the confirmation always uses its own immutable set of reviewed rows.
fn add_action_column(table: &gtk::ColumnView, plan: Option<gtk::Bitset>) {
    fn display(label: &gtk::Label, trash: bool) {
        if trash {
            label.set_text(tr("Move to Trash"));
            label.remove_css_class("duplicate-keep");
            label.add_css_class("duplicate-trash");
        } else {
            label.set_text(tr("Keep"));
            label.remove_css_class("duplicate-trash");
            label.add_css_class("duplicate-keep");
        }
    }

    let factory = gtk::SignalListItemFactory::new();
    let interactive = plan.is_none();
    factory.connect_setup(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.add_css_class("power-tools-cell");
        label.add_css_class("duplicate-action");
        item.set_child(Some(&label));
        if interactive {
            item.connect_selected_notify(move |item| display(&label, item.is_selected()));
        }
    });
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        let trash = plan
            .as_ref()
            .map_or_else(|| item.is_selected(), |rows| rows.contains(item.position()));
        display(&label, trash);
    });
    let column = gtk::ColumnViewColumn::new(Some(tr("Action")), Some(factory));
    column.set_fixed_width(text_size::scaled(128));
    table.insert_column(1, &column);
}

fn review(groups: &[AffectedGroup<'_>], selected: &BTreeSet<usize>) -> gtk::ScrolledWindow {
    // Include all copies of touched groups, even if the group numbers have gaps.
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let trash = gtk::Bitset::new_empty();
    let mut items = Vec::new();
    for affected in groups {
        let number = format!("#{}", affected.number);
        for (i, file) in affected.group.files.iter().enumerate() {
            if selected.contains(&(affected.first_row + i)) {
                trash.add(items.len() as u32);
            }
            items.push(glib::BoxedAnyObject::new(vec![
                number.clone(),
                file.path.to_string(),
            ]));
        }
    }
    store.splice(0, 0, &items);
    let table = text_table(
        &store,
        &[
            dualpane_core::mark("Group"),
            dualpane_core::mark("File path"),
        ],
    );
    add_action_column(&table, Some(trash));
    let scroll = table_scroll(&table, tr("Copies to keep and move to Trash"));
    scroll.set_size_request(440, -1);
    scroll.set_min_content_height(if items.len() <= 2 { 138 } else { 212 });
    scroll
}

fn reclaimable(result: &DuplicateResults, rows: &BTreeSet<usize>, label: &gtk::Label) -> bool {
    let possible = format_size(result.reclaimable(), EntryKind::File);
    label.remove_css_class("warning");
    if rows.is_empty() {
        label.set_text(&tr!(
            "0 B of {possible} reclaimable · Select files to move to Trash",
            possible
        ));
        return false;
    }
    let groups = match result.affected(rows) {
        Ok(groups) => groups,
        Err(error) => {
            label.set_text(&error);
            label.add_css_class("warning");
            return false;
        }
    };
    let bytes = groups.iter().fold(0u64, |sum, affected| {
        sum.saturating_add(affected.group.size.saturating_mul(affected.selected as u64))
    });
    label.set_text(&tr_n!(
        groups = groups.len(),
        "{size} of {possible} reclaimable · {count} selected in {groups} group",
        "{size} of {possible} reclaimable · {count} selected in {groups} groups",
        size = format_size(bytes, EntryKind::File),
        possible,
        count = rows.len()
    ));
    true
}

fn prefer_folder(parent: &gtk::Window, preferred: Rc<RefCell<Option<VPath>>>) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    line.set_hexpand(true);
    let pick = gtk::Button::new();
    pick.set_tooltip_text(Some(tr(
        "Keep a copy in this folder first, then use the date rule",
    )));
    let label = gtk::Label::new(Some(tr("Prefer folder…")));
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_width_chars(8);
    pick.set_hexpand(true);
    pick.set_child(Some(&label));
    pick.add_css_class("dialog-button");
    let clear = icon_button("commander-x-symbolic", tr("Clear preferred folder"));
    clear.add_css_class("flat");
    clear.set_visible(false);
    line.append(&pick);
    line.append(&clear);
    let weak = parent.downgrade();
    {
        let label = label.clone();
        let clear = clear.clone();
        let preferred = preferred.clone();
        pick.connect_clicked(move |_| {
            let Some(parent) = weak.upgrade() else { return };
            let label = label.clone();
            let clear = clear.clone();
            let preferred = preferred.clone();
            gtk::FileDialog::builder()
                .title(tr("Preferred folder for retained copies"))
                .build()
                .select_folder(Some(&parent), gio::Cancellable::NONE, move |result| {
                    if let Ok(file) = result
                        && let Some(path) = file.path()
                    {
                        label.set_text(&path.to_string_lossy());
                        label.set_tooltip_text(Some(&path.to_string_lossy()));
                        preferred.replace(Some(path.into()));
                        clear.set_visible(true);
                    }
                });
        });
    }
    clear.connect_clicked(move |btn| {
        label.set_text(tr("Prefer folder…"));
        label.set_tooltip_text(None);
        preferred.replace(None);
        btn.set_visible(false);
    });
    line
}

pub(in crate::app) fn duplicates(
    pane: PaneId,
    vfs: Arc<dyn Vfs>,
    folder: VPath,
    input: relm4::Sender<AppMsg>,
) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) =
        dialogs::utility_dialog(tr("Find Duplicate Files"), 860, 620, "duplicates-dialog");
    let (root, actions) = layout(&view);
    let feedback = notifications::Feedback::default();

    let controls_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    controls_card.add_css_class("dialog-card");

    let location_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let location = gtk::Entry::new();
    location.set_text(&folder.to_string());
    location.set_activates_default(true);
    location.update_property(&[gtk::accessible::Property::Label(tr("Folder to scan"))]);
    location.set_hexpand(true);
    let browse = gtk::Button::from_icon_name("commander-folder-open-symbolic");
    browse.add_css_class("flat");
    browse.add_css_class("disk-usage-up");
    browse.set_tooltip_text(Some(tr("Choose folder…")));
    {
        let location = location.clone();
        let parent_weak = parent.downgrade();
        browse.connect_clicked(move |_| {
            let Some(window) = parent_weak.upgrade() else {
                return;
            };
            let picker = gtk::FileDialog::builder()
                .title(tr("Choose Folder to Scan"))
                .build();
            let current = std::path::PathBuf::from(location.text().as_str());
            if current.is_dir() {
                picker.set_initial_folder(Some(&gio::File::for_path(&current)));
            }
            let location = location.clone();
            picker.select_folder(Some(&window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    location.set_text(&path.display().to_string());
                }
            });
        });
    }
    location_row.append(&location);
    location_row.append(&browse);
    controls_card.append(&field(tr("Folder"), &location_row));

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let hidden = gtk::CheckButton::with_label(tr("Include hidden files and folders"));
    hidden.set_hexpand(true);
    toolbar.append(&hidden);
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    toolbar.append(&spinner);
    let scan = button(tr("Scan folder"));
    scan.add_css_class("suggested-action");
    dialog.set_default_widget(Some(&scan));
    toolbar.append(&scan);
    let stop = button(tr("Stop"));
    stop.set_sensitive(false);
    stop.set_visible(false);
    toolbar.append(&stop);
    controls_card.append(&toolbar);
    root.append(&controls_card);

    let preferred = Rc::new(RefCell::new(None));
    let rules = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let keep = gtk::DropDown::from_strings(&[tr("Keep newest"), tr("Keep oldest")]);
    keep.set_tooltip_text(Some(tr(
        "Choose which copy to keep in each group by modification time",
    )));
    let mark = button(tr("Select extras"));
    mark.set_tooltip_text(Some(tr(
        "Apply the folder and date rules to select all other copies for Trash",
    )));
    let clear = button(tr_c("Selection of duplicate files", "Clear"));
    clear.set_tooltip_text(Some(tr("Keep every copy")));
    rules.append(&keep);
    rules.append(&prefer_folder(parent.upcast_ref(), preferred.clone()));
    rules.append(&mark);
    rules.append(&clear);
    rules.set_sensitive(false);
    root.append(&rules);
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let table = text_table(
        &store,
        &[
            dualpane_core::mark("Group"),
            dualpane_core::mark("Size"),
            dualpane_core::mark("Modified"),
            dualpane_core::mark("File path"),
        ],
    );
    let selection = gtk::MultiSelection::new(Some(store.clone()));
    table.set_model(Some(&selection));
    add_action_column(&table, None);
    table.update_property(&[gtk::accessible::Property::Description(tr("Select copies to move to Trash. Unselected copies are kept. Keep at least one copy in each group."))]);
    root.append(&table_scroll(&table, tr("Duplicate files")));
    let status = summary(Some(tr(
        "Scan for identical files by content. Links are excluded.",
    )));
    root.append(&status);
    let selected = summary(None);
    selected.add_css_class("duplicate-summary");
    selected.set_tooltip_text(Some(tr(
        "Estimated space you can reclaim after emptying Trash.",
    )));
    selected.set_visible(false);
    root.append(&selected);
    let trash_btn = button(tr("Move to Trash"));
    trash_btn.add_css_class("destructive-action");
    trash_btn.set_sensitive(false);
    let reveal = button(tr("Show folder"));
    reveal.set_sensitive(false);
    let preview = button(tr("Preview"));
    preview.set_sensitive(false);
    let close = button(tr("Close"));
    actions.prepend(&trash_btn);
    actions.append(&preview);
    actions.append(&reveal);
    actions.append(&close);
    let snapshot = Rc::new(RefCell::new(Arc::new(DuplicateResults::default())));
    let paths = Rc::new(RefCell::new(Vec::<(VPath, u64)>::new()));
    let cancel = Rc::new(RefCell::new(CancelToken::new()));
    let closed = Rc::new(Cell::new(false));
    {
        let cancel = cancel.clone();
        let status = status.clone();
        stop.connect_clicked(move |_| {
            status.set_text(tr("Stopping…"));
            cancel.borrow().cancel();
        });
    }
    {
        let dialog_weak = dialog.downgrade();
        close.connect_clicked(move |_| {
            if let Some(dialog) = dialog_weak.upgrade() {
                dialog.close();
            }
        });
    }
    {
        let cancel = cancel.clone();
        let closed = closed.clone();
        dialog.connect_closed(move |_| {
            closed.set(true);
            cancel.borrow().cancel();
        });
    }
    {
        let selection = selection.clone();
        let snapshot = snapshot.clone();
        mark.connect_clicked(move |_| {
            let rule = if keep.selected() == 0 {
                Keep::Newest
            } else {
                Keep::Oldest
            };
            let selected = gtk::Bitset::new_empty();
            for index in snapshot
                .borrow()
                .redundant(rule, preferred.borrow().as_ref())
            {
                selected.add(index as u32);
            }
            selection.set_selection(&selected, &gtk::Bitset::new_range(0, selection.n_items()));
        });
    }
    {
        let selection = selection.clone();
        clear.connect_clicked(move |_| {
            selection.unselect_all();
        });
    }
    {
        let snapshot = snapshot.clone();
        let reveal = reveal.downgrade();
        let preview = preview.downgrade();
        let trash = trash_btn.downgrade();
        let selected = selected.clone();
        selection.connect_selection_changed(move |s, _, _| {
            let rows = rows(s);
            if let Some(b) = reveal.upgrade() {
                b.set_sensitive(rows.len() == 1);
            }
            if let Some(b) = preview.upgrade() {
                b.set_sensitive(rows.len() == 1);
            }
            let snapshot = snapshot.borrow();
            let valid = reclaimable(&snapshot, &rows, &selected);
            if let Some(b) = trash.upgrade() {
                b.set_sensitive(valid);
            }
        });
    }
    {
        let input = input.clone();
        let selection = selection.clone();
        let vfs = vfs.clone();
        let paths = paths.clone();
        let show = move |index: u32| {
            if let Some((path, _)) = paths.borrow().get(index as usize) {
                QuickLookWidgets::preview_path(vfs.clone(), path.clone(), &input);
            }
        };
        let open = show.clone();
        preview.connect_clicked(move |_| open(selection.selection().minimum()));
        table.connect_activate(move |_, i| show(i));
    }
    {
        let input = input.clone();
        let selection = selection.clone();
        let paths = paths.clone();
        let weak = dialog.downgrade();
        reveal.connect_clicked(move |_| {
            let Some((path, size)) = paths
                .borrow()
                .get(selection.selection().minimum() as usize)
                .cloned()
            else {
                return;
            };
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
            let _ = input.send(AppMsg::SearchAction(search_actions::Request {
                command: CommandId::Reveal,
                pane,
                destination: path.clone(),
                hits: vec![SearchHit {
                    path,
                    size,
                    kind: EntryKind::File,
                    path_match: None,
                    content_match: None,
                }],
            }));
        });
    }
    {
        let snapshot = snapshot.clone();
        let paths = paths.clone();
        let parent = dialog.downgrade();
        let vfs = vfs.clone();
        let status = status.clone();
        let stop = stop.clone();
        let cancel = cancel.clone();
        let scan = scan.clone();
        let table = table.clone();
        let selection = selection.clone();
        let rules = rules.clone();
        let feedback = feedback.clone();
        let closed = closed.clone();
        let footer = actions.downgrade();
        trash_btn.connect_clicked(move |_| {
            let selected = rows(&selection);
            let result = snapshot.borrow().clone();
            let Ok(groups) = result.affected(&selected) else {
                return;
            };
            let entries = paths.borrow();
            let hits: Vec<_> = selected
                .iter()
                .map(|i| {
                    let (path, size) = &entries[*i];
                    SearchHit {
                        path: path.clone(),
                        kind: EntryKind::File,
                        size: *size,
                        path_match: None,
                        content_match: None,
                    }
                })
                .collect();
            let bytes = hits.iter().fold(0u64, |n, h| n.saturating_add(h.size));
            let size = format_size(bytes, EntryKind::File);
            let count = hits.len();
            let message = format!("{} · {size} · {}\n{}", tr_n!(count, "{count} file", "{count} files"), tr_n!(count = groups.len(), "{count} group", "{count} groups"), tr("Commander will recheck each copy first. Files in Trash can still use disk space until you empty it."));
            let confirm = AlertSheet::new(Some(tr("Move selected duplicates to Trash?")), Some(&message));
            confirm.set_extra_child(Some(&review(&groups, &selected)));
            confirm.add_response("cancel", tr("Cancel"));
            confirm.add_response("trash", tr("Move to Trash"));
            confirm.set_close_response("cancel");
            confirm.set_default_response(Some("cancel"));
            confirm.set_response_appearance("trash", adw::ResponseAppearance::Destructive);
            let Some(dialog) = parent.upgrade() else {
                return;
            };
            let parent = parent.clone();
            let input = input.clone();
            let vfs = vfs.clone();
            let status = status.clone();
            let previous = status.text();
            let cancel = cancel.clone();
            let stop = stop.clone();
            let feedback = feedback.clone();
            let closed = closed.clone();
            let Some(footer) = footer.upgrade() else {
                return;
            };
            let controls = [
                scan.clone().upcast::<gtk::Widget>(),
                table.clone().upcast(),
                rules.clone().upcast(),
                footer.upcast(),
            ];
            confirm.connect_response(Some("trash"), move |_, _| {
                if closed.get() {
                    return;
                }
                let token = CancelToken::new();
                cancel.replace(token.clone());
                for widget in &controls {
                    widget.set_sensitive(false);
                }
                stop.set_visible(true);
                stop.set_sensitive(true);
                status.set_text(tr("Rechecking duplicate contents before moving files…"));
                let check = token.clone();
                let result = result.clone();
                let vfs = vfs.clone();
                let rows = selected.clone();
                let controls = controls.clone();
                let closed = closed.clone();
                let stop = stop.clone();
                let status = status.clone();
                let previous = previous.clone();
                let feedback = feedback.clone();
                let input = input.clone();
                let hits = hits.clone();
                let parent = parent.clone();
                let worker = token.clone();
                background(
                    token,
                    move || result.verify(vfs.as_ref(), &rows, &worker),
                    move |outcome| {
                        if closed.get() {
                            return;
                        }
                        for widget in &controls {
                            widget.set_sensitive(true);
                        }
                        stop.set_visible(false);
                        status.set_text(&previous);
                        if check.is_cancelled() {
                            return;
                        }
                        if let Err(error) = outcome {
                            feedback.error(&error);
                            return;
                        }
                        let destination = hits[0]
                            .path
                            .parent()
                            .unwrap_or_else(|| hits[0].path.clone());
                        let _ = input.send(AppMsg::SearchAction(search_actions::Request {
                            command: CommandId::Trash,
                            hits: hits.clone(),
                            pane,
                            destination,
                        }));
                        if let Some(dialog) = parent.upgrade() {
                            dialog.close();
                        }
                    },
                );
            });
            confirm.present(Some(&dialog));
        });
    }
    dialogs::focus_dialog_entry(&location, None);
    scan.connect_clicked(move |scan| {
        let folder = VPath::from(location.text().as_str());
        if !folder.as_path().is_absolute() {
            location.add_css_class("error");
            feedback.error(tr("Enter an absolute folder path."));
            return;
        }
        location.remove_css_class("error");
        feedback.clear();
        rules.set_sensitive(false);
        selection.unselect_all();
        selected.set_visible(false);
        selected.remove_css_class("warning");
        store.remove_all();
        snapshot.replace(Arc::new(DuplicateResults::default()));
        paths.borrow_mut().clear();
        scan.set_sensitive(false);
        stop.set_sensitive(true);
        stop.set_visible(true);
        spinner.set_visible(true);
        spinner.start();
        location.set_sensitive(false);
        browse.set_sensitive(false);
        hidden.set_sensitive(false);
        status.set_tooltip_text(None);
        status.set_text(tr("Scanning folders and comparing contents…"));
        let token = CancelToken::new();
        *cancel.borrow_mut() = token.clone();
        let work_token = token.clone();
        let cancelled_check = token.clone();
        let vfs = vfs.clone();
        let include_hidden = hidden.is_active();
        let rules = rules.clone();
        let snapshot = snapshot.clone();
        let store = store.clone();
        let paths = paths.clone();
        let status = status.clone();
        let scan = scan.clone();
        let stop = stop.clone();
        let spinner = spinner.clone();
        let closed = closed.clone();
        let feedback = feedback.clone();
        let location = location.clone();
        let selected = selected.clone();
        let browse = browse.clone();
        let hidden = hidden.clone();
        background(
            token,
            move || {
                crate::features::duplicates::find(
                    vfs.as_ref(),
                    &folder,
                    include_hidden,
                    &work_token,
                )
            },
            move |result| {
                if closed.get() {
                    return;
                }
                scan.set_sensitive(true);
                stop.set_sensitive(false);
                stop.set_visible(false);
                spinner.stop();
                spinner.set_visible(false);
                location.set_sensitive(true);
                browse.set_sensitive(true);
                hidden.set_sensitive(true);
                match result {
                    Ok(result) => {
                        let count = result.groups.len();
                        let mut summary = if count == 0 {
                            tr("No duplicates found in scanned files").to_owned()
                        } else {
                            tr_n!(count, "{count} duplicate group", "{count} duplicate groups")
                        };
                        summary.push_str(&tr_n!(
                            count = result.scanned,
                            " · {count} file scanned",
                            " · {count} files scanned"
                        ));
                        if result.skipped > 0 {
                            summary
                                .push_str(&tr!(" · {skipped} skipped", skipped = result.skipped));
                        }
                        status.set_text(&summary);
                        selected.set_visible(count > 0);
                        if count > 0 {
                            reclaimable(&result, &BTreeSet::new(), &selected);
                        }
                        if result.warnings.is_empty() {
                            status.set_tooltip_text(None);
                        } else {
                            status.set_tooltip_text(Some(&result.warnings.join("\n")));
                        }
                        let mut items = Vec::new();
                        for (index, group) in result.groups.iter().enumerate() {
                            let size_text = format_size(group.size, EntryKind::File);
                            for file in &group.files {
                                let date = file
                                    .modified
                                    .and_then(|ts| glib::DateTime::from_unix_local(ts.seconds).ok())
                                    .and_then(|dt| dt.format("%Y-%m-%d %H:%M").ok())
                                    .map_or_else(|| "—".to_string(), |d| d.to_string());
                                items.push(glib::BoxedAnyObject::new(vec![
                                    format!("#{}", index + 1),
                                    size_text.clone(),
                                    date,
                                    file.path.to_string(),
                                ]));
                                paths.borrow_mut().push((file.path.clone(), group.size));
                            }
                        }
                        rules.set_sensitive(!items.is_empty());
                        snapshot.replace(Arc::new(result));
                        store.splice(0, 0, &items);
                    }
                    Err(error) => {
                        if cancelled_check.is_cancelled() {
                            status.set_text(tr("Scan cancelled."));
                        } else {
                            status.set_text(tr(
                                "No results available. Adjust the options and try again.",
                            ));
                            feedback.error(&error);
                        }
                    }
                }
            },
        );
    });
    dialog.present(Some(&parent));
}
