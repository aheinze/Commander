//! Modal dialogs. Every dialog reports its outcome back through [`AppMsg`].

use super::*;

#[path = "custom_tools.rs"]
mod custom_tools;

pub(super) fn dialog_banner(icon_name: &str, message: &str, variant: &str) -> gtk::Box {
    let banner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    banner.add_css_class("dialog-banner");
    banner.add_css_class(variant);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(15);
    icon.set_valign(gtk::Align::Start);
    icon.set_margin_top(1);
    let label = gtk::Label::new(Some(message));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    // Without a limit, one long sentence asks for the width of a whole screen.
    label.set_max_width_chars(62);
    banner.append(&icon);
    banner.append(&label);
    banner
}

/// The quoted name of an item, for headings that should not hold a whole path.
pub(super) fn quoted_name(path: &VPath) -> String {
    tr!(
        "“{name}”",
        name = path
            .file_name()
            .map_or_else(|| path.to_string(), display_name)
    )
}

pub(super) fn focus_dialog_entry(entry: &gtk::Entry, selection_end: Option<i32>) {
    let weak = entry.downgrade();
    let applied = Rc::new(Cell::new(false));
    entry.connect_map(move |_| {
        if applied.replace(true) {
            return;
        }
        let weak = weak.clone();
        glib::idle_add_local_once(move || {
            if let Some(entry) = weak.upgrade() {
                entry.grab_focus_without_selecting();
                if let Some(end) = selection_end {
                    entry.select_region(0, end);
                }
            }
        });
    });
}

pub(super) fn show_unlock_pdf_preview_dialog(path: VPath, sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let name = path
        .file_name()
        .map_or_else(|| path.to_string(), display_name);
    let dialog = AlertSheet::new(
        Some(tr("Unlock PDF Preview")),
        Some(&tr!("Enter the password to preview “{name}”.", name)),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("unlock", tr("Unlock"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("unlock"));
    dialog.set_response_appearance("unlock", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("unlock", false);

    let entry = gtk::PasswordEntry::new();
    entry.set_show_peek_icon(true);
    entry.set_activates_default(true);
    entry.update_property(&[gtk::accessible::Property::Label(tr("PDF password"))]);
    dialog.set_extra_child(Some(&form_row(tr("Password"), &entry)));
    {
        let dialog = dialog.clone();
        entry.connect_changed(move |entry| {
            dialog.set_response_enabled("unlock", !entry.text().is_empty());
        });
    }

    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "unlock" {
            let password = response_entry.text().to_string();
            if !password.is_empty() {
                let _ = input.send(AppMsg::UnlockPdfPreview {
                    path: path.clone(),
                    password,
                });
            }
        }
        response_entry.set_text("");
    });
    dialog.focus_widget(&entry);
    dialog.present(Some(&window));
}

pub(super) fn show_columns_dialog(
    current: crate::session::ListColumnSettings,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("List View Columns")),
        Some(tr(
            "Choose which columns appear in Details view. Drag headers to reorder.",
        )),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("apply", tr("Apply"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("apply"));
    dialog.set_response_appearance("apply", adw::ResponseAppearance::Suggested);

    let container = gtk::Box::new(gtk::Orientation::Vertical, 10);

    let columns_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let columns_eyebrow = gtk::Label::new(Some(tr("Visible Columns")));
    columns_eyebrow.set_xalign(0.0);
    columns_eyebrow.set_hexpand(true);
    columns_eyebrow.add_css_class("dialog-eyebrow");
    columns_eyebrow.set_margin_top(0);
    let reset = gtk::Button::with_label(tr("Reset to Defaults"));
    reset.add_css_class("flat");
    reset.add_css_class("settings-link");
    columns_header.append(&columns_eyebrow);
    columns_header.append(&reset);
    container.append(&columns_header);

    let columns_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    columns_card.add_css_class("dialog-card");
    let size = gtk::CheckButton::with_label(tr("Size"));
    size.set_active(current.size);
    let modified = gtk::CheckButton::with_label(tr("Modified"));
    modified.set_active(current.modified);
    let kind = gtk::CheckButton::with_label(tr("Type"));
    kind.set_active(current.kind);
    let permissions = gtk::CheckButton::with_label(tr("Permissions"));
    permissions.set_active(current.permissions);
    let owner = gtk::CheckButton::with_label(tr("Owner (uid:gid)"));
    owner.set_active(current.owner);
    let symlink_target = gtk::CheckButton::with_label(tr("Symlink Target"));
    symlink_target.set_active(current.symlink_target);
    for button in [
        &size,
        &modified,
        &kind,
        &permissions,
        &owner,
        &symlink_target,
    ] {
        columns_card.append(button);
    }
    let name_note = gtk::Label::new(Some(tr("Name is always shown.")));
    name_note.set_xalign(0.0);
    name_note.set_margin_top(4);
    name_note.add_css_class("dialog-hint");
    columns_card.append(&name_note);
    container.append(&columns_card);

    let behavior_eyebrow = gtk::Label::new(Some(tr("Behavior")));
    behavior_eyebrow.set_xalign(0.0);
    behavior_eyebrow.add_css_class("dialog-eyebrow");
    behavior_eyebrow.set_margin_top(2);
    container.append(&behavior_eyebrow);

    let behavior_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    behavior_card.add_css_class("dialog-card");
    let inline_folder_sizes = gtk::CheckButton::with_label(tr("Calculate folder sizes inline"));
    inline_folder_sizes.set_active(current.inline_folder_sizes);
    let folder_hint = gtk::Label::new(Some(tr(
        "Computes recursive folder sizes in the background; can be slower on large trees.",
    )));
    folder_hint.set_xalign(0.0);
    folder_hint.set_wrap(true);
    folder_hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    folder_hint.add_css_class("dialog-hint");
    behavior_card.append(&inline_folder_sizes);
    behavior_card.append(&folder_hint);
    container.append(&behavior_card);

    let reset_layout = Rc::new(Cell::new(false));
    {
        let size = size.clone();
        let modified = modified.clone();
        let kind = kind.clone();
        let permissions = permissions.clone();
        let owner = owner.clone();
        let symlink_target = symlink_target.clone();
        let inline_folder_sizes = inline_folder_sizes.clone();
        let reset_layout = Rc::clone(&reset_layout);
        reset.connect_clicked(move |_| {
            let defaults = crate::session::ListColumnSettings::default();
            size.set_active(defaults.size);
            modified.set_active(defaults.modified);
            kind.set_active(defaults.kind);
            permissions.set_active(defaults.permissions);
            owner.set_active(defaults.owner);
            symlink_target.set_active(defaults.symlink_target);
            inline_folder_sizes.set_active(defaults.inline_folder_sizes);
            reset_layout.set(true);
        });
    }

    dialog.set_extra_child(Some(&container));

    let input = sender.input_sender().clone();
    let saved_order = current.order;
    let saved_widths = current.widths;
    dialog.connect_response(Some("apply"), move |_, _| {
        let defaults = crate::session::ListColumnSettings::default();
        let updated = crate::session::ListColumnSettings {
            size: size.is_active(),
            modified: modified.is_active(),
            kind: kind.is_active(),
            permissions: permissions.is_active(),
            owner: owner.is_active(),
            symlink_target: symlink_target.is_active(),
            inline_folder_sizes: inline_folder_sizes.is_active(),
            order: if reset_layout.get() {
                defaults.order
            } else {
                saved_order.clone()
            },
            widths: if reset_layout.get() {
                defaults.widths
            } else {
                saved_widths.clone()
            },
        };
        let _ = input.send(AppMsg::UpdateListColumns(updated));
    });
    dialog.present(Some(&window));
}

/// Reads a target back from its entry. Names that are not valid UTF-8 are shown
/// with replacement characters and keep their real bytes.
fn typed_target(text: &str, shown: &std::path::Path) -> VPath {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let parts: Vec<&[u8]> = text
        .split('/')
        .map(|part| {
            shown
                .as_os_str()
                .as_bytes()
                .split(|byte| *byte == b'/')
                .find(|original| String::from_utf8_lossy(original) == part)
                .unwrap_or(part.as_bytes())
        })
        .collect();
    VPath::from(std::path::PathBuf::from(OsString::from_vec(
        parts.join(&b'/'),
    )))
}

pub(super) fn show_create_link_dialog(
    pane: PaneId,
    target: VPath,
    destination: VPath,
    symbolic: bool,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let title = if symbolic {
        tr("Create Symbolic Link")
    } else {
        tr("Create Hard Link")
    };
    let description = if symbolic {
        tr!(
            "A symbolic link in {name} that opens the target below.",
            name = quoted_name(&destination)
        )
    } else {
        tr!(
            "A second name in {name} for the same file contents.",
            name = quoted_name(&destination)
        )
    };
    let dialog = AlertSheet::new(Some(title), Some(&description));
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("create", tr("Create"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("create"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);

    let box_container = gtk::Box::new(gtk::Orientation::Vertical, 10);
    box_container.add_css_class("dialog-card");
    let default_name = target
        .file_name()
        .map_or_else(|| tr("link").to_owned(), display_name);
    let suggested_name = if destination
        .join_name(OsStr::new(&default_name))
        .as_path()
        .exists()
    {
        format!("{default_name}.link")
    } else {
        default_name
    };
    let name_entry = gtk::Entry::new();
    name_entry.set_placeholder_text(Some(tr("Link name")));
    name_entry.set_text(&suggested_name);
    name_entry.set_activates_default(true);
    box_container.append(&form_row(tr("Link name"), &name_entry));

    let target_entry = gtk::Entry::new();
    target_entry.set_placeholder_text(Some(tr("Target path")));
    target_entry.set_text(&target.to_string());
    target_entry.add_css_class("monospace");
    target_entry.set_activates_default(true);
    if symbolic {
        box_container.append(&form_row(tr("Target"), &target_entry));
    } else {
        let target_chip = gtk::Label::new(Some(&target.to_string()));
        target_chip.set_xalign(0.0);
        target_chip.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        target_chip.set_tooltip_text(Some(&target.to_string()));
        target_chip.add_css_class("remote-error-address");
        box_container.append(&form_row(tr("Target"), &target_chip));
    }
    dialog.set_extra_child(Some(&box_container));

    let validate = {
        let dialog = dialog.clone();
        let name_entry = name_entry.clone();
        let target_entry = target_entry.clone();
        move || {
            let name_ok = valid_file_name(name_entry.text().trim());
            let target_ok = !symbolic || !target_entry.text().trim().is_empty();
            if name_ok || name_entry.text().is_empty() {
                name_entry.remove_css_class("error");
            } else {
                name_entry.add_css_class("error");
            }
            dialog.set_response_enabled("create", name_ok && target_ok);
        }
    };
    validate();
    {
        let validate = validate.clone();
        name_entry.connect_changed(move |_| validate());
    }
    if symbolic {
        target_entry.connect_changed(move |_| validate());
    }

    let input = sender.input_sender().clone();
    let response_name = name_entry.clone();
    let response_target = target_entry.clone();
    let shown = target.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let _ = input.send(AppMsg::CreateLink {
            pane,
            target: typed_target(&response_target.text(), shown.as_path()),
            destination: destination.clone(),
            name: response_name.text().to_string(),
            symbolic,
        });
    });
    let is_dir = std::fs::symlink_metadata(target.as_path()).is_ok_and(|meta| meta.is_dir());
    dialog.focus_entry(
        &name_entry,
        Some(rename_selection_end(&suggested_name, is_dir)),
    );
    dialog.present(Some(&window));
}

pub(super) fn show_edit_symlink_dialog(
    pane: PaneId,
    link: VPath,
    current_target: std::path::PathBuf,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("Edit Symlink Target")),
        Some(&tr!(
            "Choose where {name} points.",
            name = quoted_name(&link)
        )),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("save", tr("Update"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("save"));
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("save", false);

    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some(tr("Target path")));
    entry.set_text(&current_target.to_string_lossy());
    entry.add_css_class("monospace");
    entry.set_activates_default(true);
    dialog.set_extra_child(Some(&form_row(tr("Target"), &entry)));
    {
        let dialog = dialog.clone();
        let original = entry.text();
        entry.connect_changed(move |entry| {
            let text = entry.text();
            let trimmed = text.trim();
            dialog.set_response_enabled("save", !trimmed.is_empty() && text != original);
        });
    }

    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    dialog.connect_response(Some("save"), move |_, _| {
        let _ = input.send(AppMsg::RetargetSymlink {
            pane,
            link: link.clone(),
            new_target: typed_target(&response_entry.text(), &current_target),
        });
    });
    dialog.focus_entry(&entry, Some(-1));
    dialog.present(Some(&window));
}

pub(super) fn show_empty_trash_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("Empty Trash?")),
        Some(tr(
            "Everything in Trash will be deleted permanently. You can’t undo this.",
        )),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("empty", tr("Empty Trash"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.set_response_appearance("empty", adw::ResponseAppearance::Destructive);
    let input = sender.input_sender().clone();
    dialog.connect_response(Some("empty"), move |_, _| {
        let _ = input.send(AppMsg::EmptyTrash);
    });
    dialog.present(Some(&window));
}

pub(super) fn show_new_from_template_dialog(
    pane: PaneId,
    destination: VPath,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let templates = crate::features::templates::list_templates();
    if templates.is_empty() {
        let dir = crate::features::templates::templates_dir();
        let folder = dir
            .as_ref()
            .map_or_else(|| "~/Templates".to_owned(), |p| p.display().to_string());
        let dialog = AlertSheet::new(
            Some(tr("No Templates Found")),
            Some(&tr!(
                "Add starter files or folders to {folder} to create new items from templates.",
                folder
            )),
        );
        dialog.add_response("close", tr("Close"));
        dialog.set_close_response("close");
        if let Some(templates_dir) = dir {
            dialog.add_response("open", tr("Open Templates Folder"));
            dialog.set_default_response(Some("open"));
            dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
            let input = sender.input_sender().clone();
            dialog.connect_response(Some("open"), move |_, _| {
                let _ = std::fs::create_dir_all(&templates_dir);
                let _ = input.send(AppMsg::Navigate(pane, VPath::from(templates_dir.clone())));
            });
        } else {
            dialog.set_default_response(Some("close"));
        }
        dialog.present(Some(&window));
        return;
    }

    let dialog = AlertSheet::new(
        Some(tr("New From Template")),
        Some(tr("Choose a template and enter a name for the new item.")),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("create", tr("Create"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("create"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);

    let box_container = gtk::Box::new(gtk::Orientation::Vertical, 10);
    box_container.add_css_class("dialog-card");
    let names: Vec<&str> = templates.iter().map(|t| t.name.as_str()).collect();
    let dropdown = gtk::DropDown::from_strings(&names);
    dropdown.set_selected(0);
    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some(tr("Item name")));
    let initial_name =
        crate::features::templates::unique_template_name(&destination, &templates[0].name);
    entry.set_text(&initial_name);
    entry.set_activates_default(true);
    let last_suggested = Rc::new(RefCell::new(initial_name.clone()));
    {
        let dialog = dialog.clone();
        entry.connect_changed(move |entry| {
            let valid = valid_file_name(entry.text().trim());
            if valid || entry.text().is_empty() {
                entry.remove_css_class("error");
            } else {
                entry.add_css_class("error");
            }
            dialog.set_response_enabled("create", valid);
        });
    }
    {
        let templates_for_change = templates.clone();
        let dest_for_change = destination.clone();
        let entry_for_change = entry.clone();
        let last_suggested = Rc::clone(&last_suggested);
        dropdown.connect_selected_notify(move |drop| {
            let idx = drop.selected() as usize;
            if let Some(template) = templates_for_change.get(idx) {
                let current = entry_for_change.text();
                let was_auto = current.is_empty() || current.as_str() == *last_suggested.borrow();
                if was_auto {
                    let suggested = crate::features::templates::unique_template_name(
                        &dest_for_change,
                        &template.name,
                    );
                    *last_suggested.borrow_mut() = suggested.clone();
                    entry_for_change.set_text(&suggested);
                    let is_dir = template.path.as_path().is_dir();
                    entry_for_change.select_region(0, rename_selection_end(&suggested, is_dir));
                }
            }
        });
    }
    box_container.append(&form_row(tr("Template"), &dropdown));
    box_container.append(&form_row(tr("Name"), &entry));
    dialog.set_extra_child(Some(&box_container));

    let initial_is_dir = templates[0].path.as_path().is_dir();
    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    let response_dropdown = dropdown.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let idx = response_dropdown.selected() as usize;
        if let Some(template) = templates.get(idx) {
            let _ = input.send(AppMsg::CreateFromTemplate {
                pane,
                template: template.path.clone(),
                name: response_entry.text().to_string(),
            });
        }
    });
    dialog.focus_entry(
        &entry,
        Some(rename_selection_end(&initial_name, initial_is_dir)),
    );
    dialog.present(Some(&window));
}

pub(super) fn show_new_directory_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("New Folder")),
        Some(tr("Create a folder in the active pane.")),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("create", tr("Create"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("create"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some(tr("Folder name")));
    entry.update_property(&[gtk::accessible::Property::Label(tr("Folder name"))]);
    entry.set_text(tr("Untitled Folder"));
    entry.set_activates_default(true);
    {
        let dialog = dialog.clone();
        entry.connect_changed(move |entry| {
            let valid = valid_file_name(entry.text().trim());
            if valid || entry.text().is_empty() {
                entry.remove_css_class("error");
            } else {
                entry.add_css_class("error");
            }
            dialog.set_response_enabled("create", valid);
        });
    }
    dialog.set_extra_child(Some(&entry));
    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let _ = input.send(AppMsg::CreateDirectory(response_entry.text().to_string()));
    });
    dialog.focus_entry(&entry, Some(-1));
    dialog.present(Some(&window));
}

pub(super) fn show_save_workspace_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("Save Current Workspace")),
        Some(tr(
            "Store the current tabs, views, and layout as a reusable workspace.",
        )),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("save", tr("Save"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("save"));
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let name = gtk::Entry::new();
    name.set_placeholder_text(Some(tr("Workspace name")));
    name.update_property(&[gtk::accessible::Property::Label(tr("Workspace name"))]);
    name.set_text(tr("Workspace"));
    name.set_activates_default(true);
    {
        let dialog = dialog.clone();
        name.connect_changed(move |entry| {
            dialog.set_response_enabled("save", !entry.text().trim().is_empty());
        });
    }
    let hint = gtk::Label::new(Some(tr(
        "Saving with an existing name updates that workspace.",
    )));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("dialog-hint");
    content.append(&name);
    content.append(&hint);
    dialog.set_extra_child(Some(&content));
    let input = sender.input_sender().clone();
    let response_name = name.clone();
    dialog.connect_response(Some("save"), move |_, _| {
        let _ = input.send(AppMsg::SaveWorkspace(response_name.text().to_string()));
    });
    dialog.focus_entry(&name, Some(-1));
    dialog.present(Some(&window));
}

pub(super) fn show_update_workspace_dialog(name: &str, input: relm4::Sender<AppMsg>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("Update Workspace?")),
        Some(&tr!(
            "Replace the saved “{name}” setup with the current pane tabs and layout?",
            name
        )),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("update", tr("Update"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("update"));
    dialog.set_response_appearance("update", adw::ResponseAppearance::Suggested);
    let workspace = name.to_owned();
    dialog.connect_response(Some("update"), move |_, _| {
        let _ = input.send(AppMsg::UpdateWorkspace(workspace.clone()));
    });
    dialog.present(Some(&window));
}

pub(super) fn show_rename_workspace_dialog(index: usize, name: &str, input: relm4::Sender<AppMsg>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("Rename Workspace")),
        Some(tr("Choose a unique name for this saved setup.")),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("rename", tr("Rename"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("rename"));
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("rename", false);
    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some(tr("Workspace name")));
    entry.update_property(&[gtk::accessible::Property::Label(tr("Workspace name"))]);
    entry.set_text(name);
    entry.set_activates_default(true);
    {
        let dialog = dialog.clone();
        let original = name.to_owned();
        entry.connect_changed(move |entry| {
            let trimmed = entry.text().trim().to_owned();
            dialog.set_response_enabled("rename", !trimmed.is_empty() && trimmed != original);
        });
    }
    dialog.set_extra_child(Some(&entry));
    let response_entry = entry.clone();
    dialog.connect_response(Some("rename"), move |_, _| {
        let _ = input.send(AppMsg::RenameWorkspace {
            index,
            name: response_entry.text().to_string(),
        });
    });
    dialog.focus_entry(&entry, Some(-1));
    dialog.present(Some(&window));
}

pub(super) fn show_delete_workspace_dialog(name: &str, input: relm4::Sender<AppMsg>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("Delete Workspace?")),
        Some(&tr!(
            "Remove “{name}”? Your files and folders will not be changed.",
            name
        )),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("delete", tr("Delete"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    let workspace = name.to_owned();
    dialog.connect_response(Some("delete"), move |_, _| {
        let _ = input.send(AppMsg::RemoveWorkspace(workspace.clone()));
    });
    dialog.present(Some(&window));
}

pub(super) fn show_new_favorite_group_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("New Favorite Group")),
        Some(tr("Create a named section in the Favorites sidebar.")),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("create", tr("Create"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("create"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("create", false);
    let name = gtk::Entry::new();
    name.set_placeholder_text(Some(tr("Projects")));
    name.update_property(&[gtk::accessible::Property::Label(tr("Favorite group name"))]);
    name.set_activates_default(true);
    {
        let dialog = dialog.clone();
        name.connect_changed(move |entry| {
            dialog.set_response_enabled("create", !entry.text().trim().is_empty());
        });
    }
    dialog.set_extra_child(Some(&name));
    let input = sender.input_sender().clone();
    let response_name = name.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let _ = input.send(AppMsg::CreateFavoriteGroup(
            response_name.text().to_string(),
        ));
    });
    dialog.focus_entry(&name, None);
    dialog.present(Some(&window));
}

pub(super) fn show_rename_favorite_dialog(
    group: Option<usize>,
    path: &VPath,
    name: &str,
    input: relm4::Sender<AppMsg>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("Rename Favorite")),
        Some(tr(
            "Change this shortcut’s label. The folder name stays the same.",
        )),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("rename", tr("Rename"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("rename"));
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let entry = gtk::Entry::new();
    entry.update_property(&[gtk::accessible::Property::Label(tr("Favorite name"))]);
    let folder_name = path
        .file_name()
        .map_or_else(|| path.to_string(), display_name);
    entry.set_placeholder_text(Some(&folder_name));
    entry.set_text(name);
    entry.set_activates_default(true);
    content.append(&entry);
    let hint = gtk::Label::new(Some(&tr!(
        "Leave blank to use “{folder_name}”.",
        folder_name
    )));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("dialog-hint");
    content.append(&hint);
    dialog.set_extra_child(Some(&content));
    let path = path.clone();
    let response_entry = entry.clone();
    dialog.connect_response(Some("rename"), move |_, _| {
        let _ = input.send(AppMsg::RenameFavorite {
            group,
            path: path.clone(),
            name: response_entry.text().to_string(),
        });
    });
    dialog.focus_entry(&entry, Some(-1));
    dialog.present(Some(&window));
}

pub(super) fn show_custom_tools_dialog(
    tools: Vec<CustomToolSession>,
    sender: &ComponentSender<AppModel>,
) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    custom_tools::show(&parent, tools, sender.input_sender().clone());
}

const SHORTCUT_CATEGORIES: &[&str] = &[
    mark("Navigation"),
    mark("File Operations"),
    mark("Selection & Search"),
    mark("View & Layout"),
    mark("Tabs, Panes & Windows"),
    mark("Tools & Utilities"),
];

/// One of `SHORTCUT_CATEGORIES`, not translated yet.
fn shortcut_category(id: CommandId) -> &'static str {
    let slug = id.as_str();
    if slug.starts_with("cursor-")
        || matches!(
            slug,
            "switch-pane"
                | "open"
                | "parent"
                | "back"
                | "forward"
                | "focus-location"
                | "go-home"
                | "go-root"
                | "go-trash"
                | "go-recents"
                | "jump-folder"
                | "focus-sidebar"
        )
    {
        mark("Navigation")
    } else if slug.contains("select")
        || slug.contains("filter")
        || slug.contains("search")
        || slug == "clear-layered"
    {
        mark("Selection & Search")
    } else if slug.contains("tab")
        || slug.contains("pane")
        || slug.contains("window")
        || slug.contains("workspace")
    {
        mark("Tabs, Panes & Windows")
    } else if slug.contains("view")
        || slug.contains("sort")
        || slug.contains("hidden")
        || slug.contains("sidebar")
        || slug.contains("inspector")
        || slug.contains("preview")
        || slug.contains("quick-look")
        || slug.contains("column")
        || slug.contains("text-size")
        || slug.contains("terminal")
    {
        mark("View & Layout")
    } else if matches!(
        slug,
        "copy"
            | "move"
            | "cut"
            | "paste"
            | "duplicate"
            | "rename"
            | "batch-rename"
            | "new-file"
            | "new-directory"
            | "new-from-template"
            | "trash"
            | "delete-permanent"
            | "secure-delete"
            | "undo"
            | "redo"
            | "create-archive"
            | "extract-archive"
            | "create-symlink"
            | "create-hardlink"
            | "permissions"
            | "quick-edit"
    ) {
        mark("File Operations")
    } else {
        mark("Tools & Utilities")
    }
}

pub(super) fn show_shortcut_reference(keymap: &Keymap) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) = utility_dialog(tr("Keyboard Shortcuts"), 560, 640, "shortcuts-dialog");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let search_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    search_bar.add_css_class("dialog-search-bar");
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(tr("Filter shortcuts…")));
    search.set_hexpand(true);
    search.add_css_class("dialog-search");
    let count_pill = gtk::Label::new(None);
    count_pill.add_css_class("dialog-pill");
    count_pill.add_css_class("dialog-pill-muted");
    count_pill.set_valign(gtk::Align::Center);
    search_bar.append(&search);
    search_bar.append(&count_pill);
    root.append(&search_bar);

    let list_root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    list_root.add_css_class("shortcut-list");

    let mut grouped: Vec<(&'static str, Vec<&CommandDefinition>)> = SHORTCUT_CATEGORIES
        .iter()
        .map(|&name| (name, Vec::new()))
        .collect();
    for definition in COMMANDS.iter().filter(|definition| definition.available) {
        let cat = shortcut_category(definition.id);
        if let Some((_, list)) = grouped.iter_mut().find(|(name, _)| *name == cat) {
            list.push(definition);
        }
    }

    let total_count: usize = grouped.iter().map(|(_, list)| list.len()).sum();
    count_pill.set_label(&format!("{total_count}"));

    type SectionRows = (gtk::Box, Vec<(gtk::Box, String, String)>);
    let mut sections: Vec<SectionRows> = Vec::new();
    for (category, definitions) in grouped {
        if definitions.is_empty() {
            continue;
        }
        let section = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let eyebrow = gtk::Label::new(Some(tr(category)));
        eyebrow.set_xalign(0.0);
        eyebrow.add_css_class("dialog-eyebrow");
        eyebrow.set_margin_top(2);
        eyebrow.set_margin_start(4);
        section.append(&eyebrow);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("dialog-card-list");
        let mut section_rows = Vec::new();
        for definition in definitions {
            let binding_text = keymap.binding_label(definition.id);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.add_css_class("shortcut-row");
            let label = gtk::Label::new(Some(definition.label()));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.append(&label);
            if binding_text.is_empty() {
                let unbound = gtk::Label::new(Some(tr("Not bound")));
                unbound.add_css_class("shortcut-unbound");
                row.append(&unbound);
            } else {
                row.append(&super::widgets::binding_keycaps(&binding_text));
            }
            card.append(&row);
            section_rows.push((
                row,
                definition.label().to_lowercase(),
                binding_text.to_lowercase(),
            ));
        }
        section.append(&card);
        list_root.append(&section);
        sections.push((section, section_rows));
    }

    let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
    empty.set_halign(gtk::Align::Center);
    empty.set_valign(gtk::Align::Center);
    empty.set_margin_top(48);
    empty.set_margin_bottom(48);
    empty.set_visible(false);
    let empty_icon = gtk::Image::from_icon_name("commander-search-symbolic");
    empty_icon.set_pixel_size(28);
    empty_icon.add_css_class("dim-label");
    let empty_label = gtk::Label::new(Some(tr("No matching shortcuts.")));
    empty_label.add_css_class("dim-label");
    empty.append(&empty_icon);
    empty.append(&empty_label);
    list_root.append(&empty);

    {
        let count_pill = count_pill.clone();
        let empty = empty.clone();
        let empty_label = empty_label.clone();
        search.connect_search_changed(move |search| {
            let query = search.text().trim().to_lowercase();
            let mut visible = 0usize;
            for (section, rows) in &sections {
                let mut section_visible = false;
                for (row, label, binding) in rows {
                    let matched =
                        query.is_empty() || label.contains(&query) || binding.contains(&query);
                    row.set_visible(matched);
                    if matched {
                        section_visible = true;
                        visible += 1;
                    }
                }
                section.set_visible(section_visible);
            }
            count_pill.set_label(&format!("{visible}"));
            empty.set_visible(visible == 0);
            if visible == 0 {
                empty_label.set_label(&tr!(
                    "No shortcuts match “{query}”.",
                    query = search.text().trim()
                ));
            }
        });
    }
    {
        let dialog = dialog.clone();
        search.connect_stop_search(move |search| {
            if search.text().is_empty() {
                dialog.close();
            } else {
                search.set_text("");
            }
        });
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&list_root)
        .build();
    root.append(&scrolled);
    view.set_content(Some(&root));
    dialog.present(Some(&parent));
    search.grab_focus();
}

/// A floating sheet with a flat header bar, shared by the utility dialogs.
///
/// The header inherits the title and shares the main window's close control;
/// Escape closes the sheet for free.
pub(super) fn utility_dialog(
    title: &str,
    width: i32,
    height: i32,
    class: &str,
) -> (adw::Dialog, adw::ToolbarView) {
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(text_size::scaled(width))
        .presentation_mode(adw::DialogPresentationMode::Floating)
        .build();
    if height > 0 {
        dialog.set_content_height(text_size::scaled(height));
    } else {
        dialog.set_follows_content_size(true);
    }
    dialog.add_css_class("utility-dialog");
    dialog.add_css_class(class);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&chrome::dialog_header(&dialog));
    dialog.set_child(Some(&notifications::wrap(&view)));
    (dialog, view)
}

/// The right-aligned button row that closes a utility dialog.
pub(super) fn dialog_actions() -> gtk::Box {
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.add_css_class("dialog-actions");
    actions.set_halign(gtk::Align::Fill);
    actions.set_hexpand(true);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    actions.append(&spacer);
    actions
}

pub(super) fn show_new_file_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("New File")),
        Some(tr("Create a file in the active pane.")),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("create", tr("Create"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("create"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some(tr("untitled.txt")));
    entry.update_property(&[gtk::accessible::Property::Label(tr("File name"))]);
    entry.set_text(tr("untitled.txt"));
    entry.set_activates_default(true);
    {
        let dialog = dialog.clone();
        entry.connect_changed(move |entry| {
            let valid = valid_file_name(entry.text().trim());
            if valid || entry.text().is_empty() {
                entry.remove_css_class("error");
            } else {
                entry.add_css_class("error");
            }
            dialog.set_response_enabled("create", valid);
        });
    }
    dialog.set_extra_child(Some(&entry));
    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let _ = input.send(AppMsg::CreateFile(response_entry.text().to_string()));
    });
    dialog.focus_entry(
        &entry,
        Some(rename_selection_end(tr("untitled.txt"), false)),
    );
    dialog.present(Some(&window));
}

pub(super) fn show_create_archive_dialog(input: relm4::Sender<AppMsg>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) = utility_dialog(tr("Create Archive"), 470, 0, "create-archive-dialog");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.add_css_class("dialog-body");
    let description = gtk::Label::new(Some(tr("Create an archive beside the selected items.")));
    description.set_xalign(0.0);
    description.add_css_class("dialog-hint");
    content.append(&description);

    let details_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    details_card.add_css_class("dialog-card");
    let name = gtk::Entry::new();
    name.set_placeholder_text(Some(tr("Archive name")));
    name.set_text(tr("Archive"));
    name.set_activates_default(true);
    let format = gtk::DropDown::from_strings(&["ZIP", "7Z", "TAR", "TAR.GZ"]);
    details_card.append(&form_row(tr("Name"), &name));
    details_card.append(&form_row(tr("Format"), &format));
    content.append(&details_card);

    let security_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    security_card.add_css_class("dialog-card");
    let protect = gtk::CheckButton::with_label(tr("Protect with a password"));
    security_card.append(&protect);
    let password = gtk::PasswordEntry::new();
    password.set_show_peek_icon(true);
    password.set_activates_default(true);
    let confirm = gtk::PasswordEntry::new();
    confirm.set_show_peek_icon(true);
    confirm.set_activates_default(true);
    let password_row = form_row(tr("Password"), &password);
    let confirm_row = form_row(tr("Confirm"), &confirm);
    security_card.append(&password_row);
    security_card.append(&confirm_row);
    let help = gtk::Label::new(None);
    help.set_xalign(0.0);
    help.set_wrap(true);
    help.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    help.add_css_class("dialog-hint");
    security_card.append(&help);
    content.append(&security_card);

    let validation = gtk::Label::new(None);
    validation.set_xalign(0.0);
    validation.set_wrap(true);
    validation.add_css_class("error");
    validation.set_visible(false);
    content.append(&validation);
    root.append(&content);
    let actions = dialog_actions();
    let cancel = gtk::Button::with_label(tr("Cancel"));
    cancel.add_css_class("dialog-button");
    let create = gtk::Button::with_label(tr("Create"));
    create.add_css_class("dialog-button");
    create.add_css_class("suggested-action");
    actions.append(&cancel);
    actions.append(&create);
    root.append(&actions);
    view.set_content(Some(&root));
    dialog.set_default_widget(Some(&create));
    let update = Rc::new(glib::clone!(
        #[weak]
        name,
        #[weak]
        format,
        #[weak]
        protect,
        #[weak]
        password,
        #[weak]
        confirm,
        #[weak]
        password_row,
        #[weak]
        confirm_row,
        #[weak]
        help,
        #[weak]
        validation,
        #[weak]
        create,
        move || {
            let supported = format.selected() < 2;
            protect.set_sensitive(supported);
            if !supported {
                protect.set_active(false);
            }
            let protected = supported && protect.is_active();
            password_row.set_visible(protected);
            confirm_row.set_visible(protected);
            help.set_label(match format.selected() {
                0 => tr("AES-256 protects file contents. ZIP file names remain visible."),
                1 => tr("AES-256 protects file contents and hides file names."),
                _ => tr("This format does not support passwords. Choose ZIP or 7Z for encryption."),
            });
            let name_text = name.text();
            let name_ok = valid_file_name(name_text.trim());
            if name_ok || name_text.is_empty() {
                name.remove_css_class("error");
            } else {
                name.add_css_class("error");
            }
            let mismatch =
                protected && !confirm.text().is_empty() && password.text() != confirm.text();
            if mismatch {
                confirm.add_css_class("error");
            } else {
                confirm.remove_css_class("error");
            }
            let error_msg = if !name_text.is_empty() && !name_ok {
                Some(tr(
                    "Archive name cannot contain path separators or reserved characters.",
                ))
            } else if mismatch {
                Some(tr("Passwords do not match."))
            } else if protected && password.text().is_empty() {
                Some(tr("Enter and confirm a password to encrypt the archive."))
            } else {
                None
            };
            if let Some(msg) = error_msg {
                validation.set_label(msg);
                validation.set_visible(true);
            } else {
                validation.set_visible(false);
            }
            create.set_sensitive(
                name_ok
                    && (!protected
                        || (!password.text().is_empty() && password.text() == confirm.text())),
            );
        }
    ));
    update();
    for entry in [&password, &confirm] {
        let update = Rc::clone(&update);
        entry.connect_changed(move |_| update());
    }
    let changed = Rc::clone(&update);
    name.connect_changed(move |_| changed());
    let changed = Rc::clone(&update);
    let pw_focus = password.clone();
    protect.connect_toggled(move |check| {
        changed();
        if check.is_active() {
            pw_focus.grab_focus();
        }
    });
    format.connect_selected_notify(move |_| update());
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    create.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        name,
        #[weak]
        format,
        #[weak]
        protect,
        #[weak]
        password,
        #[weak]
        confirm,
        move |_| {
            let format = match format.selected() {
                1 => ArchiveFormat::SevenZ,
                2 => ArchiveFormat::Tar,
                3 => ArchiveFormat::TarGz,
                _ => ArchiveFormat::Zip,
            };
            let secret = protect
                .is_active()
                .then(|| crate::archive::Password::new(password.text().to_string()))
                .flatten();
            let _ = input.send(AppMsg::CreateArchive {
                name: name.text().to_string(),
                format,
                password: secret,
            });
            password.set_text("");
            confirm.set_text("");
            dialog.close();
        }
    ));
    dialog.connect_closed(glib::clone!(
        #[weak]
        password,
        #[weak]
        confirm,
        move |_| {
            password.set_text("");
            confirm.set_text("");
        }
    ));
    focus_dialog_entry(&name, Some(-1));
    dialog.present(Some(&window));
}

pub(super) fn show_image_conversion_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some(tr("Convert Image")),
        Some(tr("Create a converted copy next to the source image.")),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("convert", tr("Convert"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("convert"));
    dialog.set_response_appearance("convert", adw::ResponseAppearance::Suggested);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.add_css_class("dialog-card");
    let format = gtk::DropDown::from_strings(&["PNG", "JPEG", "WebP", "BMP"]);
    card.append(&form_row(tr("Format"), &format));
    dialog.set_extra_child(Some(&card));
    dialog.focus_widget(&format);
    let input = sender.input_sender().clone();
    dialog.connect_response(Some("convert"), move |_, _| {
        let format = match format.selected() {
            1 => ImageOutputFormat::Jpeg,
            2 => ImageOutputFormat::WebP,
            3 => ImageOutputFormat::Bmp,
            _ => ImageOutputFormat::Png,
        };
        let _ = input.send(AppMsg::ConvertImage(format));
    });
    dialog.present(Some(&window));
}

pub(super) fn show_pdf_tools_dialog(selection_count: usize, sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };

    let dialog = AlertSheet::new(
        Some(tr("PDF Tools")),
        Some(&tr_n!(
            count = selection_count,
            "Process {count} selected PDF using native PDF tools.",
            "Process {count} selected PDFs using native PDF tools."
        )),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("run", tr("Run"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("run"));
    dialog.set_response_appearance("run", adw::ResponseAppearance::Suggested);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.add_css_class("dialog-card");
    let tool = gtk::DropDown::from_strings(&[
        tr("Compress"),
        tr("Merge"),
        tr("Extract Pages"),
        tr("Split into Pages"),
        tr("Rotate Pages"),
        tr("Unlock"),
    ]);
    card.append(&form_row(tr("Tool"), &tool));
    let hint = gtk::Label::new(Some(tr("Rewrite and compress PDF object streams.")));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    hint.add_css_class("dialog-hint");
    card.append(&hint);

    let ranges = gtk::Entry::new();
    ranges.set_placeholder_text(Some(tr("1-3,5 · blank means all for rotate")));
    ranges.set_activates_default(true);
    let range_row = form_row(tr("Pages"), &ranges);
    range_row.set_visible(false);
    card.append(&range_row);

    let rotation = gtk::DropDown::from_strings(&["90°", "180°", "270°"]);
    let rotation_row = form_row(tr("Rotation"), &rotation);
    rotation_row.set_visible(false);
    card.append(&rotation_row);

    let password = gtk::PasswordEntry::new();
    password.set_show_peek_icon(true);
    password.set_activates_default(true);
    let password_row = form_row(tr("Password"), &password);
    password_row.set_visible(false);
    card.append(&password_row);

    let other_pane = gtk::CheckButton::with_label(tr("Save output in the other pane"));
    card.append(&other_pane);
    content.append(&card);

    let validation = gtk::Label::new(None);
    validation.set_xalign(0.0);
    validation.set_wrap(true);
    validation.add_css_class("error");
    validation.set_visible(false);
    content.append(&validation);
    dialog.set_extra_child(Some(&content));

    let update = Rc::new({
        let dialog = dialog.clone();
        let tool = tool.clone();
        let ranges = ranges.clone();
        let password = password.clone();
        let range_row = range_row.clone();
        let rotation_row = rotation_row.clone();
        let password_row = password_row.clone();
        let hint = hint.clone();
        let validation = validation.clone();
        move || {
            let selected = tool.selected();
            range_row.set_visible(matches!(selected, 2 | 4));
            rotation_row.set_visible(selected == 4);
            password_row.set_visible(selected == 5);
            hint.set_label(match selected {
                0 => tr("Rewrite and compress PDF object streams."),
                1 => tr("Combine selected PDFs in their current selection order."),
                2 => tr("Save a page range such as 1-3,5 as a new PDF."),
                3 => tr("Create one PDF for every page."),
                4 => tr("Rotate all pages, or only the entered page range."),
                5 => tr("Remove encryption using a known password."),
                _ => tr("PDF tools"),
            });
            let error = match selected {
                1 if selection_count < 2 => Some(tr("Select at least two PDF files to merge.")),
                2 if ranges.text().trim().is_empty() => {
                    Some(tr("Enter a page range (for example, 1-3,5)."))
                }
                5 if password.text().is_empty() => Some(tr("Enter the PDF password to unlock.")),
                _ => None,
            };
            if let Some(msg) = error {
                validation.set_label(msg);
                validation.set_visible(true);
                dialog.set_response_enabled("run", false);
            } else {
                validation.set_visible(false);
                dialog.set_response_enabled("run", true);
            }
        }
    });
    update();
    {
        let update = Rc::clone(&update);
        let ranges_focus = ranges.clone();
        let pw_focus = password.clone();
        tool.connect_selected_notify(move |tool| {
            update();
            match tool.selected() {
                2 | 4 => {
                    ranges_focus.grab_focus();
                }
                5 => {
                    pw_focus.grab_focus();
                }
                _ => {}
            }
        });
    }
    {
        let update = Rc::clone(&update);
        ranges.connect_changed(move |_| update());
    }
    {
        let update = Rc::clone(&update);
        password.connect_changed(move |_| update());
    }

    let input = sender.input_sender().clone();
    let response_password = password.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "run" {
            let selected = tool.selected();
            let options = PdfToolOptions {
                tool: match selected {
                    1 => PdfTool::Merge,
                    2 => PdfTool::ExtractPages,
                    3 => PdfTool::SplitPages,
                    4 => PdfTool::RotatePages,
                    5 => PdfTool::Unlock,
                    _ => PdfTool::Compress,
                },
                page_ranges: ranges.text().to_string(),
                rotation: match rotation.selected() {
                    1 => 180,
                    2 => 270,
                    _ => 90,
                },
                password: response_password.text().to_string(),
            };
            let _ = input.send(AppMsg::RunPdfTool {
                options,
                other_pane: other_pane.is_active(),
            });
        }
        response_password.set_text("");
    });
    dialog.present(Some(&window));
}

/// Character index up to which the filename should be pre-selected in Rename.
/// Selects only the stem for regular files with an extension (preserving
/// double archive extensions like `.tar.gz`), and selects the full name (`-1`)
/// for directories, extensionless files, and leading-dot names like `.gitignore`.
pub(super) fn rename_selection_end(name: &str, is_dir: bool) -> i32 {
    if is_dir || name.is_empty() {
        return -1;
    }
    let trimmed = name.trim_start_matches('.');
    if trimmed.is_empty() {
        return -1;
    }
    let leading_dots = name.len() - trimmed.len();
    let lower = trimmed.to_ascii_lowercase();
    for compound in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz4"] {
        if lower.ends_with(compound) && trimmed.len() > compound.len() {
            let byte_end = leading_dots + (trimmed.len() - compound.len());
            return i32::try_from(name[..byte_end].chars().count()).unwrap_or(-1);
        }
    }
    let Some(dot) = trimmed.rfind('.') else {
        return -1;
    };
    if dot == 0 {
        return -1;
    }
    let byte_end = leading_dots + dot;
    i32::try_from(name[..byte_end].chars().count()).unwrap_or(-1)
}

pub(super) fn show_rename_dialog(source: VPath, sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let name = source
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let dialog = AlertSheet::new(
        Some(tr("Rename")),
        Some(tr("Enter a new name for this item.")),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("rename", tr("Rename"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("rename"));
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("rename", false);
    let is_dir = source.as_path().is_absolute()
        && std::fs::symlink_metadata(source.as_path()).is_ok_and(|meta| meta.is_dir());
    let entry = gtk::Entry::new();
    entry.update_property(&[gtk::accessible::Property::Label(tr("New name"))]);
    entry.set_text(&name);
    entry.set_activates_default(true);
    {
        let dialog = dialog.clone();
        let original = name.clone();
        entry.connect_changed(move |entry| {
            let text = entry.text();
            let trimmed = text.trim();
            let valid = valid_file_name(trimmed);
            if valid || text.is_empty() {
                entry.remove_css_class("error");
            } else {
                entry.add_css_class("error");
            }
            dialog.set_response_enabled("rename", valid && text.as_str() != original);
        });
    }
    dialog.set_extra_child(Some(&entry));
    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    dialog.connect_response(Some("rename"), move |_, _| {
        let _ = input.send(AppMsg::RenamePath(
            source.clone(),
            response_entry.text().to_string(),
        ));
    });
    let selection_end = rename_selection_end(&name, is_dir);
    dialog.focus_entry(&entry, Some(selection_end));
    dialog.present(Some(&window));
}

pub(super) fn form_row(label: &str, child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let label_widget = gtk::Label::new(Some(label));
    label_widget.set_width_chars(10);
    label_widget.set_xalign(0.0);
    if !label.is_empty() {
        label_widget.set_mnemonic_widget(Some(child));
        child
            .as_ref()
            .update_relation(&[gtk::accessible::Relation::LabelledBy(&[
                label_widget.upcast_ref()
            ])]);
    }
    child.set_hexpand(true);
    row.append(&label_widget);
    row.append(child);
    row
}

/// Folders are typed by what they are: guessing from a folder's name would
/// offer the applications for a file with that extension.
pub(super) fn open_with_content_type(path: &VPath, kind: EntryKind) -> glib::GString {
    if kind.is_directory() {
        "inode/directory".into()
    } else {
        gio::content_type_guess(Some(path.as_path()), None).0
    }
}

type OpenWithSections = Rc<RefCell<Vec<(gtk::Box, Vec<(gtk::Button, String)>)>>>;

pub(super) fn show_open_with_dialog(path: VPath, kind: EntryKind) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let content_type = open_with_content_type(&path, kind);
    let default_id = gio::AppInfo::default_for_type(&content_type, false).and_then(|app| app.id());
    let recommended = gio::AppInfo::recommended_for_type(&content_type);
    let recommended_ids: Vec<_> = recommended.iter().map(gio::AppInfo::id).collect();
    let others: Vec<_> = gio::AppInfo::all_for_type(&content_type)
        .into_iter()
        .filter(|app| !recommended_ids.contains(&app.id()))
        .collect();
    let file_name = path.file_name().map_or_else(
        || tr("this item").to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let (dialog, view) = utility_dialog(tr("Open With"), 440, 540, "open-with-dialog");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let intro_text = format!(
        "{file_name} · {}",
        gio::content_type_get_description(&content_type)
    );
    let intro = gtk::Label::new(Some(&intro_text));
    intro.set_xalign(0.0);
    intro.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    intro.set_tooltip_text(Some(&intro_text));
    intro.add_css_class("dim-label");
    intro.add_css_class("open-with-intro");
    intro.set_margin_top(10);
    root.append(&intro);

    let search_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    search_bar.add_css_class("dialog-search-bar");
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(tr("Filter applications…")));
    search.set_hexpand(true);
    search.add_css_class("dialog-search");
    search_bar.append(&search);
    root.append(&search_bar);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    list.add_css_class("open-with-list");
    let filter_sections: OpenWithSections = Rc::default();
    let empty_filter = gtk::Label::new(Some(tr("No matching applications.")));
    empty_filter.add_css_class("open-with-empty");
    empty_filter.set_visible(false);

    let apply_filter = Rc::new({
        let filter_sections = Rc::clone(&filter_sections);
        let empty_filter = empty_filter.clone();
        move |query: &str| {
            let query = query.trim().to_ascii_lowercase();
            let mut any = false;
            for (section, rows) in filter_sections.borrow().iter() {
                let mut section_any = false;
                for (row, haystack) in rows {
                    let matched = query.is_empty() || haystack.contains(&query);
                    row.set_visible(matched);
                    if matched {
                        section_any = true;
                        any = true;
                    }
                }
                section.set_visible(section_any);
            }
            empty_filter.set_visible(!query.is_empty() && !any);
        }
    });

    if recommended.is_empty() && others.is_empty() {
        let all = more_applications(gio::AppInfo::all(), &[]);
        if all.is_empty() {
            open_with_empty(&list, tr("No applications are available."));
        } else {
            open_with_section(
                &list,
                tr("All applications"),
                &all,
                &path,
                &dialog,
                default_id.as_deref(),
                &filter_sections,
            );
        }
    } else {
        let listed: Vec<_> = recommended.iter().chain(&others).cloned().collect();
        open_with_section(
            &list,
            tr("Recommended"),
            &recommended,
            &path,
            &dialog,
            default_id.as_deref(),
            &filter_sections,
        );
        open_with_section(
            &list,
            tr("Other applications"),
            &others,
            &path,
            &dialog,
            default_id.as_deref(),
            &filter_sections,
        );
        // Applications that did not register for this type can usually still
        // open it, like a code editor for a folder.
        let more = gtk::Button::with_label(tr("Show all applications"));
        more.add_css_class("flat");
        more.add_css_class("open-with-more");
        more.set_halign(gtk::Align::Start);
        more.connect_clicked(glib::clone!(
            #[weak]
            list,
            #[weak]
            dialog,
            #[weak]
            search,
            #[strong]
            path,
            #[strong]
            default_id,
            #[strong]
            filter_sections,
            #[strong]
            apply_filter,
            move |more| {
                list.remove(more);
                let all = more_applications(gio::AppInfo::all(), &listed);
                if all.is_empty() {
                    open_with_empty(&list, tr("No other applications are available."));
                } else if let Some(first) = open_with_section(
                    &list,
                    tr("All applications"),
                    &all,
                    &path,
                    &dialog,
                    default_id.as_deref(),
                    &filter_sections,
                ) {
                    apply_filter(&search.text());
                    if search.text().is_empty() {
                        first.grab_focus();
                    }
                }
            }
        ));
        list.append(&more);
    }
    list.append(&empty_filter);

    {
        let apply_filter = Rc::clone(&apply_filter);
        search.connect_search_changed(move |search| {
            apply_filter(&search.text());
        });
    }
    {
        let dialog = dialog.clone();
        search.connect_stop_search(move |search| {
            if search.text().is_empty() {
                dialog.close();
            } else {
                search.set_text("");
            }
        });
    }

    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&list)
        .build();
    root.append(&scrolled);
    view.set_content(Some(&root));
    dialog.present(Some(&window));
    search.grab_focus();
}

/// Applications that can open files or locations but did not register for
/// this type, by name. Those in `listed` are already offered.
pub(super) fn more_applications(
    all: Vec<gio::AppInfo>,
    listed: &[gio::AppInfo],
) -> Vec<gio::AppInfo> {
    let mut more: Vec<gio::AppInfo> = Vec::new();
    for app in all {
        if app.should_show()
            && (app.supports_files() || app.supports_uris())
            && !listed.iter().chain(&more).any(|other| other.equal(&app))
        {
            more.push(app);
        }
    }
    more.sort_by_cached_key(|app| app.display_name().to_lowercase());
    more
}

/// Appends a headed carded group of applications; returns its first row.
fn open_with_section(
    list: &gtk::Box,
    heading: &str,
    apps: &[gio::AppInfo],
    path: &VPath,
    dialog: &adw::Dialog,
    default_id: Option<&str>,
    filter_sections: &OpenWithSections,
) -> Option<gtk::Button> {
    if apps.is_empty() {
        return None;
    }
    let section = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let label = gtk::Label::new(Some(heading));
    label.set_xalign(0.0);
    label.add_css_class("dialog-eyebrow");
    label.add_css_class("open-with-section");
    section.append(&label);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("dialog-card-list");
    let mut indexed = Vec::with_capacity(apps.len());
    let mut first = None;
    for app in apps {
        let is_default = default_id.is_some() && app.id().as_deref() == default_id;
        let row = open_with_row(app, path, dialog, is_default);
        let haystack = format!(
            "{} {}",
            app.display_name().to_ascii_lowercase(),
            app.description()
                .map(|d| d.to_ascii_lowercase())
                .unwrap_or_default()
        );
        if first.is_none() {
            first = Some(row.clone());
        }
        card.append(&row);
        indexed.push((row, haystack));
    }
    section.append(&card);
    list.append(&section);
    filter_sections.borrow_mut().push((section, indexed));
    first
}

fn open_with_empty(list: &gtk::Box, message: &str) {
    let empty = gtk::Label::new(Some(message));
    empty.add_css_class("open-with-empty");
    list.append(&empty);
}

/// One launchable application in the Open With sheet.
fn open_with_row(
    app: &gio::AppInfo,
    path: &VPath,
    dialog: &adw::Dialog,
    is_default: bool,
) -> gtk::Button {
    let row = gtk::Button::new();
    row.add_css_class("flat");
    row.add_css_class("open-with-row");
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let icon = app.icon().map_or_else(
        || gtk::Image::from_icon_name("commander-app-window-symbolic"),
        |icon| gtk::Image::from_gicon(&icon),
    );
    icon.set_pixel_size(24);
    content.append(&icon);
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 1);
    labels.set_hexpand(true);
    let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let name = gtk::Label::new(Some(&app.display_name()));
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.add_css_class("open-with-name");
    title_row.append(&name);
    if is_default {
        let badge = gtk::Label::new(Some(tr("Default")));
        badge.add_css_class("dialog-pill");
        badge.add_css_class("dialog-pill-accent");
        badge.set_valign(gtk::Align::Center);
        title_row.append(&badge);
    }
    labels.append(&title_row);
    if let Some(description) = app.description() {
        let description = gtk::Label::new(Some(&description));
        description.set_xalign(0.0);
        description.set_ellipsize(gtk::pango::EllipsizeMode::End);
        description.add_css_class("open-with-description");
        labels.append(&description);
    }
    content.append(&labels);
    row.set_child(Some(&content));
    let app = app.clone();
    let file = gio::File::for_path(path.as_path());
    row.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            if let Err(error) =
                app.launch(std::slice::from_ref(&file), None::<&gio::AppLaunchContext>)
            {
                tracing::warn!(%error, "could not launch application");
                notifications::error(&tr!(
                    "Could not open with {name}: {error}",
                    name = app.display_name(),
                    error
                ));
            }
            dialog.close();
        }
    ));
    row
}

pub(super) fn reveal_in_file_manager(path: VPath) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path.as_path())));
    launcher.open_containing_folder(Some(&window), None::<&gio::Cancellable>, |_| {});
}

fn conflict_side_card(
    eyebrow: &str,
    path: &VPath,
    size: u64,
    kind: EntryKind,
    modified: Option<dualpane_core::Timestamp>,
    badge: Option<(&str, &str)>,
) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.add_css_class("dialog-card");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::new(Some(eyebrow));
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.add_css_class("dialog-eyebrow");
    title.set_margin_top(0);
    header.append(&title);
    if let Some((text, pill_class)) = badge {
        let pill = gtk::Label::new(Some(text));
        pill.add_css_class("dialog-pill");
        pill.add_css_class(pill_class);
        header.append(&pill);
    }
    card.append(&header);

    let parent = path
        .parent()
        .map_or_else(|| path.to_string(), |p| p.to_string());
    let location = gtk::Label::new(Some(&parent));
    location.set_xalign(0.0);
    location.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    location.set_tooltip_text(Some(&path.to_string()));
    location.add_css_class("compare-endpoint-path");
    card.append(&location);

    let modified_text = modified.map_or_else(
        || tr("Modified unknown").to_owned(),
        |value| format_moment(value.seconds),
    );
    for fact in [format_size(size, kind), modified_text] {
        let fact = gtk::Label::new(Some(&fact));
        fact.set_xalign(0.0);
        fact.set_ellipsize(gtk::pango::EllipsizeMode::End);
        fact.add_css_class("dialog-hint");
        card.append(&fact);
    }
    card
}

pub(super) fn show_conflict_dialog(
    pane: PaneId,
    job_id: JobId,
    conflict_id: ConflictId,
    conflict: &Conflict,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let name = conflict.destination.file_name().map_or_else(
        || tr("item").to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let folder = conflict.destination.parent().map_or_else(
        || tr("The destination folder").to_owned(),
        |parent| quoted_name(&parent),
    );
    let dialog = AlertSheet::new(
        Some(&tr!("“{name}” already exists", name)),
        Some(&tr!(
            "{folder} already has an item with this name. Choose which one to keep.",
            folder
        )),
    );
    dialog.add_menu_response("newer", tr("Replace if Newer"));
    // Comparing contents answers for this one file, whatever the checkbox says.
    dialog.add_menu_response("compare", tr("Replace if Contents Differ (This File Only)"));
    dialog.add_response("skip", tr("Skip"));
    dialog.add_response("replace", tr("Replace"));
    dialog.add_response("keep", tr("Keep Both"));
    dialog.set_close_response("skip");
    dialog.set_default_response(Some("keep"));
    dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);

    let extra = gtk::Box::new(gtk::Orientation::Vertical, 12);
    // Side by side, so size and date can be compared at a glance.
    let sides = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    sides.set_homogeneous(true);
    let src_newer = match (
        conflict.source_metadata.modified,
        conflict.destination_metadata.modified,
    ) {
        (Some(s), Some(d)) if s.seconds > d.seconds => Some((tr("Newer"), "dialog-pill-accent")),
        _ => None,
    };
    let dst_newer = match (
        conflict.source_metadata.modified,
        conflict.destination_metadata.modified,
    ) {
        (Some(s), Some(d)) if d.seconds > s.seconds => Some((tr("Newer"), "dialog-pill-accent")),
        _ => None,
    };
    sides.append(&conflict_side_card(
        tr("New item"),
        &conflict.source,
        conflict.source_metadata.size,
        conflict.source_metadata.kind,
        conflict.source_metadata.modified,
        src_newer,
    ));
    sides.append(&conflict_side_card(
        tr("Already there"),
        &conflict.destination,
        conflict.destination_metadata.size,
        conflict.destination_metadata.kind,
        conflict.destination_metadata.modified,
        dst_newer,
    ));

    extra.append(&sides);

    let apply_to_all = gtk::CheckButton::with_label(tr("Do the same for all remaining conflicts"));
    extra.append(&apply_to_all);
    dialog.set_extra_child(Some(&extra));

    let input = sender.input_sender().clone();
    let checksum_source = conflict.source.clone();
    let checksum_destination = conflict.destination.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "compare" {
            let _ = input.send(AppMsg::CompareConflictChecksum {
                pane,
                job_id,
                conflict_id,
                source: checksum_source.clone(),
                destination: checksum_destination.clone(),
            });
            return;
        }
        let choice = match response {
            "replace" => ConflictChoice::Replace,
            "newer" => ConflictChoice::ReplaceIfNewer,
            "keep" => ConflictChoice::KeepBoth,
            _ => ConflictChoice::Skip,
        };
        let _ = input.send(AppMsg::ResolveConflict {
            job_id,
            conflict_id,
            choice,
            apply_to_all: apply_to_all.is_active(),
        });
    });
    dialog.present(Some(&window));
}

/// What the permissions dialog shows before anything is changed.
#[derive(Clone, Debug)]
pub(crate) struct CurrentPermissions {
    mode: u32,
    directory: bool,
    /// Owner and group names, where the storage has owners.
    accounts: Option<(String, String)>,
}

impl CurrentPermissions {
    pub(super) fn read(path: &VPath, metadata: &dualpane_core::Metadata) -> Result<Self, String> {
        use crate::features::accounts::Accounts;
        let mode = metadata
            .mode
            .ok_or_else(|| tr("Permissions are unavailable").to_owned())?;
        Ok(Self {
            mode,
            directory: metadata.kind == EntryKind::Directory,
            accounts: match (metadata.owner, metadata.group) {
                // Servers map their accounts to local numbers, if at all.
                (Some(owner), Some(group)) if !crate::gvfs_fs::under_gvfs(path) => {
                    Some((Accounts::Users.name(owner), Accounts::Groups.name(group)))
                }
                _ => None,
            },
        })
    }
}

pub(super) fn show_permissions_dialog(
    path: VPath,
    current: CurrentPermissions,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let CurrentPermissions {
        mode: initial_mode,
        directory: is_dir,
        accounts,
    } = current;
    let dialog = AlertSheet::new(
        Some(tr("Permissions")),
        Some(&if is_dir {
            tr!(
                "Choose who can read, change or open {name}.",
                name = quoted_name(&path)
            )
        } else {
            tr!(
                "Choose who can read, change or run {name}.",
                name = quoted_name(&path)
            )
        }),
    );
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("apply", tr("Apply"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("apply"));
    dialog.set_response_appearance("apply", adw::ResponseAppearance::Suggested);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let matrix_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    matrix_card.add_css_class("dialog-card");

    let grid = gtk::Grid::new();
    grid.set_row_spacing(6);
    grid.set_column_spacing(18);
    let col_names = [tr("Read"), tr("Write"), tr("Execute")];
    for (column, label) in col_names.iter().enumerate() {
        let heading = gtk::Label::new(Some(label));
        heading.add_css_class("permissions-heading");
        heading.set_halign(gtk::Align::Center);
        grid.attach(&heading, i32::try_from(column + 1).unwrap_or(0), 0, 1, 1);
    }
    let specs = [
        (tr("Owner"), [0o400, 0o200, 0o100]),
        (tr("Group"), [0o040, 0o020, 0o010]),
        (tr("Others"), [0o004, 0o002, 0o001]),
    ];
    let mut toggles = Vec::new();
    for (row, (row_name, bits)) in specs.iter().enumerate() {
        let label = gtk::Label::new(Some(row_name));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        grid.attach(&label, 0, i32::try_from(row + 1).unwrap_or(0), 1, 1);
        for (column, bit) in bits.iter().enumerate() {
            let toggle = gtk::CheckButton::new();
            toggle.set_active(initial_mode & bit != 0);
            toggle.set_halign(gtk::Align::Center);
            let a11y = format!("{row_name} {}", col_names[column]);
            toggle.update_property(&[gtk::accessible::Property::Label(&a11y)]);
            grid.attach(
                &toggle,
                i32::try_from(column + 1).unwrap_or(0),
                i32::try_from(row + 1).unwrap_or(0),
                1,
                1,
            );
            toggles.push((*bit, toggle));
        }
    }
    matrix_card.append(&grid);

    let special = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let mut special_toggles = Vec::new();
    for (label, bit, tip) in [
        (
            "setuid",
            0o4000,
            tr("Execute with the file owner’s privileges (4000)"),
        ),
        (
            "setgid",
            0o2000,
            tr("Execute with the file group’s privileges or inherit group on folders (2000)"),
        ),
        (
            "sticky",
            0o1000,
            tr("Restrict deleting files in a shared folder to their owner (1000)"),
        ),
    ] {
        let toggle = gtk::CheckButton::with_label(label);
        toggle.set_active(initial_mode & bit != 0);
        toggle.set_tooltip_text(Some(tip));
        special.append(&toggle);
        special_toggles.push((bit, toggle));
    }
    toggles.extend(special_toggles);
    matrix_card.append(&special);
    content.append(&matrix_card);

    let octal_card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    octal_card.add_css_class("dialog-card");
    let octal_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let octal_label = gtk::Label::new(Some(tr("Octal")));
    let octal = gtk::Entry::new();
    octal.set_width_chars(6);
    octal.set_text(&format!("{:04o}", initial_mode & 0o7777));
    octal.set_activates_default(true);
    octal.add_css_class("monospace");
    octal_label.set_mnemonic_widget(Some(&octal));
    octal.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        octal_label.upcast_ref()
    ])]);
    let preview = gtk::Label::new(Some(&format_mode(initial_mode)));
    preview.set_hexpand(true);
    preview.set_xalign(0.0);
    preview.add_css_class("monospace");
    octal_row.append(&octal_label);
    octal_row.append(&octal);
    octal_row.append(&preview);
    octal_card.append(&octal_row);

    let presets = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let presets_label = gtk::Label::new(Some(tr("Presets")));
    presets_label.add_css_class("dialog-hint");
    presets.append(&presets_label);
    for (code, tip) in [
        ("0644", tr("Readable by everyone, writable by owner")),
        ("0755", tr("Executable / standard folder permissions")),
        ("0600", tr("Private file (owner read/write only)")),
        ("0700", tr("Private executable or folder (owner only)")),
    ] {
        let chip = gtk::Button::with_label(code);
        chip.add_css_class("flat");
        chip.add_css_class("dialog-preset-chip");
        chip.set_tooltip_text(Some(tip));
        let octal = octal.clone();
        chip.connect_clicked(move |_| {
            octal.set_text(code);
        });
        presets.append(&chip);
    }
    octal_card.append(&presets);

    let octal_error = gtk::Label::new(Some(tr("Enter an octal value between 0000 and 7777.")));
    octal_error.set_xalign(0.0);
    octal_error.add_css_class("error");
    octal_error.set_visible(false);
    octal_card.append(&octal_error);
    content.append(&octal_card);

    // `None` until the user types something, so that applying a mode to a whole
    // folder never changes who owns its contents.
    let owner = Rc::new(RefCell::new(None::<String>));
    let group = Rc::new(RefCell::new(None::<String>));
    if let Some((owner_name, group_name)) = accounts {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.add_css_class("dialog-card");
        let fields = gtk::Grid::new();
        fields.set_row_spacing(6);
        fields.set_column_spacing(10);
        for (row, (title, name, value)) in [
            (tr("Owner"), owner_name, &owner),
            (tr("Group"), group_name, &group),
        ]
        .into_iter()
        .enumerate()
        {
            let row = i32::try_from(row).unwrap_or(0);
            let label = gtk::Label::new(Some(title));
            label.set_xalign(0.0);
            let entry = gtk::Entry::new();
            entry.set_text(&name);
            entry.set_hexpand(true);
            entry.set_activates_default(true);
            entry.set_widget_name(&format!("permissions-{}", title.to_lowercase()));
            entry.set_tooltip_text(Some(tr("A name or number")));
            label.set_mnemonic_widget(Some(&entry));
            entry.update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
            let value = Rc::clone(value);
            entry.connect_changed(move |entry| {
                *value.borrow_mut() = Some(entry.text().trim().to_owned());
            });
            fields.attach(&label, 0, row, 1, 1);
            fields.attach(&entry, 1, row, 1, 1);
        }
        card.append(&fields);
        let hint = gtk::Label::new(Some(tr(
            "Changing the owner needs administrator permission.",
        )));
        hint.set_xalign(0.0);
        hint.set_wrap(true);
        hint.add_css_class("dialog-hint");
        card.append(&hint);
        content.append(&card);
    }

    let recursive = gtk::CheckButton::with_label(tr("Apply recursively to folder contents"));
    recursive.set_visible(is_dir);
    content.append(&recursive);
    dialog.set_extra_child(Some(&content));

    let mode = Rc::new(Cell::new(initial_mode & 0o7777));
    let updating = Rc::new(Cell::new(false));
    let toggles = Rc::new(toggles);
    for (_, toggle) in toggles.iter() {
        let toggles = Rc::clone(&toggles);
        let mode = Rc::clone(&mode);
        let updating = Rc::clone(&updating);
        let octal = octal.clone();
        let preview = preview.clone();
        let octal_error = octal_error.clone();
        let dialog = dialog.clone();
        toggle.connect_toggled(move |_| {
            if updating.get() {
                return;
            }
            let next = toggles.iter().fold(0_u32, |value, (bit, toggle)| {
                if toggle.is_active() {
                    value | bit
                } else {
                    value
                }
            });
            mode.set(next);
            updating.set(true);
            octal.set_text(&format!("{next:04o}"));
            octal.remove_css_class("error");
            updating.set(false);
            octal_error.set_visible(false);
            dialog.set_response_enabled("apply", true);
            preview.set_label(&format_mode(next));
        });
    }
    {
        let toggles = Rc::clone(&toggles);
        let mode = Rc::clone(&mode);
        let updating = Rc::clone(&updating);
        let preview = preview.clone();
        let octal_error = octal_error.clone();
        let dialog = dialog.clone();
        octal.connect_changed(move |entry| {
            if updating.get() {
                return;
            }
            let trimmed = entry.text();
            let parsed = u32::from_str_radix(trimmed.trim(), 8).ok();
            let Some(next) = parsed.filter(|&v| v <= 0o7777) else {
                entry.add_css_class("error");
                octal_error.set_visible(true);
                dialog.set_response_enabled("apply", false);
                return;
            };
            entry.remove_css_class("error");
            octal_error.set_visible(false);
            dialog.set_response_enabled("apply", true);
            mode.set(next);
            preview.set_label(&format_mode(next));
            updating.set(true);
            for (bit, toggle) in toggles.iter() {
                toggle.set_active(next & bit != 0);
            }
            updating.set(false);
        });
    }
    let input = sender.input_sender().clone();
    dialog.connect_response(Some("apply"), move |_, _| {
        let (owner, group) = (owner.borrow().clone(), group.borrow().clone());
        // Someone who only gives a folder to another user keeps its modes.
        let untouched = mode.get() == initial_mode & 0o7777;
        let mode = (!untouched || (owner.is_none() && group.is_none())).then(|| mode.get());
        let _ = input.send(AppMsg::ApplyPermissions(fileops::PermissionChange {
            path: path.clone(),
            mode,
            owner,
            group,
            recursive: is_dir && recursive.is_active(),
        }));
    });
    dialog.present(Some(&window));
}

fn checksum_card(path: Option<&VPath>, hash: &str) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.add_css_class("dialog-card");
    if let Some(path) = path {
        let name = gtk::Label::new(Some(&path.to_string()));
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_tooltip_text(Some(&path.to_string()));
        name.add_css_class("compare-endpoint-path");
        card.append(&name);
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let value = gtk::Label::new(Some(hash));
    value.set_xalign(0.0);
    value.set_hexpand(true);
    value.set_wrap(true);
    value.set_wrap_mode(gtk::pango::WrapMode::Char);
    value.set_selectable(true);
    value.add_css_class("monospace");
    let copy = gtk::Button::with_label(tr("Copy"));
    copy.add_css_class("flat");
    copy.add_css_class("dialog-preset-chip");
    copy.set_valign(gtk::Align::Start);
    copy.set_tooltip_text(Some(tr("Copy SHA-256 hash to clipboard")));
    let hash_owned = hash.to_owned();
    copy.connect_clicked(move |button| {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(&hash_owned);
            button.set_label(tr("Copied"));
            let weak = button.downgrade();
            glib::timeout_add_local_once(std::time::Duration::from_millis(1400), move || {
                if let Some(button) = weak.upgrade() {
                    button.set_label(tr("Copy"));
                }
            });
        }
    });
    row.append(&value);
    row.append(&copy);
    card.append(&row);
    card
}

pub(super) fn show_checksum_result(path: &VPath, result: Result<String, String>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = match result {
        Ok(checksum) => {
            let dialog = AlertSheet::new(Some(tr("SHA-256 Checksum")), Some(&format!("{path}")));
            dialog.set_extra_child(Some(&checksum_card(None, &checksum)));
            dialog
        }
        Err(error) => {
            notifications::error(&tr!("Checksum failed: {error}", error));
            return;
        }
    };
    dialog.add_response("close", tr("Close"));
    dialog.set_close_response("close");
    dialog.set_default_response(Some("close"));
    dialog.present(Some(&window));
}

pub(super) fn show_checksum_comparison(
    left: &VPath,
    right: &VPath,
    result: Result<(String, String), String>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = match result {
        Ok((left_hash, right_hash)) => {
            let matches = left_hash == right_hash;
            let dialog = AlertSheet::new(
                Some(if matches {
                    tr("Checksums Match")
                } else {
                    tr("Checksums Differ")
                }),
                Some(if matches {
                    tr("The two files are byte-for-byte identical.")
                } else {
                    tr("The files have different SHA-256 fingerprints.")
                }),
            );
            let values = gtk::Box::new(gtk::Orientation::Vertical, 8);
            let status_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let pill = gtk::Label::new(Some(if matches {
                tr("SHA-256 Match")
            } else {
                tr("SHA-256 Mismatch")
            }));
            pill.add_css_class("dialog-pill");
            pill.add_css_class(if matches {
                "dialog-pill-match"
            } else {
                "dialog-pill-differ"
            });
            status_row.append(&pill);
            values.append(&status_row);
            values.append(&checksum_card(Some(left), &left_hash));
            values.append(&checksum_card(Some(right), &right_hash));
            dialog.set_extra_child(Some(&values));
            dialog
        }
        Err(error) => {
            notifications::error(&tr!("Checksum comparison failed: {error}", error));
            return;
        }
    };
    dialog.add_response("close", tr("Close"));
    dialog.set_close_response("close");
    dialog.set_default_response(Some("close"));
    dialog.present(Some(&window));
}

pub(super) fn build_item_list_card(items: &[String], max_shown: usize) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.add_css_class("dialog-card");
    for item in items.iter().take(max_shown) {
        let label = gtk::Label::new(Some(item));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_tooltip_text(Some(item));
        label.add_css_class("compare-endpoint-path");
        card.append(&label);
    }
    if items.len() > max_shown {
        let remaining = items.len() - max_shown;
        let more = gtk::Label::new(Some(&tr_n!(
            count = remaining,
            "…and {count} more item",
            "…and {count} more items"
        )));
        more.set_xalign(0.0);
        more.add_css_class("dialog-hint");
        card.append(&more);
    }
    card
}

pub(super) fn build_permanent_delete_sheet(
    sources: &[VPath],
    trash_unavailable: bool,
) -> AlertSheet {
    let heading = match sources {
        [only] => tr!("Delete {name} permanently?", name = quoted_name(only)),
        _ => tr_n!(
            count = sources.len(),
            "Delete {count} item permanently?",
            "Delete {count} items permanently?"
        ),
    };
    let body = if trash_unavailable {
        tr("Trash isn’t available here, so you can’t undo this.")
    } else {
        tr("This skips Trash, so you can’t undo it.")
    };
    let dialog = AlertSheet::new(Some(&heading), Some(body));
    let extra = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let items: Vec<String> = sources.iter().map(ToString::to_string).collect();
    if !items.is_empty() {
        extra.append(&build_item_list_card(&items, 6));
    }
    dialog.set_extra_child(Some(&extra));
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("delete", tr("Delete"));
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog
}

pub(super) fn show_permanent_delete_dialog(
    pane: PaneId,
    sources: Vec<VPath>,
    trash_unavailable: bool,
    input: relm4::Sender<AppMsg>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = build_permanent_delete_sheet(&sources, trash_unavailable);
    dialog.connect_response(Some("delete"), move |_, _| {
        let _ = input.send(AppMsg::DeletePermanentConfirmed {
            pane,
            sources: sources.clone(),
        });
    });
    dialog.present(Some(&window));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt as _;

    #[test]
    fn link_targets_keep_names_that_are_not_valid_utf8() {
        let shown = std::path::Path::new(OsStr::from_bytes(b"../M\xfcnchen/Caf\xe9.txt"));
        assert_eq!(
            typed_target(&shown.to_string_lossy(), shown).as_path(),
            shown
        );
        // Changing one folder does not damage the others.
        assert_eq!(
            typed_target("/photos/Caf\u{fffd}.txt", shown)
                .as_path()
                .as_os_str()
                .as_bytes(),
            b"/photos/Caf\xe9.txt"
        );
        assert_eq!(
            typed_target("Straße/a.txt", shown).as_path(),
            std::path::Path::new("Straße/a.txt")
        );
    }

    #[test]
    fn every_shortcut_belongs_to_a_listed_category() {
        for command in COMMANDS {
            assert!(SHORTCUT_CATEGORIES.contains(&shortcut_category(command.id)));
        }
    }

    #[test]
    fn rename_selection_preserves_extensions_and_special_names() {
        assert_eq!(rename_selection_end("report.pdf", false), 6);
        assert_eq!(rename_selection_end("über.txt", false), 4);
        assert_eq!(rename_selection_end("backup.tar.gz", false), 6);
        assert_eq!(rename_selection_end(".config.toml", false), 7);
        assert_eq!(rename_selection_end(".gitignore", false), -1);
        assert_eq!(rename_selection_end("Makefile", false), -1);
        assert_eq!(rename_selection_end("v1.2.3", true), -1);
    }
}
