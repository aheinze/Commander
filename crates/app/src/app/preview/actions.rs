//! Browsing changes the cursor, never the set of batch-operation targets.
use super::*;

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Previous,
    Next,
    First,
    Last,
}

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Open,
    OpenWith,
    Edit,
    CopyPath,
    Properties,
    Permissions,
    Retry,
}

impl AppModel {
    pub(in crate::app) fn browse_preview(&mut self, step: Step, sender: &ComponentSender<Self>) {
        if !self.quick_look_open || self.quick_look_folder.is_some() {
            return;
        }
        let pane = self.active_pane;
        let state = self.pane(pane);
        if state.selection.is_marked() {
            let target = match step {
                Step::Previous => state.selection_target(SelectionJump::Previous),
                Step::Next => state.selection_target(SelectionJump::Next),
                Step::First => state.selected_rows().next().map(|(col, row, _)| (col, row)),
                Step::Last => state.selected_rows().last().map(|(col, row, _)| (col, row)),
            };
            if let Some((column, row)) = target {
                if state.view_mode == PaneViewMode::Columns {
                    self.set_miller_cursor(pane, column, row, false);
                } else {
                    self.set_cursor(pane, row, false);
                }
            }
        } else {
            match step {
                Step::First => self.move_cursor_to(pane, CursorTarget::First, false),
                Step::Last => self.move_cursor_to(pane, CursorTarget::Last, false),
                Step::Previous | Step::Next => {
                    let delta = if matches!(step, Step::Previous) {
                        -1
                    } else {
                        1
                    };
                    // Grid previews follow display order, one item per step.
                    self.on_move_cursor(delta, false, sender);
                    return;
                }
            }
        }
        self.start_preview(sender);
    }

    pub(super) fn preview_allows(&self, action: Action) -> bool {
        let state = &self.preview_state;
        let Some(path) = &state.path else {
            return false;
        };
        let allowed = |command| {
            action_policy::Context {
                items: 1,
                location: self.location_policy(path),
                history_busy: self.history_busy,
                ..Default::default()
            }
            .action(command)
            .enabled()
        };
        match action {
            Action::Retry => state.error.is_some(),
            Action::CopyPath => true,
            Action::Open => state.content.is_some() || state.error.is_some(),
            Action::Properties => state.content.is_some(),
            Action::Permissions => {
                state
                    .content
                    .as_ref()
                    .is_some_and(|p| p.metadata.mode.is_some())
                    && allowed(CommandId::Permissions)
            }
            Action::OpenWith => {
                allowed(CommandId::OpenWith)
                    && state
                        .content
                        .as_ref()
                        .is_some_and(|p| !p.metadata.kind.is_directory())
            }
            Action::Edit => {
                allowed(CommandId::EditFile)
                    && state.content.as_ref().is_some_and(|p| {
                        p.metadata.kind == EntryKind::File
                            && p.metadata.size <= editor_view::MAX_EDIT_BYTES
                            && matches!(
                                p.payload,
                                PreviewPayload::Text { .. } | PreviewPayload::Markdown { .. }
                            )
                    })
            }
        }
    }

    pub(in crate::app) fn preview_action(
        &mut self,
        generation: u64,
        action: Action,
        sender: &ComponentSender<Self>,
    ) {
        // A delayed click must never operate on a different file or the entire batch.
        if self.preview_state.generation != generation || !self.preview_allows(action) {
            return;
        }
        let Some(path) = self.preview_state.path.clone() else {
            return;
        };
        let pane = self.active_pane;
        let preview = self.preview_state.content.as_ref();
        match action {
            Action::CopyPath => {
                if let Some(display) = gdk::Display::default() {
                    display
                        .clipboard()
                        .set_text(&self.archive_mounts.display(&path).to_string());
                    notifications::success(tr("Path copied"));
                }
            }
            Action::Properties => {
                if let Some(preview) = preview {
                    properties(self, preview);
                }
            }
            Action::Retry => {
                if self.quick_look_folder.is_some()
                    || self
                        .pane(pane)
                        .preview_item()
                        .is_some_and(|(current, _, _)| current == path)
                {
                    self.start_preview(sender);
                }
            }
            Action::OpenWith => {
                if let Some(preview) = preview {
                    show_open_with_dialog(path, preview.metadata.kind);
                }
            }
            Action::Permissions => {
                if preview.is_some_and(|p| p.metadata.mode.is_some()) {
                    self.inspect_permissions(pane, path, sender);
                }
            }
            Action::Edit => {
                self.quick_look_open = false;
                editor_view::show(Arc::clone(&self.vfs), path, sender);
            }
            Action::Open => {
                if let Some(target) = self.quick_look_folder.take() {
                    self.quick_look_open = false;
                    self.open_path(target.pane, EntryKind::Directory, target.path, sender);
                } else if self
                    .pane(pane)
                    .preview_item()
                    .is_some_and(|(current, _, _)| current == path)
                {
                    self.quick_look_open = false;
                    self.on_open_cursor(sender);
                }
            }
        }
    }
}

fn properties(model: &AppModel, preview: &Preview) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let path = model.archive_mounts.display(&preview.path);
    let dialog = AlertSheet::new(Some(tr("Properties")), None);
    let details = gtk::Box::new(gtk::Orientation::Vertical, 0);
    details.add_css_class("preview-properties");
    let full = gtk::Label::new(Some(&path.to_string()));
    full.set_selectable(true);
    full.set_xalign(0.0);
    full.set_wrap(true);
    full.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    full.set_max_width_chars(48);
    full.set_margin_bottom(10);
    details.append(&full);
    let add = |title, text: String| {
        let (row, value) = inspector_row(title);
        value.set_label(&text);
        value.set_tooltip_text(Some(&text));
        value.set_selectable(true);
        details.append(&row);
    };
    add(tr("Kind"), preview_type_label(preview));
    add(tr("Size"), item_size(model, preview));
    let metadata = &preview.metadata;
    if metadata.kind == EntryKind::File {
        add(tr("Bytes"), metadata.size.to_string());
    }
    for (title, time) in [
        (tr("Modified"), metadata.modified),
        (tr("Created"), metadata.created),
        (tr("Accessed"), metadata.accessed),
    ] {
        if let Some(time) = time {
            add(title, format_moment(time.seconds));
        }
    }
    if let Some(mode) = metadata.mode {
        add(tr("Permissions"), format_mode(mode));
    }
    if let Some(owner) = metadata.owner {
        add(tr("Owner ID"), owner.to_string());
    }
    if let Some(group) = metadata.group {
        add(tr("Group ID"), group.to_string());
    }
    dialog.set_extra_child(Some(&details));
    dialog.add_response("copy", tr("Copy Path"));
    dialog.add_response("close", tr("Close"));
    dialog.set_close_response("close");
    dialog.set_default_response(Some("close"));
    dialog.connect_response(Some("copy"), move |_, _| {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(&path.to_string());
        }
    });
    dialog.present(Some(&window));
}

pub(super) fn connect(
    button: &gtk::Button,
    input: &relm4::Sender<AppMsg>,
    generation: &Rc<Cell<u64>>,
    action: Action,
) {
    let generation = Rc::clone(generation);
    let input = input.clone();
    button.connect_clicked(move |_| {
        let _ = input.send(AppMsg::PreviewAction(generation.get(), action));
    });
}

pub(super) struct Toolbar {
    pub root: gtk::Box,
    pub generation: Rc<Cell<u64>>,
    buttons: Vec<(gtk::Button, Action)>,
}

impl Toolbar {
    pub fn new(input: &relm4::Sender<AppMsg>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        root.set_halign(gtk::Align::Start);
        root.add_css_class("inspector-actions");
        let generation = Rc::new(Cell::new(0));
        let mut buttons = Vec::new();
        for (icon, label, action) in [
            ("commander-copy-symbolic", tr("Copy path"), Action::CopyPath),
            (
                "commander-app-window-symbolic",
                tr("Open with…"),
                Action::OpenWith,
            ),
            (
                "commander-file-pen-line-symbolic",
                tr("Quick Edit"),
                Action::Edit,
            ),
            (
                "commander-info-symbolic",
                tr("Properties"),
                Action::Properties,
            ),
        ] {
            let button = icon_button(icon, label);
            button.add_css_class("flat");
            connect(&button, input, &generation, action);
            root.append(&button);
            buttons.push((button, action));
        }
        Self {
            root,
            generation,
            buttons,
        }
    }

    pub fn render(&self, model: &AppModel) {
        self.generation.set(model.preview_state.generation);
        for (button, action) in &self.buttons {
            button.set_visible(model.preview_allows(*action));
        }
        self.root
            .set_visible(model.preview_state.path.is_some() && !model.preview_state.loading);
    }
}
