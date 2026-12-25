//! Navigation and named menus remain reachable at every supported window width.
use super::*;

#[cfg(test)]
mod tests;

struct CommandControl {
    widget: gtk::Widget,
    command: CommandId,
    label: &'static str,
    shortcut: Option<gtk::Label>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BarLayout {
    inline_filter: bool,
    compact: bool,
    show_title: bool,
    show_view_labels: bool,
    show_chevrons: bool,
    show_search_label: bool,
}

impl BarLayout {
    fn for_width(width: i32, controls_width: i32) -> Self {
        // Inline, the actions have one third of the bar. On two rows they
        // share the full width with navigation and any window controls.
        let inline_filter = width >= 1_100;
        let space = width - controls_width;
        // Budget for the right-hand actions after padding and gaps. With
        // the filter below, reserve room for navigation, title and Filter.
        let actions = if inline_filter {
            (width - 32) / 3
        } else {
            space - 344
        };
        Self {
            inline_filter,
            compact: space < 540,
            show_title: space >= 400,
            show_view_labels: actions >= 344,
            show_chevrons: actions >= 372,
            show_search_label: actions >= 404,
        }
    }
}

pub(super) struct TopBarWidgets {
    pub(super) root: gtk::Box,
    primary: gtk::Box,
    leading: gtk::Box,
    trailing: gtk::Box,
    filter_row: gtk::Box,
    search_container: adw::Clamp,
    pub(super) search: gtk::SearchEntry,
    search_focus: gtk::EventControllerFocus,
    filter_pane: Rc<Cell<PaneId>>,
    syncing_filter: Rc<Cell<bool>>,
    rendered_filter: Option<(PaneId, String)>,
    window_controls: gtk::WindowControls,
    pub(super) title: gtk::Label,
    location: gtk::Button,
    edit_icon: gtk::Image,
    pub(super) filter_button: gtk::Button,
    search_label: gtk::Label,
    #[cfg(test)]
    pub(super) search_button: gtk::Button,
    #[cfg(test)]
    pub(super) back: gtk::Button,
    #[cfg(test)]
    pub(super) forward: gtk::Button,
    #[cfg(test)]
    pub(super) up: gtk::Button,
    pub(super) new_menu: gtk::MenuButton,
    pub(super) view_menu: gtk::MenuButton,
    pub(super) layout_menu: gtk::MenuButton,
    pub(super) more_menu: gtk::MenuButton,
    menu_labels: [gtk::Label; 3],
    menu_chevrons: [gtk::Image; 2],
    view_icon: gtk::Box,
    rendered_view: Option<PaneViewMode>,
    pub(super) view_buttons: [gtk::ToggleButton; 3],
    pub(super) density_buttons: [gtk::ToggleButton; 2],
    pub(super) hidden_toggle: gtk::ToggleButton,
    pub(super) hidden: gtk::ToggleButton,
    sidebar: gtk::ToggleButton,
    panels: gtk::ToggleButton,
    terminal: gtk::ToggleButton,
    preview: gtk::ToggleButton,
    vertical: gtk::ToggleButton,
    scope: gtk::Label,
    spinner: gtk::Spinner,
    refresh_content: gtk::Stack,
    commands: Vec<CommandControl>,
    #[cfg(test)]
    pub(super) recovery: gtk::Button,
    layout: Cell<Option<BarLayout>>,
}

fn toolbar_command(
    commands: &mut Vec<CommandControl>,
    sender: &ComponentSender<AppModel>,
    label: &'static str,
    icon: &str,
    command: CommandId,
) -> gtk::Button {
    let button = icon_button(icon, label);
    button.add_css_class("flat");
    button.add_css_class("toolbar-icon");
    connect_button(&button, sender, move || AppMsg::ExecuteCommand(command));
    commands.push(CommandControl {
        widget: button.clone().upcast(),
        command,
        label,
        shortcut: None,
    });
    button
}

fn menu(
    label: &str,
    icon: &str,
    show_chevron: bool,
) -> (
    gtk::MenuButton,
    gtk::Label,
    gtk::Image,
    gtk::Box,
    gtk::Popover,
    gtk::Box,
) {
    let button = gtk::MenuButton::new();
    button.add_css_class("topbar-menu");
    button.set_valign(gtk::Align::Center);
    button.set_tooltip_text(Some(label));
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);
    let icon_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    icon_slot.set_valign(gtk::Align::Center);
    icon_slot.append(&gtk::Image::from_icon_name(icon));
    let title = gtk::Label::new(Some(label));
    // Let the window shrink below the inline layout's minimum before the
    // next allocation moves the filter to its own row or hides these labels.
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let chevron = gtk::Image::from_icon_name("commander-chevron-down-symbolic");
    chevron.set_pixel_size(9);
    chevron.add_css_class("topbar-menu-chevron");
    chevron.set_visible(show_chevron);
    content.append(&icon_slot);
    content.append(&title);
    content.append(&chevron);
    button.set_child(Some(&content));
    let popover = gtk::Popover::new();
    popover.add_css_class("topbar-popover");
    let items = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .max_content_height(440)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .child(&items)
        .build();
    popover.set_child(Some(&scroll));
    button.set_popover(Some(&popover));
    (button, title, chevron, icon_slot, popover, items)
}

fn section(items: &gtk::Box, label: &str) -> gtk::Label {
    if items.first_child().is_some() {
        items.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    }
    let title = gtk::Label::new(Some(label));
    title.set_xalign(0.0);
    title.add_css_class("topbar-menu-heading");
    items.append(&title);
    title
}

fn command_row(
    items: &gtk::Box,
    popover: &gtk::Popover,
    controls: &mut Vec<CommandControl>,
    input: &relm4::Sender<AppMsg>,
    label: &'static str,
    icon: &str,
    command: CommandId,
) -> gtk::Button {
    let button = context_menu::context_menu_item_button(label, icon, None);
    let shortcut = gtk::Label::new(None);
    shortcut.add_css_class("context-menu-shortcut");
    shortcut.set_ellipsize(gtk::pango::EllipsizeMode::End);
    shortcut.set_max_width_chars(16);
    shortcut.set_xalign(1.0);
    button
        .child()
        .and_downcast::<gtk::Box>()
        .unwrap()
        .append(&shortcut);
    let input = input.clone();
    let weak_popover = popover.downgrade();
    button.connect_clicked(move |_| {
        let _ = input.send(AppMsg::ExecuteCommand(command));
        if let Some(popover) = weak_popover.upgrade() {
            popover.popdown();
        }
    });
    items.append(&button);
    controls.push(CommandControl {
        widget: button.clone().upcast(),
        command,
        label,
        shortcut: Some(shortcut),
    });
    button
}

/// A filter displaced from the primary row takes vertical space only while in use.
fn sync_filter_row(
    filter_row: &gtk::Box,
    search: &gtk::SearchEntry,
    focus: &gtk::EventControllerFocus,
) {
    let displaced = filter_row.first_child().is_some();
    filter_row.set_visible(displaced && (focus.contains_focus() || !search.text().is_empty()));
}

pub(super) fn toggle_row(button: gtk::ToggleButton, label: &'static str) -> gtk::ToggleButton {
    let icon = button.child();
    button.set_child(gtk::Widget::NONE);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    if let Some(icon) = icon {
        content.append(&icon);
    }
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    let check = gtk::Image::from_icon_name("commander-check-symbolic");
    button
        .bind_property("active", &check, "visible")
        .sync_create()
        .build();
    content.append(&text);
    content.append(&check);
    button.set_child(Some(&content));
    button.add_css_class("topbar-option");
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    button
}

impl TopBarWidgets {
    pub(super) fn new(window: &adw::ApplicationWindow, sender: &ComponentSender<AppModel>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("carelo-toolbar");
        let primary = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        primary.add_css_class("toolbar-primary");
        let leading = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        let trailing = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        trailing.add_css_class("toolbar-trailing");
        trailing.set_hexpand(true);
        trailing.set_halign(gtk::Align::End);
        trailing.set_valign(gtk::Align::Center);
        primary.append(&leading);
        primary.append(&trailing);
        // The wide row's minimum (three equal regions) must not prevent
        // the window from shrinking straight to a tiled size. The next
        // allocation folds the controls to fit without horizontal scrolling.
        let viewport = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .kinetic_scrolling(false)
            .min_content_width(414)
            .child(&primary)
            .build();
        // Custom chrome needs a native handle for dragging and titlebar gestures.
        let window_handle = gtk::WindowHandle::new();
        window_handle.set_child(Some(&viewport));
        root.append(&window_handle);
        let window_controls = window_controls(window);
        window_controls.add_css_class("toolbar-window-controls");
        leading.append(&window_controls);
        let navigation = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        navigation.add_css_class("topbar-navigation");
        let mut commands = Vec::new();
        let mut nav_button = |label, icon: &str, command| {
            let button = toolbar_command(&mut commands, sender, label, icon, command);
            navigation.append(&button);
            button
        };
        let _back = nav_button(
            tr("Back"),
            "commander-chevron-left-symbolic",
            CommandId::Back,
        );
        let _forward = nav_button(
            tr("Forward"),
            "commander-chevron-right-symbolic",
            CommandId::Forward,
        );
        let _up = nav_button(
            tr("Parent folder"),
            "commander-arrow-up-symbolic",
            CommandId::Parent,
        );
        let refresh = nav_button(
            tr("Refresh"),
            "commander-refresh-cw-symbolic",
            CommandId::Refresh,
        );
        // Keep the same button, allocation and keyboard focus throughout loading.
        let refresh_content = gtk::Stack::new();
        let refresh_icon = refresh.child().unwrap();
        refresh.set_child(gtk::Widget::NONE);
        refresh_content.add_named(&refresh_icon, Some("idle"));
        let spinner = gtk::Spinner::new();
        spinner.set_halign(gtk::Align::Center);
        spinner.set_valign(gtk::Align::Center);
        spinner.add_css_class("toolbar-spinner");
        refresh_content.add_named(&spinner, Some("busy"));
        refresh.set_child(Some(&refresh_content));
        leading.append(&navigation);
        let location = gtk::Button::new();
        location.add_css_class("flat");
        location.add_css_class("toolbar-location");
        // Leave spare title space draggable without increasing the toolbar minimum.
        location.set_hexpand(true);
        location.set_halign(gtk::Align::Start);
        let title = gtk::Label::new(None);
        title.add_css_class("toolbar-title");
        title.set_xalign(0.0);
        title.set_width_chars(1);
        title.set_max_width_chars(32);
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let location_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let edit_icon = gtk::Image::from_icon_name("commander-pencil-symbolic");
        edit_icon.add_css_class("toolbar-edit-icon");
        location_content.append(&title);
        location_content.append(&edit_icon);
        location.set_child(Some(&location_content));
        connect_button(&location, sender, || {
            AppMsg::ExecuteCommand(CommandId::FocusLocation)
        });
        leading.append(&location);
        let search = gtk::SearchEntry::new();
        search.add_css_class("toolbar-search");
        // GtkSearchEntry exposes no primary-icon property. Keep its native
        // editable, clear action and Escape handling even on other GTK layouts.
        if let Some(icon) = search.first_child().and_downcast::<gtk::Image>() {
            icon.set_icon_name(Some("commander-filter-symbolic"));
        }
        search.set_width_chars(12);
        search.set_max_width_chars(24);
        search.set_hexpand(true);
        let search_container = adw::Clamp::new();
        search_container.set_child(Some(&search));
        search_container.set_maximum_size(560);
        search_container.set_tightening_threshold(360);
        search_container.set_hexpand(true);
        let filter_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        filter_row.add_css_class("toolbar-filter-row");
        filter_row.append(&search_container);
        root.append(&filter_row);
        let search_focus = gtk::EventControllerFocus::new();
        search.add_controller(search_focus.clone());
        let row = filter_row.downgrade();
        search_focus.connect_contains_focus_notify(move |focus| {
            if let (Some(row), Some(search)) = (
                row.upgrade(),
                focus.widget().and_downcast::<gtk::SearchEntry>(),
            ) {
                sync_filter_row(&row, &search, focus);
            }
        });
        let filter_pane = Rc::new(Cell::new(PaneId::Left));
        let syncing_filter = Rc::new(Cell::new(false));
        let input = sender.input_sender().clone();
        let pane = Rc::clone(&filter_pane);
        let syncing = Rc::clone(&syncing_filter);
        let row = filter_row.downgrade();
        let focus = search_focus.clone();
        // SearchEntry's delayed search-changed lets unrelated model updates erase
        // pending input. Capture edits immediately, including their original pane.
        search.connect_changed(move |entry| {
            if !syncing.get() {
                let _ = input.send(AppMsg::SetPaneFilter(pane.get(), entry.text().to_string()));
            }
            // Another pane's query keeps the displaced filter visible.
            if let Some(row) = row.upgrade() {
                sync_filter_row(&row, entry, &focus);
            }
        });
        let input = sender.input_sender().clone();
        let pane = Rc::clone(&filter_pane);
        search.connect_stop_search(move |_| {
            let _ = input.send(AppMsg::SetPaneFilter(pane.get(), String::new()));
            let _ = input.send(AppMsg::ExecuteCommand(CommandId::FocusFiles));
        });

        let find_group = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let filter_button = toolbar_command(
            &mut commands,
            sender,
            tr("Filter names in this pane"),
            "commander-filter-symbolic",
            CommandId::FocusFilter,
        );
        filter_button.add_css_class("topbar-utility-button");
        filter_button.add_css_class("topbar-filter-button");
        find_group.append(&filter_button);
        let search_button = toolbar_command(
            &mut commands,
            sender,
            tr("Search files in this folder and subfolders"),
            "commander-search-symbolic",
            CommandId::UnifiedSearch,
        );
        search_button.add_css_class("topbar-utility-button");
        search_button.add_css_class("topbar-search-button");
        let search_content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        search_content.set_halign(gtk::Align::Center);
        let search_icon = search_button.child().unwrap();
        search_button.set_child(gtk::Widget::NONE);
        let search_label = gtk::Label::new(Some(tr("Search")));
        search_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        search_content.append(&search_icon);
        search_content.append(&search_label);
        search_button.set_child(Some(&search_content));
        find_group.append(&search_button);
        trailing.append(&find_group);

        let (new_menu, new_label, _, _, new_popover, new_items) =
            menu(tr("New"), "commander-plus-symbolic", false);
        new_menu.add_css_class("topbar-new-menu");
        section(&new_items, tr("Create in the active folder"));
        for (label, icon, command) in [
            (
                tr("New folder"),
                "commander-folder-plus-symbolic",
                CommandId::NewDirectory,
            ),
            (
                tr("New file"),
                "commander-file-plus-symbolic",
                CommandId::NewFile,
            ),
            (
                tr("Archive selected items…"),
                "commander-archive-symbolic",
                CommandId::CreateArchive,
            ),
            (
                tr("New tab"),
                "commander-square-plus-symbolic",
                CommandId::NewTab,
            ),
        ] {
            command_row(
                &new_items,
                &new_popover,
                &mut commands,
                sender.input_sender(),
                label,
                icon,
                command,
            );
        }
        trailing.append(&new_menu);

        let segment_group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        segment_group.add_css_class("topbar-segment-group");
        segment_group.set_valign(gtk::Align::Center);

        let (view_menu, view_label, view_chevron, view_icon, view_popover, view_items) =
            menu(tr("View"), "commander-list-symbolic", true);
        view_menu.add_css_class("topbar-segment");
        view_menu.add_css_class("topbar-segment-start");
        let scope = section(&view_items, tr("View for the active pane"));
        let list = toggle_row(
            view_toggle_button("commander-list-symbolic", tr("List")),
            tr("List"),
        );
        let grid = toggle_row(
            view_toggle_button("commander-layout-grid-symbolic", tr("Grid")),
            tr("Grid"),
        );
        let columns = toggle_row(column_view_toggle_button(tr("Columns")), tr("Columns"));
        grid.set_group(Some(&list));
        columns.set_group(Some(&list));
        for (button, mode) in [
            (&list, PaneViewMode::List),
            (&grid, PaneViewMode::Grid),
            (&columns, PaneViewMode::Columns),
        ] {
            let input = sender.input_sender().clone();
            let popover = view_popover.downgrade();
            button.connect_clicked(move |_| {
                let _ = input.send(AppMsg::SetViewMode(mode));
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            });
            view_items.append(button);
        }
        section(&view_items, tr("Visibility"));
        let hidden = toggle_row(
            view_toggle_button("commander-folder-dot-symbolic", tr("Show hidden files")),
            tr("Show hidden files"),
        );
        connect_button(hidden.upcast_ref(), sender, || {
            AppMsg::ExecuteCommand(CommandId::ToggleHidden)
        });
        commands.push(CommandControl {
            widget: hidden.clone().upcast(),
            command: CommandId::ToggleHidden,
            label: tr("Show hidden files"),
            shortcut: None,
        });
        view_items.append(&hidden);
        section(&view_items, tr("Density for both panes"));
        let comfortable = toggle_row(gtk::ToggleButton::new(), tr("Comfortable"));
        let compact = toggle_row(gtk::ToggleButton::new(), tr("Compact"));
        compact.set_group(Some(&comfortable));
        for (button, value) in [(&comfortable, false), (&compact, true)] {
            connect_button(button.upcast_ref(), sender, move || {
                AppMsg::SetCompactRows(value)
            });
            view_items.append(button);
        }
        segment_group.append(&view_menu);

        let segment_divider = gtk::Separator::new(gtk::Orientation::Vertical);
        segment_divider.add_css_class("topbar-segment-divider");
        segment_group.append(&segment_divider);

        let (layout_menu, layout_label, layout_chevron, _, _, layout_items) =
            menu(tr("Layout"), "commander-panels-top-left-symbolic", true);
        layout_menu.add_css_class("topbar-segment");
        layout_menu.add_css_class("topbar-segment-end");
        section(&layout_items, tr("Panels and tools"));
        let sidebar = toggle_row(
            view_toggle_button("commander-panel-left-symbolic", tr("Locations sidebar")),
            tr("Locations sidebar"),
        );
        let panels = toggle_row(
            pane_count_toggle_button(tr("Two file panels")),
            tr("Two file panels"),
        );
        let preview = toggle_row(
            view_toggle_button("commander-panel-right-symbolic", tr("Inspector")),
            tr("Inspector"),
        );
        let terminal = toggle_row(
            view_toggle_button("commander-terminal-symbolic", tr("Terminal")),
            tr("Terminal"),
        );
        let vertical = toggle_row(
            view_toggle_button("commander-rows-2-symbolic", tr("Stack panels vertically")),
            tr("Stack panels vertically"),
        );
        for (button, label, command) in [
            (&sidebar, tr("Locations sidebar"), CommandId::ToggleSidebar),
            (&panels, tr("Two file panels"), CommandId::ToggleDualPane),
            (&preview, tr("Inspector"), CommandId::TogglePreview),
            (&terminal, tr("Terminal"), CommandId::ToggleTerminal),
            (
                &vertical,
                tr("Stack panels vertically"),
                CommandId::ToggleOrientation,
            ),
        ] {
            connect_button(button.upcast_ref(), sender, move || {
                AppMsg::ExecuteCommand(command)
            });
            commands.push(CommandControl {
                widget: button.clone().upcast(),
                command,
                label,
                shortcut: None,
            });
            layout_items.append(button);
        }
        segment_group.append(&layout_menu);
        trailing.append(&segment_group);

        let utility_group = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        utility_group.add_css_class("topbar-utility-group");
        utility_group.set_valign(gtk::Align::Center);

        let hidden_toggle = view_toggle_button(
            "commander-folder-dot-symbolic",
            tr("Show hidden files and folders"),
        );
        hidden_toggle.add_css_class("flat");
        hidden_toggle.add_css_class("toolbar-icon");
        hidden_toggle.add_css_class("topbar-utility-button");
        hidden_toggle.set_valign(gtk::Align::Center);
        connect_button(hidden_toggle.upcast_ref(), sender, || {
            AppMsg::ExecuteCommand(CommandId::ToggleHidden)
        });
        commands.push(CommandControl {
            widget: hidden_toggle.clone().upcast(),
            command: CommandId::ToggleHidden,
            label: tr("Show hidden files and folders"),
            shortcut: None,
        });
        utility_group.append(&hidden_toggle);

        let (more_menu, more_label, _, _, more_popover, more_items) =
            menu(tr("More actions"), "commander-ellipsis-symbolic", false);
        more_menu.add_css_class("topbar-more-menu");
        more_items.set_width_request(310);
        more_label.set_visible(false);
        command_row(
            &more_items,
            &more_popover,
            &mut commands,
            sender.input_sender(),
            tr("Command palette…"),
            "commander-menu-symbolic",
            CommandId::CommandPalette,
        );
        more_items.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        for (label, icon, command) in [
            (
                tr("Batch rename…"),
                "commander-file-pen-line-symbolic",
                CommandId::BatchRename,
            ),
            (
                tr("Find duplicate files…"),
                "commander-search-symbolic",
                CommandId::FindDuplicates,
            ),
            (
                tr("Compare files…"),
                "commander-file-symbolic",
                CommandId::CompareFiles,
            ),
            (
                tr("Compare and sync folders…"),
                "commander-folder-symbolic",
                CommandId::CompareDirectories,
            ),
        ] {
            command_row(
                &more_items,
                &more_popover,
                &mut commands,
                sender.input_sender(),
                label,
                icon,
                command,
            );
        }
        more_items.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        for (label, icon, command) in [
            (
                tr("Copy to other pane"),
                "commander-copy-symbolic",
                CommandId::Copy,
            ),
            (
                tr("Move to other pane"),
                "commander-corner-up-right-symbolic",
                CommandId::Move,
            ),
            (
                tr("Move to Trash"),
                "commander-trash-symbolic",
                CommandId::Trash,
            ),
            (tr("Undo"), "commander-undo-2-symbolic", CommandId::Undo),
            (tr("Redo"), "commander-redo-2-symbolic", CommandId::Redo),
        ] {
            command_row(
                &more_items,
                &more_popover,
                &mut commands,
                sender.input_sender(),
                label,
                icon,
                command,
            );
        }
        more_items.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let recovery = context_menu::context_menu_item_button(
            tr("Recovery and saved operations…"),
            "commander-rotate-ccw-clock-symbolic",
            None,
        );
        let input = sender.input_sender().clone();
        let popover = more_popover.downgrade();
        recovery.connect_clicked(move |_| {
            let _ = input.send(AppMsg::ShowRecovery);
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
        });
        more_items.append(&recovery);
        command_row(
            &more_items,
            &more_popover,
            &mut commands,
            sender.input_sender(),
            tr("Settings…"),
            "commander-settings-2-symbolic",
            CommandId::Settings,
        );
        utility_group.append(&more_menu);
        trailing.append(&utility_group);
        let result = Self {
            root,
            primary,
            leading,
            trailing,
            filter_row,
            search_container,
            search,
            search_focus,
            filter_pane,
            syncing_filter,
            rendered_filter: None,
            window_controls,
            title,
            location,
            edit_icon,
            filter_button,
            search_label,
            #[cfg(test)]
            search_button,
            #[cfg(test)]
            back: _back,
            #[cfg(test)]
            forward: _forward,
            #[cfg(test)]
            up: _up,
            new_menu,
            view_menu,
            layout_menu,
            more_menu,
            menu_labels: [new_label, view_label, layout_label],
            menu_chevrons: [view_chevron, layout_chevron],
            view_icon,
            rendered_view: None,
            view_buttons: [list, grid, columns],
            density_buttons: [comfortable, compact],
            hidden_toggle,
            hidden,
            sidebar,
            panels,
            terminal,
            preview,
            vertical,
            scope,
            spinner,
            refresh_content,
            commands,
            #[cfg(test)]
            recovery,
            layout: Cell::new(None),
        };
        result.apply_layout(0);
        result
    }

    pub(super) fn apply_layout(&self, width: i32) {
        let controls = self
            .window_controls
            .measure(gtk::Orientation::Horizontal, -1)
            .0;
        // Larger labels need more room, as if the bar were narrower.
        let room = |width: i32| (f64::from(width) / text_size::scale()) as i32;
        let layout = BarLayout::for_width(room(width), room(controls));
        if self.layout.get() == Some(layout) {
            return;
        }
        self.layout.set(Some(layout));
        if layout.compact {
            self.root.add_css_class("compact-topbar");
        } else {
            self.root.remove_css_class("compact-topbar");
        }
        self.menu_labels[0].set_visible(!layout.compact);
        for (label, chevron) in self.menu_labels[1..].iter().zip(&self.menu_chevrons) {
            label.set_visible(layout.show_view_labels);
            chevron.set_visible(layout.show_chevrons);
        }
        self.location.set_visible(layout.show_title);
        self.edit_icon.set_visible(!layout.compact);
        self.search_label.set_visible(layout.show_search_label);
        // Show hidden files remains in View when its duplicate shortcut folds away.
        self.hidden_toggle.set_visible(!layout.compact);
        self.leading.set_spacing(if layout.compact { 0 } else { 5 });
        self.trailing
            .set_spacing(if layout.compact { 2 } else { 7 });
        self.primary.set_spacing(if layout.compact { 0 } else { 8 });
        let inline = layout.inline_filter;
        self.filter_button.set_visible(!inline);
        // Three equal regions guarantee centering and prevent either side from
        // taking the filter's space. The title ellipsizes within its region.
        self.primary.set_homogeneous(inline);
        let currently_inline =
            self.search_container.parent().as_ref() == Some(self.primary.upcast_ref());
        if currently_inline != inline {
            let focus = self
                .root
                .root()
                .and_downcast::<gtk::Window>()
                .and_then(|window| gtk::prelude::GtkWindowExt::focus(&window));
            let focused = focus.is_some_and(|focus| focus.is_ancestor(&self.search));
            let selection = self.search.selection_bounds();
            let cursor = self.search.position();
            if inline {
                self.filter_row.remove(&self.search_container);
                self.primary.insert_child_after(
                    &self.search_container,
                    self.primary.first_child().as_ref(),
                );
            } else {
                self.primary.remove(&self.search_container);
                self.filter_row.set_visible(true);
                self.filter_row.append(&self.search_container);
            }
            if focused {
                self.search.grab_focus();
                if let Some((start, end)) = selection {
                    self.search.select_region(start, end);
                } else {
                    self.search.set_position(cursor);
                }
            }
        }
        sync_filter_row(&self.filter_row, &self.search, &self.search_focus);
    }

    /// Focusing the filter reveals it when the bar has no room for it inline.
    pub(super) fn focus_filter(&self) {
        if self.filter_row.first_child().is_some() {
            self.filter_row.set_visible(true);
        }
        self.search.grab_focus();
        sync_filter_row(&self.filter_row, &self.search, &self.search_focus);
    }

    pub(super) fn render(&mut self, model: &AppModel, stacked: bool) {
        // Use one layout policy, based on the space actually available to the bar.
        // Window allocation reflects tiling; saved geometry may still be wider.
        // Subtract the requested sidebar state so toggling it updates immediately.
        let available = self
            .root
            .root()
            .map_or(0, |window| model.workspace_width(window.width()));
        self.window_controls.set_visible(!model.sidebar_visible);
        self.apply_layout(available);
        let state = model.pane(model.active_pane);
        let display_path = model.archive_mounts.display(state.current_directory());
        let path = &display_path;
        self.filter_pane.set(model.active_pane);
        let filter = (model.active_pane, state.filter_query.clone());
        if self.rendered_filter.as_ref() != Some(&filter) {
            self.rendered_filter = Some(filter);
            self.syncing_filter.set(true);
            if self.search.text().as_str() != state.filter_query {
                self.search.set_text(&state.filter_query);
            }
            self.syncing_filter.set(false);
        }
        self.new_menu
            .set_tooltip_text(Some(&tr!("Create in {path}", path)));
        self.layout_menu.set_tooltip_text(Some(if model.dual_pane {
            tr("Layout options · two file panels")
        } else {
            tr("Layout options · one file panel")
        }));
        self.more_menu.set_tooltip_text(Some(&tr!(
            "More actions · command palette {shortcut}",
            shortcut = model.keymap.binding_label(CommandId::CommandPalette)
        )));
        self.title.set_label(
            &path
                .file_name()
                .map_or_else(|| tr("File System").to_owned(), display_name),
        );
        let location_tip = tr!(
            "{path}\nEdit location · {shortcut}",
            path,
            shortcut = model.keymap.binding_label(CommandId::FocusLocation)
        );
        self.location.set_tooltip_text(Some(&location_tip));
        self.location
            .update_property(&[gtk::accessible::Property::Label(&tr!(
                "Edit location: {path}",
                path
            ))]);
        self.density_buttons[usize::from(model.compact_rows)].set_active(true);
        for (button, mode) in self.view_buttons.iter().zip([
            PaneViewMode::List,
            PaneViewMode::Grid,
            PaneViewMode::Columns,
        ]) {
            button.set_active(state.view_mode == mode);
        }
        if self.rendered_view != Some(state.view_mode) {
            self.rendered_view = Some(state.view_mode);
            let label = match state.view_mode {
                PaneViewMode::List => tr("List"),
                PaneViewMode::Grid => tr("Grid"),
                PaneViewMode::Columns => tr("Columns"),
            };
            self.menu_labels[1].set_label(label);
            while let Some(child) = self.view_icon.first_child() {
                self.view_icon.remove(&child);
            }
            if state.view_mode == PaneViewMode::Columns {
                let button = column_view_toggle_button(tr("Columns"));
                let icon = button.child().unwrap();
                button.set_child(gtk::Widget::NONE);
                self.view_icon.append(&icon);
            } else {
                self.view_icon.append(&gtk::Image::from_icon_name(
                    if state.view_mode == PaneViewMode::List {
                        "commander-list-symbolic"
                    } else {
                        "commander-layout-grid-symbolic"
                    },
                ));
            }
            self.view_menu
                .set_tooltip_text(Some(&tr!("View options · {label}", label)));
        }
        self.hidden.set_active(state.show_hidden);
        self.hidden_toggle.set_active(state.show_hidden);
        self.sidebar.set_active(model.sidebar_visible);
        self.panels.set_active(model.dual_pane);
        self.terminal.set_active(model.terminal_visible);
        self.preview.set_active(model.preview_visible);
        self.vertical.set_active(model.vertical_split);
        self.vertical.set_sensitive(model.dual_pane);
        let pane = match (model.dual_pane, stacked, model.active_pane) {
            (false, _, _) => tr("current folder"),
            (true, true, PaneId::Left) => tr("Top pane"),
            (true, true, PaneId::Right) => tr("Bottom pane"),
            (true, false, PaneId::Left) => tr("Left pane"),
            (true, false, PaneId::Right) => tr("Right pane"),
        };
        self.scope.set_label(&tr!("View for {pane}", pane));
        self.search
            .set_placeholder_text(Some(&tr!("Filter {pane}…", pane)));
        self.search.set_tooltip_text(Some(&tr!(
            "Filter names in {path} · {shortcut}\nEscape clears the filter",
            path,
            shortcut = model.keymap.binding_label(CommandId::FocusFilter)
        )));
        self.search
            .update_property(&[gtk::accessible::Property::Label(&tr!(
                "Filter files in {pane}",
                pane
            ))]);
        for control in [
            self.search.upcast_ref::<gtk::Widget>(),
            self.filter_button.upcast_ref(),
        ] {
            if state.filter_query.is_empty() {
                control.remove_css_class("has-filter");
            } else {
                control.add_css_class("has-filter");
            }
        }
        let context = model.action_context(model.active_pane);
        for control in &self.commands {
            let binding = model.keymap.binding_label(control.command);
            let decision = context.action(control.command);
            let label = decision.label(control.label);
            if control.command == CommandId::Trash {
                // This row uses the shared context-menu icon, title, shortcut layout.
                if let Some(title) = control
                    .widget
                    .first_child()
                    .and_then(|content| content.first_child())
                    .and_then(|icon| icon.next_sibling())
                    .and_downcast::<gtk::Label>()
                {
                    title.set_label(label);
                }
                control
                    .widget
                    .update_property(&[gtk::accessible::Property::Label(label)]);
            }
            let mut tip = if binding.is_empty() {
                label.to_owned()
            } else {
                format!("{label} · {binding}")
            };
            if control.command == CommandId::Refresh {
                if state.loading {
                    tip.push_str(tr("\nLoading folder contents"));
                } else if state.filtering {
                    tip.push_str(tr("\nFiltering names"));
                }
            }
            if let Some(reason) = decision.reason {
                tip.push('\n');
                tip.push_str(reason);
            }
            if control.widget.tooltip_text().as_deref() != Some(&tip) {
                control.widget.set_tooltip_text(Some(&tip));
            }
            if let Some(shortcut) = &control.shortcut {
                // Keep the command readable even with several alternate shortcuts.
                let primary = binding.split(" / ").next().unwrap_or_default();
                shortcut.set_label(primary);
                shortcut.set_visible(!primary.is_empty());
                shortcut.set_tooltip_text((primary != binding).then_some(binding.as_str()));
            }
            control.widget.set_sensitive(decision.enabled());
        }
        let busy = state.loading || state.filtering;
        if self.spinner.is_spinning() != busy {
            self.refresh_content
                .set_visible_child_name(if busy { "busy" } else { "idle" });
            self.spinner.set_spinning(busy);
        }
    }
}
