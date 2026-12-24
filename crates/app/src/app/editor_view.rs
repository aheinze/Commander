//! Lightweight built-in text/config editor with safe local atomic save and
//! direct remote (SFTP/GVfs) rewrite without creating leftover backup dotfiles.

use std::cell::Cell;
use std::io::{Read, Write};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::admin_fs::{self, Attributes, ProtectedFs};
mod tools;

const EDIT_PREFIX: &str = ".commander-edit-";
pub(super) const MAX_EDIT_BYTES: u64 = 4 * 1_024 * 1_024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Version {
    id: Option<dualpane_core::FileIdentity>,
    size: u64,
    modified: Option<dualpane_core::Timestamp>,
}
fn version(vfs: &dyn Vfs, path: &VPath) -> Result<Version, String> {
    let meta = vfs
        .stat(path, false)
        .map_err(|e| tr!("Cannot check {path}. {e}", path, e))?;
    if meta.kind != EntryKind::File {
        return Err(tr("Only regular files can be opened in Quick Edit").into());
    }
    Ok(Version {
        // GVfs numbers the same file anew now and then.
        id: meta.identity.filter(|_| !crate::gvfs_fs::under_gvfs(path)),
        size: meta.size,
        modified: meta.modified,
    })
}

/// Reads a UTF-8 text file up to `MAX_EDIT_BYTES` along with its modification time.
pub(super) fn load_editable_text(vfs: &dyn Vfs, path: &VPath) -> Result<(String, Version), String> {
    let meta = version(vfs, path)?;
    if meta.size > MAX_EDIT_BYTES {
        return Err(tr!(
            "File exceeds the {limit} MiB Quick Edit limit",
            limit = MAX_EDIT_BYTES / (1_024 * 1_024)
        ));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.size).unwrap_or(0));
    vfs.open_read(path)
        .map_err(|error| {
            tr!(
                "Could not open {path}: {error}",
                path = path.as_path().display(),
                error
            )
        })?
        .take(MAX_EDIT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            tr!(
                "Could not read {path}: {error}",
                path = path.as_path().display(),
                error
            )
        })?;
    if bytes.len() as u64 > MAX_EDIT_BYTES {
        return Err(tr("File grew beyond the Quick Edit limit").to_owned());
    }
    if bytes.contains(&0) {
        return Err(tr("Binary files cannot be opened in Quick Edit").to_owned());
    }
    let text =
        String::from_utf8(bytes).map_err(|_| tr("File is not valid UTF-8 text").to_owned())?;
    if version(vfs, path)? != meta {
        return Err(tr("File changed while loading. Reload to try again.").into());
    }
    Ok((text, meta))
}

/// Saves text back to `path` safely: see [`save_locally`] for local storage, or
/// direct `vfs.rewrite` on GVfs/SFTP so no dot backup files are left behind.
/// Refuses to overwrite if the file's modification time changed since load.
pub(super) fn save_editable_text(
    vfs: &dyn Vfs,
    path: &VPath,
    expected_version: Version,
    content: &str,
    access: Access,
) -> Result<Version, String> {
    if content.len() as u64 > MAX_EDIT_BYTES {
        return Err(tr("The edited text exceeds the 4 MiB limit.").into());
    }
    if version(vfs, path)? != expected_version {
        return Err(
            tr("File changed on disk since it was opened. Reload before saving to avoid overwriting external edits.")
                .to_owned(),
        );
    }
    if crate::gvfs_fs::under_gvfs(path) {
        save_remotely(vfs, path, content.as_bytes(), Duration::from_secs(10))?;
        let _ = crate::gvfs_fs::refresh(path);
    } else if access == Access::Administrator {
        replace_as_administrator(vfs, path, expected_version, content)?;
    } else {
        save_locally(vfs, path, expected_version, content.as_bytes())?;
    }
    version(vfs, path)
}

/// Writes the text and waits until the server has it. A network folder reports
/// success at once and uploads afterwards, so a failure shows only in what the
/// file holds then.
fn save_remotely(
    vfs: &dyn Vfs,
    path: &VPath,
    content: &[u8],
    patience: Duration,
) -> Result<(), String> {
    let mut writer = vfs
        .rewrite(path)
        .map_err(|error| tr!("Could not write remote file: {error}", error))?;
    writer
        .write_all(content)
        .map_err(|error| tr!("Could not save remote file: {error}", error))?;
    writer
        .flush()
        .map_err(|error| tr!("Could not flush remote file: {error}", error))?;
    drop(writer);
    let deadline = Instant::now() + patience;
    loop {
        let stored = read_up_to(vfs, path, content.len() as u64 + 1);
        if stored.as_ref().is_ok_and(|stored| stored == content) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(stored.map_or_else(
                |error| tr!("Could not check the saved file on the server: {error}", error),
                |_| {
                    tr("The server did not keep your changes. The text is still here in the editor.")
                        .to_owned()
                },
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn read_up_to(vfs: &dyn Vfs, path: &VPath, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    vfs.open_read(path)
        .map_err(|error| error.to_string())?
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Swaps in a complete new file, so the text is never half written. A file with
/// more names, or with an owner or attributes that a new file cannot get, is
/// written in place, while its old content is kept next to it.
fn save_locally(
    vfs: &dyn Vfs,
    path: &VPath,
    expected_version: Version,
    content: &[u8],
) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| tr("File has no parent directory").to_owned())?;
    let failed = |error: dualpane_vfs::VfsError| tr!("Could not save {path}: {error}", path, error);
    let original = vfs.stat(path, false).map_err(failed)?;
    // Swapping needs only the folder's permission and would ignore the file's.
    if let Err(error) = vfs.open_write(path) {
        return Err(if admin_fs::refused(&error) {
            tr("This file is write-protected. Your changes were not saved.").to_owned()
        } else {
            failed(error)
        });
    }
    let sibling = |content: &[u8]| {
        let mut file = tempfile::Builder::new()
            .prefix(EDIT_PREFIX)
            .tempfile_in(parent.as_path())
            .map_err(|e| {
                // The folder is checked through `vfs` so that a refusal can be
                // told apart, and the save repeated as administrator.
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    probe_refusal(vfs, &parent);
                }
                tr!("Could not save in {parent}: {e}", parent, e)
            })?;
        file.write_all(content)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|e| tr!("Could not save in {parent}: {e}", parent, e))?;
        Ok::<_, String>(file)
    };
    let unchanged = || {
        if version(vfs, path)? == expected_version {
            Ok(())
        } else {
            Err(tr("File changed on disk. Reload before saving.").to_owned())
        }
    };

    if original.hard_links.is_none_or(|links| links < 2) {
        let staged = sibling(content)?;
        if takes_over(vfs, path, &original, &VPath::from(staged.path())) {
            staged.as_file().sync_all().map_err(|e| e.to_string())?;
            unchanged()?;
            staged
                .persist(path.as_path())
                .map_err(|e| tr!("Could not publish saved file. {e}", e))?;
            return Ok(());
        }
    }

    let old = read_up_to(vfs, path, MAX_EDIT_BYTES + 1)?;
    let backup = sibling(&old)?;
    unchanged()?;
    let write = |mut writer: Box<dyn dualpane_vfs::WriteSeek>, content: &[u8]| {
        writer
            .write_all(content)
            .and_then(|()| writer.flush())
            .map_err(|error| error.to_string())?;
        drop(writer);
        vfs.sync_file(path).map_err(|error| error.to_string())
    };
    let writer = vfs.rewrite(path).map_err(failed)?;
    let Err(error) = write(writer, content) else {
        return Ok(());
    };
    let restored = vfs
        .rewrite(path)
        .map_err(|error| error.to_string())
        .and_then(|writer| write(writer, &old));
    if restored.is_err()
        && let Ok((_, kept)) = backup.keep()
    {
        return Err(tr!(
            "Could not save {path}: {error}. Its previous content is in {kept}.",
            path,
            error,
            kept = kept.display()
        ));
    }
    Err(tr!("Could not save {path}: {error}", path, error))
}

/// Gives the new file everything but the times, and tells whether it all took.
fn takes_over(
    vfs: &dyn Vfs,
    path: &VPath,
    original: &dualpane_core::Metadata,
    staged: &VPath,
) -> bool {
    let mut attributes = original.clone();
    attributes.modified = None;
    attributes.accessed = None;
    vfs.preserve_metadata(path, staged, &attributes).is_ok()
        && original
            .mode
            .is_some_and(|mode| vfs.set_mode(staged, mode & 0o7777).is_ok())
        && vfs.stat(staged, false).is_ok_and(|kept| {
            (kept.owner, kept.group, kept.mode) == (original.owner, original.group, original.mode)
        })
        && extended_attributes(staged).is_some_and(|kept| Some(kept) == extended_attributes(path))
}

/// Access lists, security labels and what other programs noted on the file.
fn extended_attributes(path: &VPath) -> Option<Vec<(String, Option<String>)>> {
    let info = gio::File::for_path(path.as_path())
        .query_info(
            "xattr::*,xattr-sys::*",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .ok()?;
    let mut attributes: Vec<_> = info
        .list_attributes(None)
        .into_iter()
        .map(|name| {
            let value = info
                .attribute_as_string(&name)
                .map(|value| value.to_string());
            (name.to_string(), value)
        })
        .collect();
    attributes.sort();
    Some(attributes)
}

/// Repeats a refused creation in `folder` through `vfs`, which remembers why.
fn probe_refusal(vfs: &dyn Vfs, folder: &VPath) {
    let probe = folder.join_name(&edit_name());
    if let Ok(created) = vfs.create_write(&probe, dualpane_core::SizeHint::Exact(0)) {
        drop(created);
        let _ = vfs.remove(&probe, EntryKind::File);
    }
}

fn edit_name() -> OsString {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    OsString::from(format!("{EDIT_PREFIX}{:x}-{nonce:x}", std::process::id()))
}

/// Writes a complete private copy next to the file and then swaps it in, so the
/// file is never half written and keeps its owner, mode and security label.
fn replace_as_administrator(
    vfs: &dyn Vfs,
    path: &VPath,
    expected_version: Version,
    content: &str,
) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| tr("File has no parent directory").to_owned())?;
    let failed = |error: dualpane_vfs::VfsError| tr!("Could not save {path}: {error}", path, error);
    let mut original = vfs.stat(path, false).map_err(failed)?;
    if original.hard_links.is_some_and(|links| links > 1) {
        return Err(tr(
            "This file has more than one name (hard links). Saving it as administrator would change only one of them.",
        )
        .to_owned());
    }
    // Saving is a modification, so the old times do not carry over.
    original.modified = None;
    original.accessed = None;
    let staged = parent.join_name(&edit_name());
    vfs.create_reflink(
        path,
        &staged,
        dualpane_core::SizeHint::Exact(content.len() as u64),
    )
    .map_err(failed)?;
    let published = (|| {
        let mut writer = vfs.rewrite(&staged).map_err(failed)?;
        writer
            .write_all(content.as_bytes())
            .and_then(|()| writer.flush())
            .map_err(|error| tr!("Could not save {path}: {error}", path, error))?;
        drop(writer);
        let lost = vfs
            .preserve_metadata(path, &staged, &original)
            .map_err(failed)?;
        let kept = vfs.stat(&staged, false).map_err(failed)?;
        if (kept.owner, kept.group, kept.mode) != (original.owner, original.group, original.mode) {
            return Err(tr!(
                "Could not keep the owner and permissions of {path}: {lost}",
                path,
                lost = lost.join("; ")
            ));
        }
        vfs.sync_file(&staged).map_err(failed)?;
        if version(vfs, path)? != expected_version {
            return Err(tr("File changed on disk. Reload before saving.").to_owned());
        }
        vfs.rename(&staged, path).map_err(failed)?;
        vfs.sync_file(&parent).map_err(failed)
    })();
    if published.is_err() {
        let _ = vfs.remove(&staged, EntryKind::File);
    }
    published
}

/// Opens the lightweight Quick Edit dialog for `path`.
pub(super) fn show(vfs: Arc<dyn Vfs>, path: VPath, sender: &ComponentSender<AppModel>) {
    show_at(vfs, path, sender, None);
}

/// Says what went wrong in one line; the original text is on the tooltip until
/// the line says something else.
fn show_failure(status: &gtk::Label, error: &str) {
    status.set_text(&problem::explain(error).text());
    status.set_tooltip_text(Some(error));
}

fn show_at(
    vfs: Arc<dyn Vfs>,
    path: VPath,
    sender: &ComponentSender<AppModel>,
    mut focus: Option<(i32, i32, i32)>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let title = path
        .file_name()
        .map_or_else(|| path.to_string(), display_name);
    let base_title = tr!("Quick Edit · {title}", title);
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
    let modified_pill = gtk::Label::new(Some(tr("Modified")));
    modified_pill.add_css_class("quick-edit-modified-pill");
    modified_pill.set_visible(false);
    let find_toggle = gtk::ToggleButton::new();
    find_toggle.add_css_class("flat");
    find_toggle.add_css_class("quick-edit-tool");
    find_toggle.set_icon_name("commander-search-symbolic");
    find_toggle.set_tooltip_text(Some(tr("Find in file · Ctrl+F")));
    let wrap_toggle = gtk::ToggleButton::with_label(tr("Wrap"));
    wrap_toggle.add_css_class("flat");
    wrap_toggle.add_css_class("quick-edit-tool");
    wrap_toggle.set_tooltip_text(Some(tr("Toggle word wrapping")));
    let reload_btn = icon_button("commander-refresh-cw-symbolic", tr("Reload file from disk"));
    reload_btn.add_css_class("flat");
    reload_btn.add_css_class("quick-edit-tool");
    let save_btn = gtk::Button::with_label(tr("Save"));
    save_btn.add_css_class("dialog-button");
    save_btn.add_css_class("suggested-action");
    save_btn.set_tooltip_text(Some(tr("Save changes · Ctrl+S")));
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
    find_entry.set_placeholder_text(Some(tr("Find in file…")));
    let find_count = gtk::Label::new(None);
    find_count.add_css_class("quick-edit-find-count");
    let find_prev = icon_button("commander-chevron-left-symbolic", tr("Previous match"));
    find_prev.add_css_class("flat");
    find_prev.add_css_class("quick-edit-tool");
    let find_next = icon_button("commander-chevron-right-symbolic", tr("Next match"));
    find_next.add_css_class("flat");
    find_next.add_css_class("quick-edit-tool");
    let find_close = icon_button("commander-x-symbolic", tr("Close find bar"));
    find_close.add_css_class("flat");
    find_close.add_css_class("quick-edit-tool");
    find_bar.append(&find_entry);
    find_bar.append(&find_count);
    find_bar.append(&find_prev);
    find_bar.append(&find_next);
    let replace_toggle = gtk::ToggleButton::with_label(tr("Replace"));
    replace_toggle.set_tooltip_text(Some(tr("Show replacement options · Ctrl+H")));
    find_bar.append(&replace_toggle);
    find_bar.append(&find_close);
    let search_rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    search_rows.append(&find_bar);
    let replace_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    replace_bar.add_css_class("quick-edit-find-bar");
    let replacement = gtk::Entry::new();
    replacement.set_placeholder_text(Some(tr("Replace with…")));
    replacement.set_hexpand(true);
    let replace = gtk::Button::with_label(tr("Replace next"));
    let replace_all = gtk::Button::with_label(tr("Replace all"));
    replace_bar.append(&replacement);
    replace_bar.append(&replace);
    replace_bar.append(&replace_all);
    replace_toggle
        .bind_property("active", &replace_bar, "visible")
        .sync_create()
        .build();
    search_rows.append(&replace_bar);
    find_revealer.set_child(Some(&search_rows));
    root.append(&find_revealer);

    let text_view = preview::text::new_view("quick-edit-textview");
    text_view.set_cursor_visible(true);
    text_view.buffer().set_enable_undo(true);
    tools::highlight(&text_view, path.clone());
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
    tools::line_numbers(&text_view);
    let external = gtk::Label::new(Some(tr(
        "File changed or disappeared on disk. Reload to review the latest version.",
    )));
    external.add_css_class("warning");
    external.set_wrap(true);
    external.set_visible(false);
    root.append(&external);

    let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    status_bar.add_css_class("quick-edit-status-bar");
    let status = gtk::Label::new(Some(tr("Loading file…")));
    status.connect_label_notify(|status| status.set_tooltip_text(None));
    status.set_xalign(0.0);
    status.set_hexpand(true);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let cursor_pos = gtk::Label::new(Some(tr("Ln 1, Col 1")));
    cursor_pos.add_css_class("quick-edit-cursor");
    status_bar.append(&status);
    status_bar.append(&cursor_pos);
    root.append(&status_bar);

    view.set_content(Some(&root));

    let version_state: Rc<Cell<Option<Version>>> = Rc::new(Cell::new(None));
    let loaded = Rc::new(Cell::new(false));
    let dirty = Rc::new(Cell::new(false));
    let revision = Rc::new(Cell::new(0_u64));
    let saving = Rc::new(Cell::new(false));

    let close_after_save = Rc::new(Cell::new(false));
    let quit_after_close = Rc::new(Cell::new(false));
    {
        let quit = quit_after_close.clone();
        let input = sender.input_sender().clone();
        dialog.connect_closed(move |_| {
            if quit.get() {
                let _ = input.send(AppMsg::RequestClose);
            }
        });
    }
    tools::watch(
        &dialog,
        external.clone(),
        vfs.clone(),
        path.clone(),
        version_state.clone(),
        saving.clone(),
    );

    /// `denied` tells that the system refused, and an administrator could help.
    enum EditorReply {
        Loaded {
            result: Result<(String, Version), String>,
            denied: bool,
        },
        Saved {
            revision: u64,
            result: Result<Version, String>,
            denied: bool,
        },
        Unlocked {
            saving: bool,
            result: Result<(), String>,
        },
    }
    let (tx, rx) = mpsc::channel::<EditorReply>();
    // Approved for this file, and only while this editor is open.
    let access = Rc::new(Cell::new(Access::User));
    let window_title = {
        let access = Rc::clone(&access);
        Rc::new(move || match access.get() {
            Access::User => base_title.clone(),
            Access::Administrator => tr!("{base_title} · Administrator", base_title),
        })
    };
    let files = move |vfs: &Arc<dyn Vfs>, access: Access| {
        let vfs = Arc::clone(vfs);
        match access {
            Access::User => ProtectedFs::probing(vfs),
            Access::Administrator => ProtectedFs::elevated(vfs, Attributes::Original),
        }
    };
    let refused = |files: &ProtectedFs| files.denied() && admin_fs::administrator().available();

    let trigger_load = {
        let vfs = Arc::clone(&vfs);
        let path = path.clone();
        let tx = tx.clone();
        let status = status.clone();
        let save_btn = save_btn.clone();
        let reload_btn = reload_btn.downgrade();
        let text_view = text_view.clone();
        let access = Rc::clone(&access);
        move || {
            let Some(reload_btn) = reload_btn.upgrade() else {
                return;
            };
            reload_btn.set_sensitive(false);
            text_view.set_editable(false);
            save_btn.set_sensitive(false);
            status.set_text(tr("Loading file…"));
            let files = files(&vfs, access.get());
            let path = path.clone();
            let tx = tx.clone();
            let reply = tx.clone();
            if let Err(error) = thread::Builder::new()
                .name("commander-editor-load".to_owned())
                .spawn(move || {
                    let result = load_editable_text(&files, &path);
                    let denied = result.is_err() && refused(&files);
                    let _ = tx.send(EditorReply::Loaded { result, denied });
                })
            {
                let _ = reply.send(EditorReply::Loaded {
                    result: Err(error.to_string()),
                    denied: false,
                });
            }
        }
    };
    trigger_load();

    // Asks before anything runs as administrator, then waits for the system's
    // own prompt on a worker.
    let offer_administrator = {
        let dialog = dialog.downgrade();
        let path = path.clone();
        let tx = tx.clone();
        let status = status.clone();
        move |for_saving: bool| {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let sheet = administrator::editor_sheet(&path, for_saving);
            let tx = tx.clone();
            let status = status.clone();
            sheet.connect_response(Some("administrator"), move |_, _| {
                status.set_text(tr("Waiting for the system’s prompt…"));
                let tx = tx.clone();
                let reply = tx.clone();
                if let Err(error) = thread::Builder::new()
                    .name("commander-editor-unlock".to_owned())
                    .spawn(move || {
                        let _ = tx.send(EditorReply::Unlocked {
                            saving: for_saving,
                            result: admin_fs::administrator().unlock(&CancelToken::new()),
                        });
                    })
                {
                    let _ = reply.send(EditorReply::Unlocked {
                        saving: for_saving,
                        result: Err(error.to_string()),
                    });
                }
            });
            sheet.present(Some(&dialog));
        }
    };

    let trigger_save = {
        let vfs = Arc::clone(&vfs);
        let path = path.clone();
        let buffer = text_view.buffer();
        let version_state = Rc::clone(&version_state);
        let save_btn = save_btn.downgrade();
        let status = status.clone();
        let tx = tx.clone();
        let revision = Rc::clone(&revision);
        let saving = Rc::clone(&saving);
        let reload_btn = reload_btn.downgrade();
        let access = Rc::clone(&access);
        move || {
            // The button and Ctrl+S must serialize writes to the same file.
            let (Some(save_btn), Some(reload_btn)) = (save_btn.upgrade(), reload_btn.upgrade())
            else {
                return;
            };
            if !save_btn.is_sensitive() || saving.replace(true) {
                return;
            }
            reload_btn.set_sensitive(false);
            let saved_revision = revision.get();
            let text = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), true)
                .to_string();
            let expected = version_state.get().expect("loaded editor");
            save_btn.set_sensitive(false);
            status.set_text(tr("Saving…"));
            let access = access.get();
            let files = files(&vfs, access);
            let path = path.clone();
            let tx = tx.clone();
            let reply = tx.clone();
            if let Err(error) = thread::Builder::new()
                .name("commander-editor-save".to_owned())
                .spawn(move || {
                    let result = save_editable_text(&files, &path, expected, &text, access);
                    let denied = result.is_err() && refused(&files);
                    let _ = tx.send(EditorReply::Saved {
                        revision: saved_revision,
                        result,
                        denied,
                    });
                })
            {
                let _ = reply.send(EditorReply::Saved {
                    revision: saved_revision,
                    result: Err(error.to_string()),
                    denied: false,
                });
            }
        }
    };

    let update_cursor_pos = {
        let cursor_pos = cursor_pos.clone();
        move |buffer: &gtk::TextBuffer| {
            let iter = buffer.iter_at_mark(&buffer.get_insert());
            let line = iter.line() + 1;
            let col = iter.line_offset() + 1;
            let lines = buffer.line_count().max(1);
            cursor_pos.set_text(&tr_n!(
                lines,
                "Ln {line}, Col {col} · {lines} line",
                "Ln {line}, Col {col} · {lines} lines",
                line,
                col
            ));
        }
    };
    {
        let update = update_cursor_pos.clone();
        text_view.buffer().connect_cursor_position_notify(update);
    }

    let find_match = {
        let text_view = text_view.clone();
        let find_entry = find_entry.downgrade();
        let find_count = find_count.clone();
        Rc::new(move |forward: bool, advance: bool| {
            let Some(find_entry) = find_entry.upgrade() else {
                return;
            };
            let query = find_entry.text().to_string();
            if query.is_empty() {
                find_count.set_text("");
                return;
            }
            let buffer = text_view.buffer();
            let (start_off, end_off, index, count) =
                match tools::find(&buffer, &query, forward, advance) {
                    Ok(Some(range)) => range,
                    Ok(None) => {
                        find_count.set_text(tr("No matches"));
                        return;
                    }
                    Err(message) => {
                        find_count.set_text(message);
                        return;
                    }
                };
            let mut start_iter = buffer.iter_at_offset(start_off);
            let end_iter = buffer.iter_at_offset(end_off);
            buffer.select_range(&start_iter, &end_iter);
            text_view.scroll_to_iter(&mut start_iter, 0.15, false, 0.0, 0.5);
            find_count.set_text(&tr!("{index} of {count}", index, count));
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
        let find_toggle = find_toggle.downgrade();
        find_entry.connect_stop_search(move |_| {
            if let Some(toggle) = find_toggle.upgrade() {
                toggle.set_active(false);
            }
        });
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
    for (button, all) in [(&replace, false), (&replace_all, true)] {
        let find = find_match.clone();
        let entry = find_entry.clone();
        let replacement = replacement.clone();
        let view = text_view.clone();
        let status = status.clone();
        button.connect_clicked(move |_| {
            if !view.is_editable() {
                return;
            }
            let n = match tools::replace(&view.buffer(), &entry.text(), &replacement.text(), all) {
                Ok(n) => n,
                Err(message) => {
                    status.set_text(message);
                    return;
                }
            };
            find(true, false);
            if n > 0 {
                status.set_text(&tr!("Replaced {n} · Ctrl+Z to undo", n));
            }
        });
    }
    let replace = replace.downgrade();
    replacement.connect_activate(move |_| {
        if let Some(replace) = replace.upgrade() {
            replace.emit_clicked();
        }
    });
    {
        let dirty = dirty.clone();
        let weak = dialog.downgrade();
        let trigger_load = trigger_load.clone();
        reload_btn.connect_clicked(move |_| {
            if dirty.get() {
                let Some(parent) = weak.upgrade() else { return };
                let reload = trigger_load.clone();
                tools::confirm_discard(&parent, false, move |_| reload());
            } else {
                trigger_load();
            }
        });
    }
    {
        let saving = saving.clone();
        let close = close_after_save.clone();
        let save = trigger_save.clone();
        let quit = quit_after_close.clone();
        let weak = dialog.downgrade();
        let reload = reload_btn.downgrade();
        let attempt = move |quitting: bool| {
            let Some(dialog) = weak.upgrade() else { return };
            if saving.get() {
                close.set(true);
                quit.set(quitting);
                return;
            }
            if !reload.upgrade().is_some_and(|b| b.is_sensitive()) {
                return;
            }
            let weak = dialog.downgrade();
            let save = save.clone();
            let close = close.clone();
            let quit = quit.clone();
            tools::confirm_discard(&dialog, true, move |commit| {
                quit.set(quitting);
                if commit {
                    close.set(true);
                    save();
                } else if let Some(dialog) = weak.upgrade() {
                    dialog.force_close();
                }
            });
        };
        let close = attempt.clone();
        dialog.connect_close_attempt(move |_| close(false));
        let actions = gio::SimpleActionGroup::new();
        let quit = gio::SimpleAction::new("quit", None);
        quit.connect_activate(move |_, _| attempt(true));
        actions.add_action(&quit);
        dialog.insert_action_group("editor", Some(&actions));
    }
    {
        let save = trigger_save.clone();
        save_btn.connect_clicked(move |_| save());
    }
    {
        let dirty = Rc::clone(&dirty);
        let loaded = Rc::clone(&loaded);
        let save_btn = save_btn.downgrade();
        let status = status.clone();
        let modified_pill = modified_pill.clone();
        let weak_dialog = dialog.downgrade();
        let window_title = Rc::clone(&window_title);
        let revision = Rc::clone(&revision);
        let saving = Rc::clone(&saving);
        text_view.buffer().connect_changed(move |_| {
            if loaded.get() {
                revision.set(revision.get().wrapping_add(1));
                dirty.set(true);
                if let Some(save_btn) = save_btn.upgrade() {
                    save_btn.set_sensitive(!saving.get());
                }
                modified_pill.set_visible(true);
                if let Some(d) = weak_dialog.upgrade() {
                    d.set_can_close(false);
                    d.set_title(&format!("● {}", window_title()));
                }
                status.set_text(tr("Unsaved changes · Ctrl+S to save"));
            }
        });
    }
    {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let save = trigger_save.clone();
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
                if matches!(key, gdk::Key::h | gdk::Key::H) {
                    find_toggle.set_active(true);
                    replace_toggle.set_active(true);
                    if find_entry.text().is_empty() {
                        find_entry.grab_focus();
                    } else {
                        replacement.grab_focus();
                    }
                    return glib::Propagation::Stop;
                }
                if matches!(key, gdk::Key::f | gdk::Key::F) {
                    find_toggle.set_active(true);
                    find_entry.grab_focus();
                    find_entry.select_region(0, -1);
                    return glib::Propagation::Stop;
                }
            }
            if key == gdk::Key::Escape {
                if find_toggle.is_active() {
                    find_toggle.set_active(false);
                    return glib::Propagation::Stop;
                }
                if let Some(win) = weak_dialog.upgrade() {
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
            reload_btn.set_sensitive(true);
            saving.set(false);
            match reply {
                EditorReply::Loaded {
                    result: Ok((text, mtime)),
                    ..
                } => {
                    loaded.set(false);
                    let buffer = text_view.buffer();
                    buffer.begin_irreversible_action();
                    buffer.set_text(&text);
                    buffer.end_irreversible_action();
                    dlg.set_can_close(true);
                    external.set_visible(false);
                    if let Some((line, col, len)) = focus.take()
                        && let Some(mut start) = buffer.iter_at_line(line)
                    {
                        let mut limit = start;
                        if !limit.ends_line() {
                            limit.forward_to_line_end();
                        }
                        start.forward_chars(col.clamp(0, limit.offset() - start.offset()));
                        let mut end = start;
                        end.forward_chars(len);
                        buffer.select_range(&start, &end);
                        text_view.scroll_to_mark(&buffer.get_insert(), 0.15, true, 0.0, 0.4);
                    }
                    text_view.set_editable(true);
                    version_state.set(Some(mtime));
                    loaded.set(true);
                    dirty.set(false);
                    save_btn.set_sensitive(false);
                    modified_pill.set_visible(false);
                    dlg.set_title(&window_title());
                    status.set_text(tr("Ready · Ctrl+S to save · Ctrl+F to find"));
                    update_cursor_pos(&buffer);
                    text_view.grab_focus();
                }
                EditorReply::Loaded {
                    result: Err(error),
                    denied,
                } => {
                    text_view.set_editable(loaded.get());
                    save_btn.set_sensitive(dirty.get());
                    show_failure(&status, &error);
                    if denied {
                        offer_administrator(false);
                    }
                }
                EditorReply::Unlocked {
                    saving: for_saving,
                    result,
                } => match result {
                    Ok(()) => {
                        access.set(Access::Administrator);
                        if for_saving {
                            save_btn.set_sensitive(true);
                            trigger_save();
                        } else {
                            trigger_load();
                        }
                    }
                    Err(error) => show_failure(&status, &error),
                },
                EditorReply::Saved {
                    revision: saved_revision,
                    result: Ok(new_mtime),
                    ..
                } => {
                    version_state.set(Some(new_mtime));
                    external.set_visible(false);
                    let close = close_after_save.replace(false);
                    if revision.get() == saved_revision {
                        dirty.set(false);
                        save_btn.set_sensitive(false);
                        modified_pill.set_visible(false);
                        dlg.set_title(&window_title());
                        status.set_text(&tr!("Saved {path_display}", path_display));
                        dlg.set_can_close(true);
                        if close {
                            dlg.close();
                        }
                    } else {
                        quit_after_close.set(false);
                        save_btn.set_sensitive(true);
                        status.set_text(tr("Unsaved changes · Ctrl+S to save"));
                    }
                    let _ = app_input.send(AppMsg::RefreshActive);
                    let _ = app_input.send(AppMsg::RefreshSearch);
                }
                EditorReply::Saved {
                    result: Err(error),
                    denied,
                    ..
                } => {
                    close_after_save.set(false);
                    quit_after_close.set(false);
                    save_btn.set_sensitive(true);
                    show_failure(&status, &error);
                    if denied {
                        offer_administrator(true);
                    }
                }
            }
        }
        glib::ControlFlow::Continue
    });

    dialog.present(Some(&window));
}

/// Search results open in place. Never edit a transient archive extraction,
/// or feed an oversized file to the editable buffer.
pub(super) fn open_match(
    model: &AppModel,
    hit: &SearchHit,
    focus: (i32, i32, i32),
    sender: &ComponentSender<AppModel>,
) {
    let path = hit.path.clone();
    let vfs = model.vfs.clone();
    if hit.size <= MAX_EDIT_BYTES && !model.is_archive_browse_path(&path) {
        show_at(vfs, path, sender, Some(focus));
        return;
    }
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let (line, col, len) = focus;
    let (dialog, view) = dialogs::utility_dialog(
        &tr!("Line {number} · Read only", number = line + 1),
        820,
        540,
        "quick-edit-dialog",
    );
    let text = preview::text::new_view("quick-edit-textview");
    text.set_wrap_mode(gtk::WrapMode::WordChar);
    text.set_left_margin(12);
    text.set_top_margin(10);
    text.buffer().set_text(tr("Reading match…"));
    let scroll = gtk::ScrolledWindow::builder()
        .child(&text)
        .vexpand(true)
        .build();
    view.set_content(Some(&scroll));
    dialog.present(Some(&parent));
    let cancel = CancelToken::new();
    let stop = cancel.clone();
    dialog.connect_closed(move |_| stop.cancel());
    power_tools::background(
        cancel.clone(),
        move || {
            let mut bytes = Vec::new();
            let mut reader = vfs
                .open_read(&path)
                .map_err(|e| e.to_string())?
                .take(MAX_CONTENT_BYTES);
            let mut chunk = vec![0u8; 65536];
            loop {
                cancel.check().map_err(|_| tr("Cancelled").to_string())?;
                let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..n]);
            }
            let source = String::from_utf8_lossy(&bytes);
            let start = source
                .split_inclusive('\n')
                .take(line as usize)
                .map(str::len)
                .sum::<usize>();
            let at = start
                + source[start..]
                    .char_indices()
                    .nth(col as usize)
                    .map_or(0, |(i, _)| i);
            let before = source[..at]
                .char_indices()
                .rev()
                .nth(4095)
                .map_or(0, |(i, _)| i);
            let excerpt = source[before..]
                .chars()
                .take(16384)
                .collect::<String>()
                .replace('\0', "�");
            Ok((excerpt, source[before..at].chars().count() as i32))
        },
        move |result| match result {
            Ok((content, start)) => {
                let buffer = text.buffer();
                buffer.set_text(&content);
                let a = buffer.iter_at_offset(start);
                let b = buffer.iter_at_offset((start + len).min(buffer.char_count()));
                buffer.select_range(&a, &b);
                text.scroll_to_mark(&buffer.get_insert(), 0.15, true, 0.0, 0.4);
            }
            Err(error) => text.buffer().set_text(&error),
        },
    );
}

#[cfg(test)]
#[path = "editor_view_tests.rs"]
mod tests;
