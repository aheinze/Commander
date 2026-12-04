//! Lightweight built-in text/config editor with safe local atomic save and
//! direct remote (SFTP/GVfs) rewrite without creating leftover backup dotfiles.

use std::cell::Cell;
use std::fs;
use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use super::*;

const MAX_EDIT_BYTES: u64 = 4 * 1_024 * 1_024;

/// Reads a UTF-8 text file up to `MAX_EDIT_BYTES` along with its modification time.
pub(super) fn load_editable_text(
    vfs: &dyn Vfs,
    path: &VPath,
) -> Result<(String, Option<dualpane_core::Timestamp>), String> {
    let meta = vfs
        .stat(path, false)
        .map_err(|error| format!("Could not inspect {}: {error}", path.as_path().display()))?;
    if meta.kind != EntryKind::File {
        return Err("Only regular files can be opened in Quick Edit".to_owned());
    }
    if meta.size > MAX_EDIT_BYTES {
        return Err(format!(
            "File exceeds the {} MiB Quick Edit limit",
            MAX_EDIT_BYTES / (1_024 * 1_024)
        ));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.size).unwrap_or(0));
    vfs.open_read(path)
        .map_err(|error| format!("Could not open {}: {error}", path.as_path().display()))?
        .take(MAX_EDIT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read {}: {error}", path.as_path().display()))?;
    if bytes.len() as u64 > MAX_EDIT_BYTES {
        return Err("File grew beyond the Quick Edit limit".to_owned());
    }
    if bytes.contains(&0) {
        return Err("Binary files cannot be opened in Quick Edit".to_owned());
    }
    let text = String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8 text".to_owned())?;
    Ok((text, meta.modified))
}

/// Saves text back to `path` safely: atomic temp-file rename on local storage,
/// or direct `vfs.rewrite` on GVfs/SFTP so no dot backup files are left behind.
/// Refuses to overwrite if the file's modification time changed since load.
pub(super) fn save_editable_text(
    vfs: &dyn Vfs,
    path: &VPath,
    expected_mtime: Option<dualpane_core::Timestamp>,
    content: &str,
) -> Result<Option<dualpane_core::Timestamp>, String> {
    if let Ok(current) = vfs.stat(path, false)
        && expected_mtime.is_some()
        && current.modified != expected_mtime
    {
        return Err(
            "File changed on disk since it was opened. Reload before saving to avoid overwriting external edits."
                .to_owned(),
        );
    }
    if crate::gvfs_fs::under_gvfs(path) {
        let mut writer = vfs
            .rewrite(path)
            .map_err(|error| format!("Could not write remote file: {error}"))?;
        writer
            .write_all(content.as_bytes())
            .map_err(|error| format!("Could not save remote file: {error}"))?;
        writer
            .flush()
            .map_err(|error| format!("Could not flush remote file: {error}"))?;
    } else {
        let parent = path
            .parent()
            .ok_or_else(|| "File has no parent directory".to_owned())?;
        let name = path
            .file_name()
            .map_or_else(|| "file".to_owned(), display_name);
        let tmp = parent.join_name(&OsString::from(format!(
            ".{name}.commander-edit-{}.tmp",
            std::process::id()
        )));
        let mut file = fs::File::create(tmp.as_path())
            .map_err(|error| format!("Could not create temp file: {error}"))?;
        file.write_all(content.as_bytes())
            .map_err(|error| format!("Could not write temp file: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("Could not sync temp file: {error}"))?;
        if let Ok(existing_meta) = fs::metadata(path.as_path()) {
            let _ = fs::set_permissions(tmp.as_path(), existing_meta.permissions());
        }
        fs::rename(tmp.as_path(), path.as_path()).map_err(|error| {
            let _ = fs::remove_file(tmp.as_path());
            format!("Could not publish saved file: {error}")
        })?;
    }
    let updated_mtime = vfs.stat(path, false).ok().and_then(|meta| meta.modified);
    Ok(updated_mtime)
}

/// Opens the lightweight Quick Edit dialog for `path`.
pub(super) fn show(vfs: Arc<dyn Vfs>, path: VPath, sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let title = path
        .file_name()
        .map_or_else(|| path.to_string(), display_name);
    let base_title = format!("Quick Edit · {title}");
    let (dialog, view) = dialogs::utility_dialog(&base_title, 820, 620, "quick-edit-dialog");

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("quick-edit-root");

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    toolbar.add_css_class("quick-edit-toolbar");
    let path_label = gtk::Label::new(Some(&path.to_string()));
    path_label.set_xalign(0.0);
    path_label.set_hexpand(true);
    path_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    path_label.set_tooltip_text(Some(&path.to_string()));
    path_label.add_css_class("quick-edit-path");
    let modified_pill = gtk::Label::new(Some("Modified"));
    modified_pill.add_css_class("quick-edit-modified-pill");
    modified_pill.set_visible(false);
    let find_toggle = gtk::ToggleButton::new();
    find_toggle.add_css_class("flat");
    find_toggle.add_css_class("quick-edit-tool");
    find_toggle.set_icon_name("commander-search-symbolic");
    find_toggle.set_tooltip_text(Some("Find in file · Ctrl+F"));
    let wrap_toggle = gtk::ToggleButton::with_label("Wrap");
    wrap_toggle.add_css_class("flat");
    wrap_toggle.add_css_class("quick-edit-tool");
    wrap_toggle.set_tooltip_text(Some("Toggle word wrapping"));
    let reload_btn = icon_button("commander-refresh-cw-symbolic", "Reload file from disk");
    reload_btn.add_css_class("flat");
    reload_btn.add_css_class("quick-edit-tool");
    let save_btn = gtk::Button::with_label("Save");
    save_btn.add_css_class("dialog-button");
    save_btn.add_css_class("suggested-action");
    save_btn.set_tooltip_text(Some("Save changes · Ctrl+S"));
    save_btn.set_sensitive(false);
    toolbar.append(&path_label);
    toolbar.append(&modified_pill);
    toolbar.append(&find_toggle);
    toolbar.append(&wrap_toggle);
    toolbar.append(&reload_btn);
    toolbar.append(&save_btn);
    root.append(&toolbar);

    let find_revealer = gtk::Revealer::new();
    find_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
    find_revealer.set_transition_duration(120);
    find_revealer.set_reveal_child(false);
    let find_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    find_bar.add_css_class("quick-edit-find-bar");
    let find_entry = gtk::SearchEntry::new();
    find_entry.set_hexpand(true);
    find_entry.set_placeholder_text(Some("Find in file…"));
    let find_count = gtk::Label::new(None);
    find_count.add_css_class("quick-edit-find-count");
    let find_prev = icon_button("commander-chevron-left-symbolic", "Previous match");
    find_prev.add_css_class("flat");
    find_prev.add_css_class("quick-edit-tool");
    let find_next = icon_button("commander-chevron-right-symbolic", "Next match");
    find_next.add_css_class("flat");
    find_next.add_css_class("quick-edit-tool");
    let find_close = icon_button("commander-x-symbolic", "Close find bar");
    find_close.add_css_class("flat");
    find_close.add_css_class("quick-edit-tool");
    find_bar.append(&find_entry);
    find_bar.append(&find_count);
    find_bar.append(&find_prev);
    find_bar.append(&find_next);
    find_bar.append(&find_close);
    find_revealer.set_child(Some(&find_bar));
    root.append(&find_revealer);

    let text_view = gtk::TextView::new();
    text_view.add_css_class("quick-edit-textview");
    text_view.set_monospace(true);
    text_view.set_wrap_mode(gtk::WrapMode::None);
    text_view.set_top_margin(10);
    text_view.set_bottom_margin(10);
    text_view.set_left_margin(14);
    text_view.set_right_margin(14);
    text_view.set_editable(false);

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(&text_view)
        .build();
    scroller.add_css_class("quick-edit-surface");
    root.append(&scroller);

    let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    status_bar.add_css_class("quick-edit-status-bar");
    let status = gtk::Label::new(Some("Loading file…"));
    status.set_xalign(0.0);
    status.set_hexpand(true);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let cursor_pos = gtk::Label::new(Some("Ln 1, Col 1"));
    cursor_pos.add_css_class("quick-edit-cursor");
    status_bar.append(&status);
    status_bar.append(&cursor_pos);
    root.append(&status_bar);

    view.set_content(Some(&root));

    let mtime_state: Rc<Cell<Option<dualpane_core::Timestamp>>> = Rc::new(Cell::new(None));
    let loaded = Rc::new(Cell::new(false));
    let dirty = Rc::new(Cell::new(false));

    enum EditorReply {
        Loaded(Result<(String, Option<dualpane_core::Timestamp>), String>),
        Saved(Result<Option<dualpane_core::Timestamp>, String>),
    }
    let (tx, rx) = mpsc::channel::<EditorReply>();

    let trigger_load = {
        let vfs = Arc::clone(&vfs);
        let path = path.clone();
        let tx = tx.clone();
        let status = status.clone();
        let save_btn = save_btn.clone();
        move || {
            save_btn.set_sensitive(false);
            status.set_text("Loading file…");
            let vfs = Arc::clone(&vfs);
            let path = path.clone();
            let tx = tx.clone();
            let _ = thread::Builder::new()
                .name("commander-editor-load".to_owned())
                .spawn(move || {
                    let _ = tx.send(EditorReply::Loaded(load_editable_text(vfs.as_ref(), &path)));
                });
        }
    };
    trigger_load();

    let trigger_save = {
        let vfs = Arc::clone(&vfs);
        let path = path.clone();
        let buffer = text_view.buffer();
        let mtime_state = Rc::clone(&mtime_state);
        let save_btn = save_btn.clone();
        let status = status.clone();
        let tx = tx.clone();
        move || {
            let text = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .to_string();
            let expected = mtime_state.get();
            save_btn.set_sensitive(false);
            status.set_text("Saving…");
            let vfs = Arc::clone(&vfs);
            let path = path.clone();
            let tx = tx.clone();
            let _ = thread::Builder::new()
                .name("commander-editor-save".to_owned())
                .spawn(move || {
                    let result = save_editable_text(vfs.as_ref(), &path, expected, &text);
                    let _ = tx.send(EditorReply::Saved(result));
                });
        }
    };

    let update_cursor_pos = {
        let buffer = text_view.buffer();
        let cursor_pos = cursor_pos.clone();
        move || {
            let iter = buffer.iter_at_mark(&buffer.get_insert());
            let line = iter.line() + 1;
            let col = iter.line_offset() + 1;
            let lines = buffer.line_count().max(1);
            cursor_pos.set_text(&format!("Ln {line}, Col {col} · {lines} lines"));
        }
    };
    {
        let update = update_cursor_pos.clone();
        text_view
            .buffer()
            .connect_cursor_position_notify(move |_| update());
    }

    let find_match = {
        let text_view = text_view.clone();
        let find_entry = find_entry.clone();
        let find_count = find_count.clone();
        Rc::new(move |forward: bool, advance: bool| {
            let query = find_entry.text().to_string();
            if query.is_empty() {
                find_count.set_text("");
                return;
            }
            let buffer = text_view.buffer();
            let full = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .to_string();
            let needle = query.to_lowercase();
            let hay = full.to_lowercase();
            let mut offsets = Vec::new();
            let mut search_from = 0;
            while let Some(pos) = hay[search_from..].find(&needle) {
                let byte_start = search_from + pos;
                let char_start = full[..byte_start].chars().count();
                let char_len = query.chars().count();
                offsets.push((char_start, char_start + char_len));
                search_from = byte_start + needle.len().max(1);
            }
            if offsets.is_empty() {
                find_count.set_text("No matches");
                return;
            }
            let cursor = buffer.iter_at_mark(&buffer.get_insert()).offset() as usize;
            let chosen = if forward {
                let target = if advance {
                    offsets.iter().position(|(start, _)| *start > cursor)
                } else {
                    offsets.iter().position(|(start, _)| *start >= cursor)
                };
                target.unwrap_or(0)
            } else {
                offsets
                    .iter()
                    .rposition(|(_, end)| *end < cursor)
                    .unwrap_or(offsets.len() - 1)
            };
            let (start_off, end_off) = offsets[chosen];
            let mut start_iter = buffer.iter_at_offset(start_off as i32);
            let end_iter = buffer.iter_at_offset(end_off as i32);
            buffer.select_range(&start_iter, &end_iter);
            text_view.scroll_to_iter(&mut start_iter, 0.15, false, 0.0, 0.5);
            find_count.set_text(&format!("{} of {}", chosen + 1, offsets.len()));
        })
    };

    {
        let find_revealer = find_revealer.clone();
        let find_entry = find_entry.clone();
        let text_view = text_view.clone();
        find_toggle.connect_toggled(move |btn| {
            let active = btn.is_active();
            find_revealer.set_reveal_child(active);
            if active {
                find_entry.grab_focus();
                find_entry.select_region(0, -1);
            } else {
                text_view.grab_focus();
            }
        });
    }
    {
        let find_toggle = find_toggle.clone();
        find_close.connect_clicked(move |_| find_toggle.set_active(false));
    }
    {
        let find_match = Rc::clone(&find_match);
        find_entry.connect_search_changed(move |_| find_match(true, false));
    }
    {
        let find_match = Rc::clone(&find_match);
        find_entry.connect_activate(move |_| find_match(true, true));
    }
    {
        let find_toggle = find_toggle.clone();
        find_entry.connect_stop_search(move |_| find_toggle.set_active(false));
    }
    {
        let find_match = Rc::clone(&find_match);
        find_next.connect_clicked(move |_| find_match(true, true));
    }
    {
        let find_match = Rc::clone(&find_match);
        find_prev.connect_clicked(move |_| find_match(false, true));
    }
    {
        let text_view = text_view.clone();
        wrap_toggle.connect_toggled(move |btn| {
            text_view.set_wrap_mode(if btn.is_active() {
                gtk::WrapMode::WordChar
            } else {
                gtk::WrapMode::None
            });
        });
    }
    {
        let reload = trigger_load;
        reload_btn.connect_clicked(move |_| reload());
    }
    {
        let save = trigger_save.clone();
        save_btn.connect_clicked(move |_| save());
    }
    {
        let dirty = Rc::clone(&dirty);
        let loaded = Rc::clone(&loaded);
        let save_btn = save_btn.clone();
        let status = status.clone();
        let modified_pill = modified_pill.clone();
        let weak_dialog = dialog.downgrade();
        let base_title = base_title.clone();
        text_view.buffer().connect_changed(move |_| {
            if loaded.get() {
                dirty.set(true);
                save_btn.set_sensitive(true);
                modified_pill.set_visible(true);
                if let Some(d) = weak_dialog.upgrade() {
                    d.set_title(&format!("● {base_title}"));
                }
                status.set_text("Unsaved changes · Ctrl+S to save");
            }
        });
    }
    {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let save = trigger_save;
        let find_toggle = find_toggle.clone();
        let weak_dialog = dialog.downgrade();
        let dirty_key = Rc::clone(&dirty);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            if modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                if matches!(key, gdk::Key::s | gdk::Key::S) {
                    if dirty_key.get() {
                        save();
                    }
                    return glib::Propagation::Stop;
                }
                if matches!(key, gdk::Key::f | gdk::Key::F) {
                    find_toggle.set_active(true);
                    return glib::Propagation::Stop;
                }
            }
            if key == gdk::Key::Escape {
                if find_toggle.is_active() {
                    find_toggle.set_active(false);
                    return glib::Propagation::Stop;
                }
                if !dirty_key.get()
                    && let Some(win) = weak_dialog.upgrade()
                {
                    win.close();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        dialog.add_controller(keys);
    }

    let app_input = sender.input_sender().clone();
    let weak_dialog = dialog.downgrade();
    let path_display = path.to_string();
    glib::timeout_add_local(Duration::from_millis(35), move || {
        let Some(dlg) = weak_dialog.upgrade() else {
            return glib::ControlFlow::Break;
        };
        while let Ok(reply) = rx.try_recv() {
            match reply {
                EditorReply::Loaded(Ok((text, mtime))) => {
                    loaded.set(false);
                    text_view.buffer().set_text(&text);
                    text_view.set_editable(true);
                    mtime_state.set(mtime);
                    loaded.set(true);
                    dirty.set(false);
                    save_btn.set_sensitive(false);
                    modified_pill.set_visible(false);
                    dlg.set_title(&base_title);
                    status.set_text("Ready · Ctrl+S to save · Ctrl+F to find");
                    update_cursor_pos();
                    text_view.grab_focus();
                }
                EditorReply::Loaded(Err(error)) => {
                    status.set_text(&error);
                }
                EditorReply::Saved(Ok(new_mtime)) => {
                    mtime_state.set(new_mtime);
                    dirty.set(false);
                    save_btn.set_sensitive(false);
                    modified_pill.set_visible(false);
                    dlg.set_title(&base_title);
                    status.set_text(&format!("Saved {path_display}"));
                    let _ = app_input.send(AppMsg::RefreshActive);
                }
                EditorReply::Saved(Err(error)) => {
                    save_btn.set_sensitive(true);
                    status.set_text(&error);
                }
            }
        }
        glib::ControlFlow::Continue
    });

    dialog.present(Some(&window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_editor_loads_saves_atomically_and_detects_external_edits() {
        let fixture = tempfile::tempdir().unwrap();
        let file = fixture.path().join("config.toml");
        fs::write(&file, "key = 1\n").unwrap();
        let vpath = VPath::from(file.as_path());

        let (text, mtime) = load_editable_text(&LocalFs, &vpath).unwrap();
        assert_eq!(text, "key = 1\n");

        let updated = save_editable_text(&LocalFs, &vpath, mtime, "key = 2\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "key = 2\n");
        assert!(updated.is_some());

        // Stale mtime is rejected cleanly.
        let stale = Some(dualpane_core::Timestamp {
            seconds: 1,
            nanoseconds: 0,
        });
        assert!(save_editable_text(&LocalFs, &vpath, stale, "key = 3\n").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "key = 2\n");
    }
}
