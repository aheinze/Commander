//! A list and focused editor for custom actions. Only saved actions reach the model.

use super::*;

#[cfg(test)]
#[path = "custom_tools/tests.rs"]
mod tests;

const TARGETS: [&str; 3] = [
    mark("Files and folders"),
    mark("Files only"),
    mark("Folders only"),
];
const PLACEHOLDERS: [(&str, &str, &str); 4] = [
    (
        mark("Selected item path"),
        "%path%",
        "/home/you/Documents/Report.pdf",
    ),
    (
        mark("All selected paths"),
        "%paths%",
        mark("One argument for each selected item"),
    ),
    (mark("Item name"), "%name%", "Report.pdf"),
    (mark("Parent folder"), "%parent%", "/home/you/Documents"),
];

fn count_label(tools: &[CustomToolSession]) -> String {
    let enabled = tools.iter().filter(|tool| tool.enabled).count();
    tr_n!(
        count = tools.len(),
        "{count} action · {enabled} enabled",
        "{count} actions · {enabled} enabled",
        enabled
    )
}

pub(super) fn show(
    parent: &gtk::Window,
    tools: Vec<CustomToolSession>,
    input: relm4::Sender<AppMsg>,
) {
    let (dialog, manager) = build(tools, input);
    dialog.present(Some(parent));
    if manager.tools.borrow().is_empty() {
        manager.add_empty.grab_focus();
    } else {
        manager.add.grab_focus();
    }
}

struct Field {
    root: gtk::Box,
    content: gtk::Box,
    entry: gtk::Entry,
    error: gtk::Label,
}

impl Field {
    fn new(title: &str, placeholder: &str) -> Self {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let entry = gtk::Entry::new();
        entry.set_hexpand(true);
        entry.set_width_chars(1);
        entry.set_placeholder_text(Some(placeholder));
        entry.update_property(&[gtk::accessible::Property::Label(title)]);
        let error = text("", "tool-field-error");
        error.set_visible(false);
        content.append(&entry);
        content.append(&error);
        let root = form_row(title, &content);
        root.add_css_class("tool-form-row");
        if let Some(label) = root.first_child() {
            label.set_valign(gtk::Align::Start);
            label.set_margin_top(8);
        }
        Self {
            root,
            content,
            entry,
            error,
        }
    }

    fn set_error(&self, error: Option<&str>) {
        if let Some(error) = error {
            self.error.set_label(error);
            self.error.set_visible(true);
            self.entry.add_css_class("error");
            self.entry.set_tooltip_text(Some(error));
        } else {
            self.error.set_label("");
            self.error.set_visible(false);
            self.entry.remove_css_class("error");
            self.entry.set_tooltip_text(None);
        }
    }
}

struct Manager {
    dialog: glib::WeakRef<adw::Dialog>,
    back: gtk::Button,
    stack: gtk::Stack,
    list: gtk::ListBox,
    empty: gtk::Box,
    toolbar: gtk::Box,
    count: gtk::Label,
    add: gtk::Button,
    add_empty: gtk::Button,
    done: gtk::Button,
    undo_notice: RefCell<Option<adw::Toast>>,
    tools: RefCell<Vec<CustomToolSession>>,
    removed: RefCell<Vec<(usize, CustomToolSession)>>,
    editing: Cell<Option<usize>>,
    original: RefCell<Option<CustomToolSession>>,
    attempted: Cell<bool>,
    loading: Cell<bool>,
    name: Field,
    command: Field,
    extensions: Field,
    target: gtk::DropDown,
    enabled: gtk::CheckButton,
    example: gtk::Label,
    execution: gtk::Label,
    save: gtk::Button,
    input: relm4::Sender<AppMsg>,
}

fn build(
    tools: Vec<CustomToolSession>,
    input: relm4::Sender<AppMsg>,
) -> (adw::Dialog, Rc<Manager>) {
    let dialog = adw::Dialog::builder()
        .title(tr("Context Menu Tools"))
        .content_width(600)
        .content_height(560)
        .presentation_mode(adw::DialogPresentationMode::Floating)
        .build();
    dialog.add_css_class("utility-dialog");
    dialog.add_css_class("tools-dialog");
    let view = adw::ToolbarView::new();
    let header = chrome::dialog_header(&dialog);
    let back = icon_button("commander-chevron-left-symbolic", tr("Back to actions"));
    back.add_css_class("flat");
    back.set_visible(false);
    header.pack_start(&back);
    view.add_top_bar(&header);
    dialog.set_child(Some(&notifications::wrap(&view)));

    let stack = gtk::Stack::new();
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(90);
    view.set_content(Some(&stack));

    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.add_css_class("dialog-body");
    body.set_vexpand(true);
    body.append(&text(
        tr("Manage the custom commands shown in the file context menu."),
        "dialog-hint",
    ));
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    toolbar.set_margin_top(2);
    let count = text("", "tool-caption");
    count.set_hexpand(true);
    let add = gtk::Button::with_label(tr("Add action"));
    add.add_css_class("tool-button");
    add.add_css_class("suggested-action");
    toolbar.append(&count);
    toolbar.append(&add);
    body.append(&toolbar);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("tool-list");
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&list)
        .build();
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
    empty.add_css_class("tool-empty");
    empty.set_valign(gtk::Align::Center);
    empty.set_vexpand(true);
    let icon = gtk::Image::from_icon_name("commander-app-window-symbolic");
    icon.set_pixel_size(28);
    icon.add_css_class("tool-empty-icon");
    empty.append(&icon);
    let title = text(tr("No custom actions"), "tool-row-title");
    title.set_xalign(0.5);
    empty.append(&title);
    let explanation = text(
        tr("Add a command, then choose which files or folders it applies to."),
        "tool-caption",
    );
    explanation.set_xalign(0.5);
    explanation.set_justify(gtk::Justification::Center);
    explanation.set_max_width_chars(42);
    empty.append(&explanation);
    let add_empty = gtk::Button::with_label(tr("Add action"));
    add_empty.add_css_class("tool-button");
    add_empty.add_css_class("suggested-action");
    add_empty.set_halign(gtk::Align::Center);
    add_empty.set_margin_top(8);
    empty.append(&add_empty);
    // An overlay gives the empty state the same flexible space as the list.
    let content = gtk::Overlay::new();
    content.set_child(Some(&scroll));
    content.add_overlay(&empty);
    content.set_vexpand(true);
    body.append(&content);
    page.append(&body);
    let footer = dialog_actions();
    let saved = text(tr("Changes save automatically"), "dialog-hint");
    footer.prepend(&saved);
    let done = gtk::Button::with_label(tr("Done"));
    footer.append(&done);
    page.append(&footer);
    stack.add_named(&page, Some("list"));

    let editor = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let form = gtk::Box::new(gtk::Orientation::Vertical, 12);
    form.add_css_class("dialog-body");

    let details_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    details_card.add_css_class("dialog-card");
    let details_eyebrow = text(tr("Action Details"), "dialog-eyebrow");
    details_eyebrow.set_margin_top(0);
    details_card.append(&details_eyebrow);
    let name = Field::new(tr("Name"), tr("e.g. Open in image editor"));
    details_card.append(&name.root);
    let command = Field::new(tr("Command"), tr("e.g. gimp %paths%"));
    command.entry.add_css_class("monospace");
    details_card.append(&command.root);
    let insert = gtk::MenuButton::builder()
        .label(tr("Insert placeholder"))
        .build();
    insert.add_css_class("tool-placeholder-menu");
    insert.set_halign(gtk::Align::Start);
    let placeholders = gtk::Popover::new();
    let choices = gtk::Box::new(gtk::Orientation::Vertical, 3);
    let mut placeholder_buttons = Vec::new();
    for (label, token, example) in PLACEHOLDERS {
        let (label, example) = (tr(label), tr(example));
        let button = gtk::Button::new();
        button.add_css_class("flat");
        button.add_css_class("open-with-row");
        let row = gtk::Box::new(gtk::Orientation::Vertical, 3);
        row.append(&text(label, "tool-field-label"));
        row.append(&text(&format!("{token} · {example}"), "tool-caption"));
        button.set_child(Some(&row));
        button.update_property(&[gtk::accessible::Property::Label(label)]);
        choices.append(&button);
        placeholder_buttons.push((button, token));
    }
    placeholders.set_child(Some(&choices));
    insert.set_popover(Some(&placeholders));
    command.content.append(&insert);
    let example = text("", "tool-command-example");
    example.set_selectable(true);
    example.set_can_focus(false);
    let execution = text("", "tool-caption");
    command.content.append(&execution);
    let preview = gtk::Expander::builder()
        .label(tr("Preview with example items"))
        .child(&example)
        .build();
    command.content.append(&preview);
    form.append(&details_card);

    let scope_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    scope_card.add_css_class("dialog-card");
    let scope_eyebrow = text(tr("Availability"), "dialog-eyebrow");
    scope_eyebrow.set_margin_top(0);
    scope_card.append(&scope_eyebrow);
    let target = gtk::DropDown::from_strings(&TARGETS.map(tr));
    target.update_property(&[gtk::accessible::Property::Label(tr("Show for"))]);
    let target_row = form_row(tr("Show for"), &target);
    target_row.add_css_class("tool-form-row");
    scope_card.append(&target_row);
    let extensions = Field::new(tr("File types"), tr("All file types"));
    extensions.content.append(&text(
        tr("Optional. Separate extensions with commas, e.g. png, jpg."),
        "tool-caption",
    ));
    scope_card.append(&extensions.root);
    let enabled = gtk::CheckButton::with_label(tr("Show this action in the context menu"));
    scope_card.append(&enabled);
    form.append(&scope_card);

    let tips = text(
        tr(
            "Use an app name or executable path, followed by its arguments. Quote paths containing spaces. Commands run directly; use sh -c if you need shell features such as pipes or redirects.",
        ),
        "tool-caption",
    );
    let help = gtk::Expander::builder()
        .label(tr("Command tips"))
        .child(&tips)
        .build();
    form.append(&help);
    let form_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&form)
        .build();
    editor.append(&form_scroll);
    let actions = dialog_actions();
    let cancel = gtk::Button::with_label(tr("Cancel"));
    let save = gtk::Button::with_label(tr("Add action"));
    save.add_css_class("suggested-action");
    actions.append(&cancel);
    actions.append(&save);
    editor.append(&actions);
    stack.add_named(&editor, Some("editor"));

    let manager = Rc::new(Manager {
        dialog: dialog.downgrade(),
        back,
        stack,
        list,
        empty,
        toolbar,
        count,
        add,
        add_empty,
        done,
        undo_notice: RefCell::new(None),
        tools: RefCell::new(tools),
        removed: RefCell::new(Vec::new()),
        editing: Cell::new(None),
        original: RefCell::new(None),
        attempted: Cell::new(false),
        loading: Cell::new(false),
        name,
        command,
        extensions,
        target,
        enabled,
        example,
        execution,
        save,
        input,
    });
    for button in [&manager.add, &manager.add_empty] {
        let weak = Rc::downgrade(&manager);
        button.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.edit(None);
            }
        });
    }
    {
        let weak = Rc::downgrade(&manager);
        manager.back.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.leave_editor(false);
            }
        });
    }
    let weak = dialog.downgrade();
    manager.done.connect_clicked(move |_| {
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
    });
    let weak = Rc::downgrade(&manager);
    cancel.connect_clicked(move |_| {
        if let Some(manager) = weak.upgrade() {
            manager.leave_editor(false);
        }
    });
    let weak = Rc::downgrade(&manager);
    manager.save.connect_clicked(move |_| {
        if let Some(manager) = weak.upgrade() {
            manager.save_action();
        }
    });
    for entry in [
        &manager.name.entry,
        &manager.command.entry,
        &manager.extensions.entry,
    ] {
        let weak = Rc::downgrade(&manager);
        entry.connect_changed(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.update_form();
            }
        });
        let weak = Rc::downgrade(&manager);
        entry.connect_activate(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.save_action();
            }
        });
    }
    let weak = Rc::downgrade(&manager);
    manager.target.connect_selected_notify(move |_| {
        if let Some(manager) = weak.upgrade() {
            manager.update_form();
        }
    });
    for (button, token) in placeholder_buttons {
        let weak = Rc::downgrade(&manager);
        let popover = placeholders.downgrade();
        button.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                insert_placeholder(&manager.command.entry, token);
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                manager.command.entry.grab_focus();
            }
        });
    }
    let weak = Rc::downgrade(&manager);
    dialog.connect_close_attempt(move |_| {
        if let Some(manager) = weak.upgrade() {
            manager.leave_editor(true);
        }
    });
    // The dialog owns the controller only while it is open; widget callbacks are weak.
    let lifetime = RefCell::new(Some(Rc::clone(&manager)));
    dialog.connect_closed(move |_| {
        lifetime.borrow_mut().take();
    });
    manager.render();
    (dialog, manager)
}

impl Manager {
    fn render(self: &Rc<Self>) {
        while let Some(row) = self.list.first_child() {
            self.list.remove(&row);
        }
        let tools = self.tools.borrow();
        self.empty.set_visible(tools.is_empty());
        self.toolbar.set_visible(!tools.is_empty());
        self.list.set_visible(!tools.is_empty());
        self.count.set_label(&count_label(&tools));
        let len = tools.len();
        for (index, tool) in tools.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("tool-row");
            if !tool.enabled {
                row.add_css_class("tool-row-disabled");
            }
            let details = gtk::Box::new(gtk::Orientation::Vertical, 3);
            details.set_hexpand(true);
            let title_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let title = text(&tool.name, "tool-row-title");
            title.set_wrap(false);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.set_tooltip_text(Some(&tool.name));
            let scope = match tool.applies_to.as_str() {
                "files" => tr("Files"),
                "folders" => tr("Folders"),
                _ => tr("Files & folders"),
            };
            let scope_text = if tool.applies_to != "folders" && !tool.extensions.is_empty() {
                format!("{scope} · {}", tool.extensions)
            } else {
                scope.to_owned()
            };
            let scope_pill = gtk::Label::new(Some(&scope_text));
            scope_pill.add_css_class("dialog-pill");
            scope_pill.add_css_class("dialog-pill-muted");
            scope_pill.set_ellipsize(gtk::pango::EllipsizeMode::End);
            scope_pill.set_valign(gtk::Align::Center);
            title_line.append(&title);
            title_line.append(&scope_pill);
            details.append(&title_line);
            let command = text(&tool.command, "tool-row-command");
            command.set_wrap(false);
            command.set_ellipsize(gtk::pango::EllipsizeMode::End);
            command.set_tooltip_text(Some(&tool.command));
            details.append(&command);
            row.append(&details);
            let enabled = gtk::Switch::new();
            enabled.set_valign(gtk::Align::Center);
            enabled.set_active(tool.enabled);
            enabled.update_property(&[gtk::accessible::Property::Label(&tr!(
                "Enable {name}",
                name = tool.name
            ))]);
            enabled.set_tooltip_text(Some(tr("Show in context menu")));
            let weak = Rc::downgrade(self);
            let row_for_switch = row.clone();
            enabled.connect_active_notify(move |enabled| {
                if let Some(manager) = weak.upgrade() {
                    let is_active = enabled.is_active();
                    manager.tools.borrow_mut()[index].enabled = is_active;
                    if is_active {
                        row_for_switch.remove_css_class("tool-row-disabled");
                    } else {
                        row_for_switch.add_css_class("tool-row-disabled");
                    }
                    manager.publish();
                    let tools = manager.tools.borrow();
                    manager.count.set_label(&count_label(&tools));
                }
            });
            row.append(&enabled);
            if len > 1 {
                let up = icon_button(
                    "commander-arrow-up-symbolic",
                    &tr!("Move {name} up", name = tool.name),
                );
                up.add_css_class("flat");
                up.set_valign(gtk::Align::Center);
                up.set_sensitive(index > 0);
                let weak = Rc::downgrade(self);
                up.connect_clicked(move |_| {
                    if let Some(manager) = weak.upgrade()
                        && index > 0
                    {
                        manager.tools.borrow_mut().swap(index - 1, index);
                        manager.publish();
                        manager.render();
                    }
                });
                row.append(&up);
            }
            let edit = icon_button(
                "commander-file-pen-line-symbolic",
                &tr!("Edit {name}", name = tool.name),
            );
            edit.add_css_class("flat");
            edit.set_valign(gtk::Align::Center);
            let weak = Rc::downgrade(self);
            edit.connect_clicked(move |_| {
                if let Some(manager) = weak.upgrade() {
                    manager.edit(Some(index));
                }
            });
            row.append(&edit);
            let remove = icon_button(
                "commander-trash-symbolic",
                &tr!("Remove {name}", name = tool.name),
            );
            remove.add_css_class("flat");
            remove.set_valign(gtk::Align::Center);
            let weak = Rc::downgrade(self);
            remove.connect_clicked(move |_| {
                if let Some(manager) = weak.upgrade() {
                    let tool = manager.tools.borrow_mut().remove(index);
                    let message = tr!("Removed “{name}”", name = tool.name);
                    if let Some(previous) = manager.undo_notice.borrow_mut().take() {
                        previous.dismiss();
                    }
                    manager.removed.borrow_mut().push((index, tool));
                    manager.publish();
                    manager.render();
                    let weak = Rc::downgrade(&manager);
                    manager.undo_notice.replace(notifications::action(
                        notifications::Kind::Info,
                        &message,
                        tr("Undo"),
                        move || {
                            if let Some(manager) = weak.upgrade() {
                                let removed = manager.removed.borrow_mut().pop();
                                if let Some((index, tool)) = removed {
                                    let index = index.min(manager.tools.borrow().len());
                                    manager.tools.borrow_mut().insert(index, tool);
                                    manager.publish();
                                    manager.render();
                                }
                            }
                        },
                    ));
                }
            });
            row.append(&remove);
            self.list.append(&row);
        }
    }

    fn edit(&self, index: Option<usize>) {
        let tool = index
            .and_then(|index| self.tools.borrow().get(index).cloned())
            .unwrap_or_else(blank_tool);
        self.loading.set(true);
        self.editing.set(index);
        self.name.entry.set_text(&tool.name);
        self.command.entry.set_text(&tool.command);
        self.target.set_selected(match tool.applies_to.as_str() {
            "files" => 1,
            "folders" => 2,
            _ => 0,
        });
        self.extensions.entry.set_text(&tool.extensions);
        self.enabled.set_active(tool.enabled);
        *self.original.borrow_mut() = Some(tool);
        self.attempted.set(false);
        self.loading.set(false);
        self.update_form();
        self.save.set_label(if index.is_some() {
            tr("Save action")
        } else {
            tr("Add action")
        });
        self.stack.set_visible_child_name("editor");
        self.back.set_visible(true);
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_title(if index.is_some() {
                tr("Edit Custom Action")
            } else {
                tr("Add Custom Action")
            });
            dialog.set_default_widget(Some(&self.save));
            dialog.set_can_close(false);
        }
        self.name.entry.grab_focus();
    }

    fn draft(&self) -> CustomToolSession {
        CustomToolSession {
            name: self.name.entry.text().to_string(),
            command: self.command.entry.text().to_string(),
            applies_to: match self.target.selected() {
                1 => "files",
                2 => "folders",
                _ => "both",
            }
            .to_owned(),
            extensions: self.extensions.entry.text().to_string(),
            enabled: self.enabled.is_active(),
        }
    }

    fn update_form(&self) {
        if self.loading.get() {
            return;
        }
        let tool = self.draft();
        self.extensions
            .root
            .set_visible(tool.applies_to != "folders");
        let errors = validate(&tool);
        for (field, error) in [
            (&self.name, errors[0]),
            (&self.command, errors[1]),
            (&self.extensions, errors[2]),
        ] {
            field.set_error(if self.attempted.get() { error } else { None });
        }
        let tokens = shlex::split(&tool.command).unwrap_or_default();
        self.execution
            .set_label(if tokens.iter().any(|token| token == "%paths%") {
                tr("Runs once with all selected items.")
            } else {
                tr("Runs once for each selected item.")
            });
        self.example.set_label(
            &command_example(&tool.command, tool.applies_to == "folders")
                .unwrap_or_else(|| tr("Enter a valid command to see an example.").to_owned()),
        );
    }

    fn save_action(self: &Rc<Self>) {
        self.attempted.set(true);
        self.update_form();
        let mut tool = self.draft();
        let errors = validate(&tool);
        if let Some(index) = errors.iter().position(Option::is_some) {
            [&self.name, &self.command, &self.extensions][index]
                .entry
                .grab_focus();
            return;
        }
        tool.name = tool.name.trim().to_owned();
        tool.command = tool.command.trim().to_owned();
        tool.extensions = if tool.applies_to == "folders" {
            String::new()
        } else {
            extensions(&tool.extensions).unwrap()
        };
        if let Some(index) = self.editing.get() {
            self.tools.borrow_mut()[index] = tool;
        } else {
            self.tools.borrow_mut().push(tool);
        }
        self.publish();
        self.render();
        self.show_list();
    }

    fn publish(&self) {
        let _ = self
            .input
            .send(AppMsg::SetCustomTools(self.tools.borrow().clone()));
    }

    fn show_list(&self) {
        self.stack.set_visible_child_name("list");
        self.back.set_visible(false);
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_can_close(true);
            dialog.set_title(tr("Context Menu Tools"));
            dialog.set_default_widget(Some(&self.done));
        }
        if let Some(index) = self.editing.get()
            && let Some(row) = self.list.row_at_index(i32::try_from(index).unwrap_or(-1))
        {
            row.child_focus(gtk::DirectionType::TabForward);
        } else if let Some(row) = self.list.last_child() {
            row.child_focus(gtk::DirectionType::TabForward);
        } else {
            self.add_empty.grab_focus();
        }
    }

    fn leave_editor(self: &Rc<Self>, close: bool) {
        if self.original.borrow().as_ref() == Some(&self.draft()) {
            if close {
                if let Some(dialog) = self.dialog.upgrade() {
                    dialog.force_close();
                }
            } else {
                self.show_list();
            }
            return;
        }
        let Some(parent) = self.dialog.upgrade() else {
            return;
        };
        let confirm = AlertSheet::new(
            Some(tr("Discard changes?")),
            Some(tr("This action has unsaved changes.")),
        );
        confirm.add_response("keep", tr("Keep editing"));
        confirm.add_response("discard", tr("Discard changes"));
        confirm.set_close_response("keep");
        confirm.set_default_response(Some("keep"));
        confirm.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        let weak = Rc::downgrade(self);
        confirm.connect_response(Some("discard"), move |_, _| {
            if let Some(manager) = weak.upgrade() {
                if close {
                    if let Some(dialog) = manager.dialog.upgrade() {
                        dialog.force_close();
                    }
                } else {
                    manager.show_list();
                }
            }
        });
        confirm.present(Some(&parent));
    }
}

fn blank_tool() -> CustomToolSession {
    CustomToolSession {
        name: String::new(),
        command: String::new(),
        applies_to: "both".to_owned(),
        extensions: String::new(),
        enabled: true,
    }
}

fn text(label: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(label));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.add_css_class(class);
    label
}

fn extensions(value: &str) -> Result<String, &'static str> {
    let mut extensions = Vec::new();
    for value in value
        .split([',', ' ', ';'])
        .filter(|value| !value.is_empty())
    {
        let value = value
            .trim_start_matches("*.")
            .trim_start_matches('.')
            .to_lowercase();
        if value.is_empty()
            || !value
                .chars()
                .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-')
        {
            return Err(tr(
                "Use extensions such as pdf, png or rs. For .tar.gz files, use gz.",
            ));
        }
        if !extensions.contains(&value) {
            extensions.push(value);
        }
    }
    Ok(extensions.join(", "))
}

fn validate(tool: &CustomToolSession) -> [Option<&'static str>; 3] {
    let name = tool.name.trim().is_empty().then_some(tr(
        "Give this action a name so you can find it in the menu.",
    ));
    let command = if tool.command.trim().is_empty() {
        Some(tr("Enter the app or command to run."))
    } else if tool.command.contains('\0') {
        Some(tr("Remove the invalid character from this command."))
    } else {
        match shlex::split(&tool.command) {
            None => Some(tr(
                "A quote is missing its closing partner. Check the command’s quotes.",
            )),
            Some(tokens) if tokens.first().is_none_or(String::is_empty) => {
                Some(tr("Start with an app name or executable path."))
            }
            _ => None,
        }
    };
    let extensions = if tool.applies_to == "folders" {
        None
    } else {
        extensions(&tool.extensions).err()
    };
    [name, command, extensions]
}

fn command_example(command: &str, folders: bool) -> Option<String> {
    let tokens = shlex::split(command)?;
    if tokens.is_empty() {
        return None;
    }
    let mut expanded = Vec::new();
    let names = if folders {
        ["Project", "Photos"]
    } else {
        ["Report.pdf", "Notes.pdf"]
    };
    let paths = names.map(|name| format!("/home/you/Documents/{name}"));
    for token in tokens {
        if token == "%paths%" {
            expanded.extend(paths.iter().cloned());
        } else {
            expanded.push(
                token
                    .replace("%path%", &paths[0])
                    .replace("%name%", names[0])
                    .replace("%parent%", "/home/you/Documents")
                    .replace("%paths%", &paths[0]),
            );
        }
    }
    shlex::try_join(expanded.iter().map(String::as_str)).ok()
}

fn insert_placeholder(entry: &gtk::Entry, token: &str) {
    let mut position = entry.position();
    if let Some((start, _)) = entry.selection_bounds() {
        position = start;
        entry.delete_selection();
    }
    // At the end of an existing argument, separate the new placeholder automatically.
    let before = entry.text().chars().take(position as usize).last();
    let after = entry.text().chars().nth(position as usize);
    let prefix = if before.is_some_and(|ch| !ch.is_whitespace() && ch != '"' && ch != '\'') {
        " "
    } else {
        ""
    };
    let suffix = if after.is_some_and(|ch| !ch.is_whitespace() && ch != '"' && ch != '\'') {
        " "
    } else {
        ""
    };
    entry.insert_text(&format!("{prefix}{token}{suffix}"), &mut position);
    entry.set_position(position);
}
