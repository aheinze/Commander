//! Modal dialogs. Every dialog reports its outcome back through [`AppMsg`].

use super::*;

#[path = "custom_tools.rs"]
mod custom_tools;

pub(super) fn show_new_directory_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("New Folder"),
        Some("Create a folder in the active pane."),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("create", "Create");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("create"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
    let entry = gtk::Entry::new();
    entry.set_text("Untitled Folder");
    entry.set_activates_default(true);
    entry.select_region(0, -1);
    dialog.set_extra_child(Some(&entry));
    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let _ = input.send(AppMsg::CreateDirectory(response_entry.text().to_string()));
    });
    dialog.present(Some(&window));
    entry.grab_focus();
    entry.select_region(0, -1);
}

pub(super) fn show_save_workspace_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("Save Current Workspace"),
        Some(
            "Store pane tabs, view settings, panel layout, sidebar, and inspector state as a reusable workspace. Saving an existing name updates it.",
        ),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("save", "Save");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("save"));
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    let name = gtk::Entry::new();
    name.set_text("Workspace");
    name.set_activates_default(true);
    dialog.set_extra_child(Some(&name));
    let input = sender.input_sender().clone();
    let response_name = name.clone();
    dialog.connect_response(Some("save"), move |_, _| {
        let _ = input.send(AppMsg::SaveWorkspace(response_name.text().to_string()));
    });
    dialog.present(Some(&window));
    name.grab_focus();
    name.select_region(0, -1);
}

pub(super) fn show_update_workspace_dialog(index: usize, name: &str, input: relm4::Sender<AppMsg>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("Update Workspace?"),
        Some(&format!(
            "Replace the saved “{name}” setup with the current pane tabs and layout?"
        )),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("update", "Update");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("update"));
    dialog.set_response_appearance("update", adw::ResponseAppearance::Suggested);
    dialog.connect_response(Some("update"), move |_, _| {
        let _ = input.send(AppMsg::UpdateWorkspace(index));
    });
    dialog.present(Some(&window));
}

pub(super) fn show_rename_workspace_dialog(index: usize, name: &str, input: relm4::Sender<AppMsg>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("Rename Workspace"),
        Some("Choose a unique name for this saved setup."),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("rename", "Rename");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("rename"));
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    let entry = gtk::Entry::new();
    entry.set_text(name);
    entry.set_activates_default(true);
    dialog.set_extra_child(Some(&entry));
    let response_entry = entry.clone();
    dialog.connect_response(Some("rename"), move |_, _| {
        let _ = input.send(AppMsg::RenameWorkspace {
            index,
            name: response_entry.text().to_string(),
        });
    });
    dialog.present(Some(&window));
    entry.grab_focus();
    entry.select_region(0, -1);
}

pub(super) fn show_delete_workspace_dialog(index: usize, name: &str, input: relm4::Sender<AppMsg>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("Delete Workspace?"),
        Some(&format!(
            "Remove “{name}”? Your files and folders will not be changed."
        )),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("delete", "Delete");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.connect_response(Some("delete"), move |_, _| {
        let _ = input.send(AppMsg::RemoveWorkspace(index));
    });
    dialog.present(Some(&window));
}

pub(super) fn show_new_favorite_group_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("New Favorite Group"),
        Some("Create a named section in the Favorites sidebar."),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("create", "Create");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("create"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
    let name = gtk::Entry::new();
    name.set_placeholder_text(Some("Projects"));
    name.set_activates_default(true);
    dialog.set_extra_child(Some(&name));
    let input = sender.input_sender().clone();
    let response_name = name.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let _ = input.send(AppMsg::CreateFavoriteGroup(
            response_name.text().to_string(),
        ));
    });
    dialog.present(Some(&window));
    name.grab_focus();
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
        Some("Rename Favorite"),
        Some("Change this shortcut’s label. The folder name stays the same."),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("rename", "Rename");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("rename"));
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let entry = gtk::Entry::new();
    entry.update_property(&[gtk::accessible::Property::Label("Favorite name")]);
    entry.set_text(name);
    entry.set_activates_default(true);
    content.append(&entry);
    let hint = gtk::Label::new(Some("Leave blank to use the folder name."));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("alert-body");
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
    dialog.present(Some(&window));
    entry.grab_focus();
    entry.select_region(0, -1);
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

pub(super) fn show_shortcut_reference(keymap: &Keymap) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) = utility_dialog("Keyboard Shortcuts", 540, 620, "shortcuts-dialog");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let search_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    search_bar.add_css_class("dialog-search-bar");
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Filter shortcuts…"));
    search.set_hexpand(true);
    search.add_css_class("dialog-search");
    search_bar.append(&search);
    root.append(&search_bar);
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rows.add_css_class("shortcut-list");
    let mut searchable_rows = Vec::new();
    for definition in COMMANDS.iter().filter(|definition| definition.available) {
        let binding_text = keymap.binding_label(definition.id);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("shortcut-row");
        let label = gtk::Label::new(Some(definition.label));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        row.append(&label);
        if binding_text.is_empty() {
            let unbound = gtk::Label::new(Some("Not bound"));
            unbound.add_css_class("shortcut-unbound");
            row.append(&unbound);
        } else {
            row.append(&super::widgets::binding_keycaps(&binding_text));
        }
        rows.append(&row);
        searchable_rows.push((row, definition.label.to_ascii_lowercase(), binding_text));
    }
    search.connect_search_changed(move |search| {
        let query = search.text().to_ascii_lowercase();
        for (row, label, binding) in &searchable_rows {
            row.set_visible(
                query.is_empty()
                    || label.contains(&query)
                    || binding.to_ascii_lowercase().contains(&query),
            );
        }
    });
    {
        let dialog = dialog.clone();
        search.connect_stop_search(move |_| {
            dialog.close();
        });
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&rows)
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
        .content_width(width)
        .presentation_mode(adw::DialogPresentationMode::Floating)
        .build();
    if height > 0 {
        dialog.set_content_height(height);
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
    let dialog = AlertSheet::new(Some("New File"), Some("Create a file in the active pane."));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("create", "Create");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("create"));
    dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
    let entry = gtk::Entry::new();
    entry.set_text("untitled.txt");
    entry.set_activates_default(true);
    dialog.set_extra_child(Some(&entry));
    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    dialog.connect_response(Some("create"), move |_, _| {
        let _ = input.send(AppMsg::CreateFile(response_entry.text().to_string()));
    });
    dialog.present(Some(&window));
    entry.grab_focus();
    entry.select_region(0, -1);
}

pub(super) fn show_create_archive_dialog(input: relm4::Sender<AppMsg>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) = utility_dialog("Create Archive", 460, 0, "create-archive-dialog");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.add_css_class("dialog-body");
    let description = gtk::Label::new(Some("Create an archive beside the selected items."));
    description.set_xalign(0.0);
    content.append(&description);
    let name = gtk::Entry::new();
    name.set_text("Archive");
    name.set_activates_default(true);
    let format = gtk::DropDown::from_strings(&["ZIP", "7Z", "TAR", "TAR.GZ"]);
    content.append(&form_row("Name", &name));
    content.append(&form_row("Format", &format));
    let protect = gtk::CheckButton::with_label("Protect with a password");
    content.append(&protect);
    let password = gtk::PasswordEntry::new();
    password.set_show_peek_icon(true);
    password.set_activates_default(true);
    let confirm = gtk::PasswordEntry::new();
    confirm.set_show_peek_icon(true);
    confirm.set_activates_default(true);
    let password_row = form_row("Password", &password);
    let confirm_row = form_row("Confirm", &confirm);
    content.append(&password_row);
    content.append(&confirm_row);
    let help = gtk::Label::new(None);
    help.set_xalign(0.0);
    help.set_wrap(true);
    help.add_css_class("dialog-hint");
    content.append(&help);
    let validation = gtk::Label::new(None);
    validation.set_xalign(0.0);
    validation.set_wrap(true);
    validation.add_css_class("error");
    content.append(&validation);
    root.append(&content);
    let actions = dialog_actions();
    let cancel = gtk::Button::with_label("Cancel");
    cancel.add_css_class("dialog-button");
    let create = gtk::Button::with_label("Create");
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
                0 => "AES-256 protects file contents. ZIP file names remain visible.",
                1 => "AES-256 protects file contents and hides file names.",
                _ => "This format does not support passwords. Choose ZIP or 7Z for encryption.",
            });
            let mismatch =
                protected && !confirm.text().is_empty() && password.text() != confirm.text();
            validation.set_label("Passwords do not match.");
            validation.set_visible(mismatch);
            create.set_sensitive(
                valid_file_name(name.text().trim())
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
    protect.connect_toggled(move |_| changed());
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
    dialog.present(Some(&window));
    name.grab_focus();
    name.select_region(0, -1);
}

pub(super) fn show_image_conversion_dialog(sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("Convert Image"),
        Some("Create a converted copy next to the source image."),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("convert", "Convert");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("convert"));
    dialog.set_response_appearance("convert", adw::ResponseAppearance::Suggested);
    let format = gtk::DropDown::from_strings(&["PNG", "JPEG", "WebP", "BMP"]);
    dialog.set_extra_child(Some(&format));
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
        Some("PDF Tools"),
        Some(&format!(
            "Process {selection_count} selected PDF(s) using native Rust PDF tools."
        )),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("run", "Run");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("run"));
    dialog.set_response_appearance("run", adw::ResponseAppearance::Suggested);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_size_request(500, -1);
    let tool = gtk::DropDown::from_strings(&[
        "Compress",
        "Merge",
        "Extract Pages",
        "Split into Pages",
        "Rotate Pages",
        "Unlock",
    ]);
    content.append(&form_row("Tool", &tool));
    let hint = gtk::Label::new(Some(
        "Compress rewrites and deduplicates PDF streams. Merge uses the current selection order.",
    ));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("dim-label");
    content.append(&hint);
    let range_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let range_label = gtk::Label::new(Some("Pages"));
    range_label.set_width_chars(10);
    range_label.set_xalign(0.0);
    let ranges = gtk::Entry::new();
    ranges.set_placeholder_text(Some("1-3,5 · blank means all for rotate"));
    ranges.set_hexpand(true);
    range_row.append(&range_label);
    range_row.append(&ranges);
    range_row.set_visible(false);
    content.append(&range_row);
    let rotation = gtk::DropDown::from_strings(&["90°", "180°", "270°"]);
    let rotation_row = form_row("Rotation", &rotation);
    rotation_row.set_visible(false);
    content.append(&rotation_row);
    let password = gtk::PasswordEntry::new();
    password.set_show_peek_icon(true);
    let password_row = form_row("Password", &password);
    password_row.set_visible(false);
    content.append(&password_row);
    let other_pane = gtk::CheckButton::with_label("Save output in the other pane");
    content.append(&other_pane);
    dialog.set_extra_child(Some(&content));
    {
        let range_row = range_row.clone();
        let rotation_row = rotation_row.clone();
        let password_row = password_row.clone();
        let hint = hint.clone();
        tool.connect_selected_notify(move |tool| {
            let selected = tool.selected();
            range_row.set_visible(matches!(selected, 2 | 4));
            rotation_row.set_visible(selected == 4);
            password_row.set_visible(selected == 5);
            hint.set_label(match selected {
                0 => "Rewrite and compress PDF object streams.",
                1 => "Combine selected PDFs in their current selection order.",
                2 => "Save a page range such as 1-3,5 as a new PDF.",
                3 => "Create one PDF for every page.",
                4 => "Rotate all pages, or only the entered page range.",
                5 => "Remove encryption using a known password.",
                _ => "PDF tools",
            });
        });
    }
    let input = sender.input_sender().clone();
    dialog.connect_response(Some("run"), move |_, _| {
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
            password: password.text().to_string(),
        };
        let _ = input.send(AppMsg::RunPdfTool {
            options,
            other_pane: other_pane.is_active(),
        });
    });
    dialog.present(Some(&window));
}

pub(super) fn show_rename_dialog(source: VPath, sender: &ComponentSender<AppModel>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(Some("Rename"), Some("Enter a new name for this item."));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("rename", "Rename");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("rename"));
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    let entry = gtk::Entry::new();
    entry.set_text(
        &source
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
    );
    entry.set_activates_default(true);
    dialog.set_extra_child(Some(&entry));
    let input = sender.input_sender().clone();
    let response_entry = entry.clone();
    dialog.connect_response(Some("rename"), move |_, _| {
        let _ = input.send(AppMsg::RenamePath(
            source.clone(),
            response_entry.text().to_string(),
        ));
    });
    dialog.present(Some(&window));
    entry.grab_focus();
    entry.select_region(0, -1);
}

pub(super) fn show_batch_rename_dialog(sources: Vec<VPath>, sender: &ComponentSender<AppModel>) {
    batch_rename_view::show(sources, sender);
}

pub(super) fn form_row(label: &str, child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let label = gtk::Label::new(Some(label));
    label.set_width_chars(10);
    label.set_xalign(0.0);
    child.set_hexpand(true);
    row.append(&label);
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

pub(super) fn show_open_with_dialog(path: VPath, kind: EntryKind) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let content_type = open_with_content_type(&path, kind);
    let recommended = gio::AppInfo::recommended_for_type(&content_type);
    let recommended_ids: Vec<_> = recommended.iter().map(gio::AppInfo::id).collect();
    let others: Vec<_> = gio::AppInfo::all_for_type(&content_type)
        .into_iter()
        .filter(|app| !recommended_ids.contains(&app.id()))
        .collect();
    let file_name = path.file_name().map_or_else(
        || "this item".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let (dialog, view) = utility_dialog("Open With", 420, 520, "open-with-dialog");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let intro = gtk::Label::new(Some(&format!(
        "{file_name} · {}",
        gio::content_type_get_description(&content_type)
    )));
    intro.set_xalign(0.0);
    intro.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    intro.add_css_class("dim-label");
    intro.add_css_class("open-with-intro");
    root.append(&intro);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 1);
    list.add_css_class("open-with-list");
    if recommended.is_empty() && others.is_empty() {
        let all = more_applications(gio::AppInfo::all(), &[]);
        if all.is_empty() {
            open_with_empty(&list, "No applications are available.");
        } else {
            open_with_section(&list, "All applications", &all, &path, &dialog);
        }
    } else {
        let listed: Vec<_> = recommended.iter().chain(&others).cloned().collect();
        open_with_section(&list, "Recommended", &recommended, &path, &dialog);
        open_with_section(&list, "Other applications", &others, &path, &dialog);
        // Applications that did not register for this type can usually still
        // open it, like a code editor for a folder.
        let more = gtk::Button::with_label("Show all applications");
        more.add_css_class("flat");
        more.add_css_class("open-with-more");
        more.set_halign(gtk::Align::Start);
        more.connect_clicked(glib::clone!(
            #[weak]
            list,
            #[weak]
            dialog,
            #[strong]
            path,
            move |more| {
                list.remove(more);
                let all = more_applications(gio::AppInfo::all(), &listed);
                if all.is_empty() {
                    open_with_empty(&list, "No other applications are available.");
                } else if let Some(first) =
                    open_with_section(&list, "All applications", &all, &path, &dialog)
                {
                    first.grab_focus();
                }
            }
        ));
        list.append(&more);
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

/// Appends a headed group of applications; returns its first row.
fn open_with_section(
    list: &gtk::Box,
    heading: &str,
    apps: &[gio::AppInfo],
    path: &VPath,
    dialog: &adw::Dialog,
) -> Option<gtk::Button> {
    if apps.is_empty() {
        return None;
    }
    let label = gtk::Label::new(Some(heading));
    label.set_xalign(0.0);
    label.add_css_class("dialog-eyebrow");
    label.add_css_class("open-with-section");
    list.append(&label);
    let rows: Vec<_> = apps
        .iter()
        .map(|app| open_with_row(app, path, dialog))
        .collect();
    for row in &rows {
        list.append(row);
    }
    rows.into_iter().next()
}

fn open_with_empty(list: &gtk::Box, message: &str) {
    let empty = gtk::Label::new(Some(message));
    empty.add_css_class("open-with-empty");
    list.append(&empty);
}

/// One launchable application in the Open With sheet.
fn open_with_row(app: &gio::AppInfo, path: &VPath, dialog: &adw::Dialog) -> gtk::Button {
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
    let name = gtk::Label::new(Some(&app.display_name()));
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.add_css_class("open-with-name");
    labels.append(&name);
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
    let source_modified = conflict.source_metadata.modified.map_or_else(
        || "unknown".to_owned(),
        |value| format_timestamp(value.seconds),
    );
    let destination_modified = conflict.destination_metadata.modified.map_or_else(
        || "unknown".to_owned(),
        |value| format_timestamp(value.seconds),
    );
    let body = format!(
        "A file named “{}” already exists.\n\nSource: {} · {}\nExisting: {} · {}",
        conflict.destination.file_name().map_or_else(
            || "item".to_owned(),
            |name| name.to_string_lossy().into_owned()
        ),
        format_size(conflict.source_metadata.size, conflict.source_metadata.kind),
        source_modified,
        format_size(
            conflict.destination_metadata.size,
            conflict.destination_metadata.kind,
        ),
        destination_modified,
    );
    let dialog = AlertSheet::new(Some("Resolve File Conflict"), Some(&body));
    dialog.add_response("skip", "Skip");
    dialog.add_response("newer", "Replace if Newer");
    dialog.add_response("compare", "Compare Checksums");
    dialog.add_response("keep", "Keep Both");
    dialog.add_response("replace", "Replace");
    dialog.set_close_response("skip");
    dialog.set_default_response(Some("keep"));
    dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);
    let apply_to_all = gtk::CheckButton::with_label("Apply this decision to all conflicts");
    dialog.set_extra_child(Some(&apply_to_all));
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

pub(super) fn show_permissions_dialog(
    path: VPath,
    initial_mode: u32,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("Permissions"),
        Some(&format!("Change Unix permissions for {path}")),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("apply", "Apply");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("apply"));
    dialog.set_response_appearance("apply", adw::ResponseAppearance::Suggested);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let grid = gtk::Grid::new();
    grid.set_row_spacing(6);
    grid.set_column_spacing(14);
    for (column, label) in ["Read", "Write", "Execute"].iter().enumerate() {
        let heading = gtk::Label::new(Some(label));
        heading.add_css_class("permissions-heading");
        grid.attach(&heading, i32::try_from(column + 1).unwrap_or(0), 0, 1, 1);
    }
    let specs = [
        ("Owner", [0o400, 0o200, 0o100]),
        ("Group", [0o040, 0o020, 0o010]),
        ("Others", [0o004, 0o002, 0o001]),
    ];
    let mut toggles = Vec::new();
    for (row, (label, bits)) in specs.iter().enumerate() {
        let label = gtk::Label::new(Some(label));
        label.set_xalign(0.0);
        grid.attach(&label, 0, i32::try_from(row + 1).unwrap_or(0), 1, 1);
        for (column, bit) in bits.iter().enumerate() {
            let toggle = gtk::CheckButton::new();
            toggle.set_active(initial_mode & bit != 0);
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
    content.append(&grid);
    let special = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let mut special_toggles = Vec::new();
    for (label, bit) in [("setuid", 0o4000), ("setgid", 0o2000), ("sticky", 0o1000)] {
        let toggle = gtk::CheckButton::with_label(label);
        toggle.set_active(initial_mode & bit != 0);
        special.append(&toggle);
        special_toggles.push((bit, toggle));
    }
    toggles.extend(special_toggles);
    content.append(&special);
    let octal_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let octal_label = gtk::Label::new(Some("Octal"));
    let octal = gtk::Entry::new();
    octal.set_width_chars(6);
    octal.set_text(&format!("{:04o}", initial_mode & 0o7777));
    let preview = gtk::Label::new(Some(&format_mode(initial_mode)));
    preview.set_hexpand(true);
    preview.set_xalign(0.0);
    preview.add_css_class("monospace");
    octal_row.append(&octal_label);
    octal_row.append(&octal);
    octal_row.append(&preview);
    content.append(&octal_row);
    let recursive = gtk::CheckButton::with_label("Apply recursively to folder contents");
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
            octal.set_text(&format!("{next:04o}"));
            preview.set_label(&format_mode(next));
        });
    }
    {
        let toggles = Rc::clone(&toggles);
        let mode = Rc::clone(&mode);
        let updating = Rc::clone(&updating);
        let preview = preview.clone();
        octal.connect_changed(move |entry| {
            let Ok(next) = u32::from_str_radix(entry.text().trim(), 8) else {
                entry.add_css_class("error");
                return;
            };
            if next > 0o7777 {
                entry.add_css_class("error");
                return;
            }
            entry.remove_css_class("error");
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
        let _ = input.send(AppMsg::ApplyPermissions {
            path: path.clone(),
            mode: mode.get(),
            recursive: recursive.is_active(),
        });
    });
    dialog.present(Some(&window));
}

pub(super) fn show_elevated_permissions_dialog(
    path: VPath,
    mode: u32,
    recursive: bool,
    error: &str,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = AlertSheet::new(
        Some("Administrator Permission Required"),
        Some(&format!(
            "The regular permission update was denied. Retry through the system authorization prompt?\n\n{error}"
        )),
    );
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("retry", "Retry as Administrator");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("retry"));
    dialog.set_response_appearance("retry", adw::ResponseAppearance::Suggested);
    let input = sender.input_sender().clone();
    dialog.connect_response(Some("retry"), move |_, _| {
        let _ = input.send(AppMsg::ApplyElevatedPermissions {
            path: path.clone(),
            mode,
            recursive,
        });
    });
    dialog.present(Some(&window));
}

pub(super) fn show_checksum_result(path: &VPath, result: Result<String, String>) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = match result {
        Ok(checksum) => {
            let dialog = AlertSheet::new(Some("SHA-256 Checksum"), Some(&format!("{}", path)));
            let value = gtk::Entry::new();
            value.set_text(&checksum);
            value.set_editable(false);
            value.set_hexpand(true);
            value.add_css_class("monospace");
            dialog.set_extra_child(Some(&value));
            dialog
        }
        Err(error) => {
            notifications::error(&format!("Checksum failed: {error}"));
            return;
        }
    };
    dialog.add_response("close", "Close");
    dialog.set_close_response("close");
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
                    "Checksums Match"
                } else {
                    "Checksums Differ"
                }),
                Some(if matches {
                    "The two files are byte-for-byte identical."
                } else {
                    "The files have different SHA-256 fingerprints."
                }),
            );
            let values = gtk::Box::new(gtk::Orientation::Vertical, 8);
            for (path, hash) in [(left, left_hash), (right, right_hash)] {
                let name = gtk::Label::new(Some(&path.to_string()));
                name.set_xalign(0.0);
                name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                let value = gtk::Entry::new();
                value.set_text(&hash);
                value.set_editable(false);
                value.add_css_class("monospace");
                values.append(&name);
                values.append(&value);
            }
            dialog.set_extra_child(Some(&values));
            dialog
        }
        Err(error) => {
            notifications::error(&format!("Checksum comparison failed: {error}"));
            return;
        }
    };
    dialog.add_response("close", "Close");
    dialog.set_close_response("close");
    dialog.present(Some(&window));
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
    let count = sources.len();
    let item = if count == 1 { "item" } else { "items" };
    let explanation = if trash_unavailable {
        "Trash is not available for one or more selected remote items.\n\n"
    } else {
        ""
    };
    let names = sources
        .iter()
        .take(5)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let body = format!(
        "{explanation}Permanently delete all {count} selected {item}? This action cannot be undone.\n\n{names}{}",
        if count > 5 { "\n…" } else { "" },
    );
    let dialog = AlertSheet::new(Some("Delete Permanently?"), Some(&body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("delete", "Delete");
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.connect_response(Some("delete"), move |_, _| {
        let _ = input.send(AppMsg::DeletePermanentConfirmed {
            pane,
            sources: sources.clone(),
        });
    });
    dialog.present(Some(&window));
}
