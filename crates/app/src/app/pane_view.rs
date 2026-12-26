//! The file view: list, grid, and Miller-column widgets, their factories, and drag and drop.

mod hover_open;
mod placeholder;
pub(super) use hover_open::HoverOpen;
mod selection_review;
use placeholder::Placeholder;
mod sort_menu;

use super::context_menu::{CONTEXT_SPECIAL_KINDS, context_target_at};
use super::shortcuts::widget_has_ancestor_css_class;
use super::*;

// Pango ranges are byte offsets in the displayed UTF-8 string. Keep the
// underlying name intact for accessibility, including literal markup characters.
fn set_file_name(label: &gtk::Label, name: &str, kind: EntryKind) {
    label.set_label(name);
    let extension = name
        .rfind('.')
        .filter(|&i| !kind.is_directory() && i > 0 && i + 1 < name.len());
    let attrs = extension.map(|start| {
        let attrs = gtk::pango::AttrList::new();
        let mut suffix = gtk::pango::AttrInt::new_foreground_alpha(56_000);
        suffix.set_start_index(start as u32);
        attrs.insert(suffix);
        attrs
    });
    // GTK reuses this label for files, folders and dotfiles.
    label.set_attributes(attrs.as_ref());
}

fn pane_status(state: &PaneState, active: bool, count: String) -> String {
    // With no selection, commands target the keyboard cursor in the active pane.
    if active && state.selection.is_empty() {
        let focus = if state.view_mode == PaneViewMode::Columns {
            state
                .miller_focus
                .as_ref()
                .and_then(|(path, _)| path.file_name())
                .map(display_name)
        } else {
            state
                .display_row_info(state.cursor_row)
                .map(|row| display_name(&row.name))
        };
        if let Some(name) = focus {
            return tr!("{count} · Focus on {name}", count, name);
        }
    }
    count
}

pub(super) fn file_list_provider(paths: &[VPath]) -> Option<gdk::ContentProvider> {
    if paths.is_empty() {
        return None;
    }
    let files = paths
        .iter()
        .map(|path| gio::File::for_path(path.as_path()))
        .collect::<Vec<_>>();
    let files = gdk::FileList::from_array(&files);
    Some(gdk::ContentProvider::for_value(&files.to_value()))
}

pub(super) fn paths_from_file_list(value: &glib::Value) -> Option<Vec<VPath>> {
    let files = value.get::<gdk::FileList>().ok()?;
    let mut paths = Vec::new();
    let mut seen = BTreeSet::new();
    for file in files.files() {
        let path = VPath::from(file.path()?);
        if seen.insert(path.clone()) {
            paths.push(path);
        }
    }
    (!paths.is_empty()).then_some(paths)
}

pub(super) fn preferred_file_drop_action(
    target: &gtk::DropTarget,
    state: &FileDragUiState,
    destination: &VPath,
) -> gdk::DragAction {
    if !(action_policy::Context {
        history_busy: state.history_busy.get(),
        ..action_policy::Context::default()
    })
    .action(CommandId::Paste)
    .enabled()
    {
        return gdk::DragAction::empty();
    }
    let offered = target
        .current_drop()
        .map_or(gdk::DragAction::COPY | gdk::DragAction::MOVE, |drop| {
            drop.actions()
        });
    let access = state
        .archive_roots
        .borrow()
        .iter()
        .rev()
        .find(|(root, _)| destination.as_path().starts_with(root))
        .map(|(_, writable)| *writable);
    archive_file_drop_action(
        offered,
        target.current_event_state(),
        state.internal_active.get(),
        access,
    )
}

fn archive_file_drop_action(
    offered: gdk::DragAction,
    modifiers: gdk::ModifierType,
    internal: bool,
    archive: Option<bool>,
) -> gdk::DragAction {
    let destination = action_policy::Location::from_archive(archive);
    let desired = if destination.is_archive() && !modifiers.contains(gdk::ModifierType::SHIFT_MASK)
    {
        gdk::DragAction::COPY
    } else {
        choose_file_drop_action(offered, modifiers, internal)
    };
    if offered.contains(desired)
        && action_policy::transfer(
            action_policy::Location::Folder,
            destination,
            desired == gdk::DragAction::MOVE,
        )
        .is_ok()
    {
        desired
    } else {
        gdk::DragAction::empty()
    }
}

pub(super) fn choose_file_drop_action(
    offered: gdk::DragAction,
    modifiers: gdk::ModifierType,
    internal_drag: bool,
) -> gdk::DragAction {
    let preferred = if modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
        gdk::DragAction::COPY
    } else if modifiers.contains(gdk::ModifierType::SHIFT_MASK) || internal_drag {
        gdk::DragAction::MOVE
    } else {
        gdk::DragAction::COPY
    };
    if offered.contains(preferred) {
        preferred
    } else if offered.contains(gdk::DragAction::COPY) {
        gdk::DragAction::COPY
    } else if offered.contains(gdk::DragAction::MOVE) {
        gdk::DragAction::MOVE
    } else {
        gdk::DragAction::empty()
    }
}

pub(super) fn install_file_drag_source(
    widget: &impl IsA<gtk::Widget>,
    pane_drag: Rc<RefCell<PaneDragState>>,
    drag_ui: Rc<FileDragUiState>,
) {
    let source = gtk::DragSource::new();
    source.set_actions(gdk::DragAction::COPY | gdk::DragAction::MOVE);
    let drag_count = Rc::new(Cell::new(0_usize));
    {
        let pane_drag = Rc::clone(&pane_drag);
        let drag_count = Rc::clone(&drag_count);
        let dragged = Rc::clone(&drag_ui);
        source.connect_prepare(move |source, _, _| {
            let widget = source.widget()?;
            let state = pane_drag.borrow();
            source.set_actions(if state.archive_access.is_some() {
                gdk::DragAction::COPY
            } else {
                gdk::DragAction::COPY | gdk::DragAction::MOVE
            });
            let paths = state.drag_paths(&widget);
            drag_count.set(paths.len());
            dragged.hover.dragged.borrow_mut().clone_from(&paths);
            file_list_provider(&paths)
        });
    }
    {
        let drag_ui = Rc::clone(&drag_ui);
        let drag_count = Rc::clone(&drag_count);
        source.connect_drag_begin(move |source, drag| {
            drag_ui.internal_active.set(true);
            if let Some(widget) = source.widget() {
                let count = drag_count.get();
                if count > 1 {
                    let badge = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                    badge.add_css_class("file-drag-badge");
                    let icon = gtk::Image::from_icon_name("commander-files-symbolic");
                    icon.set_pixel_size(14);
                    let label = gtk::Label::new(Some(&item_count(count)));
                    badge.append(&icon);
                    badge.append(&label);
                    let drag_icon = gtk::DragIcon::for_drag(drag);
                    drag_icon.set_child(Some(&badge));
                    drag.set_hotspot(12, 12);
                } else {
                    // A fixed image: the row shows another file once a folder
                    // opens during the drag.
                    let image = gtk::WidgetPaintable::new(Some(&widget)).current_image();
                    source.set_icon(Some(&image), 16, 16);
                }
                widget.add_css_class("file-drag-source");
            }
        });
    }
    source.connect_drag_end(move |source, _, _| {
        drag_ui.internal_active.set(false);
        drag_ui.hover.finish();
        if let Some(widget) = source.widget() {
            widget.remove_css_class("file-drag-source");
        }
    });
    widget.as_ref().add_controller(source);
}

pub(super) fn install_file_drop_target(
    widget: &impl IsA<gtk::Widget>,
    sender: &ComponentSender<AppModel>,
    drag_ui: Rc<FileDragUiState>,
    destination: impl Fn(&gtk::Widget) -> Option<VPath> + 'static,
    // What opens the destination when the dragged files rest on it.
    open: impl Fn(VPath) -> Option<AppMsg> + 'static,
) {
    let destination: Rc<FileDropDestination> = Rc::new(destination);
    let target = gtk::DropTarget::new(
        gdk::FileList::static_type(),
        gdk::DragAction::COPY | gdk::DragAction::MOVE,
    );
    {
        let destination = Rc::clone(&destination);
        let drag_ui = Rc::clone(&drag_ui);
        target.connect_enter(move |target, _, _| {
            let Some(widget) = target.widget() else {
                return gdk::DragAction::empty();
            };
            let Some(destination) = destination(&widget) else {
                drag_ui.hover.leave(&widget);
                return gdk::DragAction::empty();
            };
            let action = preferred_file_drop_action(target, &drag_ui, &destination);
            if action.is_empty() {
                drag_ui.hover.leave(&widget);
            } else {
                drag_ui.hover.mark(&widget);
            }
            action
        });
    }
    {
        let destination = Rc::clone(&destination);
        let drag_ui = Rc::clone(&drag_ui);
        let input = sender.input_sender().clone();
        target.connect_motion(move |target, x, y| {
            let Some(widget) = target.widget() else {
                return gdk::DragAction::empty();
            };
            let Some(destination) = destination(&widget) else {
                drag_ui.hover.leave(&widget);
                return gdk::DragAction::empty();
            };
            let action = preferred_file_drop_action(target, &drag_ui, &destination);
            if action.is_empty() {
                drag_ui.hover.leave(&widget);
            } else {
                drag_ui.hover.mark(&widget);
                let message = open(destination.clone());
                hover_open::rest(&drag_ui, &widget, (x, y), &destination, message, &input);
            }
            action
        });
    }
    {
        let drag_ui = Rc::clone(&drag_ui);
        target.connect_leave(move |target| {
            if let Some(widget) = target.widget() {
                drag_ui.hover.leave(&widget);
            }
        });
    }
    {
        let input = sender.input_sender().clone();
        target.connect_drop(move |target, value, _, _| {
            let Some(widget) = target.widget() else {
                return false;
            };
            drag_ui.hover.finish();
            let Some(destination) = destination(&widget) else {
                return false;
            };
            let Some(sources) = paths_from_file_list(value) else {
                return false;
            };
            let action = match preferred_file_drop_action(target, &drag_ui, &destination) {
                action if action.contains(gdk::DragAction::MOVE) => FileDropAction::Move,
                action if action.contains(gdk::DragAction::COPY) => FileDropAction::Copy,
                _ => return false,
            };
            input
                .send(AppMsg::DropFiles {
                    sources,
                    destination,
                    action,
                })
                .is_ok()
        });
    }
    widget.as_ref().add_controller(target);
}

pub(super) struct PaneWidgets {
    pub(super) pane: PaneId,
    pub(super) keymap: Keymap,
    pub(super) root: gtk::Box,
    pub(super) tab_bar: gtk::Box,
    pub(super) breadcrumb_stack: gtk::Stack,
    pub(super) breadcrumb_box: gtk::Box,
    pub(super) breadcrumb_overflow: gtk::MenuButton,
    pub(super) breadcrumb_edit: gtk::Button,
    pub(super) path_entry: gtk::Entry,
    location_display: String,
    location_focus: gtk::EventControllerFocus,
    sort_menu: sort_menu::SortMenu,
    pub(super) glob_revealer: gtk::Revealer,
    pub(super) glob_label: gtk::Label,
    pub(super) glob_entry: gtk::Entry,
    filter_revealer: gtk::Revealer,
    filter_label: gtk::Label,
    pub(super) model: ListingListModel,
    pub(super) view_stack: gtk::Stack,
    pub(super) loading_revealer: gtk::Revealer,
    pub(super) loading_label: gtk::Label,
    empty_state: gtk::Box,
    rendered_empty: Option<Placeholder>,
    pub(super) column_view: gtk::ColumnView,
    /// Set while rendering applies the pane's sort to the column headers.
    syncing_sort_headers: Rc<Cell<bool>>,
    /// Set while rendering applies persisted column order/widths to `column_view`.
    syncing_columns: Rc<Cell<bool>>,
    pub(super) list_hadjustment: gtk::Adjustment,
    list_vadjustment: gtk::Adjustment,
    grid_vadjustment: gtk::Adjustment,
    scroll_path: Rc<RefCell<Option<VPath>>>,
    restoring_scroll: Rc<Cell<bool>>,
    restoring_scroll_timers: Rc<Cell<u32>>,
    /// The scroll position being restored in the list or grid.
    scroll_restore: ScrollRestore,
    held_scroll: f64,
    /// Set until GTK has scrolled to a moved cursor.
    cursor_scroll: Rc<Cell<bool>>,
    rendered_scroll_restore: u64,
    pub(super) grid_view: gtk::GridView,
    pub(super) miller_box: gtk::Box,
    pub(super) miller_hadjustment: gtk::Adjustment,
    /// Set when a column was appended; consumed by the first scroll pass after layout.
    pub(super) miller_reveal_pending: Rc<Cell<bool>>,
    pub(super) miller_columns: Vec<MillerColumnWidgets>,
    pub(super) status: gtk::Label,
    review: selection_review::SelectionReview,
    free_space_label: gtk::Label,
    rendered_free_space: Option<(VPath, u64)>,
    pub(super) git: pane_git::GitStatusWidgets,
    pub(super) spinner: gtk::Spinner,
    pub(super) rendered_revision: u64,
    pub(super) rendered_metadata_revision: u64,
    pub(super) rendered_selection_revision: u64,
    pub(super) rendered_tabs_revision: u64,
    pub(super) rendered_cursor: Option<(u32, bool)>,
    pub(super) rendered_focus_files_epoch: u64,
    rendered_reveal_epoch: u64,
    pub(super) rendered_view_mode: Option<PaneViewMode>,
    pub(super) rendered_miller_revision: u64,
    pub(super) rendered_miller_columns: usize,
    pub(super) rendered_miller_cursor: Option<(VPath, Option<u32>)>,
    pub(super) rendered_sort: Option<SortSpec>,
    pub(super) rendered_glob: Option<(bool, bool, String)>,
    pub(super) rendered_active: Option<bool>,
    rendered_status: (Option<String>, String),
    pub(super) rendered_spinner: Option<bool>,
    pub(super) rendered_loading_overlay: Option<(bool, String)>,
    pub(super) paint_pending: Rc<Cell<bool>>,
    pub(super) pending_complete: Rc<Cell<bool>>,
    pub(super) bound_rows: Rc<Cell<u64>>,
    pub(super) max_bind_ns: Rc<Cell<u64>>,
    pub(super) max_render_ns: Rc<Cell<u64>>,
    pub(super) metadata_request_pending: Rc<Cell<bool>>,
    pub(super) tag_store: Rc<RefCell<BTreeMap<String, String>>>,
    pub(super) custom_tool_store: Rc<RefCell<Vec<CustomToolSession>>>,
    pub(super) thumbnail_generation: Rc<Cell<u64>>,
    pub(super) thumbnail_ui: Rc<RefCell<ThumbnailUiState>>,
    pub(super) pane_drag: Rc<RefCell<PaneDragState>>,
    pub(super) file_drag_ui: Rc<FileDragUiState>,
    pub(super) rendered_tags_revision: u64,
    pub(super) rendered_breadcrumb_path: Option<VPath>,
    pub(super) rendered_tree_revision: u64,
    pub(super) rendered_list_columns: Option<crate::session::ListColumnSettings>,
    rendered_text_scale: f64,
    pub(super) inline_folder_sizes_enabled: Rc<Cell<bool>>,
    pub(super) folder_sizes: Rc<RefCell<HashMap<VPath, u64>>>,
    pub(super) rendered_folder_sizes_revision: u64,
}

pub(super) struct MillerColumnWidgets {
    pub(super) count: gtk::Label,
    pub(super) placeholder: gtk::Box,
    pub(super) scroll: Option<gtk::ScrolledWindow>,
    pub(super) path: VPath,
    pub(super) container: gtk::Box,
    pub(super) model: Option<ListingListModel>,
    pub(super) view: Option<gtk::ListView>,
    rows: Rc<MillerRows>,
    rendered_empty: Option<Placeholder>,
}

#[derive(Default)]
pub(super) struct MillerRows {
    navigation_row: Cell<Option<u32>>,
    items: RefCell<Vec<glib::WeakRef<gtk::ListItem>>>,
}

impl MillerRows {
    fn style_item(&self, item: &gtk::ListItem) {
        if let Some(child) = item.child() {
            if self.navigation_row.get() == Some(item.position()) {
                child.add_css_class("miller-path");
            } else {
                child.remove_css_class("miller-path");
            }
        }
    }

    fn set_navigation_row(&self, row: Option<u32>) {
        if self.navigation_row.replace(row) != row {
            self.items.borrow_mut().retain(|weak| {
                let Some(item) = weak.upgrade() else {
                    return false;
                };
                self.style_item(&item);
                true
            });
        }
    }

    fn focused_row(&self) -> Option<u32> {
        self.items.borrow().iter().find_map(|weak| {
            let item = weak.upgrade()?;
            let row = item.child()?.parent()?;
            row.is_focus().then_some(item.position())
        })
    }
}

fn install_miller_resize_handle(
    container: &gtk::Box,
    pane: PaneId,
    path: &VPath,
    input: &relm4::Sender<AppMsg>,
) {
    let handle = gtk::Box::new(gtk::Orientation::Vertical, 0);
    handle.add_css_class("miller-resize-handle");
    handle.set_cursor_from_name(Some("col-resize"));
    handle.set_tooltip_text(Some(tr("Drag to resize column · Double-click to reset")));
    let initial = Rc::new(Cell::new(text_size::default_miller_width()));
    let drag = gtk::GestureDrag::new();
    let weak = container.downgrade();
    let start = Rc::clone(&initial);
    drag.connect_drag_begin(move |_, _, _| {
        if let Some(container) = weak.upgrade() {
            start.set(container.width());
        }
    });
    let weak = container.downgrade();
    let start = Rc::clone(&initial);
    drag.connect_drag_update(move |_, offset, _| {
        if let Some(container) = weak.upgrade() {
            container.set_width_request(miller_column_width(start.get(), offset));
        }
    });
    let input_end = input.clone();
    let path_end = path.clone();
    drag.connect_drag_end(move |_, offset, _| {
        if offset.abs() >= 1.0 {
            let _ = input_end.send(AppMsg::MillerResize(
                pane,
                path_end.clone(),
                miller_column_width(initial.get(), offset),
            ));
        }
    });
    handle.add_controller(drag);
    let reset = gtk::GestureClick::new();
    reset.set_button(1);
    let input = input.clone();
    let path = path.clone();
    reset.connect_pressed(move |_, count, _, _| {
        if count == 2 {
            let width = text_size::default_miller_width();
            let _ = input.send(AppMsg::MillerResize(pane, path.clone(), width));
        }
    });
    handle.add_controller(reset);
    container.append(&handle);
}

pub(super) fn miller_column_width(initial: i32, offset: f64) -> i32 {
    if !offset.is_finite() {
        return text_size::clamp_miller_width(initial);
    }
    text_size::clamp_miller_width((f64::from(initial) + offset) as i32)
}

impl PaneWidgets {
    pub(super) fn new(
        pane: PaneId,
        sender: &ComponentSender<AppModel>,
        keymap: Keymap,
        tag_store: Rc<RefCell<BTreeMap<String, String>>>,
        custom_tool_store: Rc<RefCell<Vec<CustomToolSession>>>,
        thumbnail_ui: Rc<RefCell<ThumbnailUiState>>,
        file_drag_ui: Rc<FileDragUiState>,
    ) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.add_css_class("pane");
        let click = gtk::GestureClick::new();
        {
            let input = sender.input_sender().clone();
            click.connect_pressed(move |_, _, _, _| {
                let _ = input.send(AppMsg::ActivatePane(pane));
            });
        }
        root.add_controller(click);
        let pane_drag = Rc::new(RefCell::new(PaneDragState::new()));
        let root_drag = Rc::clone(&pane_drag);
        install_file_drop_target(
            &root,
            sender,
            Rc::clone(&file_drag_ui),
            move |_| root_drag.borrow().current_directory.clone(),
            |_| None,
        );

        let tab_bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        tab_bar.add_css_class("pane-tabs");
        tab_bar.set_hexpand(true);
        // Double-clicking the free space beside the tabs opens a new one; the tabs
        // themselves keep their own clicks.
        let new_tab = gtk::GestureClick::new();
        new_tab.set_button(gdk::BUTTON_PRIMARY);
        {
            let input = sender.input_sender().clone();
            new_tab.connect_pressed(move |gesture, presses, x, y| {
                let Some(bar) = gesture.widget() else {
                    return;
                };
                if presses == 2 && bar.pick(x, y, gtk::PickFlags::DEFAULT).as_ref() == Some(&bar) {
                    let _ = input.send(AppMsg::NewTab(pane));
                }
            });
        }
        tab_bar.add_controller(new_tab);
        root.append(&tab_bar);

        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        controls.add_css_class("pane-toolbar");
        let up = icon_button("commander-arrow-up-symbolic", tr("Parent directory"));
        up.add_css_class("flat");
        up.add_css_class("breadcrumb-icon");
        let path_entry = gtk::Entry::new();
        path_entry.update_property(&[gtk::accessible::Property::Label(tr("Folder location"))]);
        path_entry.set_hexpand(true);
        path_entry.set_width_chars(1);
        path_entry.set_max_width_chars(1);
        path_entry.add_css_class("path-entry");
        path_entry.set_icon_from_icon_name(
            gtk::EntryIconPosition::Primary,
            Some("commander-folder-symbolic"),
        );
        path_entry.set_placeholder_text(Some(tr("Location")));
        let breadcrumb_box = gtk::Box::new(gtk::Orientation::Horizontal, 1);
        breadcrumb_box.add_css_class("breadcrumbs");
        breadcrumb_box.set_hexpand(true);
        let breadcrumb_scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .min_content_width(1)
            // Only as wide as the path, so that the pencil follows it.
            .propagate_natural_width(true)
            .hexpand(false)
            .child(&breadcrumb_box)
            .build();
        breadcrumb_scrolled
            .hadjustment()
            .connect_changed(|adjustment| {
                // Finish the viewport allocation before scrolling to the current folder.
                // Updating synchronously can leave its child at the previous offset.
                let adjustment = adjustment.downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(adjustment) = adjustment.upgrade() {
                        adjustment
                            .set_value((adjustment.upper() - adjustment.page_size()).max(0.0));
                    }
                });
            });
        let breadcrumb_overflow = gtk::MenuButton::new();
        breadcrumb_overflow.add_css_class("flat");
        breadcrumb_overflow.add_css_class("breadcrumb-icon");
        breadcrumb_overflow.set_icon_name("commander-ellipsis-symbolic");
        breadcrumb_overflow.set_tooltip_text(Some(tr("Parent folders")));
        breadcrumb_overflow
            .update_property(&[gtk::accessible::Property::Label(tr("Parent folders"))]);
        let breadcrumb_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        breadcrumb_row.append(&breadcrumb_overflow);
        breadcrumb_row.append(&breadcrumb_scrolled);
        let breadcrumb_edit = gtk::Button::from_icon_name("commander-pencil-symbolic");
        breadcrumb_edit.add_css_class("flat");
        breadcrumb_edit.add_css_class("breadcrumb-edit");
        breadcrumb_edit.set_valign(gtk::Align::Center);
        breadcrumb_row.append(&breadcrumb_edit);
        let breadcrumb_stack = gtk::Stack::new();
        breadcrumb_stack.set_hexpand(true);
        breadcrumb_stack.set_hhomogeneous(false);
        breadcrumb_stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        breadcrumb_stack.set_transition_duration(100);
        breadcrumb_stack.add_named(&breadcrumb_row, Some("breadcrumbs"));
        breadcrumb_stack.add_named(&path_entry, Some("location"));
        breadcrumb_stack.set_visible_child_name("breadcrumbs");
        let sort_menu = sort_menu::SortMenu::new(pane, sender);
        controls.append(&up);
        controls.append(&breadcrumb_stack);
        controls.append(&sort_menu.button);
        let controls_scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .min_content_width(1)
            .propagate_natural_width(false)
            .hexpand(true)
            .child(&controls)
            .build();
        controls_scrolled
            .hadjustment()
            .connect_changed(|adjustment| {
                adjustment.set_value((adjustment.upper() - adjustment.page_size()).max(0.0));
            });
        root.append(&controls_scrolled);

        let glob_revealer = gtk::Revealer::new();
        glob_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        let glob_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        glob_box.add_css_class("glob-bar");
        let glob_label = gtk::Label::new(Some(tr("Select glob")));
        let glob_entry = gtk::Entry::new();
        glob_entry.update_property(&[gtk::accessible::Property::Label(tr(
            "Selection glob pattern",
        ))]);
        glob_entry.set_hexpand(true);
        glob_entry.set_placeholder_text(Some("*.rs"));
        glob_box.append(&glob_label);
        glob_box.append(&glob_entry);
        glob_revealer.set_child(Some(&glob_box));
        root.append(&glob_revealer);

        connect_button(&up, sender, move || AppMsg::Up(pane));
        {
            let input = sender.input_sender().clone();
            breadcrumb_edit.connect_clicked(move |_| {
                let _ = input.send(AppMsg::ActivatePane(pane));
                let _ = input.send(AppMsg::ExecuteCommand(CommandId::FocusLocation));
            });
        }
        {
            let input = sender.input_sender().clone();
            let location = Rc::clone(&pane_drag);
            path_entry.connect_activate(move |entry| {
                let text = entry.text();
                // Keep native bytes when the displayed location was submitted unchanged.
                let path = location
                    .borrow()
                    .current_directory
                    .as_ref()
                    .filter(|path| path.to_string() == text)
                    .cloned()
                    .unwrap_or_else(|| VPath::from(text.as_str()));
                let _ = input.send(AppMsg::NavigateExact(pane, path));
            });
        }
        let location_focus = gtk::EventControllerFocus::new();
        {
            let stack = breadcrumb_stack.downgrade();
            location_focus.connect_leave(move |_| {
                if let Some(stack) = stack.upgrade() {
                    stack.set_visible_child_name("breadcrumbs");
                }
            });
        }
        path_entry.add_controller(location_focus.clone());
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let input = sender.input_sender().clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                let _ = input.send(AppMsg::CancelLocation(pane));
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        path_entry.add_controller(keys);
        {
            let input = sender.input_sender().clone();
            glob_entry.connect_changed(move |entry| {
                let _ = input.send(AppMsg::SetGlob(pane, entry.text().to_string()));
            });
        }
        {
            let input = sender.input_sender().clone();
            glob_entry.connect_activate(move |_| {
                let _ = input.send(AppMsg::ApplyGlob(pane));
            });
        }

        let filter_revealer = gtk::Revealer::new();
        filter_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        filter_revealer.set_transition_duration(120);
        filter_revealer.set_reveal_child(false);
        let filter_banner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        filter_banner.add_css_class("pane-filter-banner");
        let filter_icon = gtk::Image::from_icon_name("commander-filter-symbolic");
        filter_icon.set_pixel_size(12);
        let filter_label = gtk::Label::new(None);
        filter_label.set_xalign(0.0);
        filter_label.set_hexpand(true);
        filter_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let filter_clear = gtk::Button::with_label(tr("Clear"));
        filter_clear.add_css_class("flat");
        filter_clear.add_css_class("pane-filter-clear");
        filter_clear.set_tooltip_text(Some(tr("Clear the active filter in this pane")));
        {
            let input = sender.input_sender().clone();
            filter_clear.connect_clicked(move |_| {
                let _ = input.send(AppMsg::SetPaneFilter(pane, String::new()));
            });
        }
        filter_banner.append(&filter_icon);
        filter_banner.append(&filter_label);
        filter_banner.append(&filter_clear);
        filter_revealer.set_child(Some(&filter_banner));
        root.append(&filter_revealer);

        let model = ListingListModel::new();
        {
            let input = sender.input_sender().clone();
            model.set_selection_callback(move |selection, cursor_row| {
                let _ = input.send(AppMsg::SelectionChanged(pane, selection, cursor_row));
            });
        }
        // Keep GTK's default rectangle selection off so file drags own the gesture.
        let column_view = gtk::ColumnView::new(Some(model.clone()));
        column_view.update_property(&[
            gtk::accessible::Property::Label(tr("Files in this pane")),
            gtk::accessible::Property::MultiSelectable(true),
        ]);
        column_view.set_hexpand(true);
        column_view.set_vexpand(true);
        column_view.add_css_class("file-list");
        column_view.set_reorderable(true);
        column_view.set_show_column_separators(false);
        column_view.set_show_row_separators(false);

        let bound_rows = Rc::new(Cell::new(0));
        let max_bind_ns = Rc::new(Cell::new(0));
        let max_render_ns = Rc::new(Cell::new(0));
        let metadata_request_pending = Rc::new(Cell::new(false));
        let folder_sizes: Rc<RefCell<HashMap<VPath, u64>>> = Rc::new(RefCell::new(HashMap::new()));
        let inline_folder_sizes_enabled = Rc::new(Cell::new(false));
        let syncing_columns = Rc::new(Cell::new(false));
        for kind in ColumnKind::ALL {
            append_column(
                &column_view,
                pane,
                kind,
                sender,
                Rc::clone(&bound_rows),
                Rc::clone(&max_bind_ns),
                Rc::clone(&metadata_request_pending),
                Rc::clone(&tag_store),
                Rc::clone(&folder_sizes),
                Rc::clone(&inline_folder_sizes_enabled),
                Rc::clone(&pane_drag),
                Rc::clone(&file_drag_ui),
                Rc::clone(&syncing_columns),
            );
        }
        {
            let column_view_ref = column_view.clone();
            let syncing = Rc::clone(&syncing_columns);
            let input = sender.input_sender().clone();
            column_view
                .columns()
                .connect_items_changed(move |_, _, _, _| {
                    if syncing.get() {
                        return;
                    }
                    let (order, widths) = snapshot_column_layout(&column_view_ref);
                    let _ = input.send(AppMsg::UpdateListColumnsLayout { order, widths });
                });
        }
        let syncing_sort_headers = Rc::new(Cell::new(false));
        connect_header_sorting(&column_view, pane, sender, Rc::clone(&syncing_sort_headers));
        {
            let input = sender.input_sender().clone();
            column_view.connect_activate(move |_, position| {
                let _ = input.send(AppMsg::OpenRow(pane, position));
            });
        }
        install_file_context_menu(
            &column_view,
            pane,
            sender,
            keymap.clone(),
            Rc::clone(&custom_tool_store),
            Rc::clone(&pane_drag),
            Rc::clone(&tag_store),
        );

        let list_scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&column_view)
            .build();
        let list_hadjustment = list_scrolled.hadjustment();
        let list_vadjustment = list_scrolled.vadjustment();
        let scroll_path = Rc::new(RefCell::new(None));
        let restoring_scroll = Rc::new(Cell::new(false));
        let restoring_scroll_timers = Rc::new(Cell::new(0));
        observe_scroll(
            &list_scrolled,
            &list_vadjustment,
            pane,
            false,
            scroll_path.clone(),
            restoring_scroll.clone(),
            restoring_scroll_timers.clone(),
            sender.input_sender(),
        );
        list_scrolled.add_css_class("file-view-scroller");

        let thumbnail_generation = Rc::new(Cell::new(0));
        let grid_factory = build_grid_factory(
            pane,
            Rc::clone(&thumbnail_generation),
            Rc::clone(&thumbnail_ui),
            Rc::clone(&pane_drag),
            Rc::clone(&file_drag_ui),
            sender,
            Rc::clone(&tag_store),
        );
        let grid_view = gtk::GridView::new(Some(model.clone()), Some(grid_factory));
        grid_view.update_property(&[
            gtk::accessible::Property::Label(tr("Files in this pane as icons")),
            gtk::accessible::Property::MultiSelectable(true),
        ]);
        grid_view.add_css_class("file-grid");
        grid_view.set_hexpand(true);
        grid_view.set_vexpand(true);
        // The stack measures even its hidden Grid page. Two mandatory cards
        // would push the leading edge of every view out of a narrow split.
        grid_view.set_min_columns(1);
        grid_view.set_max_columns(12);
        {
            let input = sender.input_sender().clone();
            grid_view.connect_activate(move |_, position| {
                let _ = input.send(AppMsg::OpenRow(pane, position));
            });
        }
        install_file_context_menu(
            &grid_view,
            pane,
            sender,
            keymap.clone(),
            Rc::clone(&custom_tool_store),
            Rc::clone(&pane_drag),
            Rc::clone(&tag_store),
        );
        let grid_scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&grid_view)
            .build();
        grid_scrolled.add_css_class("file-view-scroller");
        let grid_vadjustment = grid_scrolled.vadjustment();
        observe_scroll(
            &grid_scrolled,
            &grid_vadjustment,
            pane,
            false,
            scroll_path.clone(),
            restoring_scroll.clone(),
            restoring_scroll_timers.clone(),
            sender.input_sender(),
        );

        let miller_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        miller_box.add_css_class("miller-browser");
        miller_box.set_vexpand(true);
        let column_scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .child(&miller_box)
            .build();
        column_scrolled.add_css_class("file-view-scroller");
        let miller_hadjustment = column_scrolled.hadjustment();
        observe_scroll(
            &column_scrolled,
            &miller_hadjustment,
            pane,
            true,
            scroll_path.clone(),
            restoring_scroll.clone(),
            restoring_scroll_timers.clone(),
            sender.input_sender(),
        );

        let view_stack = gtk::Stack::new();
        view_stack.set_hexpand(true);
        view_stack.set_vexpand(true);
        view_stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        view_stack.set_transition_duration(120);
        view_stack.add_named(&list_scrolled, Some("list"));
        view_stack.add_named(&grid_scrolled, Some("grid"));
        view_stack.add_named(&column_scrolled, Some("columns"));

        let loading_revealer = gtk::Revealer::new();
        loading_revealer.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        loading_revealer.set_transition_duration(120);
        loading_revealer.set_halign(gtk::Align::Center);
        loading_revealer.set_valign(gtk::Align::Start);
        loading_revealer.set_margin_top(14);
        loading_revealer.set_can_target(false);
        let loading_card = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        loading_card.add_css_class("files-loading");
        let loading_spinner = gtk::Spinner::new();
        loading_spinner.set_spinning(true);
        loading_spinner.set_size_request(14, 14);
        let loading_label = gtk::Label::new(Some(tr("Loading items…")));
        loading_label.add_css_class("files-loading-label");
        loading_card.append(&loading_spinner);
        loading_card.append(&loading_label);
        loading_revealer.set_child(Some(&loading_card));

        let empty_state = gtk::Box::new(gtk::Orientation::Vertical, 8);
        empty_state.add_css_class("pane-empty-state");
        empty_state.set_halign(gtk::Align::Center);
        empty_state.set_valign(gtk::Align::Center);
        empty_state.set_visible(false);
        let view_overlay = gtk::Overlay::new();
        view_overlay.set_hexpand(true);
        view_overlay.set_vexpand(true);
        view_overlay.set_child(Some(&view_stack));
        view_overlay.add_overlay(&empty_state);
        view_overlay.add_overlay(&loading_revealer);
        root.append(&view_overlay);

        let status_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        status_box.add_css_class("pane-status");
        let spinner = gtk::Spinner::new();
        let status = gtk::Label::new(Some(tr("Loading…")));
        status.set_xalign(0.0);
        status.set_hexpand(true);
        status.set_single_line_mode(true);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        // Reserve the item count before sharing spare width with the branch
        // name and available space. All three labels can shrink in a split.
        status.set_width_chars(10);
        status_box.append(&spinner);
        let review = selection_review::SelectionReview::new(pane, sender, &status_box, &status);
        let free_space_label = gtk::Label::new(None);
        free_space_label.add_css_class("pane-free-space");
        free_space_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        free_space_label.set_visible(false);
        let space_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        space_slot.append(&free_space_label);
        status_box.append(&space_slot);
        let git = pane_git::GitStatusWidgets::new();
        status_box.append(&git.root);
        let terminal = icon_button(
            "commander-terminal-symbolic",
            tr("Open this folder in a new terminal"),
        );
        terminal.add_css_class("pane-status-action");
        terminal.set_valign(gtk::Align::Center);
        {
            let input = sender.input_sender().clone();
            terminal.connect_clicked(move |_| {
                let _ = input.send(AppMsg::ActivatePane(pane));
                let _ = input.send(AppMsg::NewTerminal);
            });
        }
        status_box.append(&terminal);
        // Adapt to this pane's allocation, including unequal splits. Keep the
        // target and terminal action visible before fitting secondary details.
        let footer = adw::BreakpointBin::new();
        footer.set_size_request(180, 31);
        footer.set_child(Some(&status_box));
        for width in [500, 365] {
            let compact = text_size::breakpoint(width);
            // The label itself stays under the filesystem probe's control.
            compact.add_setter(&space_slot, "visible", Some(&false.to_value()));
            if width == 365 {
                compact.add_setter(&review.count_slot, "visible", Some(&false.to_value()));
                compact.add_setter(&review.step_slot, "visible", Some(&false.to_value()));
                compact.add_setter(&git.branch, "visible", Some(&false.to_value()));
            } else {
                compact.add_setter(&git.branch, "max-width-chars", Some(&11_i32.to_value()));
            }
            footer.add_breakpoint(compact);
        }
        root.append(&footer);

        Self {
            pane,
            keymap,
            root,
            tab_bar,
            breadcrumb_stack,
            breadcrumb_box,
            breadcrumb_overflow,
            breadcrumb_edit,
            path_entry,
            location_display: String::new(),
            location_focus,
            sort_menu,
            glob_revealer,
            glob_label,
            glob_entry,
            filter_revealer,
            filter_label,
            model,
            view_stack,
            loading_revealer,
            loading_label,
            empty_state,
            rendered_empty: None,
            column_view,
            syncing_sort_headers,
            syncing_columns,
            list_hadjustment,
            list_vadjustment,
            grid_vadjustment,
            scroll_path,
            restoring_scroll,
            restoring_scroll_timers,
            scroll_restore: ScrollRestore::default(),
            held_scroll: 0.0,
            cursor_scroll: Rc::new(Cell::new(false)),
            rendered_scroll_restore: u64::MAX,
            grid_view,
            miller_box,
            miller_hadjustment,
            miller_reveal_pending: Rc::default(),
            miller_columns: Vec::new(),
            status,
            review,
            free_space_label,
            rendered_free_space: None,
            git,
            spinner,
            rendered_revision: u64::MAX,
            rendered_metadata_revision: u64::MAX,
            rendered_selection_revision: u64::MAX,
            rendered_tabs_revision: u64::MAX,
            rendered_cursor: None,
            rendered_focus_files_epoch: 0,
            rendered_reveal_epoch: 0,
            rendered_view_mode: None,
            rendered_miller_revision: u64::MAX,
            rendered_miller_columns: 0,
            rendered_miller_cursor: None,
            rendered_sort: None,
            rendered_glob: None,
            rendered_active: None,
            rendered_status: (None, String::new()),
            rendered_spinner: None,
            rendered_loading_overlay: None,
            paint_pending: Rc::new(Cell::new(false)),
            pending_complete: Rc::new(Cell::new(false)),
            bound_rows,
            max_bind_ns,
            max_render_ns,
            metadata_request_pending,
            tag_store,
            custom_tool_store,
            thumbnail_generation,
            thumbnail_ui,
            pane_drag,
            file_drag_ui,
            rendered_tags_revision: u64::MAX,
            rendered_breadcrumb_path: None,
            rendered_tree_revision: u64::MAX,
            rendered_list_columns: None,
            rendered_text_scale: text_size::scale(),
            inline_folder_sizes_enabled,
            folder_sizes,
            rendered_folder_sizes_revision: u64::MAX,
        }
    }

    pub(super) fn focus_location(&self) {
        self.path_entry.set_text(&self.location_display);
        self.breadcrumb_stack.set_visible_child_name("location");
        self.path_entry.grab_focus();
        self.path_entry.select_region(0, -1);
    }

    pub(super) fn focus_files(&self, state: &PaneState) {
        match state.view_mode {
            PaneViewMode::List => {
                self.column_view.grab_focus();
                if state.cursor_row < self.model.n_items() {
                    self.column_view.scroll_to(
                        state.cursor_row,
                        None,
                        gtk::ListScrollFlags::FOCUS,
                        None,
                    );
                }
            }
            PaneViewMode::Grid => {
                self.grid_view.grab_focus();
                if state.cursor_row < self.model.n_items() {
                    self.grid_view
                        .scroll_to(state.cursor_row, gtk::ListScrollFlags::FOCUS, None);
                }
            }
            PaneViewMode::Columns => {
                if let Some(index) = state.active_miller_column()
                    && let Some(column) = self.miller_columns.get(index)
                    && let Some(view) = column.view.as_ref()
                {
                    view.grab_focus();
                    if let Some(row) = state.miller_columns[index].selected_row
                        && column
                            .model
                            .as_ref()
                            .is_some_and(|model| row < model.n_items())
                    {
                        view.scroll_to(row, gtk::ListScrollFlags::FOCUS, None);
                    }
                } else {
                    self.miller_box.grab_focus();
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render(
        &mut self,
        state: &PaneState,
        active: bool,
        started: Instant,
        tags_revision: u64,
        list_columns: &crate::session::ListColumnSettings,
        folder_sizes: &HashMap<VPath, u64>,
        folder_sizes_revision: u64,
        archives: &archive_browser::ArchiveLocations,
        sender: &ComponentSender<AppModel>,
    ) {
        let render_started = Instant::now();
        let scroll_view = match state.view_mode {
            PaneViewMode::List => Some((
                self.column_view.clone().upcast::<gtk::Widget>(),
                self.list_vadjustment.clone(),
            )),
            PaneViewMode::Grid => Some((
                self.grid_view.clone().upcast(),
                self.grid_vadjustment.clone(),
            )),
            PaneViewMode::Columns => None,
        };
        let shown_scroll = scroll_view
            .as_ref()
            .map_or(0.0, |(_, adjustment)| adjustment.value());
        let cursor_row = self
            .rendered_cursor
            .and_then(|(row, _)| self.model.live_row(row));
        // Replacing the focused tile takes the focus away until the next layout.
        let files_focused = scroll_view
            .as_ref()
            .is_some_and(|(view, _)| view.focus_child().is_some());
        let mut hold_scroll = false;
        let mut restoring = false;
        if self.rendered_scroll_restore != state.scroll_restore_epoch {
            self.restoring_scroll.set(true);
            if state.scroll_hold
                && scroll_view
                    .as_ref()
                    .is_some_and(|(view, _)| view.is_mapped())
            {
                hold_scroll = true;
                self.hold_scroll(shown_scroll);
            }
        }
        *self.scroll_path.borrow_mut() = Some(state.active().path.clone());
        *self.file_drag_ui.archive_roots.borrow_mut() = archives.drop_roots();
        self.pane_drag.borrow_mut().archive_access =
            archives.contains(state.current_directory()).then(|| {
                archives
                    .read_only_reason(state.current_directory())
                    .is_none()
            });
        let drag_state_changed = self.rendered_revision != state.revision
            || self.rendered_tree_revision != state.tree_revision
            || self.rendered_selection_revision != state.selection_revision
            || self.rendered_miller_revision != state.miller_revision
            || self.rendered_view_mode != Some(state.view_mode)
            || self.pane_drag.borrow().current_directory.as_ref()
                != Some(state.current_directory());
        if drag_state_changed {
            let mut pane_drag = self.pane_drag.borrow_mut();
            pane_drag.current_directory = Some(state.current_directory().clone());
            pane_drag.selected = state.selected_paths();
        }
        let mut thumbnail_rebind = HashSet::new();
        if self.thumbnail_generation.get() != state.generation {
            self.thumbnail_generation.set(state.generation);
            thumbnail_rebind = self
                .thumbnail_ui
                .borrow_mut()
                .begin_generation(self.pane, state.generation);
        }
        if state.selection.is_marked() != self.root.has_css_class("pane-marked") {
            if state.selection.is_marked() {
                self.root.add_css_class("pane-marked");
            } else {
                self.root.remove_css_class("pane-marked");
            }
        }
        if self.rendered_active != Some(active) {
            self.rendered_active = Some(active);
            if active {
                self.root.remove_css_class("pane-inactive");
                self.root.add_css_class("pane-active");
            } else {
                self.root.remove_css_class("pane-active");
                self.root.add_css_class("pane-inactive");
            }
        }
        let path = archives.display(state.current_directory()).to_string();
        topbar::describe_location_button(&self.breadcrumb_edit, &path, &self.keymap);
        self.location_display.clone_from(&path);
        if !self.location_focus.contains_focus() && self.path_entry.text().as_str() != path {
            self.path_entry.set_text(&path);
            self.path_entry.set_position(0);
        }
        if self.rendered_breadcrumb_path.as_ref() != Some(state.current_directory())
            || self.rendered_tags_revision != tags_revision
        {
            self.rendered_breadcrumb_path = Some(state.current_directory().clone());
            while let Some(child) = self.breadcrumb_box.first_child() {
                self.breadcrumb_box.remove(&child);
            }
            let ancestors = archives.ancestors(state.current_directory());
            let parents = gtk::ListBox::new();
            parents.set_selection_mode(gtk::SelectionMode::Single);
            parents.set_activate_on_single_click(true);
            let destinations: Vec<_> = ancestors.iter().rev().skip(1).cloned().collect();
            for destination in &destinations {
                let display = archives.display(destination).to_string();
                let label = gtk::Label::new(Some(&display));
                label.set_xalign(0.0);
                label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                label.set_max_width_chars(36);
                label.set_margin_start(8);
                label.set_margin_end(8);
                label.set_margin_top(7);
                label.set_margin_bottom(7);
                let row = gtk::ListBoxRow::new();
                row.set_child(Some(&label));
                row.set_tooltip_text(Some(&display));
                row.update_property(&[gtk::accessible::Property::Label(&display)]);
                parents.append(&row);
            }
            let popover = gtk::Popover::new();
            popover.set_has_arrow(false);
            popover.add_css_class("breadcrumb-ancestors");
            let scroll = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vscrollbar_policy(gtk::PolicyType::Automatic)
                .overlay_scrolling(false)
                .propagate_natural_height(true)
                .propagate_natural_width(true)
                .min_content_width(280)
                .max_content_width(360)
                .max_content_height(320)
                .child(&parents)
                .build();
            popover.set_child(Some(&scroll));
            let input = sender.input_sender().clone();
            let pane = self.pane;
            let weak = popover.downgrade();
            parents.connect_row_activated(move |_, row| {
                if let Some(path) = destinations.get(row.index() as usize) {
                    let _ = input.send(AppMsg::NavigateExact(pane, path.clone()));
                }
                if let Some(popover) = weak.upgrade() {
                    popover.popdown();
                }
            });
            self.breadcrumb_overflow.set_visible(ancestors.len() > 1);
            self.breadcrumb_overflow.set_popover(Some(&popover));
            let visible_from = ancestors.len().saturating_sub(5);
            for (index, ancestor) in ancestors.into_iter().enumerate().skip(visible_from) {
                if index > visible_from {
                    let separator = gtk::Label::new(Some("›"));
                    separator.add_css_class("breadcrumb-separator");
                    self.breadcrumb_box.append(&separator);
                }
                let display = archives.display(&ancestor);
                let label = display
                    .file_name()
                    .map(display_name)
                    .unwrap_or_else(|| "/".to_owned());
                let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
                if archives.is_root(&ancestor) {
                    let icon = gtk::Image::from_icon_name("commander-archive-symbolic");
                    icon.set_pixel_size(13);
                    content.append(&icon);
                }
                if let Some(color) = self.tag_store.borrow().get(&ancestor.to_storage_string()) {
                    let indicator = tag_indicator();
                    apply_tag_indicator(&indicator, Some(color));
                    content.append(&indicator);
                }
                let text = gtk::Label::new(Some(&label));
                text.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                text.set_max_width_chars(18);
                let minimum = if &ancestor == state.current_directory() {
                    12
                } else {
                    5
                };
                text.set_width_chars(label.chars().count().min(minimum) as i32);
                content.append(&text);
                let button = gtk::Button::new();
                button.add_css_class("flat");
                button.add_css_class("breadcrumb-button");
                button.set_child(Some(&content));
                button.set_tooltip_text(Some(&display.to_string()));
                button.update_property(&[gtk::accessible::Property::Label(&display.to_string())]);
                if &ancestor == state.current_directory() {
                    button.add_css_class("current-folder");
                }
                let destination = ancestor.clone();
                let drop_destination = ancestor.clone();
                let pane = self.pane;
                let current = &ancestor == state.current_directory();
                install_file_drop_target(
                    &button,
                    sender,
                    Rc::clone(&self.file_drag_ui),
                    move |_| Some(drop_destination.clone()),
                    move |path| (!current).then_some(AppMsg::NavigateExact(pane, path)),
                );
                let input = sender.input_sender().clone();
                button.connect_clicked(move |_| {
                    let _ = input.send(AppMsg::NavigateExact(pane, destination.clone()));
                });
                self.breadcrumb_box.append(&button);
            }
        }
        let opening_archive = state.archive_browse.source.as_ref();
        let spinning = state.loading || opening_archive.is_some();
        if self.rendered_spinner != Some(spinning) {
            self.rendered_spinner = Some(spinning);
            self.spinner.set_visible(spinning);
            self.spinner.set_spinning(spinning);
        }
        let loading_text = state.active().listing.as_ref().map_or_else(
            || tr("Loading items…").to_owned(),
            |listing| {
                if listing.is_empty() {
                    tr("Loading items…").to_owned()
                } else {
                    tr!("Loading… {items}", items = item_count(listing.len()))
                }
            },
        );
        let loading_text = opening_archive.map_or(loading_text, |source| {
            tr!(
                "Opening {name}… · Esc to cancel",
                name = source
                    .file_name()
                    .map(display_name)
                    .unwrap_or_else(|| tr("archive").to_owned())
            )
        });
        let loading_overlay = (spinning, loading_text);
        if self.rendered_loading_overlay.as_ref() != Some(&loading_overlay) {
            self.loading_label.set_label(&loading_overlay.1);
            self.loading_revealer.set_reveal_child(loading_overlay.0);
            self.rendered_loading_overlay = Some(loading_overlay);
        }
        let miller_column = (state.view_mode == PaneViewMode::Columns)
            .then(|| state.miller_columns.last())
            .flatten();
        let status_listing = miller_column.map_or(state.active().listing.as_ref(), |column| {
            column.listing.as_ref()
        });
        let status_error = miller_column.map_or(state.listing_error.as_deref(), |column| {
            column.error.as_deref()
        });
        let mut status = if let Some(source) = opening_archive {
            tr!(
                "Opening {name}… · Esc to cancel",
                name = source
                    .file_name()
                    .map(display_name)
                    .unwrap_or_else(|| tr("archive").to_owned())
            )
        } else if let Some(listing) = status_listing {
            if listing.is_complete() {
                let item_count = if state.filter_query.is_empty() || state.filtering {
                    item_count(listing.len())
                } else {
                    tr!(
                        "{count} of {items}",
                        count = listing.len(),
                        items = item_count(listing.source_len())
                    )
                };
                pane_status(state, active, item_count)
            } else {
                tr!("Loading… {items}", items = item_count(listing.len()))
            }
        } else if status_error.is_some() {
            tr("Folder unavailable").to_owned()
        } else {
            tr("Loading…").to_owned()
        };
        // Keep the actionable summary intact when a narrow split hides the total.
        let selection_count =
            (!spinning && !self.pane_drag.borrow().selected.is_empty()).then(|| {
                let summary = selection_summary(
                    state.selection.is_marked(),
                    state.selection.len(),
                    &state.selection_size_label(),
                );
                std::mem::replace(&mut status, summary)
            });
        if archives.contains(state.current_directory()) && opening_archive.is_none() {
            status.push_str(
                if archives
                    .read_only_reason(state.current_directory())
                    .is_some()
                {
                    tr(" · Archive · read-only")
                } else {
                    tr(" · Archive")
                },
            );
        }
        let next_status = (selection_count, status);
        if drag_state_changed || self.rendered_status != next_status {
            let (count, summary) = &next_status;
            let full = count
                .as_ref()
                .map_or_else(|| summary.clone(), |count| format!("{count} · {summary}"));
            let tooltip = archives
                .read_only_reason(state.current_directory())
                .map_or_else(|| full.clone(), |reason| format!("{full}\n{reason}"));
            self.review
                .render(state, drag_state_changed, count.as_deref(), &tooltip);
            self.status.set_label(summary);
            self.rendered_status = next_status;
        }
        let free_key = (state.current_directory().clone(), state.revision);
        if self.rendered_free_space.as_ref() != Some(&free_key) {
            self.rendered_free_space = Some(free_key);
            let dir = state.current_directory();
            let free_bytes = if !crate::gvfs_fs::under_gvfs(dir) && !archives.contains(dir) {
                dualpane_platform::available_space(dir.as_path())
                    .ok()
                    .flatten()
            } else {
                None
            };
            if let Some(bytes) = free_bytes {
                let formatted = tr!("{size} free", size = format_size(bytes, EntryKind::File));
                self.free_space_label.set_label(&formatted);
                self.free_space_label
                    .set_tooltip_text(Some(&tr!("Available disk space: {formatted}", formatted)));
                self.free_space_label.set_visible(true);
            } else {
                self.free_space_label.set_visible(false);
            }
        }
        let has_filter = !state.filter_query.is_empty();
        self.filter_revealer.set_reveal_child(has_filter);
        if has_filter {
            let summary = if let Some(listing) = status_listing
                && listing.is_complete()
                && !state.filtering
            {
                tr!(
                    "Filtered by “{query}” · {count} of {items}",
                    query = state.filter_query,
                    count = listing.len(),
                    items = item_count(listing.source_len())
                )
            } else {
                tr!("Filtering by “{query}”…", query = state.filter_query)
            };
            if self.filter_label.text().as_str() != summary {
                self.filter_label.set_label(&summary);
            }
        }
        let empty = (state.view_mode != PaneViewMode::Columns
            && !spinning
            && (status_error.is_some()
                || status_listing
                    .is_some_and(|listing| listing.is_complete() && listing.is_empty())))
        .then(|| {
            Placeholder::for_folder(state.current_directory(), status_error, &state.filter_query)
        });
        if self.rendered_empty != empty {
            // Fill it only once it is visible: GTK keeps the measured size of a
            // hidden box, and the new message would get the width of the last one.
            self.empty_state.set_visible(empty.is_some());
            if let Some(placeholder) = &empty {
                placeholder.render(&self.empty_state, self.pane, sender);
            }
            self.rendered_empty = empty;
        }
        self.git.render(state.git.info.as_ref());
        if self.rendered_sort != Some(state.sort)
            || self.rendered_view_mode != Some(state.view_mode)
        {
            self.sort_menu.render(state.sort, state.view_mode);
        }
        if self.rendered_view_mode != Some(state.view_mode) {
            self.rendered_view_mode = Some(state.view_mode);
            self.rendered_cursor = None;
            self.view_stack
                .set_visible_child_name(state.view_mode.name());
        }
        let tags_changed = self.rendered_tags_revision != tags_revision;
        if tags_changed {
            self.rendered_tags_revision = tags_revision;
        }
        if self.rendered_miller_revision != state.miller_revision
            || self.rendered_selection_revision != state.selection_revision
            || tags_changed
        {
            self.rendered_miller_revision = state.miller_revision;
            self.render_miller(state, active, tags_changed, archives, sender);
        }
        if drag_state_changed {
            let mut models = self.review.models.borrow_mut();
            models.clear();
            if state.view_mode == PaneViewMode::Columns {
                models.extend(
                    self.miller_columns
                        .iter()
                        .filter_map(|column| column.model.clone()),
                );
            } else {
                models.push(self.model.clone());
            }
        }
        if self.rendered_sort != Some(state.sort) {
            self.rendered_sort = Some(state.sort);
            // Sync column sort arrows for sortable columns.
            let column = ColumnKind::ALL
                .into_iter()
                .find(|kind| kind.sort_key() == Some(state.sort.key))
                .and_then(|kind| header_column(&self.column_view, kind));
            self.syncing_sort_headers.set(true);
            self.column_view.sort_by_column(
                column.as_ref(),
                match state.sort.direction {
                    SortDirection::Ascending => gtk::SortType::Ascending,
                    SortDirection::Descending => gtk::SortType::Descending,
                },
            );
            self.syncing_sort_headers.set(false);
        }
        let glob_state = (state.glob_open, state.glob_select, state.glob_query.clone());
        if self.rendered_glob.as_ref() != Some(&glob_state) {
            self.rendered_glob = Some(glob_state);
            self.glob_revealer.set_reveal_child(state.glob_open);
            self.glob_label.set_label(if state.glob_select {
                tr("Select glob")
            } else {
                tr("Deselect glob")
            });
            self.glob_entry.set_tooltip_text(Some(if state.glob_select {
                tr("Add matching entries to the selection")
            } else {
                tr("Remove matching entries from the selection")
            }));
            if self.glob_entry.text().as_str() != state.glob_query {
                self.glob_entry.set_text(&state.glob_query);
            }
            if state.glob_open {
                self.glob_entry.grab_focus();
            }
        }

        if self.rendered_tabs_revision != state.tabs_revision || tags_changed {
            self.rendered_tabs_revision = state.tabs_revision;
            self.render_tabs(state, archives, sender);
        }
        let resized = self.rendered_text_scale != text_size::scale();
        if resized || self.rendered_list_columns.as_ref() != Some(list_columns) {
            self.rendered_text_scale = text_size::scale();
            let inline_changed = self
                .rendered_list_columns
                .as_ref()
                .is_none_or(|prev| prev.inline_folder_sizes != list_columns.inline_folder_sizes);
            self.rendered_list_columns = Some(list_columns.clone());
            self.inline_folder_sizes_enabled
                .set(list_columns.inline_folder_sizes);
            self.syncing_columns.set(true);
            for kind in ColumnKind::ALL {
                if let Some(column) = header_column(&self.column_view, kind) {
                    column.set_visible(kind.is_visible(list_columns));
                    if let Some(&width) = list_columns.widths.get(kind.id())
                        && width >= 40
                    {
                        column.set_fixed_width(width);
                    } else if resized {
                        column.set_fixed_width(default_column_width(kind));
                    }
                }
            }
            if !list_columns.order.is_empty() {
                let mut target_pos = 0_u32;
                for id in &list_columns.order {
                    if let Some(kind) = ColumnKind::ALL.into_iter().find(|k| k.id() == id)
                        && let Some(column) = header_column(&self.column_view, kind)
                    {
                        let current_pos = (0..self.column_view.columns().n_items()).find(|&idx| {
                            self.column_view
                                .columns()
                                .item(idx)
                                .and_downcast::<gtk::ColumnViewColumn>()
                                .and_then(|c| c.id())
                                .is_some_and(|cid| cid == kind.id())
                        });
                        if current_pos != Some(target_pos) {
                            self.column_view.remove_column(&column);
                            self.column_view.insert_column(target_pos, &column);
                        }
                        target_pos += 1;
                    }
                }
            }
            self.syncing_columns.set(false);
            if inline_changed {
                self.model.refresh_visible();
            }
        }
        if self.rendered_folder_sizes_revision != folder_sizes_revision {
            self.rendered_folder_sizes_revision = folder_sizes_revision;
            self.folder_sizes.borrow_mut().clone_from(folder_sizes);
            self.model.refresh_visible();
        }
        if self.rendered_revision != state.revision {
            if self.rendered_scroll_restore != state.scroll_restore_epoch {
                self.restoring_scroll.set(true);
            }
            self.rendered_revision = state.revision;
            let listing = state.active().listing.clone();
            let complete = listing
                .as_ref()
                .is_some_and(|listing| listing.is_complete());
            let populated = listing.as_ref().is_some_and(|listing| !listing.is_empty());
            self.metadata_request_pending.set(false);
            let model_started = Instant::now();
            self.model.set_listing(listing);
            if state.uses_tree_rows() {
                self.model.set_tree_expansion(&state.tree_expansion);
            }
            self.rendered_tree_revision = state.tree_revision;
            tracing::debug!(
                pane = self.pane.log_name(),
                elapsed_ms = model_started.elapsed().as_secs_f64() * 1_000.0,
                "listing model swapped"
            );
            self.rendered_metadata_revision = state.metadata_revision;
            self.rendered_cursor = None;
            if populated {
                self.schedule_paint(complete, started, sender);
            }
        }
        if tags_changed {
            self.model.refresh_visible();
        }
        if self.rendered_tree_revision != state.tree_revision
            || (!state.uses_tree_rows() && self.model.has_tree_rows())
        {
            self.rendered_tree_revision = state.tree_revision;
            if state.uses_tree_rows() {
                self.model.set_tree_expansion(&state.tree_expansion);
            } else {
                self.model
                    .set_tree_expansion(&crate::features::list_tree::TreeExpansionState::default());
            }
            if state.view_mode == PaneViewMode::List {
                // Keep GTK focus anchored to the pane's current cursor row if the
                // expanded/collapsed folder itself was rebound.
                self.rendered_cursor = None;
            }
        }
        if self.rendered_metadata_revision != state.metadata_revision {
            self.rendered_metadata_revision = state.metadata_revision;
            self.metadata_request_pending.set(false);
            if let Some(listing) = state.active().listing.clone() {
                self.model.update_metadata(listing);
            }
            if state.view_mode == PaneViewMode::List
                && let Some(row) = self.model.first_unhydrated_visible_row()
                && !self.metadata_request_pending.replace(true)
            {
                let _ = sender
                    .input_sender()
                    .send(AppMsg::MetadataVisible(self.pane, row));
            }
        }
        if self.rendered_selection_revision != state.selection_revision {
            self.rendered_selection_revision = state.selection_revision;
            self.model.set_stable_selection(&state.selection);
        }
        if !thumbnail_rebind.is_empty() {
            // Metadata-only updates preserve other rows; restart any thumbnail work
            // cancelled with the old generation without rebinding the whole grid.
            self.model.refresh_paths(&thumbnail_rebind);
        }
        if let Some((row, _)) = self.rendered_cursor
            && cursor_row.is_some()
            && self.model.live_row(row) != cursor_row
            && let Some((view, adjustment)) = &scroll_view
            && files_focused
        {
            // The focused row was rebound. GTK focuses and shows a neighbour
            // instead, so return the focus without moving the view.
            self.rendered_cursor = None;
            if self.rendered_scroll_restore == state.scroll_restore_epoch
                && !self.cursor_scroll.get()
            {
                self.hold_scroll(shown_scroll);
                restoring = true;
                restore_scroll_after_layout(
                    &self.scroll_restore,
                    view,
                    adjustment,
                    self.held_scroll,
                    &self.restoring_scroll_timers,
                );
            }
        }
        if active && self.rendered_focus_files_epoch != state.focus_files_epoch {
            self.rendered_focus_files_epoch = state.focus_files_epoch;
            self.focus_files(state);
        }
        if self.rendered_scroll_restore != state.scroll_restore_epoch && !state.loading {
            self.rendered_scroll_restore = state.scroll_restore_epoch;
            self.restoring_scroll.set(false);
            let (view, adjustment) = scroll_view.clone().unwrap_or_else(|| {
                (
                    self.miller_box.clone().upcast(),
                    self.miller_hadjustment.clone(),
                )
            });
            let value = if hold_scroll {
                self.held_scroll
            } else if state.view_mode == PaneViewMode::Columns {
                f64::from(state.miller_scroll_x)
            } else {
                f64::from(state.scroll_y)
            };
            // A cursor that just moved shows itself in the replaced rows.
            if if hold_scroll {
                !self.cursor_scroll.get()
            } else {
                value > 0.0
            } {
                restoring = true;
                restore_scroll_after_layout(
                    &self.scroll_restore,
                    &view,
                    &adjustment,
                    value,
                    &self.restoring_scroll_timers,
                );
            }
        }
        let cursor_state = (state.cursor_row, active);
        if self.rendered_cursor != Some(cursor_state)
            && (!active || self.rendered_scroll_restore == state.scroll_restore_epoch)
        {
            self.rendered_cursor = Some(cursor_state);
            if active && state.cursor_row < self.model.n_items() {
                if !restoring && let Some((view, _)) = &scroll_view {
                    // The cursor moved: show it, whatever was being restored.
                    self.scroll_restore.borrow_mut().take();
                    self.cursor_scroll.set(true);
                    let frames = Cell::new(0);
                    let cursor_scroll = Rc::clone(&self.cursor_scroll);
                    view.add_tick_callback(move |_, _| {
                        // GTK lays out after these callbacks, so the second one
                        // follows the scrolling.
                        frames.set(frames.get() + 1);
                        if frames.get() < 2 {
                            return glib::ControlFlow::Continue;
                        }
                        cursor_scroll.set(false);
                        glib::ControlFlow::Break
                    });
                }
                match state.view_mode {
                    PaneViewMode::List => self.column_view.scroll_to(
                        state.cursor_row,
                        None,
                        gtk::ListScrollFlags::FOCUS,
                        None,
                    ),
                    PaneViewMode::Grid => self.grid_view.scroll_to(
                        state.cursor_row,
                        gtk::ListScrollFlags::FOCUS,
                        None,
                    ),
                    PaneViewMode::Columns => {}
                }
            }
        }
        if active && self.rendered_reveal_epoch != state.reveal_epoch {
            self.rendered_reveal_epoch = state.reveal_epoch;
            self.reveal_cursor(state);
        }
        let elapsed = u64::try_from(render_started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.max_render_ns
            .set(self.max_render_ns.get().max(elapsed));
    }

    /// Remembers where the view was before its rows changed. While an earlier
    /// change is still being restored, the position on screen is not the user's.
    fn hold_scroll(&mut self, shown: f64) {
        if self.scroll_restore.borrow().is_none() {
            self.held_scroll = shown;
        }
    }

    fn reveal_cursor(&self, state: &PaneState) {
        let row = state.cursor_row;
        let (model, view): (_, gtk::Widget) = match state.view_mode {
            PaneViewMode::List => (self.model.clone(), self.column_view.clone().upcast()),
            PaneViewMode::Grid => (self.model.clone(), self.grid_view.clone().upcast()),
            PaneViewMode::Columns => {
                let Some(column) = self.miller_columns.last() else {
                    return;
                };
                let Some((model, view)) = column.model.as_ref().zip(column.view.as_ref()) else {
                    return;
                };
                (model.clone(), view.clone().upcast())
            }
        };
        let Some((target, _)) = model.row_target(row) else {
            return;
        };
        let root = self.root.downgrade();
        let view = view.downgrade();
        let restoring = Rc::clone(&self.restoring_scroll_timers);
        // Restore the folder scroll first, then wait for the destination view's
        // first allocation. A new Miller column can still be 0 × 0 at this point.
        glib::timeout_add_local_once(Duration::from_millis(60), move || {
            let Some(view) = view.upgrade() else {
                return;
            };
            view.add_tick_callback(move |view, _| {
                let Some(root) = root
                    .upgrade()
                    .filter(|root| root.has_css_class("pane-active"))
                else {
                    return glib::ControlFlow::Break;
                };
                let still_selected = model.is_selected(row)
                    && model
                        .row_target(row)
                        .is_some_and(|(path, _)| path == target);
                if !still_selected || !view.is_visible() || !root.is_visible() {
                    return glib::ControlFlow::Break;
                }
                if view.width() == 0 || view.height() == 0 || restoring.get() > 0 {
                    return glib::ControlFlow::Continue;
                }
                if let Some(view) = view.downcast_ref::<gtk::ColumnView>() {
                    view.scroll_to(row, None, gtk::ListScrollFlags::FOCUS, None);
                } else if let Some(view) = view.downcast_ref::<gtk::GridView>() {
                    view.scroll_to(row, gtk::ListScrollFlags::FOCUS, None);
                } else if let Some(view) = view.downcast_ref::<gtk::ListView>() {
                    view.scroll_to(row, gtk::ListScrollFlags::FOCUS, None);
                }
                glib::ControlFlow::Break
            });
        });
    }

    pub(super) fn render_miller(
        &mut self,
        state: &PaneState,
        active: bool,
        tags_changed: bool,
        archives: &archive_browser::ArchiveLocations,
        sender: &ComponentSender<AppModel>,
    ) {
        if state.miller_columns.len() > self.rendered_miller_columns {
            self.miller_reveal_pending.set(true);
        }
        self.rendered_miller_columns = state.miller_columns.len();
        let reusable = self
            .miller_columns
            .iter()
            .zip(&state.miller_columns)
            .take_while(|(widgets, column)| {
                widgets.path == column.path && widgets.model.is_some() == column.listing.is_some()
            })
            .count();
        while self.miller_columns.len() > reusable {
            if let Some(column) = self.miller_columns.pop() {
                self.miller_box.remove(&column.container);
            }
        }
        let created_from = self.miller_columns.len();
        for (column_index, column) in state
            .miller_columns
            .iter()
            .enumerate()
            .skip(self.miller_columns.len())
        {
            let container = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            container.add_css_class("miller-column");
            container.set_width_request(column.width);
            container.set_hexpand(false);
            container.set_vexpand(true);
            let drop_path = column.path.clone();
            install_file_drop_target(
                &container,
                sender,
                self.file_drag_ui.clone(),
                move |_| Some(drop_path.clone()),
                |_| None,
            );
            let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
            body.set_hexpand(true);
            body.set_overflow(gtk::Overflow::Hidden);
            let heading = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            heading.add_css_class("miller-column-heading");
            heading.append(&gtk::Image::from_icon_name(
                if archives.is_root(&column.path) {
                    "commander-archive-symbolic"
                } else {
                    "commander-folder-symbolic"
                },
            ));
            let display = archives.display(&column.path);
            let title = gtk::Label::new(Some(
                &display
                    .file_name()
                    .map_or_else(|| tr("File System").to_owned(), display_name),
            ));
            title.set_xalign(0.0);
            title.set_hexpand(true);
            title.set_width_chars(1);
            title.set_max_width_chars(1);
            title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            heading.set_tooltip_text(Some(&display.to_string()));
            let count = gtk::Label::new(None);
            count.add_css_class("miller-column-count");
            heading.append(&title);
            heading.append(&count);
            body.append(&heading);
            let placeholder = gtk::Box::new(gtk::Orientation::Vertical, 8);
            placeholder.add_css_class("miller-placeholder");
            placeholder.set_vexpand(true);
            placeholder.set_valign(gtk::Align::Center);
            let rows = Rc::new(MillerRows::default());
            let (model, view, scroll) = if let Some(listing) = column.listing.clone() {
                let model = ListingListModel::new();
                model.set_listing(Some(listing));
                let input = sender.input_sender().clone();
                let pane = self.pane;
                let path = column.path.clone();
                let selection_rows = Rc::clone(&rows);
                model.set_selection_callback(move |selection, row| {
                    // GTK reports ranges in ascending order. The focused row
                    // identifies the clicked endpoint, including upward ranges.
                    let row = selection_rows.focused_row().or(row);
                    let _ = input.send(AppMsg::MillerSelectionChanged {
                        pane,
                        column: column_index,
                        path: path.clone(),
                        selection,
                        row,
                    });
                });
                let factory = build_column_browser_factory(
                    Rc::clone(&rows),
                    Rc::clone(&self.tag_store),
                    Rc::clone(&self.pane_drag),
                    Rc::clone(&self.file_drag_ui),
                    self.pane,
                    sender,
                );
                let view = gtk::ListView::new(Some(model.clone()), Some(factory));
                view.update_property(&[
                    gtk::accessible::Property::Label(&tr!("Files in {path}", path = column.path)),
                    gtk::accessible::Property::MultiSelectable(true),
                ]);
                view.add_css_class("column-browser");
                let focus = gtk::EventControllerFocus::new();
                let input = sender.input_sender().clone();
                let focus_path = column.path.clone();
                focus.connect_enter(move |_| {
                    let _ = input.send(AppMsg::MillerFocusColumn(pane, focus_path.clone()));
                });
                view.add_controller(focus);
                // GTK couples single-click activation to selection on hover.
                // Keep its normal selection behavior and activate folders only
                // after an explicit, unmodified click has been released.
                view.set_single_click_activate(false);
                view.set_hexpand(true);
                view.set_vexpand(true);
                let input = sender.input_sender().clone();
                view.connect_activate(move |_, position| {
                    let _ = input.send(AppMsg::MillerOpen(pane, column_index, position));
                });
                let folder_click = gtk::GestureClick::new();
                folder_click.set_name(Some("miller-folder-click"));
                folder_click.set_button(1);
                // Bubble after GTK's row selection so opening the folder is the
                // last action. A claimed drag cancels this click gesture.
                folder_click.set_propagation_phase(gtk::PropagationPhase::Bubble);
                let input = sender.input_sender().clone();
                let weak_view = view.downgrade();
                let click_model = model.clone();
                let pane_drag = Rc::clone(&self.pane_drag);
                folder_click.connect_released(move |gesture, count, x, y| {
                    if count != 1
                        || gesture.current_event_state().intersects(
                            gdk::ModifierType::CONTROL_MASK
                                | gdk::ModifierType::SHIFT_MASK
                                | gdk::ModifierType::ALT_MASK
                                | gdk::ModifierType::SUPER_MASK
                                | gdk::ModifierType::META_MASK,
                        )
                    {
                        return;
                    }
                    let Some(view) = weak_view.upgrade() else {
                        return;
                    };
                    let Some(mut picked) = view.pick(x, y, gtk::PickFlags::DEFAULT) else {
                        return;
                    };
                    loop {
                        if let Some(path) = pane_drag.borrow().folder_for_widget(&picked) {
                            if let Some(listing) = click_model.listing()
                                && path.parent().as_ref() == Some(listing.parent())
                                && let Some(position) = listing
                                    .rows()
                                    .position(|entry| Some(entry.name()) == path.file_name())
                            {
                                let _ = input.send(AppMsg::MillerOpen(
                                    pane,
                                    column_index,
                                    position as u32,
                                ));
                            }
                            break;
                        }
                        if picked == view {
                            break;
                        }
                        let Some(parent) = picked.parent() else {
                            break;
                        };
                        picked = parent;
                    }
                });
                view.add_controller(folder_click);
                let double_click = gtk::GestureClick::new();
                double_click.set_button(1);
                double_click.set_propagation_phase(gtk::PropagationPhase::Capture);
                let input = sender.input_sender().clone();
                let weak_view = view.downgrade();
                double_click.connect_pressed(move |gesture, count, x, y| {
                    if count == 2
                        && !gesture.current_event_state().intersects(
                            gdk::ModifierType::CONTROL_MASK
                                | gdk::ModifierType::SHIFT_MASK
                                | gdk::ModifierType::ALT_MASK,
                        )
                        && let Some(view) = weak_view.upgrade()
                        && let Some((path, kind)) = context_target_at(view.upcast_ref(), x, y)
                        && !kind.is_directory()
                    {
                        let _ = input.send(AppMsg::MillerActivateFile(pane, path, kind));
                    }
                });
                view.add_controller(double_click);
                install_file_context_menu(
                    &view,
                    pane,
                    sender,
                    self.keymap.clone(),
                    Rc::clone(&self.custom_tool_store),
                    Rc::clone(&self.pane_drag),
                    Rc::clone(&self.tag_store),
                );
                let scroll = gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .vscrollbar_policy(gtk::PolicyType::Automatic)
                    .hexpand(true)
                    .vexpand(true)
                    .child(&view)
                    .build();
                let column_path = Rc::new(RefCell::new(Some(column.path.clone())));
                observe_scroll(
                    &scroll,
                    &scroll.vadjustment(),
                    self.pane,
                    false,
                    column_path,
                    self.restoring_scroll.clone(),
                    self.restoring_scroll_timers.clone(),
                    sender.input_sender(),
                );
                if column.scroll_y > 0 {
                    restore_scroll_after_layout(
                        &ScrollRestore::default(),
                        &scroll,
                        &scroll.vadjustment(),
                        f64::from(column.scroll_y),
                        &self.restoring_scroll_timers,
                    );
                }
                body.append(&scroll);
                (Some(model), Some(view), Some(scroll))
            } else {
                (None, None, None)
            };
            body.append(&placeholder);
            container.append(&body);
            install_miller_resize_handle(
                &container,
                self.pane,
                &column.path,
                sender.input_sender(),
            );
            self.miller_box.append(&container);
            self.miller_columns.push(MillerColumnWidgets {
                path: column.path.clone(),
                container,
                model,
                view,
                rows,
                count,
                placeholder,
                scroll,
                rendered_empty: None,
            });
        }
        // An earlier refresh may still be restoring the columns' positions.
        let scrolling = self.restoring_scroll_timers.get() > 0;
        for (index, (widgets, column)) in self
            .miller_columns
            .iter_mut()
            .zip(&state.miller_columns)
            .enumerate()
        {
            widgets.container.set_width_request(column.width);
            let deepest = index + 1 == state.miller_columns.len();
            if deepest {
                widgets.container.add_css_class("miller-current");
            } else {
                widgets.container.remove_css_class("miller-current");
            }
            widgets.count.set_label(
                &column
                    .listing
                    .as_ref()
                    .map_or_else(String::new, |listing| format!("{}", listing.len())),
            );
            widgets.count.set_tooltip_text(
                column
                    .listing
                    .as_ref()
                    .map(|listing| item_count(listing.len()))
                    .as_deref(),
            );
            let empty = column
                .listing
                .as_ref()
                .is_none_or(|listing| listing.is_empty());
            let placeholder = empty.then(|| {
                if column.loading {
                    Placeholder::Loading
                } else {
                    let query = if deepest {
                        state.filter_query.as_str()
                    } else {
                        ""
                    };
                    Placeholder::for_folder(&column.path, column.error.as_deref(), query)
                }
            });
            // Visible before it is filled, as above.
            widgets.placeholder.set_visible(empty);
            if widgets.rendered_empty != placeholder {
                if let Some(content) = &placeholder {
                    content.render(&widgets.placeholder, self.pane, sender);
                }
                widgets.rendered_empty = placeholder;
            }
            if let Some(scroll) = &widgets.scroll {
                scroll.set_visible(!empty);
            }
            if let Some((model, listing)) = widgets.model.as_ref().zip(column.listing.clone()) {
                // GTK resets its focus tracker when rows are replaced. Remember
                // the focused entry before a refresh can bind that row to a
                // different file, including in an ancestor column.
                let focused = widgets.rows.focused_row().and_then(|row| {
                    let previous = model.listing()?;
                    let entry = previous.row(row as usize)?;
                    Some(SelectionKey::for_entry(previous.parent(), entry))
                });
                if self.rendered_scroll_restore != state.scroll_restore_epoch {
                    self.restoring_scroll.set(true);
                }
                let shown_scroll = widgets
                    .scroll
                    .as_ref()
                    .filter(|scroll| state.scroll_hold && !scrolling && scroll.is_mapped())
                    .map(|scroll| scroll.vadjustment().value());
                model.set_listing(Some(Arc::clone(&listing)));
                if index < created_from
                    && self.rendered_scroll_restore != state.scroll_restore_epoch
                    && (shown_scroll.is_some() || column.scroll_y > 0)
                    && let Some(scroll) = &widgets.scroll
                {
                    restore_scroll_after_layout(
                        &ScrollRestore::default(),
                        scroll,
                        &scroll.vadjustment(),
                        shown_scroll.unwrap_or(f64::from(column.scroll_y)),
                        &self.restoring_scroll_timers,
                    );
                }
                if tags_changed {
                    model.refresh_visible();
                }
                let mut selection = state.selection.clone();
                if !selection.is_empty() {
                    let available = view_position::selected_keys(&selection, &listing).collect();
                    selection.retain_available(&available);
                }
                // The open branch is a navigation hint, not a GTK selection.
                // Each column's model contains only its actually selected items.
                widgets
                    .rows
                    .set_navigation_row((!deepest).then_some(column.selected_row).flatten());
                model.set_stable_selection(&selection);
                if let Some(key) = focused
                    && let Some(view) = &widgets.view
                    && let Some(row) = listing.row_of(key.name()).or(column.selected_row)
                    && widgets.rows.focused_row() != Some(row)
                {
                    view.scroll_to(row, gtk::ListScrollFlags::FOCUS, None);
                    view.grab_focus();
                }
            }
        }
        let adjustment = self.miller_hadjustment.clone();
        let reveal_pending = Rc::clone(&self.miller_reveal_pending);
        glib::idle_add_local_once(move || {
            adjustment.set_value(miller_scroll_target(
                adjustment.value(),
                adjustment.lower(),
                adjustment.upper(),
                adjustment.page_size(),
                reveal_pending.replace(false),
            ));
        });
        let active_column = state.active_miller_column();
        let cursor = active_column
            .map(|index| &state.miller_columns[index])
            .map(|column| (column.path.clone(), column.selected_row));
        if self.rendered_miller_cursor != cursor {
            // Refreshes, tags and async listings must not take focus from a text field.
            let file_focus = self
                .root
                .root()
                .and_downcast::<gtk::Window>()
                .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window))
                .is_none_or(|focus| {
                    widget_has_ancestor_css_class(
                        &focus,
                        &["file-list", "file-grid", "column-browser"],
                    )
                });
            if !active || self.rendered_scroll_restore == state.scroll_restore_epoch {
                self.rendered_miller_cursor = cursor;
                if active
                    && file_focus
                    && let Some(index) = active_column
                    && let Some((view, row)) = self
                        .miller_columns
                        .get(index)
                        .and_then(|column| column.view.as_ref())
                        .zip(state.miller_columns[index].selected_row)
                {
                    view.scroll_to(row, gtk::ListScrollFlags::FOCUS, None);
                    view.grab_focus();
                }
            }
        }
    }

    pub(super) fn render_tabs(
        &self,
        state: &PaneState,
        archives: &archive_browser::ArchiveLocations,
        sender: &ComponentSender<AppModel>,
    ) {
        while let Some(child) = self.tab_bar.first_child() {
            self.tab_bar.remove(&child);
        }
        for (index, tab) in state.tabs.iter().enumerate() {
            let display = archives.display(&tab.path);
            let label = display
                .file_name()
                .and_then(OsStr::to_str)
                .filter(|name| !name.is_empty())
                .unwrap_or("/");
            let pill = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            pill.add_css_class("pane-tab");
            if index == state.active_tab {
                pill.add_css_class("pane-tab-active");
            }
            pill.set_hexpand(false);
            pill.set_halign(gtk::Align::Start);

            let select = gtk::Button::new();
            select.add_css_class("flat");
            select.add_css_class("tab-select");
            select.set_hexpand(true);
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 7);
            let icon = gtk::Image::from_icon_name(if archives.is_root(&tab.path) {
                "commander-archive-symbolic"
            } else {
                "commander-folder-symbolic"
            });
            icon.set_pixel_size(13);
            let tag_color = self
                .tag_store
                .borrow()
                .get(&tab.path.to_storage_string())
                .cloned();
            apply_tab_tag(&pill, &icon, tag_color.as_deref());
            let tab_label = gtk::Label::new(Some(label));
            tab_label.set_hexpand(false);
            tab_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            tab_label.set_max_width_chars(18);
            tab_label.set_single_line_mode(true);
            content.append(&icon);
            content.append(&tab_label);
            select.set_child(Some(&content));
            select.set_tooltip_text(Some(&display.to_string()));
            select.update_property(&[gtk::accessible::Property::Label(label)]);
            context_menu::install_tab_context_menu(
                &pill,
                &self.root,
                context_menu::TabFolderTarget {
                    pane: self.pane,
                    path: tab.path.clone(),
                },
                self.keymap.clone(),
                Rc::clone(&self.custom_tool_store),
                Rc::clone(&self.tag_store),
                sender.input_sender().clone(),
                {
                    let pane_state = self.pane_drag.clone();
                    let location = action_policy::Location::from_archive(
                        archives
                            .contains(&tab.path)
                            .then(|| archives.read_only_reason(&tab.path).is_none()),
                    );
                    move || action_policy::Context {
                        location,
                        items: 1,
                        ..pane_state.borrow().actions
                    }
                },
            );
            let drop_destination = tab.path.clone();
            let pane = self.pane;
            let current = index == state.active_tab;
            install_file_drop_target(
                &pill,
                sender,
                Rc::clone(&self.file_drag_ui),
                move |_| Some(drop_destination.clone()),
                move |_| (!current).then_some(AppMsg::SelectTab(pane, index)),
            );
            let input = sender.input_sender().clone();
            select.connect_clicked(move |_| {
                let _ = input.send(AppMsg::SelectTab(pane, index));
            });

            let close = icon_button("commander-x-symbolic", tr("Close tab"));
            close.add_css_class("flat");
            close.add_css_class("tab-close");
            close.set_valign(gtk::Align::Center);
            let pane = self.pane;
            connect_button(&close, sender, move || AppMsg::CloseTabAt(pane, index));

            pill.append(&select);
            pill.append(&close);
            self.tab_bar.append(&pill);
        }
    }

    pub(super) fn schedule_paint(
        &self,
        complete: bool,
        started: Instant,
        sender: &ComponentSender<AppModel>,
    ) {
        self.pending_complete.set(complete);
        if self.paint_pending.replace(true) {
            return;
        }
        tracing::debug!(
            pane = self.pane.log_name(),
            complete,
            mapped = self.column_view.is_mapped(),
            visible = self.column_view.is_visible(),
            "scheduled listing paint probe"
        );
        let pending = Rc::clone(&self.paint_pending);
        let pending_complete = Rc::clone(&self.pending_complete);
        let input = sender.input_sender().clone();
        let pane = self.pane;
        self.column_view.add_tick_callback(move |_, clock| {
            let handler = Rc::new(RefCell::new(None));
            let handler_for_callback = Rc::clone(&handler);
            let pending = Rc::clone(&pending);
            let pending_complete = Rc::clone(&pending_complete);
            let input = input.clone();
            let id = clock.connect_after_paint(move |clock| {
                if pending.replace(false) {
                    tracing::debug!(pane = pane.log_name(), "listing paint probe fired");
                    let _ = input.send(AppMsg::FramePainted {
                        pane,
                        complete: pending_complete.get(),
                        elapsed: started.elapsed(),
                    });
                }
                if let Some(id) = handler_for_callback.borrow_mut().take() {
                    clock.disconnect(id);
                }
            });
            *handler.borrow_mut() = Some(id);
            glib::ControlFlow::Break
        });
        self.column_view.queue_draw();
    }

    pub(super) fn start_scroll_benchmark(&self, sender: &ComponentSender<AppModel>) {
        tracing::debug!(pane = self.pane.log_name(), "starting scroll benchmark");
        self.bound_rows.set(0);
        self.max_bind_ns.set(0);
        self.max_render_ns.set(0);
        let intervals = Rc::new(RefCell::new(Vec::new()));
        let scrolling = Rc::new(Cell::new(true));
        let last_frame = Rc::new(Cell::new(0_i64));
        {
            let intervals = Rc::clone(&intervals);
            let scrolling = Rc::clone(&scrolling);
            let last_frame = Rc::clone(&last_frame);
            self.column_view.add_tick_callback(move |_, clock| {
                if !scrolling.get() {
                    return glib::ControlFlow::Break;
                }
                let frame_time = clock.frame_time();
                let previous = last_frame.replace(frame_time);
                if previous > 0 {
                    intervals
                        .borrow_mut()
                        .push((frame_time - previous) as f64 / 1_000.0);
                }
                glib::ControlFlow::Continue
            });
        }

        let step = Rc::new(Cell::new(0_u32));
        let pane = self.pane;
        let input = sender.input_sender().clone();
        let max_bind_ns = Rc::clone(&self.max_bind_ns);
        let max_render_ns = Rc::clone(&self.max_render_ns);
        let max_scroll_ns = Rc::new(Cell::new(0_u64));
        let max_scroll_ns_for_callback = Rc::clone(&max_scroll_ns);
        let bound_rows = Rc::clone(&self.bound_rows);
        let column_view = self.column_view.clone();
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let current = step.get();
            if current.is_multiple_of(30) {
                tracing::debug!(
                    pane = pane.log_name(),
                    step = current,
                    "scroll benchmark progress"
                );
            }
            if current >= SCROLL_BENCHMARK_STEPS {
                scrolling.set(false);
                let metrics = ScrollMetrics::from_samples(
                    &intervals.borrow(),
                    max_bind_ns.get(),
                    max_render_ns.get(),
                    max_scroll_ns.get(),
                    bound_rows.get(),
                );
                let _ = input.send(AppMsg::ScrollFinished(pane, metrics));
                return glib::ControlFlow::Break;
            }
            let callback_started = Instant::now();
            let half = SCROLL_BENCHMARK_STEPS / 2;
            let position = if current < half {
                current.saturating_mul(SCROLL_ROWS_PER_STEP)
            } else {
                (SCROLL_BENCHMARK_STEPS - current).saturating_mul(SCROLL_ROWS_PER_STEP)
            };
            column_view.scroll_to(position, None, gtk::ListScrollFlags::NONE, None);
            let elapsed = u64::try_from(callback_started.elapsed().as_nanos()).unwrap_or(u64::MAX);
            max_scroll_ns_for_callback.set(max_scroll_ns_for_callback.get().max(elapsed));
            step.set(current + 1);
            glib::ControlFlow::Continue
        });
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ScrollMetrics {
    pub(super) p95_frame_ms: f64,
    pub(super) dropped_frames: usize,
    pub(super) max_bind_us: f64,
    pub(super) max_render_us: f64,
    pub(super) max_scroll_us: f64,
    pub(super) bound_rows: u64,
}

impl ScrollMetrics {
    pub(super) fn from_samples(
        samples: &[f64],
        max_bind_ns: u64,
        max_render_ns: u64,
        max_scroll_ns: u64,
        bound_rows: u64,
    ) -> Self {
        let mut ordered = samples.to_vec();
        ordered.sort_by(f64::total_cmp);
        let p95_index = ordered.len().saturating_sub(1) * 95 / 100;
        let p95_frame_ms = ordered.get(p95_index).copied().unwrap_or_default();
        let dropped_frames = ordered.iter().filter(|&&value| value > 25.0).count();
        Self {
            p95_frame_ms,
            dropped_frames,
            max_bind_us: max_bind_ns as f64 / 1_000.0,
            max_render_us: max_render_ns as f64 / 1_000.0,
            max_scroll_us: max_scroll_ns as f64 / 1_000.0,
            bound_rows,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum ColumnKind {
    Name,
    Size,
    Modified,
    Kind,
    Permissions,
    Owner,
    SymlinkTarget,
}

pub(super) const TAG_CLASSES: &[&str] = &[
    "tag-red",
    "tag-orange",
    "tag-yellow",
    "tag-green",
    "tag-blue",
    "tag-purple",
];

pub(super) fn apply_tab_tag(pill: &gtk::Box, icon: &gtk::Image, color: Option<&str>) {
    let Some(color) = color else {
        return;
    };
    let icon_class = format!("tag-{color}");
    if !TAG_CLASSES.contains(&icon_class.as_str()) {
        return;
    }

    pill.add_css_class("pane-tab-tagged");
    pill.add_css_class(&format!("pane-tab-tag-{color}"));
    icon.add_css_class(&icon_class);
}

pub(super) fn tag_indicator() -> gtk::Label {
    let indicator = gtk::Label::new(Some("●"));
    indicator.add_css_class("tag-indicator");
    indicator.set_visible(false);
    indicator
}

pub(super) fn apply_tag_indicator(indicator: &gtk::Label, color: Option<&String>) {
    for class in TAG_CLASSES {
        indicator.remove_css_class(class);
    }
    let Some(color) = color else {
        indicator.set_visible(false);
        return;
    };
    let class = format!("tag-{color}");
    if TAG_CLASSES.contains(&class.as_str()) {
        indicator.add_css_class(&class);
        indicator.set_visible(true);
    } else {
        indicator.set_visible(false);
    }
}

pub(super) fn set_context_target_metadata(
    widget: &impl IsA<gtk::Widget>,
    path: &VPath,
    kind: EntryKind,
) {
    let widget = widget.as_ref();
    // The tooltip is presentation only. A file URI preserves arbitrary native
    // bytes in the widget ID without unsafe object data or lossy reconstruction.
    widget.set_widget_name(&format!(
        "commander-context:{}",
        gio::File::for_path(path.as_path()).uri()
    ));
    let mut broken_symlink = false;
    let tooltip = if kind == EntryKind::Symlink && !crate::gvfs_fs::under_gvfs(path) {
        if let Some((target, broken)) =
            crate::features::links::inspect_local_symlink(path.as_path())
        {
            broken_symlink = broken;
            if broken {
                tr!("{path} → {target} (broken link)", path, target)
            } else {
                format!("{path} → {target}")
            }
        } else {
            path.to_string()
        }
    } else {
        path.to_string()
    };
    widget.set_tooltip_text(Some(&tooltip));
    if broken_symlink {
        widget.add_css_class("broken-symlink");
    } else {
        widget.remove_css_class("broken-symlink");
    }
    let name = path
        .file_name()
        .map_or_else(|| path.to_string(), display_name);
    let accessible_label = if kind == EntryKind::Directory {
        tr!("{name}, folder", name)
    } else {
        tr!("{name}, file", name)
    };
    widget.update_property(&[gtk::accessible::Property::Label(&accessible_label)]);
    widget.remove_css_class("context-directory-target");
    widget.remove_css_class("context-file-target");
    for (special_kind, class) in CONTEXT_SPECIAL_KINDS {
        if kind == *special_kind {
            widget.add_css_class(class);
        } else {
            widget.remove_css_class(class);
        }
    }
    widget.add_css_class(if kind == EntryKind::Directory {
        "context-directory-target"
    } else {
        "context-file-target"
    });
}

pub(super) fn build_grid_factory(
    pane: PaneId,
    generation: Rc<Cell<u64>>,
    thumbnail_ui: Rc<RefCell<ThumbnailUiState>>,
    pane_drag: Rc<RefCell<PaneDragState>>,
    file_drag_ui: Rc<FileDragUiState>,
    sender: &ComponentSender<AppModel>,
    tag_store: Rc<RefCell<BTreeMap<String, String>>>,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let setup_pane_drag = Rc::clone(&pane_drag);
    let setup_file_drag_ui = Rc::clone(&file_drag_ui);
    let setup_sender = sender.clone();
    factory.connect_setup(move |_, item| {
        let item = item
            .downcast_ref::<gtk::ListItem>()
            .expect("factory item must be a ListItem");
        let card = gtk::Box::new(gtk::Orientation::Vertical, 9);
        card.add_css_class("file-card");
        card.set_halign(gtk::Align::Center);
        let preview = gtk::Stack::new();
        preview.add_css_class("file-card-icon");
        preview.set_size_request(96, 72);
        preview.set_overflow(gtk::Overflow::Hidden);
        let icon = gtk::Image::new();
        icon.add_css_class("file-card-generic-icon");
        icon.set_pixel_size(48);
        let picture = gtk::Picture::new();
        picture.add_css_class("file-card-thumbnail");
        picture.set_size_request(96, 72);
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk::ContentFit::Cover);
        preview.add_named(&icon, Some("icon"));
        preview.add_named(&picture, Some("thumbnail"));
        preview.set_visible_child_name("icon");
        let label = gtk::Label::new(None);
        label.add_css_class("file-card-name");
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_max_width_chars(18);
        label.set_lines(1);
        label.set_justify(gtk::Justification::Center);
        label.set_wrap(false);
        let tag = tag_indicator();
        card.append(&preview);
        card.append(&label);
        card.append(&tag);
        install_file_drag_source(
            &card,
            Rc::clone(&setup_pane_drag),
            Rc::clone(&setup_file_drag_ui),
        );
        let drop_pane_drag = Rc::clone(&setup_pane_drag);
        install_file_drop_target(
            &card,
            &setup_sender,
            Rc::clone(&setup_file_drag_ui),
            move |widget| drop_pane_drag.borrow().folder_for_widget(widget),
            move |path| Some(AppMsg::OpenForDrop(pane, path)),
        );
        item.set_child(Some(&card));
    });
    let input = sender.input_sender().clone();
    let bind_thumbnail_ui = Rc::clone(&thumbnail_ui);
    let bind_pane_drag = Rc::clone(&pane_drag);
    factory.connect_bind(move |_, item| {
        let item = item
            .downcast_ref::<gtk::ListItem>()
            .expect("factory item must be a ListItem");
        let Some(card) = item.child().and_downcast::<gtk::Box>() else {
            return;
        };
        let Some(preview) = card.first_child().and_downcast::<gtk::Stack>() else {
            return;
        };
        let Some(icon) = preview.child_by_name("icon").and_downcast::<gtk::Image>() else {
            return;
        };
        let Some(picture) = preview
            .child_by_name("thumbnail")
            .and_downcast::<gtk::Picture>()
        else {
            return;
        };
        let Some(label) = preview.next_sibling().and_downcast::<gtk::Label>() else {
            return;
        };
        let Some(tag) = card.last_child().and_downcast::<gtk::Label>() else {
            return;
        };
        let Some(boxed) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let row = boxed.borrow::<RowReference>();
        let Some(entry) = row.listing.entry(row.source_index) else {
            label.set_label("");
            card.set_tooltip_text(None);
            card.remove_css_class("broken-symlink");
            card.remove_css_class("file-drop-target");
            card.remove_css_class("file-drag-source");
            apply_tag_indicator(&tag, None);
            bind_pane_drag.borrow_mut().unbind(&card);
            bind_thumbnail_ui.borrow_mut().unbind(&preview, &picture);
            return;
        };
        crate::icons::set_file_icon(&icon, entry.kind(), entry.name());
        set_file_name(&label, &display_name(entry.name()), entry.kind());
        let path = row.listing.parent().join_name(entry.name());
        set_context_target_metadata(&card, &path, entry.kind());
        bind_pane_drag
            .borrow_mut()
            .bind(&card, path.clone(), entry.kind());
        apply_tag_indicator(&tag, tag_store.borrow().get(&path.to_storage_string()));
        let fingerprint = row
            .listing
            .metadata(row.source_index)
            .map(ThumbnailFingerprint::from_metadata);
        if entry.kind() == EntryKind::File
            && supports_thumbnail(&path)
            && bind_thumbnail_ui.borrow_mut().bind(
                pane,
                generation.get(),
                &path,
                fingerprint,
                &preview,
                &picture,
            )
        {
            let _ = input.send(AppMsg::RequestThumbnail {
                pane,
                generation: generation.get(),
                path,
            });
        } else if entry.kind() != EntryKind::File || !supports_thumbnail(&path) {
            bind_thumbnail_ui.borrow_mut().unbind(&preview, &picture);
        }
    });
    factory.connect_unbind(move |_, item| {
        let Some(card) = item
            .downcast_ref::<gtk::ListItem>()
            .and_then(gtk::ListItem::child)
            .and_downcast::<gtk::Box>()
        else {
            return;
        };
        let Some(preview) = card.first_child().and_downcast::<gtk::Stack>() else {
            return;
        };
        card.remove_css_class("file-drop-target");
        card.remove_css_class("file-drag-source");
        pane_drag.borrow_mut().unbind(&card);
        let Some(picture) = preview
            .child_by_name("thumbnail")
            .and_downcast::<gtk::Picture>()
        else {
            return;
        };
        thumbnail_ui.borrow_mut().unbind(&preview, &picture);
    });
    factory
}

pub(super) fn build_column_browser_factory(
    rows: Rc<MillerRows>,
    tag_store: Rc<RefCell<BTreeMap<String, String>>>,
    pane_drag: Rc<RefCell<PaneDragState>>,
    file_drag_ui: Rc<FileDragUiState>,
    pane: PaneId,
    sender: &ComponentSender<AppModel>,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let setup_rows = Rc::clone(&rows);
    let setup_pane_drag = Rc::clone(&pane_drag);
    let setup_file_drag_ui = Rc::clone(&file_drag_ui);
    let setup_sender = sender.clone();
    factory.connect_setup(move |_, item| {
        let item = item
            .downcast_ref::<gtk::ListItem>()
            .expect("factory item must be a ListItem");
        let mut items = setup_rows.items.borrow_mut();
        items.retain(|weak| weak.upgrade().is_some());
        items.push(item.downgrade());
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("column-browser-row");
        let icon = gtk::Image::new();
        icon.set_pixel_size(17);
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_width_chars(1);
        label.set_max_width_chars(1);
        let arrow = gtk::Image::from_icon_name("commander-chevron-right-symbolic");
        arrow.add_css_class("column-browser-chevron");
        arrow.set_pixel_size(12);
        row.append(&icon);
        row.append(&tag_indicator());
        row.append(&label);
        row.append(&arrow);
        install_file_drag_source(
            &row,
            Rc::clone(&setup_pane_drag),
            Rc::clone(&setup_file_drag_ui),
        );
        let drop_pane_drag = Rc::clone(&setup_pane_drag);
        install_file_drop_target(
            &row,
            &setup_sender,
            Rc::clone(&setup_file_drag_ui),
            move |widget| drop_pane_drag.borrow().folder_for_widget(widget),
            move |path| Some(AppMsg::OpenForDrop(pane, path)),
        );
        item.set_child(Some(&row));
    });
    let bind_pane_drag = Rc::clone(&pane_drag);
    factory.connect_bind(move |_, item| {
        let item = item
            .downcast_ref::<gtk::ListItem>()
            .expect("factory item must be a ListItem");
        rows.style_item(item);
        let Some(container) = item.child().and_downcast::<gtk::Box>() else {
            return;
        };
        let Some(icon) = container.first_child().and_downcast::<gtk::Image>() else {
            return;
        };
        let Some(tag) = icon.next_sibling().and_downcast::<gtk::Label>() else {
            return;
        };
        let Some(label) = tag.next_sibling().and_downcast::<gtk::Label>() else {
            return;
        };
        let Some(arrow) = container.last_child().and_downcast::<gtk::Image>() else {
            return;
        };
        let Some(boxed) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let row = boxed.borrow::<RowReference>();
        let Some(entry) = row.listing.entry(row.source_index) else {
            label.set_label("");
            arrow.set_visible(false);
            container.set_tooltip_text(None);
            container.remove_css_class("broken-symlink");
            container.remove_css_class("file-drop-target");
            container.remove_css_class("file-drag-source");
            apply_tag_indicator(&tag, None);
            bind_pane_drag.borrow_mut().unbind(&container);
            return;
        };
        crate::icons::set_file_icon(&icon, entry.kind(), entry.name());
        set_file_name(&label, &display_name(entry.name()), entry.kind());
        container.set_tooltip_text(Some(&display_name(entry.name())));
        arrow.set_visible(entry.kind().is_directory());
        let path = row.listing.parent().join_name(entry.name());
        set_context_target_metadata(&container, &path, entry.kind());
        bind_pane_drag
            .borrow_mut()
            .bind(&container, path.clone(), entry.kind());
        apply_tag_indicator(&tag, tag_store.borrow().get(&path.to_storage_string()));
    });
    factory.connect_unbind(move |_, item| {
        let Some(container) = item
            .downcast_ref::<gtk::ListItem>()
            .and_then(gtk::ListItem::child)
            .and_downcast::<gtk::Box>()
        else {
            return;
        };
        container.remove_css_class("file-drop-target");
        container.remove_css_class("file-drag-source");
        pane_drag.borrow_mut().unbind(&container);
    });
    factory
}

impl ColumnKind {
    const ALL: [Self; 7] = [
        Self::Name,
        Self::Size,
        Self::Modified,
        Self::Kind,
        Self::Permissions,
        Self::Owner,
        Self::SymlinkTarget,
    ];

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Name => tr("Name"),
            Self::Size => tr("Size"),
            Self::Modified => tr("Modified"),
            Self::Kind => tr("Type"),
            Self::Permissions => tr("Permissions"),
            Self::Owner => tr("Owner"),
            Self::SymlinkTarget => tr("Target"),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Size => "size",
            Self::Modified => "modified",
            Self::Kind => "kind",
            Self::Permissions => "permissions",
            Self::Owner => "owner",
            Self::SymlinkTarget => "symlink-target",
        }
    }

    fn sort_key(self) -> Option<SortKey> {
        match self {
            Self::Name => Some(SortKey::Name),
            Self::Size => Some(SortKey::Size),
            Self::Modified => Some(SortKey::Modified),
            Self::Kind => Some(SortKey::Kind),
            Self::Permissions | Self::Owner | Self::SymlinkTarget => None,
        }
    }

    fn is_visible(self, settings: &crate::session::ListColumnSettings) -> bool {
        match self {
            Self::Name => true,
            Self::Size => settings.size,
            Self::Modified => settings.modified,
            Self::Kind => settings.kind,
            Self::Permissions => settings.permissions,
            Self::Owner => settings.owner,
            Self::SymlinkTarget => settings.symlink_target,
        }
    }
}

fn header_column(view: &gtk::ColumnView, kind: ColumnKind) -> Option<gtk::ColumnViewColumn> {
    let columns = view.columns();
    (0..columns.n_items())
        .filter_map(|index| columns.item(index).and_downcast::<gtk::ColumnViewColumn>())
        .find(|column| column.id().as_deref() == Some(kind.id()))
}

/// Clicking a header sorts by that column; clicking it again reverses the order.
fn connect_header_sorting(
    view: &gtk::ColumnView,
    pane: PaneId,
    sender: &ComponentSender<AppModel>,
    syncing: Rc<Cell<bool>>,
) {
    let Some(sorter) = view.sorter().and_downcast::<gtk::ColumnViewSorter>() else {
        return;
    };
    let input = sender.input_sender().clone();
    sorter.connect_changed(move |sorter, _| {
        if syncing.get() {
            return;
        }
        let Some(kind) = sorter.primary_sort_column().and_then(|column| {
            ColumnKind::ALL
                .into_iter()
                .find(|kind| column.id().as_deref() == Some(kind.id()))
        }) else {
            return;
        };
        let Some(sort_key) = kind.sort_key() else {
            return;
        };
        let direction = match sorter.primary_sort_order() {
            gtk::SortType::Descending => SortDirection::Descending,
            _ => SortDirection::Ascending,
        };
        let _ = input.send(AppMsg::SortBy(pane, sort_key, direction));
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_column(
    view: &gtk::ColumnView,
    pane: PaneId,
    kind: ColumnKind,
    sender: &ComponentSender<AppModel>,
    bound_rows: Rc<Cell<u64>>,
    max_bind_ns: Rc<Cell<u64>>,
    metadata_request_pending: Rc<Cell<bool>>,
    tag_store: Rc<RefCell<BTreeMap<String, String>>>,
    folder_sizes: Rc<RefCell<HashMap<VPath, u64>>>,
    inline_folder_sizes_enabled: Rc<Cell<bool>>,
    pane_drag: Rc<RefCell<PaneDragState>>,
    file_drag_ui: Rc<FileDragUiState>,
    syncing_columns: Rc<Cell<bool>>,
) {
    let factory = gtk::SignalListItemFactory::new();
    let setup_pane_drag = Rc::clone(&pane_drag);
    let setup_file_drag_ui = Rc::clone(&file_drag_ui);
    let setup_sender = sender.clone();
    factory.connect_setup(move |_, item| {
        let item = item
            .downcast_ref::<gtk::ListItem>()
            .expect("factory item must be a ListItem");
        let label = gtk::Label::new(None);
        label.set_xalign(if matches!(kind, ColumnKind::Size) {
            1.0
        } else {
            0.0
        });
        label.set_ellipsize(if matches!(kind, ColumnKind::Name) {
            gtk::pango::EllipsizeMode::Middle
        } else {
            gtk::pango::EllipsizeMode::End
        });
        if matches!(kind, ColumnKind::Name) {
            label.set_hexpand(true);
            label.set_width_chars(1);
            label.set_max_width_chars(1);
            let cell = gtk::Box::new(gtk::Orientation::Horizontal, 5);
            cell.add_css_class("file-name-cell");
            cell.set_margin_start(6);
            cell.set_margin_end(6);
            cell.set_margin_top(3);
            cell.set_margin_bottom(3);
            let expander = gtk::Button::from_icon_name("commander-chevron-right-symbolic");
            expander.add_css_class("flat");
            expander.add_css_class("tree-expander-button");
            expander.set_width_request(18);
            expander.set_focusable(false);
            expander.set_can_focus(false);
            expander.set_opacity(0.0);
            expander.set_sensitive(false);
            expander.set_can_target(false);
            {
                let input = setup_sender.input_sender().clone();
                let expand_drag = Rc::clone(&setup_pane_drag);
                expander.connect_clicked(move |button| {
                    if let Some(parent) = button.parent()
                        && let Some(path) = expand_drag.borrow().folder_for_widget(&parent)
                    {
                        let _ = input.send(AppMsg::ToggleExpandFolder(pane, path));
                    }
                });
            }
            cell.append(&expander);
            let icon = gtk::Image::new();
            icon.set_pixel_size(16);
            cell.append(&icon);
            cell.append(&tag_indicator());
            cell.append(&label);
            install_file_drag_source(
                &cell,
                Rc::clone(&setup_pane_drag),
                Rc::clone(&setup_file_drag_ui),
            );
            let drop_pane_drag = Rc::clone(&setup_pane_drag);
            install_file_drop_target(
                &cell,
                &setup_sender,
                Rc::clone(&setup_file_drag_ui),
                move |widget| drop_pane_drag.borrow().folder_for_widget(widget),
                move |path| Some(AppMsg::OpenForDrop(pane, path)),
            );
            item.set_child(Some(&cell));
        } else {
            label.set_margin_start(6);
            label.set_margin_end(8);
            label.set_margin_top(3);
            label.set_margin_bottom(3);
            install_file_drag_source(
                &label,
                Rc::clone(&setup_pane_drag),
                Rc::clone(&setup_file_drag_ui),
            );
            let drop_pane_drag = Rc::clone(&setup_pane_drag);
            install_file_drop_target(
                &label,
                &setup_sender,
                Rc::clone(&setup_file_drag_ui),
                move |widget| drop_pane_drag.borrow().folder_for_widget(widget),
                move |path| Some(AppMsg::OpenForDrop(pane, path)),
            );
            item.set_child(Some(&label));
        }
    });
    let input = sender.input_sender().clone();
    let bind_pane_drag = Rc::clone(&pane_drag);
    factory.connect_bind(move |_, item| {
        let started = Instant::now();
        let item = item
            .downcast_ref::<gtk::ListItem>()
            .expect("factory item must be a ListItem");
        let child = item.child();
        let label = if matches!(kind, ColumnKind::Name) {
            child
                .as_ref()
                .and_then(|child| child.downcast_ref::<gtk::Box>())
                .and_then(|cell| cell.last_child())
                .and_downcast::<gtk::Label>()
        } else {
            child.and_downcast::<gtk::Label>()
        };
        let Some(label) = label else { return };
        let Some(boxed) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
            label.set_label("");
            return;
        };
        let row = boxed.borrow::<RowReference>();
        let (name_os, entry_kind, metadata, path) = if let Some(child_node) = &row.child {
            (
                child_node.name.as_os_str(),
                child_node.kind,
                child_node.metadata.as_ref(),
                child_node.path.clone(),
            )
        } else {
            let Some(entry) = row.listing.entry(row.source_index) else {
                label.set_label("");
                return;
            };
            (
                entry.name(),
                entry.kind(),
                row.listing.metadata(row.source_index),
                row.listing.parent().join_name(entry.name()),
            )
        };
        if let Some(child) = item.child() {
            set_context_target_metadata(&child, &path, entry_kind);
            bind_pane_drag
                .borrow_mut()
                .bind(&child, path.clone(), entry_kind);
        }
        if matches!(kind, ColumnKind::Name)
            && let Some(cell) = item.child().and_downcast::<gtk::Box>()
        {
            cell.set_margin_start(6 + i32::from(row.depth) * 16);
            if let Some(expander) = cell.first_child().and_downcast::<gtk::Button>() {
                let is_dir = entry_kind.is_directory();
                expander.set_opacity(if is_dir { 1.0 } else { 0.0 });
                expander.set_sensitive(is_dir);
                expander.set_can_target(is_dir);
                expander.set_icon_name(if row.expanded {
                    "commander-chevron-down-symbolic"
                } else {
                    "commander-chevron-right-symbolic"
                });
                if let Some(icon) = expander.next_sibling().and_downcast::<gtk::Image>() {
                    crate::icons::set_file_icon(&icon, entry_kind, name_os);
                    if let Some(tag) = icon.next_sibling().and_downcast::<gtk::Label>() {
                        apply_tag_indicator(
                            &tag,
                            tag_store.borrow().get(&path.to_storage_string()),
                        );
                    }
                }
            }
        }
        let text = match kind {
            ColumnKind::Name => display_name(name_os),
            ColumnKind::Size => {
                if entry_kind == EntryKind::Directory {
                    if inline_folder_sizes_enabled.get() {
                        folder_sizes.borrow().get(&path).map_or_else(
                            || "—".to_owned(),
                            |bytes| format_size(*bytes, EntryKind::File),
                        )
                    } else {
                        "—".to_owned()
                    }
                } else {
                    metadata.map_or_else(
                        || "—".to_owned(),
                        |metadata| format_size(metadata.size, metadata.kind),
                    )
                }
            }
            ColumnKind::Modified => metadata
                .and_then(|metadata| metadata.modified)
                .map_or_else(|| "—".to_owned(), |value| format_listed(value.seconds)),
            ColumnKind::Kind => entry_kind.type_name(name_os),
            ColumnKind::Permissions => metadata.and_then(|metadata| metadata.mode).map_or_else(
                || "—".to_owned(),
                crate::features::list_tree::format_unix_mode,
            ),
            ColumnKind::Owner => {
                if crate::gvfs_fs::under_gvfs(&path) {
                    "—".to_owned()
                } else {
                    crate::features::list_tree::format_local_owner(path.as_path())
                }
            }
            ColumnKind::SymlinkTarget => {
                if entry_kind == EntryKind::Symlink && !crate::gvfs_fs::under_gvfs(&path) {
                    crate::features::links::inspect_local_symlink(path.as_path())
                        .map_or_else(|| "—".to_owned(), |(target, _)| target)
                } else {
                    "—".to_owned()
                }
            }
        };
        if matches!(kind, ColumnKind::Name) {
            set_file_name(&label, &text, entry_kind);
        } else {
            label.set_label(&text);
        }
        if matches!(kind, ColumnKind::Modified) {
            // The column shortens dates; the tooltip has all of it.
            let modified = metadata.and_then(|metadata| metadata.modified);
            label.set_tooltip_text(
                modified
                    .map(|value| format_moment(value.seconds))
                    .as_deref(),
            );
        }
        if matches!(kind, ColumnKind::Name)
            && row.child.is_none()
            && metadata.is_none()
            && !metadata_request_pending.replace(true)
        {
            let _ = input.send(AppMsg::MetadataVisible(pane, item.position()));
        }
        bound_rows.set(bound_rows.get().saturating_add(1));
        let elapsed = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        max_bind_ns.set(max_bind_ns.get().max(elapsed));
    });
    factory.connect_unbind(move |_, item| {
        if let Some(child) = item
            .downcast_ref::<gtk::ListItem>()
            .and_then(gtk::ListItem::child)
        {
            child.remove_css_class("file-drop-target");
            child.remove_css_class("file-drag-source");
            pane_drag.borrow_mut().unbind(&child);
        }
    });

    let column = gtk::ColumnViewColumn::new(Some(kind.title()), Some(factory));
    column.set_id(Some(kind.id()));
    if kind.sort_key().is_some() {
        // The listing worker sorts rows. A sorter that never reorders makes the
        // header clickable and shows the direction; clicks are read back from the
        // view's sorter (see `connect_header_sorting`).
        column.set_sorter(Some(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)));
    }
    column.set_resizable(true);
    column.set_fixed_width(default_column_width(kind));
    column.set_expand(matches!(kind, ColumnKind::Name));
    {
        let view_ref = view.clone();
        let syncing = Rc::clone(&syncing_columns);
        let input = sender.input_sender().clone();
        column.connect_fixed_width_notify(move |_| {
            if syncing.get() {
                return;
            }
            let (order, widths) = snapshot_column_layout(&view_ref);
            let _ = input.send(AppMsg::UpdateListColumnsLayout { order, widths });
        });
    }
    column.set_visible(kind.is_visible(&crate::session::ListColumnSettings::default()));
    view.append_column(&column);
}

/// Custom widths from the column settings take precedence.
fn default_column_width(kind: ColumnKind) -> i32 {
    text_size::scaled(match kind {
        // Keep enough of the name and suffix visible beside the mark.
        ColumnKind::Name => 174,
        ColumnKind::Size => 96,
        ColumnKind::Modified => 128,
        ColumnKind::Kind | ColumnKind::Permissions | ColumnKind::Owner => 108,
        ColumnKind::SymlinkTarget => 160,
    })
}

fn snapshot_column_layout(view: &gtk::ColumnView) -> (Vec<String>, BTreeMap<String, i32>) {
    let columns = view.columns();
    let mut order = Vec::new();
    let mut widths = BTreeMap::new();
    for idx in 0..columns.n_items() {
        if let Some(column) = columns.item(idx).and_downcast::<gtk::ColumnViewColumn>()
            && let Some(id) = column.id()
        {
            let id_str = id.to_string();
            let width = column.fixed_width();
            if width >= 40 {
                widths.insert(id_str.clone(), width);
            }
            order.push(id_str);
        }
    }
    (order, widths)
}

#[allow(clippy::too_many_arguments)]
fn observe_scroll(
    scroller: &gtk::ScrolledWindow,
    adjustment: &gtk::Adjustment,
    pane: PaneId,
    x: bool,
    path: Rc<RefCell<Option<VPath>>>,
    restoring: Rc<Cell<bool>>,
    restoring_timers: Rc<Cell<u32>>,
    input: &relm4::Sender<AppMsg>,
) {
    let pending = Rc::new(RefCell::new(None::<glib::SourceId>));
    let scroller = scroller.downgrade();
    let input = input.clone();
    adjustment.connect_value_changed(move |adjustment| {
        if restoring.get()
            || restoring_timers.get() > 0
            || !scroller.upgrade().is_some_and(|widget| widget.is_mapped())
        {
            return;
        }
        let Some(path) = path.borrow().clone() else {
            return;
        };
        if let Some(previous) = pending.borrow_mut().take() {
            previous.remove();
        }
        let value = adjustment.value().max(0.0) as u32;
        let input = input.clone();
        let pending_next = pending.clone();
        *pending.borrow_mut() = Some(glib::timeout_add_local_once(
            Duration::from_millis(150),
            move || {
                pending_next.borrow_mut().take();
                let _ = input.send(AppMsg::NavigationScroll {
                    pane,
                    path,
                    x,
                    value,
                });
            },
        ));
    });
}

/// Suppresses remembering scroll positions while one is being restored.
struct RestoringScroll(Rc<Cell<u32>>);

impl RestoringScroll {
    fn new(timers: &Rc<Cell<u32>>) -> Self {
        timers.set(timers.get().saturating_add(1));
        Self(Rc::clone(timers))
    }
}

impl Drop for RestoringScroll {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

/// The restoration in progress. Emptying it stops that, and a new one replaces it.
type ScrollRestore = Rc<RefCell<Option<Rc<RestoringScroll>>>>;

/// Returns to a scroll position after rows were replaced. Until GTK lays the new
/// rows out, the view has its old height, and the layout may then move the view.
fn restore_scroll_after_layout(
    slot: &ScrollRestore,
    view: &impl IsA<gtk::Widget>,
    adjustment: &gtk::Adjustment,
    value: f64,
    restoring_timers: &Rc<Cell<u32>>,
) {
    const HELD_FRAMES: u32 = 3;
    const MAX_FRAMES: u32 = 12;
    let restore = move |adjustment: &gtk::Adjustment| {
        let target = value.min((adjustment.upper() - adjustment.page_size()).max(0.0));
        let held = (adjustment.value() - target).abs() < 1.0;
        if !held {
            adjustment.set_value(target);
        }
        held
    };
    let restoring = Rc::new(RestoringScroll::new(restoring_timers));
    let current = Rc::downgrade(&restoring);
    *slot.borrow_mut() = Some(restoring);
    let finish = {
        let (slot, current) = (Rc::clone(slot), current.clone());
        move || {
            let mut slot = slot.borrow_mut();
            if slot
                .as_ref()
                .is_some_and(|active| Rc::downgrade(active).ptr_eq(&current))
            {
                slot.take();
            }
        }
    };
    let adjustment = adjustment.clone();
    if !view.is_mapped() {
        // Hidden views have no frames to follow.
        glib::timeout_add_local_once(Duration::from_millis(40), move || {
            if current.strong_count() > 0 {
                restore(&adjustment);
            }
            finish();
        });
        return;
    }
    let (frames, held) = (Cell::new(0), Cell::new(0));
    let finished = finish.clone();
    view.as_ref().add_tick_callback(move |_, _| {
        if current.strong_count() == 0 {
            return glib::ControlFlow::Break;
        }
        frames.set(frames.get() + 1);
        held.set(if restore(&adjustment) {
            held.get() + 1
        } else {
            0
        });
        if held.get() < HELD_FRAMES && frames.get() < MAX_FRAMES {
            return glib::ControlFlow::Continue;
        }
        finished();
        glib::ControlFlow::Break
    });
    // Frames stop when the view is hidden meanwhile.
    glib::timeout_add_local_once(Duration::from_secs(1), finish);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_drop_uses_file_manager_copy_move_conventions() {
        let offered = gdk::DragAction::COPY | gdk::DragAction::MOVE;
        assert_eq!(
            choose_file_drop_action(offered, gdk::ModifierType::empty(), true),
            gdk::DragAction::MOVE
        );
        assert_eq!(
            choose_file_drop_action(offered, gdk::ModifierType::empty(), false),
            gdk::DragAction::COPY
        );
        assert_eq!(
            choose_file_drop_action(offered, gdk::ModifierType::CONTROL_MASK, true),
            gdk::DragAction::COPY
        );
        assert_eq!(
            choose_file_drop_action(offered, gdk::ModifierType::SHIFT_MASK, false),
            gdk::DragAction::MOVE
        );
        assert_eq!(
            choose_file_drop_action(gdk::DragAction::COPY, gdk::ModifierType::SHIFT_MASK, true,),
            gdk::DragAction::COPY
        );
    }

    #[test]
    fn tree_expanded_rows_resolve_children_and_prune_hidden_selections() {
        let fixture = tempfile::tempdir().unwrap();
        std::fs::create_dir(fixture.path().join("a")).unwrap();
        std::fs::write(fixture.path().join("b.txt"), b"b").unwrap();
        let root = VPath::from(fixture.path());
        let dir_a = root.join_name(std::ffi::OsStr::new("a"));
        let child_path = dir_a.join_name(std::ffi::OsStr::new("inside.txt"));
        let file_b = root.join_name(std::ffi::OsStr::new("b.txt"));
        let listing = ListingTask::spawn(
            Arc::new(dualpane_vfs::LocalFs),
            ListingRequest {
                path: root.clone(),
                sort: SortSpec::default(),
            },
        )
        .unwrap()
        .wait_complete()
        .unwrap()
        .0;
        let mut pane = PaneState::from_session(&PaneSession::default(), root.clone());
        pane.view_mode = PaneViewMode::List;
        pane.active_mut().base_listing = Some(Arc::clone(&listing));
        pane.active_mut().listing = Some(listing);
        pane.tree_expansion.set_expanded(
            dir_a.clone(),
            vec![crate::features::list_tree::ExpandedNode {
                path: child_path.clone(),
                name: OsString::from("inside.txt"),
                kind: EntryKind::File,
                metadata: None,
                depth: 1,
            }],
        );

        assert_eq!(pane.display_row_count(), 3);
        assert_eq!(pane.display_row_info(1).unwrap().path, child_path);
        assert_eq!(pane.display_row_info(2).unwrap().path, file_b);
        assert_eq!(pane.root_row_for_display_row(1), None);
        assert_eq!(pane.root_row_for_display_row(2), Some(1));

        let (row, key) = pane.find_display_row_by_path(&child_path).unwrap();
        assert_eq!(row, 1);
        pane.selection.replace([key]);
        assert_eq!(pane.selected_paths(), vec![child_path.clone()]);

        // Collapsing clears child selection and clamps cursor safely.
        pane.cursor_row = 2;
        pane.clear_tree_expansion();
        pane.clamp_cursor_and_prune_selection();
        assert_eq!(pane.cursor_row, 1);
        assert!(pane.selection.is_empty());
    }
}

#[cfg(test)]
mod archive_drop_tests {
    use super::*;

    #[test]
    fn archive_drops_advertise_copy_and_reject_read_only_or_explicit_moves() {
        let actions = gdk::DragAction::COPY | gdk::DragAction::MOVE;
        assert_eq!(
            archive_file_drop_action(actions, gdk::ModifierType::empty(), true, Some(true)),
            gdk::DragAction::COPY
        );
        assert_eq!(
            archive_file_drop_action(actions, gdk::ModifierType::SHIFT_MASK, true, Some(true)),
            gdk::DragAction::empty()
        );
        assert_eq!(
            archive_file_drop_action(actions, gdk::ModifierType::empty(), true, Some(false)),
            gdk::DragAction::empty()
        );
        assert_eq!(
            archive_file_drop_action(actions, gdk::ModifierType::empty(), true, None),
            gdk::DragAction::MOVE
        );
    }
}
