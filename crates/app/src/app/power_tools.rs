//! Shared native tables and cancellable utility workers.
use super::*;
#[cfg(test)]
mod tests;

/// The columns are chosen by their English titles and shown translated.
pub(super) fn text_table(store: &gio::ListStore, titles: &[&'static str]) -> gtk::ColumnView {
    let table = gtk::ColumnView::new(Some(gtk::NoSelection::new(Some(store.clone()))));
    table.add_css_class("power-tools-table");
    table.set_show_column_separators(false);
    let title_is_status = titles.last().is_some_and(|t| *t == "Status");
    let is_diff_table = titles.last().is_some_and(|t| *t == "Difference");
    let is_group_table = titles.first().is_some_and(|t| *t == "Group");
    for (index, title) in titles.iter().enumerate() {
        let is_code_col = matches!(*title, "Left contents" | "Right contents");
        let duplicate_path = is_group_table && *title == "File path";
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
            if duplicate_path {
                // Leave enough room to distinguish copies in neighboring folders.
                label.set_wrap(true);
                label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                label.set_lines(2);
                label.set_width_chars(1);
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
                for (state, class) in [
                    (tr("Added"), "diff-cell-added"),
                    (tr("Removed"), "diff-cell-removed"),
                    (tr("Changed"), "diff-cell-changed"),
                ] {
                    if last == state {
                        label.add_css_class(class);
                    }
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
                let changed = last == tr("Ready");
                let conflict =
                    title_is_status && !last.is_empty() && !changed && last != tr("Unchanged");
                if conflict {
                    label.add_css_class("power-tools-conflict");
                } else if changed {
                    label.add_css_class("power-tools-changed");
                }
            }
        });
        let column = gtk::ColumnViewColumn::new(Some(tr(title)), Some(factory));
        column.set_resizable(true);
        let width = match *title {
            "Group" => Some(60),
            "Left line" | "Right line" => Some(64),
            "Size" if is_group_table => Some(78),
            "Size" => Some(92),
            "Modified" => Some(142),
            "Difference" => Some(84),
            "Status" | "Pending change" => Some(120),
            _ => None,
        };
        column.set_expand(width.is_none());
        if let Some(width) = width {
            // Longer titles in other languages widen their column.
            let title = table.create_pango_layout(Some(tr(title))).pixel_size().0;
            column.set_fixed_width(text_size::scaled(width).max(title + 24));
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
    let button = button(tr("Cancel"));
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
                .unwrap_or_else(|_| Err(tr("The worker stopped unexpectedly. Try again.").into()));
            let _ = tx.send(result);
        });
    if let Err(error) = worker {
        done(Err(tr!("Could not start worker: {error}", error)));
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
            done(Err(tr("The worker stopped unexpectedly").into()));
            glib::ControlFlow::Break
        }
    });
}

mod duplicate_view;
pub(super) use duplicate_view::duplicates;

pub(super) fn compare(vfs: Arc<dyn Vfs>, left: VPath, right: VPath) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) =
        dialogs::utility_dialog(tr("Compare Files"), 1040, 680, "file-compare-dialog");
    let (root, actions) = layout(&view);
    let feedback = notifications::Feedback::default();

    let header_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    header_card.add_css_class("dialog-card");

    let paths_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let paths_col = gtk::Box::new(gtk::Orientation::Vertical, 6);
    paths_col.set_hexpand(true);
    let left_path = gtk::Entry::new();
    left_path.set_text(&left.to_string());
    paths_col.append(&field(tr("Left file"), &left_path));
    let right_path = gtk::Entry::new();
    right_path.set_text(&right.to_string());
    // Folder review passes native paths. A lossy name displayed by GTK can
    // also be the literal name of a different file on the same filesystem.
    let originals = Rc::new(RefCell::new([left, right]));
    paths_col.append(&field(tr("Right file"), &right_path));

    let swap = gtk::Button::with_label("⇄");
    swap.add_css_class("compare-swap-button");
    swap.set_valign(gtk::Align::Center);
    swap.set_tooltip_text(Some(tr("Swap left and right files")));
    paths_row.append(&paths_col);
    paths_row.append(&swap);
    header_card.append(&paths_row);

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let case = gtk::CheckButton::with_label(tr("Ignore case"));
    let space = gtk::CheckButton::with_label(tr("Ignore whitespace"));
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    let run = button(tr("Compare"));
    run.add_css_class("suggested-action");
    dialog.set_default_widget(Some(&run));
    let stop = button(tr("Stop"));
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
            mark("Left line"),
            mark("Left contents"),
            mark("Right line"),
            mark("Right contents"),
            mark("Difference"),
        ],
    );
    table.add_css_class("file-compare-table");
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    selection.set_autoselect(false);
    table.set_model(Some(&selection));
    root.append(&table_scroll(&table, tr("File results")));

    let status = summary(Some(tr(
        "Choose two files to compare. Text is aligned by line; binary files appear as hexadecimal bytes. Maximum 8 MiB per file.",
    )));
    status.set_xalign(0.0);
    status.set_wrap(true);
    root.append(&status);

    let footer = actions;
    let hunk_counter = gtk::Label::new(None);
    hunk_counter.add_css_class("dialog-pill");
    hunk_counter.add_css_class("dialog-pill-muted");
    hunk_counter.set_valign(gtk::Align::Center);
    hunk_counter.set_visible(false);
    let previous = button(tr("Previous difference"));
    let next = button(tr("Next difference"));
    let close = button(tr("Close"));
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
            status.set_text(tr("Stopping comparison…"));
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
        let originals = originals.clone();
        swap.connect_clicked(move |_| {
            originals.borrow_mut().swap(0, 1);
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
            let path = |entry: &gtk::Entry, index: usize| {
                let text = entry.text();
                let original = &originals.borrow()[index];
                if text.as_str() == original.to_string() {
                    original.clone()
                } else {
                    VPath::from(text.as_str())
                }
            };
            let left = path(&left_path, 0);
            let right = path(&right_path, 1);
            for (path, entry) in [(&left, &left_path), (&right, &right_path)] {
                if !path.as_path().is_absolute() {
                    entry.add_css_class("error");
                    feedback.error(tr("Enter an absolute file path."));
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
                    .map_or_else(|| tr("Left contents").to_owned(), display_name);
                col.set_title(Some(&name));
            }
            if let Some(col) = columns.item(3).and_downcast::<gtk::ColumnViewColumn>() {
                let name = right
                    .file_name()
                    .map_or_else(|| tr("Right contents").to_owned(), display_name);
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
            status.set_text(tr("Reading files and aligning differences…"));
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
                                    tr!("{s} [no newline]", s)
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
                                    tr("Same")
                                } else if row.left.is_none() {
                                    tr("Added")
                                } else if row.right.is_none() {
                                    tr("Removed")
                                } else {
                                    tr("Changed")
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
                            status.set_text(&tr!(
                                "{view} · Difference groups: {count}{hint}",
                                view = if result.binary {
                                    tr("Hexadecimal view · offsets in bytes")
                                } else {
                                    tr("Text comparison")
                                },
                                count,
                                hint = if count == 0 {
                                    tr(" · Files match with the selected options")
                                } else {
                                    tr(" · Press F7 / Shift+F7 to jump")
                                }
                            ));
                        }
                        Err(error) => {
                            if cancelled_check.is_cancelled() {
                                status.set_text(tr("Comparison cancelled."));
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
    }
    dialog.present(Some(&parent));
    run.emit_clicked();
}
