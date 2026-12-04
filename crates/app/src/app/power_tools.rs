//! Shared native tables and cancellable utility workers.
use super::*;
#[cfg(test)]
mod tests;

pub(super) fn text_table(store: &gio::ListStore, titles: &[&str]) -> gtk::ColumnView {
    let table = gtk::ColumnView::new(Some(gtk::NoSelection::new(Some(store.clone()))));
    table.add_css_class("power-tools-table");
    table.set_show_column_separators(false);
    let title_is_status = titles.last().is_some_and(|t| *t == "Status");
    let is_diff_table = titles.last().is_some_and(|t| *t == "Difference");
    let is_group_table = titles.first().is_some_and(|t| *t == "Group");
    for (index, title) in titles.iter().enumerate() {
        let is_code_col = matches!(*title, "Left contents" | "Right contents");
        let is_gutter_col = matches!(*title, "Group" | "Left line" | "Right line");
        let is_right_aligned = matches!(*title, "Group" | "Left line" | "Right line" | "Size");
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let label = gtk::Label::new(None);
            label.set_xalign(if is_right_aligned { 1.0 } else { 0.0 });
            if is_code_col {
                label.set_ellipsize(gtk::pango::EllipsizeMode::None);
            } else {
                label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            }
            label.add_css_class("power-tools-cell");
            if is_gutter_col {
                label.add_css_class("diff-cell-gutter");
            }
            item.set_child(Some(&label));
        });
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let object = item
                .item()
                .unwrap()
                .downcast::<glib::BoxedAnyObject>()
                .unwrap();
            let values = object.borrow::<Vec<String>>();
            let label = item.child().unwrap().downcast::<gtk::Label>().unwrap();
            let text = values.get(index).map_or("", String::as_str);
            label.set_text(text);
            label.set_tooltip_text(Some(text));
            for cls in [
                "power-tools-changed",
                "power-tools-conflict",
                "diff-cell-added",
                "diff-cell-removed",
                "diff-cell-changed",
                "dup-group-alt",
            ] {
                label.remove_css_class(cls);
            }
            let last = values.last().map(String::as_str).unwrap_or("");
            if is_diff_table {
                match last {
                    "Added" => label.add_css_class("diff-cell-added"),
                    "Removed" => label.add_css_class("diff-cell-removed"),
                    "Changed" => label.add_css_class("diff-cell-changed"),
                    _ => {}
                }
            } else if is_group_table {
                if let Some(group_num) = values
                    .first()
                    .and_then(|s| s.trim_start_matches('#').parse::<usize>().ok())
                    && group_num % 2 == 0
                {
                    label.add_css_class("dup-group-alt");
                }
            } else {
                let changed = matches!(last, "Changed" | "Removed" | "Added" | "Ready");
                let conflict = title_is_status
                    && !last.is_empty()
                    && !matches!(
                        last,
                        "Ready" | "Unchanged" | "Changed" | "Removed" | "Added"
                    );
                if conflict {
                    label.add_css_class("power-tools-conflict");
                } else if changed {
                    label.add_css_class("power-tools-changed");
                }
            }
        });
        let column = gtk::ColumnViewColumn::new(Some(title), Some(factory));
        column.set_resizable(true);
        let width = match *title {
            "Group" | "Left line" | "Right line" => Some(64),
            "Size" => Some(92),
            "Difference" => Some(84),
            "Status" | "Pending change" => Some(120),
            _ => None,
        };
        column.set_expand(width.is_none());
        if let Some(width) = width {
            column.set_fixed_width(width);
        }
        table.append_column(&column);
    }
    table
}

/// Match the utility dialogs: inset body and a separate, full-width action footer.
pub(super) fn layout(view: &adw::ToolbarView) -> (gtk::Box, gtk::Box) {
    view.add_css_class("file-tools");
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.add_css_class("dialog-body");
    body.set_vexpand(true);
    let actions = dialogs::dialog_actions();
    page.append(&body);
    page.append(&actions);
    view.set_content(Some(&page));
    (body, actions)
}

pub(super) fn field(title: &str, child: &impl IsA<gtk::Widget>) -> gtk::Box {
    child
        .as_ref()
        .update_property(&[gtk::accessible::Property::Label(title)]);
    if let Some(entry) = child.as_ref().downcast_ref::<gtk::Entry>() {
        entry.set_width_chars(1);
        entry.set_activates_default(true);
    }
    let row = dialogs::form_row(title, child);
    row.add_css_class("file-tool-field");
    row
}

pub(super) fn button(label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("dialog-button");
    button
}

pub(super) fn cancel_button(dialog: &adw::Dialog) -> gtk::Button {
    let button = button("Cancel");
    let dialog = dialog.downgrade();
    button.connect_clicked(move |_| {
        if let Some(dialog) = dialog.upgrade() {
            dialog.close();
        }
    });
    button
}

pub(super) fn summary(text: Option<&str>) -> gtk::Label {
    let label = gtk::Label::new(text);
    label.add_css_class("file-tool-summary");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_selectable(true);
    label.set_can_focus(false);
    label
}

pub(super) fn table_scroll(table: &gtk::ColumnView, label: &str) -> gtk::ScrolledWindow {
    table.update_property(&[gtk::accessible::Property::Label(label)]);
    let scroll = gtk::ScrolledWindow::builder()
        .child(table)
        .vexpand(true)
        .min_content_height(140)
        .build();
    scroll.add_css_class("power-tools-table-card");
    scroll
}

/// Only the UI thread owns widgets. Closing the sheet cancels and drops late results.
pub(super) fn background<T: Send + 'static>(
    cancel: CancelToken,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    mut done: impl FnMut(Result<T, String>) + 'static,
) {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let worker = thread::Builder::new()
        .name("commander-power-tool".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err("The worker stopped unexpectedly. Try again.".into()));
            let _ = tx.send(result);
        });
    if let Err(error) = worker {
        done(Err(format!("Could not start worker: {error}")));
        return;
    }
    glib::timeout_add_local(Duration::from_millis(40), move || match rx.try_recv() {
        Ok(result) => {
            done(result);
            glib::ControlFlow::Break
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => {
            if cancel.is_cancelled() {
                // Keep waiting until worker reports cancellation unless receiver drops.
            }
            glib::ControlFlow::Continue
        }
        Err(_) => {
            done(Err("The worker stopped unexpectedly".into()));
            glib::ControlFlow::Break
        }
    });
}

pub(super) fn duplicates(vfs: Arc<dyn Vfs>, folder: VPath, input: relm4::Sender<AppMsg>) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) =
        dialogs::utility_dialog("Find Duplicate Files", 860, 620, "duplicates-dialog");
    let (root, actions) = layout(&view);
    let feedback = notifications::Feedback::default();

    let controls_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    controls_card.add_css_class("dialog-card");

    let location_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let location = gtk::Entry::new();
    location.set_text(&folder.to_string());
    location.set_hexpand(true);
    let browse = gtk::Button::from_icon_name("commander-folder-open-symbolic");
    browse.add_css_class("flat");
    browse.add_css_class("disk-usage-up");
    browse.set_tooltip_text(Some("Choose folder…"));
    {
        let location = location.clone();
        let parent_weak = parent.downgrade();
        browse.connect_clicked(move |_| {
            let Some(window) = parent_weak.upgrade() else {
                return;
            };
            let picker = gtk::FileDialog::builder()
                .title("Choose Folder to Scan")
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
    controls_card.append(&field("Folder", &location_row));

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let hidden = gtk::CheckButton::with_label("Include hidden files and folders");
    hidden.set_hexpand(true);
    toolbar.append(&hidden);
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    toolbar.append(&spinner);
    let scan = button("Scan folder");
    scan.add_css_class("suggested-action");
    dialog.set_default_widget(Some(&scan));
    toolbar.append(&scan);
    let stop = button("Stop");
    stop.set_sensitive(false);
    stop.set_visible(false);
    toolbar.append(&stop);
    controls_card.append(&toolbar);
    root.append(&controls_card);

    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let table = text_table(&store, &["Group", "Size", "File path"]);
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    selection.set_autoselect(false);
    table.set_model(Some(&selection));
    root.append(&table_scroll(&table, "File results"));
    let status = summary(Some(
        "Scan compares file contents using SHA-256. Links are excluded. No files are deleted automatically.",
    ));
    status.set_xalign(0.0);
    status.set_wrap(true);
    root.append(&status);

    let trash_btn = button("Move to Trash");
    trash_btn.add_css_class("destructive-action");
    trash_btn.set_sensitive(false);
    let reveal = button("Show folder");
    reveal.set_sensitive(false);
    let close = button("Close");
    actions.prepend(&trash_btn);
    actions.append(&reveal);
    actions.append(&close);

    let paths = Rc::new(RefCell::new(Vec::<(VPath, u64)>::new()));
    let cancel = Rc::new(RefCell::new(CancelToken::new()));
    let closed = Rc::new(Cell::new(false));
    {
        let cancel = cancel.clone();
        let status = status.clone();
        stop.connect_clicked(move |_| {
            status.set_text("Stopping scan…");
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
        let reveal = reveal.clone();
        let trash_btn = trash_btn.clone();
        selection.connect_selected_notify(move |s| {
            let has = s.selected() != gtk::INVALID_LIST_POSITION;
            reveal.set_sensitive(has);
            trash_btn.set_sensitive(has);
        });
    }
    {
        let selection = selection.clone();
        let paths = paths.clone();
        let input = input.clone();
        reveal.connect_clicked(move |_| {
            if let Some((path, _)) = paths.borrow().get(selection.selected() as usize)
                && let Some(parent) = path.parent()
            {
                let _ = input.send(AppMsg::NavigateActive(parent));
            }
        });
    }
    {
        let paths = paths.clone();
        let input = input.clone();
        table.connect_activate(move |_, pos| {
            if let Some((path, _)) = paths.borrow().get(pos as usize)
                && let Some(parent) = path.parent()
            {
                let _ = input.send(AppMsg::NavigateActive(parent));
            }
        });
    }
    {
        let selection = selection.clone();
        let paths = paths.clone();
        let store = store.clone();
        let input = input.clone();
        let dialog_weak = dialog.downgrade();
        trash_btn.connect_clicked(move |_| {
            let pos = selection.selected();
            if pos == gtk::INVALID_LIST_POSITION {
                return;
            }
            let Some((path, size)) = paths.borrow().get(pos as usize).cloned() else {
                return;
            };
            let confirm = AlertSheet::new(
                Some("Move Duplicate to Trash?"),
                Some("The selected duplicate file will be moved to Trash."),
            );
            confirm.set_extra_child(Some(&dialogs::build_item_list_card(&[path.to_string()], 1)));
            confirm.add_response("cancel", "Cancel");
            confirm.add_response("trash", "Move to Trash");
            confirm.set_close_response("cancel");
            confirm.set_default_response(Some("cancel"));
            confirm.set_response_appearance("trash", adw::ResponseAppearance::Destructive);
            let paths = paths.clone();
            let store = store.clone();
            let input = input.clone();
            confirm.connect_response(Some("trash"), move |_, _| {
                let destination = path.parent().unwrap_or_else(|| path.clone());
                let _ = input.send(AppMsg::SearchAction(search_actions::Request {
                    command: CommandId::Trash,
                    hits: vec![SearchHit {
                        path: path.clone(),
                        kind: EntryKind::File,
                        size,
                        content_match: false,
                    }],
                    pane: PaneId::Left,
                    destination,
                }));
                if (pos as usize) < paths.borrow().len() {
                    paths.borrow_mut().remove(pos as usize);
                    store.remove(pos);
                }
            });
            confirm.present(dialog_weak.upgrade().as_ref());
        });
    }
    dialogs::focus_dialog_entry(&location, None);
    scan.connect_clicked(move |scan| {
        let folder = VPath::from(location.text().as_str());
        if !folder.as_path().is_absolute() {
            location.add_css_class("error");
            feedback.error("Enter an absolute folder path.");
            return;
        }
        location.remove_css_class("error");
        feedback.clear();
        store.remove_all();
        paths.borrow_mut().clear();
        scan.set_sensitive(false);
        stop.set_sensitive(true);
        stop.set_visible(true);
        spinner.set_visible(true);
        spinner.start();
        location.set_sensitive(false);
        browse.set_sensitive(false);
        hidden.set_sensitive(false);
        status.set_text("Scanning folders and comparing contents…");
        let token = CancelToken::new();
        *cancel.borrow_mut() = token.clone();
        let work_token = token.clone();
        let cancelled_check = token.clone();
        let vfs = vfs.clone();
        let include_hidden = hidden.is_active();
        let store = store.clone();
        let paths = paths.clone();
        let status = status.clone();
        let scan = scan.clone();
        let stop = stop.clone();
        let spinner = spinner.clone();
        let closed = closed.clone();
        let feedback = feedback.clone();
        let location = location.clone();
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
                        let summary = format!(
                            "Groups: {} · Files scanned: {} · Reclaimable: {} · Skipped: {}{}",
                            result.groups.len(),
                            result.scanned,
                            format_size(result.reclaimable(), EntryKind::File),
                            result.skipped,
                            if result.groups.is_empty() {
                                " · No duplicates found in scanned files"
                            } else {
                                ""
                            }
                        );
                        status.set_text(&summary);
                        if result.warnings.is_empty() {
                            status.set_tooltip_text(None);
                        } else {
                            status.set_tooltip_text(Some(&result.warnings.join("\n")));
                        }
                        for (index, group) in result.groups.iter().enumerate() {
                            let size_text = format_size(group.size, EntryKind::File);
                            for path in &group.paths {
                                store.append(&glib::BoxedAnyObject::new(vec![
                                    format!("#{}", index + 1),
                                    size_text.clone(),
                                    path.to_string(),
                                ]));
                                paths.borrow_mut().push((path.clone(), group.size));
                            }
                        }
                    }
                    Err(error) => {
                        if cancelled_check.is_cancelled() {
                            status.set_text("Scan cancelled.");
                        } else {
                            status.set_text(
                                "No results available. Adjust the options and try again.",
                            );
                            feedback.error(&error);
                        }
                    }
                }
            },
        );
    });
    dialog.present(Some(&parent));
}

pub(super) fn compare(vfs: Arc<dyn Vfs>, left: VPath, right: VPath) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) = dialogs::utility_dialog("Compare Files", 1040, 680, "file-compare-dialog");
    let (root, actions) = layout(&view);
    let feedback = notifications::Feedback::default();

    let header_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    header_card.add_css_class("dialog-card");

    let paths_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let paths_col = gtk::Box::new(gtk::Orientation::Vertical, 6);
    paths_col.set_hexpand(true);
    let left_path = gtk::Entry::new();
    left_path.set_text(&left.to_string());
    paths_col.append(&field("Left file", &left_path));
    let right_path = gtk::Entry::new();
    right_path.set_text(&right.to_string());
    paths_col.append(&field("Right file", &right_path));

    let swap = gtk::Button::with_label("⇄");
    swap.add_css_class("compare-swap-button");
    swap.set_valign(gtk::Align::Center);
    swap.set_tooltip_text(Some("Swap left and right files"));
    paths_row.append(&paths_col);
    paths_row.append(&swap);
    header_card.append(&paths_row);

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let case = gtk::CheckButton::with_label("Ignore case");
    let space = gtk::CheckButton::with_label("Ignore whitespace");
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    let run = button("Compare");
    run.add_css_class("suggested-action");
    dialog.set_default_widget(Some(&run));
    let stop = button("Stop");
    stop.set_sensitive(false);
    stop.set_visible(false);
    for child in [
        case.upcast_ref::<gtk::Widget>(),
        space.upcast_ref(),
        spacer.upcast_ref(),
        spinner.upcast_ref(),
        run.upcast_ref(),
        stop.upcast_ref(),
    ] {
        toolbar.append(child);
    }
    header_card.append(&toolbar);
    root.append(&header_card);

    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let table = text_table(
        &store,
        &[
            "Left line",
            "Left contents",
            "Right line",
            "Right contents",
            "Difference",
        ],
    );
    table.add_css_class("file-compare-table");
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    selection.set_autoselect(false);
    table.set_model(Some(&selection));
    root.append(&table_scroll(&table, "File results"));

    let status = summary(Some(
        "Choose two files to compare. Text is aligned by line; binary files appear as hexadecimal bytes. Maximum 8 MiB per file.",
    ));
    status.set_xalign(0.0);
    status.set_wrap(true);
    root.append(&status);

    let footer = actions;
    let hunk_counter = gtk::Label::new(None);
    hunk_counter.add_css_class("dialog-pill");
    hunk_counter.add_css_class("dialog-pill-muted");
    hunk_counter.set_valign(gtk::Align::Center);
    hunk_counter.set_visible(false);
    let previous = button("Previous difference");
    let next = button("Next difference");
    let close = button("Close");
    previous.set_sensitive(false);
    next.set_sensitive(false);
    footer.prepend(&hunk_counter);
    footer.append(&previous);
    footer.append(&next);
    footer.append(&close);

    let changes = Rc::new(RefCell::new(Vec::<u32>::new()));
    let position = Rc::new(Cell::new(None::<usize>));
    let jump = {
        let changes = changes.clone();
        let position = position.clone();
        let selection = selection.clone();
        let table = table.clone();
        let hunk_counter = hunk_counter.clone();
        move |forward: bool| {
            let changes = changes.borrow();
            if changes.is_empty() {
                return;
            }
            let index = match position.get() {
                None => {
                    if forward {
                        0
                    } else {
                        changes.len() - 1
                    }
                }
                Some(i) => {
                    if forward {
                        (i + 1) % changes.len()
                    } else {
                        (i + changes.len() - 1) % changes.len()
                    }
                }
            };
            position.set(Some(index));
            hunk_counter.set_label(&format!("{} / {}", index + 1, changes.len()));
            hunk_counter.set_visible(true);
            selection.set_selected(changes[index]);
            table.scroll_to(
                changes[index],
                None::<&gtk::ColumnViewColumn>,
                gtk::ListScrollFlags::FOCUS,
                None,
            );
        }
    };
    {
        let jump = jump.clone();
        next.connect_clicked(move |_| jump(true));
    }
    {
        let jump = jump.clone();
        previous.connect_clicked(move |_| jump(false));
    }
    // F7 / Shift+F7 jump between difference groups from anywhere in the dialog.
    {
        let jump = jump.clone();
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, mods| {
            if key == gdk::Key::F7 {
                jump(!mods.contains(gdk::ModifierType::SHIFT_MASK));
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        dialog.add_controller(keys);
    }

    let cancel = Rc::new(RefCell::new(CancelToken::new()));
    let closed = Rc::new(Cell::new(false));
    {
        let cancel = cancel.clone();
        let status = status.clone();
        stop.connect_clicked(move |_| {
            status.set_text("Stopping comparison…");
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
        let left_path = left_path.clone();
        let right_path = right_path.clone();
        let run = run.clone();
        swap.connect_clicked(move |_| {
            let l = left_path.text().to_string();
            let r = right_path.text().to_string();
            left_path.set_text(&r);
            right_path.set_text(&l);
            if run.is_sensitive() {
                run.emit_clicked();
            }
        });
    }
    for toggle in [&case, &space] {
        let run = run.clone();
        toggle.connect_toggled(move |_| {
            if run.is_sensitive() {
                run.emit_clicked();
            }
        });
    }
    {
        let table = table.clone();
        let hunk_counter = hunk_counter.clone();
        run.connect_clicked(move |run| {
            let left = VPath::from(left_path.text().as_str());
            let right = VPath::from(right_path.text().as_str());
            for (path, entry) in [(&left, &left_path), (&right, &right_path)] {
                if !path.as_path().is_absolute() {
                    entry.add_css_class("error");
                    feedback.error("Enter an absolute file path.");
                    return;
                }
                entry.remove_css_class("error");
            }
            feedback.clear();
            // Update column headers with the actual file names.
            let columns = table.columns();
            if let Some(col) = columns.item(1).and_downcast::<gtk::ColumnViewColumn>() {
                let name = left
                    .file_name()
                    .map_or_else(|| "Left contents".to_owned(), display_name);
                col.set_title(Some(&name));
            }
            if let Some(col) = columns.item(3).and_downcast::<gtk::ColumnViewColumn>() {
                let name = right
                    .file_name()
                    .map_or_else(|| "Right contents".to_owned(), display_name);
                col.set_title(Some(&name));
            }

            let token = CancelToken::new();
            *cancel.borrow_mut() = token.clone();
            let work_token = token.clone();
            let cancelled_check = token.clone();
            let vfs = vfs.clone();
            let ignore_case = case.is_active();
            let ignore_space = space.is_active();
            run.set_sensitive(false);
            left_path.set_sensitive(false);
            right_path.set_sensitive(false);
            swap.set_sensitive(false);
            case.set_sensitive(false);
            space.set_sensitive(false);
            stop.set_sensitive(true);
            stop.set_visible(true);
            spinner.set_visible(true);
            spinner.start();
            previous.set_sensitive(false);
            next.set_sensitive(false);
            hunk_counter.set_visible(false);
            store.remove_all();
            changes.borrow_mut().clear();
            position.set(None);
            status.set_text("Reading files and aligning differences…");
            let run = run.clone();
            let left_path = left_path.clone();
            let right_path = right_path.clone();
            let swap = swap.clone();
            let case = case.clone();
            let space = space.clone();
            let stop = stop.clone();
            let spinner = spinner.clone();
            let status = status.clone();
            let store = store.clone();
            let closed = closed.clone();
            let feedback = feedback.clone();
            let changes = changes.clone();
            let previous = previous.clone();
            let next = next.clone();
            let hunk_counter = hunk_counter.clone();
            background(
                token,
                move || {
                    crate::features::file_compare::load(
                        vfs.as_ref(),
                        &left,
                        &right,
                        ignore_case,
                        ignore_space,
                        &work_token,
                    )
                },
                move |result| {
                    if closed.get() {
                        return;
                    }
                    run.set_sensitive(true);
                    left_path.set_sensitive(true);
                    right_path.set_sensitive(true);
                    swap.set_sensitive(true);
                    case.set_sensitive(true);
                    space.set_sensitive(true);
                    stop.set_sensitive(false);
                    stop.set_visible(false);
                    spinner.stop();
                    spinner.set_visible(false);
                    match result {
                        Ok(result) => {
                            let mut in_change = false;
                            let display = |s: &str| {
                                if result.binary {
                                    s.to_owned()
                                } else if s.ends_with('\n') {
                                    s.trim_end_matches('\n').replace('\r', " [CR]")
                                } else {
                                    format!("{s} [no newline]")
                                }
                            };
                            for (index, row) in result.rows.iter().enumerate() {
                                if row.changed && !in_change {
                                    changes.borrow_mut().push(index as u32);
                                }
                                in_change = row.changed;
                                let line = |i: usize| {
                                    if result.binary {
                                        format!("{:08x}", i * 16)
                                    } else {
                                        (i + 1).to_string()
                                    }
                                };
                                let label = if !row.changed {
                                    "Same"
                                } else if row.left.is_none() {
                                    "Added"
                                } else if row.right.is_none() {
                                    "Removed"
                                } else {
                                    "Changed"
                                };
                                store.append(&glib::BoxedAnyObject::new(vec![
                                    row.left.map(line).unwrap_or_default(),
                                    row.left
                                        .map(|i| display(&result.left[i]))
                                        .unwrap_or_default(),
                                    row.right.map(line).unwrap_or_default(),
                                    row.right
                                        .map(|i| display(&result.right[i]))
                                        .unwrap_or_default(),
                                    label.to_owned(),
                                ]));
                            }
                            let count = changes.borrow().len();
                            previous.set_sensitive(count > 0);
                            next.set_sensitive(count > 0);
                            if count > 0 {
                                hunk_counter.set_label(&format!("0 / {count}"));
                                hunk_counter.set_visible(true);
                            }
                            status.set_text(&format!(
                                "{} · Difference groups: {count}{}",
                                if result.binary {
                                    "Hexadecimal view · offsets in bytes"
                                } else {
                                    "Text comparison"
                                },
                                if count == 0 {
                                    " · Files match with the selected options"
                                } else {
                                    " · Press F7 / Shift+F7 to jump"
                                }
                            ));
                        }
                        Err(error) => {
                            if cancelled_check.is_cancelled() {
                                status.set_text("Comparison cancelled.");
                            } else {
                                status.set_text(
                                    "No results available. Adjust the options and try again.",
                                );
                                feedback.error(&error);
                            }
                        }
                    }
                },
            );
        });
    }
    dialog.present(Some(&parent));
    run.emit_clicked();
}
