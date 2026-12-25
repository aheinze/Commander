//! Widget-tree updates driven from the component's `update_view` pass.

use super::sidebar::menus;
use super::*;

#[derive(Eq, PartialEq)]
pub(super) struct SidebarFavorites {
    paths: Vec<VPath>,
    labels: BTreeMap<String, String>,
    groups: Vec<FavoriteGroupSession>,
}

impl AppWidgets {
    /// One location cue, even when the path is also listed in Recent.
    pub(super) fn render_sidebar_active(&mut self, active: &VPath) {
        if self.rendered_active_location.as_ref() == Some(active) {
            return;
        }
        self.rendered_active_location = Some(active.clone());
        let permanent = self
            .sidebar_places
            .iter()
            .chain(&self.sidebar_devices.rows)
            .chain(&self.sidebar_remote_rows)
            .chain(&self.sidebar_bookmark_rows);
        // Prefer the deepest component match. A history entry is a fallback,
        // since every navigation can create an exact match in Recent.
        let current = permanent
            .clone()
            .filter(|(path, _)| active.as_path().starts_with(path.as_path()))
            .min_by_key(|(path, _)| std::cmp::Reverse(path.as_path().components().count()))
            .or_else(|| {
                self.sidebar_recent_rows
                    .iter()
                    .find(|(path, _)| path == active)
            })
            .map(|(_, button)| button);
        for (_, button) in permanent.chain(&self.sidebar_recent_rows) {
            if Some(button) == current {
                button.add_css_class("sidebar-row-active");
            } else {
                button.remove_css_class("sidebar-row-active");
            }
        }
        for group in self
            .sidebar_groups
            .iter()
            .chain(&self.sidebar_favorite_groups)
        {
            if current.is_some_and(|button| button.is_ancestor(&group.content)) {
                group.heading.add_css_class("sidebar-current-group");
            } else {
                group.heading.remove_css_class("sidebar-current-group");
            }
        }
    }

    pub(super) fn render_sidebar_remotes(
        &mut self,
        model: &AppModel,
        sender: &ComponentSender<AppModel>,
    ) {
        let remotes = model.remote_uris.as_slice();
        let names = &model.remote_names;
        let devices = &model.devices;
        let requests = model
            .remote_requests
            .each_ref()
            .map(|request| request.as_ref().map(|r| r.id));
        if self.rendered_remotes == remotes
            && &self.rendered_remote_names == names
            && self.rendered_remote_requests == requests
            && self.rendered_remote_devices == Some(devices.revision())
        {
            return;
        }
        self.rendered_remote_requests = requests;
        self.rendered_remotes = remotes.to_vec();
        self.rendered_remote_names = names.clone();
        self.rendered_remote_devices = Some(devices.revision());
        self.sidebar_remote_rows.clear();
        self.rendered_active_location = None;
        while let Some(child) = self.sidebar_remotes.first_child() {
            remove_sidebar_popovers(&child);
            self.sidebar_remotes.remove(&child);
        }
        for uri in remotes {
            let mount = devices.mounted_remote(uri);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            row.add_css_class("sidebar-remote-row");
            let label = uri
                .split_once("://")
                .map_or(uri.as_str(), |(_, endpoint)| endpoint);
            let label = names.get(uri).map_or(label, String::as_str);
            let connecting = model
                .remote_requests
                .iter()
                .flatten()
                .any(|request| &request.uri == uri);
            let status = if connecting {
                sidebar::Connection::Connecting
            } else if let Some(mount) = &mount {
                if devices.disconnecting(&mount.key) {
                    sidebar::Connection::Disconnecting
                } else {
                    sidebar::Connection::Connected
                }
            } else {
                sidebar::Connection::Disconnected
            };
            let available = !connecting && mount.as_ref().is_none_or(|m| !m.busy);
            let button = sidebar::remote_button(label, status);
            button.set_sensitive(available);
            button.set_hexpand(true);
            button.set_tooltip_text(Some(uri));
            if let Some(mount) = &mount {
                self.sidebar_remote_rows
                    .push((mount.destination.clone(), button.clone()));
                let destination = mount.destination.clone();
                install_file_drop_target(
                    &button,
                    sender,
                    self.file_drag_ui.clone(),
                    move |_| Some(destination.clone()),
                    |path| Some(AppMsg::NavigateActive(path)),
                );
            }
            let input = sender.input_sender().clone();
            let destination = uri.clone();
            let mounted_path = mount.as_ref().map(|mount| mount.destination.clone());
            button.connect_clicked(move |_| {
                let _ = input.send(mounted_path.clone().map_or_else(
                    || AppMsg::ConnectRemote(destination.clone()),
                    AppMsg::NavigateActive,
                ));
            });
            let (menu, actions) = sidebar_context_menu(&button, label);
            if let Some(mount) = &mount {
                menus::location_actions(
                    &menu,
                    &actions,
                    &mount.destination,
                    true,
                    sender.input_sender(),
                );
                if mount.removable {
                    let key = mount.key.clone();
                    menus::message(
                        &menu,
                        &actions,
                        tr("Disconnect"),
                        "commander-eject-symbolic",
                        sender.input_sender(),
                        move || AppMsg::RemoveDevice(key.clone()),
                    );
                }
                menus::separator(&actions);
            } else {
                let uri = uri.clone();
                menus::message(
                    &menu,
                    &actions,
                    tr("Connect"),
                    "commander-server-symbolic",
                    sender.input_sender(),
                    move || AppMsg::ConnectRemote(uri.clone()),
                );
            }
            actions.set_sensitive(available);
            for (label, icon, action, forget) in [
                (
                    tr("Edit connection…"),
                    "commander-pencil-symbolic",
                    AppMsg::EditRemote as fn(String) -> AppMsg,
                    false,
                ),
                (
                    tr("Forget connection"),
                    "commander-trash-symbolic",
                    AppMsg::RemoveRemote,
                    true,
                ),
            ] {
                let item = context_menu_item_button(label, icon, None);
                if forget {
                    item.add_css_class("destructive-action");
                }
                let input = sender.input_sender().clone();
                let menu = menu.clone();
                let uri = uri.clone();
                item.connect_clicked(move |_| {
                    menu.popdown();
                    let _ = input.send(action(uri.clone()));
                });
                actions.append(&item);
            }
            menus::separator(&actions);
            let clipboard = button.clipboard();
            let address = uri.clone();
            menus::action(
                &menu,
                &actions,
                tr("Copy address"),
                "commander-copy-symbolic",
                move || clipboard.set_text(&address),
            );
            menus::install(&button, &menu);
            row.append(&button);
            if let Some(mount) = mount.filter(|mount| mount.removable) {
                let disconnect = icon_button(
                    "commander-eject-symbolic",
                    tr("Disconnect remote connection"),
                );
                disconnect.add_css_class("flat");
                disconnect.add_css_class("sidebar-device-eject");
                disconnect.set_sensitive(available);
                disconnect.set_valign(gtk::Align::Center);
                let input = sender.input_sender().clone();
                disconnect.connect_clicked(move |_| {
                    let _ = input.send(AppMsg::RemoveDevice(mount.key.clone()));
                });
                row.append(&disconnect);
            }
            self.sidebar_remotes.append(&row);
        }
    }

    pub(super) fn render_sidebar_workspaces(
        &mut self,
        workspaces: &[WorkspaceSession],
        sender: &ComponentSender<AppModel>,
    ) {
        let rendered = workspaces
            .iter()
            .map(|workspace| format!("{workspace:?}"))
            .collect::<Vec<_>>();
        if self.rendered_workspaces == rendered {
            return;
        }
        self.rendered_workspaces = rendered;
        while let Some(child) = self.sidebar_workspaces.first_child() {
            remove_sidebar_popovers(&child);
            self.sidebar_workspaces.remove(&child);
        }
        for (index, workspace) in workspaces.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            row.add_css_class("sidebar-workspace-row");
            let button = sidebar_button(&workspace.name, "commander-panels-top-left-symbolic");
            button.set_hexpand(true);
            let left_tabs = workspace
                .left_pane
                .as_ref()
                .map_or(1, |pane| pane.tabs.len().max(1));
            let right_tabs = workspace
                .right_pane
                .as_ref()
                .map_or(1, |pane| pane.tabs.len().max(1));
            button.set_tooltip_text(Some(&format!(
                "{} · {} · {}\n{}\n{}",
                if workspace.dual_pane.unwrap_or(true) {
                    tr("Two panels")
                } else {
                    tr("One panel")
                },
                tr_n!(count = left_tabs, "{count} left tab", "{count} left tabs"),
                tr_n!(
                    count = right_tabs,
                    "{count} right tab",
                    "{count} right tabs"
                ),
                tr!(
                    "Left: {path}",
                    path = VPath::from_storage_string(&workspace.left)
                ),
                tr!(
                    "Right: {path}",
                    path = VPath::from_storage_string(&workspace.right)
                )
            )));
            let input = sender.input_sender().clone();
            button.connect_clicked(move |_| {
                let _ = input.send(AppMsg::OpenWorkspace(index));
            });

            let (menu, actions) = sidebar_context_menu(&button, &workspace.name);

            let open = context_menu_item_button(
                tr("Open Workspace"),
                "commander-folder-open-symbolic",
                None,
            );
            {
                let input = sender.input_sender().clone();
                let menu = menu.clone();
                open.connect_clicked(move |_| {
                    let _ = input.send(AppMsg::OpenWorkspace(index));
                    menu.popdown();
                });
            }
            actions.append(&open);

            let update = context_menu_item_button(
                tr("Update from Current Setup…"),
                "commander-refresh-cw-symbolic",
                None,
            );
            {
                let input = sender.input_sender().clone();
                let menu = menu.clone();
                let name = workspace.name.clone();
                update.connect_clicked(move |_| {
                    menu.popdown();
                    show_update_workspace_dialog(&name, input.clone());
                });
            }
            actions.append(&update);

            let rename =
                context_menu_item_button(tr("Rename…"), "commander-file-pen-line-symbolic", None);
            {
                let input = sender.input_sender().clone();
                let menu = menu.clone();
                let name = workspace.name.clone();
                rename.connect_clicked(move |_| {
                    menu.popdown();
                    show_rename_workspace_dialog(index, &name, input.clone());
                });
            }
            actions.append(&rename);

            let remove =
                context_menu_item_button(tr("Delete Workspace…"), "commander-trash-symbolic", None);
            remove.add_css_class("destructive-action");
            {
                let input = sender.input_sender().clone();
                let menu = menu.clone();
                let name = workspace.name.clone();
                remove.connect_clicked(move |_| {
                    menu.popdown();
                    show_delete_workspace_dialog(&name, input.clone());
                });
            }
            actions.append(&remove);

            menus::install(&button, &menu);
            row.append(&button);
            self.sidebar_workspaces.append(&row);
        }
    }

    pub(super) fn render_sidebar_recent(
        &mut self,
        recent: &[VPath],
        sender: &ComponentSender<AppModel>,
    ) {
        let rendered = recent
            .iter()
            .map(VPath::to_storage_string)
            .collect::<Vec<_>>();
        if self.rendered_recent == rendered {
            return;
        }
        self.rendered_recent.clone_from(&rendered);
        self.sidebar_recent_rows.clear();
        self.rendered_active_location = None;
        while let Some(child) = self.sidebar_recent.first_child() {
            remove_sidebar_popovers(&child);
            self.sidebar_recent.remove(&child);
        }
        for (path, (label, parent)) in recent.iter().zip(sidebar::recent_labels(recent)) {
            let button = sidebar::recent_button(&label, parent.as_deref());
            button.set_tooltip_text(Some(&path.to_string()));
            self.sidebar_recent_rows
                .push((path.clone(), button.clone()));
            let destination = path.clone();
            let drop_destination = path.clone();
            let input = sender.input_sender().clone();
            button.connect_clicked(move |_| {
                let _ = input.send(AppMsg::NavigateActive(destination.clone()));
            });
            install_file_drop_target(
                &button,
                sender,
                Rc::clone(&self.file_drag_ui),
                move |_| Some(drop_destination.clone()),
                |path| Some(AppMsg::NavigateActive(path)),
            );
            let (menu, actions) = sidebar_context_menu(&button, &label);
            menus::location_actions(&menu, &actions, path, true, sender.input_sender());
            menus::separator(&actions);
            let path = path.clone();
            menus::message(
                &menu,
                &actions,
                tr("Remove from Recent"),
                "commander-x-symbolic",
                sender.input_sender(),
                move || AppMsg::RemoveRecent(path.clone()),
            );
            menus::message(
                &menu,
                &actions,
                tr("Clear recent locations and searches"),
                "commander-trash-symbolic",
                sender.input_sender(),
                || AppMsg::ClearRecent,
            );
            menus::install(&button, &menu);
            self.sidebar_recent.append(&button);
        }
    }

    pub(super) fn render_sidebar_bookmarks(
        &mut self,
        bookmarks: &[VPath],
        labels: &BTreeMap<String, String>,
        groups: &[FavoriteGroupSession],
        collapsed: &BTreeSet<String>,
        sender: &ComponentSender<AppModel>,
    ) {
        let rendered = SidebarFavorites {
            paths: bookmarks.to_vec(),
            labels: labels.clone(),
            groups: groups.to_vec(),
        };
        if self.rendered_bookmarks.as_ref() == Some(&rendered) {
            return;
        }
        self.rendered_bookmarks = Some(rendered);
        self.sidebar_bookmark_rows.clear();
        self.sidebar_favorite_groups.clear();
        self.rendered_active_location = None;
        while let Some(child) = self.sidebar_bookmarks.first_child() {
            remove_sidebar_popovers(&child);
            self.sidebar_bookmarks.remove(&child);
        }
        let ungrouped = gtk::Box::new(gtk::Orientation::Vertical, 0);
        if !bookmarks.is_empty() {
            sidebar::favorites::install_drop(&ungrouped, bookmarks, sender.input_sender());
            self.sidebar_bookmarks.append(&ungrouped);
        }
        for (index, path) in bookmarks.iter().enumerate() {
            let label = favorite_label(path, labels);
            let button = sidebar_button(&label, "commander-folder-symbolic");
            button.set_halign(gtk::Align::Fill);
            button.set_tooltip_text(Some(&path.to_string()));
            self.sidebar_bookmark_rows
                .push((path.clone(), button.clone()));
            let destination = path.clone();
            let drop_destination = path.clone();
            let input = sender.input_sender().clone();
            button.connect_clicked(move |_| {
                let _ = input.send(AppMsg::NavigateActive(destination.clone()));
            });
            install_file_drop_target(
                &button,
                sender,
                Rc::clone(&self.file_drag_ui),
                move |_| Some(drop_destination.clone()),
                |path| Some(AppMsg::NavigateActive(path)),
            );
            sidebar::favorites::install_drag(&button, path);
            let (menu, actions) = sidebar_context_menu(&button, &label);
            menus::location_actions(&menu, &actions, path, false, sender.input_sender());
            menus::separator(&actions);
            append_favorite_rename_action(&menu, &actions, None, path, &label, sender);
            for (label, icon, message) in [
                (
                    tr("Move Up"),
                    "commander-arrow-up-symbolic",
                    (index > 0).then_some(AppMsg::MoveBookmark {
                        from: index,
                        before: index.saturating_sub(1),
                    }),
                ),
                (
                    tr("Move Down"),
                    "commander-chevron-down-symbolic",
                    (index + 1 < bookmarks.len()).then(|| {
                        if index + 2 < bookmarks.len() {
                            AppMsg::MoveBookmark {
                                from: index,
                                before: index + 2,
                            }
                        } else {
                            AppMsg::MoveBookmarkToEnd(index)
                        }
                    }),
                ),
                (
                    tr("Remove from Favorites"),
                    "commander-trash-symbolic",
                    Some(AppMsg::RemoveBookmark(index)),
                ),
            ] {
                let action = context_menu_item_button(label, icon, None);
                action.set_sensitive(message.is_some());
                if let Some(message) = message {
                    let input = sender.input_sender().clone();
                    let menu = menu.clone();
                    let message = Rc::new(RefCell::new(Some(message)));
                    action.connect_clicked(move |_| {
                        if let Some(message) = message.borrow_mut().take() {
                            let _ = input.send(message);
                        }
                        menu.popdown();
                    });
                }
                actions.append(&action);
            }
            menus::install(&button, &menu);
            let row = sidebar::favorites::row(
                &button,
                tr("Remove from Favorites"),
                sender.input_sender(),
                move || AppMsg::RemoveBookmark(index),
            );
            ungrouped.append(&row);
        }
        for (group_index, group) in groups.iter().enumerate() {
            let key = sidebar::favorite_group_key(&group.name);
            let section = sidebar::CollapsibleGroup::new(
                &key,
                &group.name,
                !collapsed.contains(&key),
                sender.input_sender(),
            );
            let heading = section.heading.clone();
            heading.add_css_class("favorite-group-heading");
            heading.set_margin_start(12);
            let add = icon_button(
                "commander-plus-symbolic",
                tr("Add current folder to this group"),
            );
            add.add_css_class("flat");
            add.add_css_class("favorite-group-action");
            let input = sender.input_sender().clone();
            add.connect_clicked(move |_| {
                let _ = input.send(AppMsg::AddCurrentToFavoriteGroup(group_index));
            });
            let remove = icon_button("commander-trash-symbolic", tr("Remove favorite group"));
            remove.add_css_class("flat");
            remove.add_css_class("favorite-group-action");
            let input = sender.input_sender().clone();
            remove.connect_clicked(move |_| {
                let _ = input.send(AppMsg::RemoveFavoriteGroup(group_index));
            });
            heading.append(&add);
            heading.append(&remove);
            heading.update_property(&[gtk::accessible::Property::Label(&group.name)]);
            let (menu, actions) = sidebar_context_menu(&heading, &group.name);
            menus::message(
                &menu,
                &actions,
                tr("Add current folder to group"),
                "commander-folder-plus-symbolic",
                sender.input_sender(),
                move || AppMsg::AddCurrentToFavoriteGroup(group_index),
            );
            menus::message(
                &menu,
                &actions,
                tr("New favorite group…"),
                "commander-plus-symbolic",
                sender.input_sender(),
                || AppMsg::ExecuteCommand(CommandId::NewFavoriteGroup),
            );
            menus::separator(&actions);
            menus::message(
                &menu,
                &actions,
                tr("Remove favorite group"),
                "commander-trash-symbolic",
                sender.input_sender(),
                move || AppMsg::RemoveFavoriteGroup(group_index),
            );
            menus::install(&heading, &menu);
            section.content.set_margin_start(12);
            section.append_to(&self.sidebar_bookmarks);
            if group.paths.is_empty() {
                let empty = gtk::Label::new(Some(tr("Add the active folder with +")));
                empty.add_css_class("dim-label");
                empty.add_css_class("favorite-group-empty");
                empty.set_xalign(0.0);
                section.content.append(&empty);
            }
            for (item_index, path) in group.paths.iter().enumerate() {
                let path = VPath::from_storage_string(path);
                let label = favorite_label(&path, &group.labels);
                let button = sidebar_button(&label, "commander-folder-symbolic");
                button.set_hexpand(true);
                button.set_tooltip_text(Some(&path.to_string()));
                self.sidebar_bookmark_rows
                    .push((path.clone(), button.clone()));
                let destination = path.clone();
                let drop_destination = path.clone();
                let input = sender.input_sender().clone();
                button.connect_clicked(move |_| {
                    let _ = input.send(AppMsg::NavigateActive(destination.clone()));
                });
                install_file_drop_target(
                    &button,
                    sender,
                    Rc::clone(&self.file_drag_ui),
                    move |_| Some(drop_destination.clone()),
                    |path| Some(AppMsg::NavigateActive(path)),
                );
                let (menu, actions) = sidebar_context_menu(&button, &label);
                menus::location_actions(&menu, &actions, &path, false, sender.input_sender());
                menus::separator(&actions);
                append_favorite_rename_action(
                    &menu,
                    &actions,
                    Some(group_index),
                    &path,
                    &label,
                    sender,
                );
                menus::separator(&actions);
                menus::message(
                    &menu,
                    &actions,
                    tr("Remove from group"),
                    "commander-trash-symbolic",
                    sender.input_sender(),
                    move || AppMsg::RemoveGroupedFavorite {
                        group: group_index,
                        item: item_index,
                    },
                );
                menus::install(&button, &menu);
                let row = sidebar::favorites::row(
                    &button,
                    tr("Remove from group"),
                    sender.input_sender(),
                    move || AppMsg::RemoveGroupedFavorite {
                        group: group_index,
                        item: item_index,
                    },
                );
                section.content.append(&row);
            }
            self.sidebar_favorite_groups.push(section);
        }
    }

    pub(super) fn render_palette(&mut self, model: &AppModel, sender: &ComponentSender<AppModel>) {
        if !model.palette_open {
            if self.palette_pending_open.get() {
                return;
            }
            self.palette_input_active.set(false);
            if self.palette_presented.replace(false) {
                self.palette_dialog.close();
            }
            if !self.palette_input_active.get() && !self.palette_entry.text().is_empty() {
                self.palette_entry.set_text("");
            }
            self.rendered_palette = None;
            return;
        }
        let newly_presented = !self.palette_presented.get();
        self.palette_pending_open.set(false);
        if newly_presented {
            self.palette_input_active.set(true);
            self.palette_dialog.present(Some(&self.palette_parent));
            self.palette_presented.set(true);
        }
        if !self.palette_entry.has_focus() {
            self.palette_entry.grab_focus();
        }
        let rendered = (
            model.folder_jumper,
            model.palette_query.clone(),
            model.keymap.profile(),
            model.palette_selection,
            model.action_context(model.active_pane),
        );
        if self.rendered_palette.as_ref() == Some(&rendered) {
            return;
        }
        if self
            .rendered_palette
            .as_ref()
            .is_none_or(|old| old.0 != model.folder_jumper)
        {
            if self.rendered_palette.is_some() {
                self.palette_entry.set_text("");
                self.palette_input_active.set(true);
            }
            let prompt = if model.folder_jumper {
                tr("Jump to a recent folder…")
            } else {
                tr("Search commands…")
            };
            self.palette_entry.set_placeholder_text(Some(prompt));
            self.palette_entry
                .update_property(&[gtk::accessible::Property::Label(prompt)]);
        }
        self.rendered_palette = Some(rendered);
        while let Some(child) = self.palette_commands.first_child() {
            self.palette_commands.remove(&child);
        }
        let items = model.palette_items();
        let total = items.len();
        self.palette_count
            .set_label(&tr_n!(count = total, "{count} result", "{count} results"));
        if items.is_empty() {
            let empty_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
            empty_box.set_halign(gtk::Align::Center);
            empty_box.set_valign(gtk::Align::Center);
            empty_box.set_vexpand(true);
            empty_box.set_margin_top(48);
            empty_box.set_margin_bottom(48);
            let icon = gtk::Image::from_icon_name("commander-search-symbolic");
            icon.set_pixel_size(24);
            icon.add_css_class("dim-label");
            let msg = if model.folder_jumper && !model.workflow.remember_recent {
                tr("Recent folders are disabled in Settings").to_owned()
            } else if model.folder_jumper && model.palette_query.trim().is_empty() {
                tr("Visit another folder to add it here").to_owned()
            } else if model.folder_jumper {
                tr("No matching folders").to_owned()
            } else if model.palette_query.trim().is_empty() {
                tr("No commands available").to_owned()
            } else {
                tr!(
                    "No commands match “{query}”",
                    query = model.palette_query.trim()
                )
            };
            let empty = gtk::Label::new(Some(&msg));
            empty.add_css_class("command-palette-empty");
            empty_box.append(&icon);
            empty_box.append(&empty);
            self.palette_commands.append(&empty_box);
            return;
        }
        let mut selected_button: Option<gtk::Button> = None;
        for (index, item) in items.into_iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let icon_name = match &item.action {
                PaletteAction::Command(_) => "commander-terminal-symbolic",
                PaletteAction::Navigate(_) if item.recent => "commander-rotate-ccw-clock-symbolic",
                PaletteAction::Navigate(_) => "commander-folder-symbolic",
                PaletteAction::Workspace(_) => "commander-panels-top-left-symbolic",
                PaletteAction::Remote(_) => "commander-server-symbolic",
                PaletteAction::CustomTool(_) => "commander-settings-2-symbolic",
            };
            let icon = gtk::Image::from_icon_name(icon_name);
            icon.set_pixel_size(14);
            icon.add_css_class("command-row-icon");
            row.append(&icon);
            let (title, detail) = match item.label.split_once(" · ") {
                Some((title, detail)) => (title, Some(detail)),
                None => (item.label.as_str(), None),
            };
            let decision = match &item.action {
                PaletteAction::Command(command) => {
                    Some(model.action_context(model.active_pane).action(*command))
                }
                _ => None,
            };
            let label = gtk::Label::new(Some(title));
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.add_css_class("command-row-label");
            row.append(&label);
            let detail_text = detail.or_else(|| {
                decision
                    .as_ref()
                    .filter(|d| !d.enabled())
                    .and_then(|d| d.reason)
            });
            let detail_label = gtk::Label::new(detail_text);
            detail_label.set_xalign(0.0);
            detail_label.set_hexpand(true);
            detail_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            detail_label.add_css_class("command-row-detail");
            row.append(&detail_label);
            if model.palette_query.trim().is_empty()
                && let PaletteAction::Command(command) = &item.action
                && model.recent_palette_commands.contains(command)
            {
                let recent_badge = gtk::Label::new(Some(tr("Recent")));
                recent_badge.add_css_class("command-row-recent");
                row.append(&recent_badge);
            }
            if !item.binding.is_empty() {
                row.append(&binding_keycaps(&item.binding));
            }
            let button = gtk::Button::new();
            button.add_css_class("flat");
            button.add_css_class("command-row");
            if index == model.palette_selection {
                button.add_css_class("command-row-selected");
                selected_button = Some(button.clone());
            }
            button.set_child(Some(&row));
            if let Some(decision) = decision {
                button.set_sensitive(decision.enabled());
                if let Some(reason) = decision.reason {
                    button.set_tooltip_text(Some(reason));
                }
            }
            let input = sender.input_sender().clone();
            button.connect_clicked(move |_| {
                let _ = input.send(AppMsg::ActivatePaletteItem(index));
            });
            self.palette_commands.append(&button);
        }
        let adjustment = self.palette_scroll.vadjustment();
        let container_weak = self.palette_commands.downgrade();
        let selected_weak = selected_button
            .as_ref()
            .map(glib::object::ObjectExt::downgrade);
        let selected = model.palette_selection;
        glib::idle_add_local_once(move || {
            let (row_top, row_bottom) = if let (Some(container), Some(btn)) = (
                container_weak.upgrade(),
                selected_weak.and_then(|w| w.upgrade()),
            ) && let Some(bounds) = btn.compute_bounds(&container)
            {
                (
                    f64::from(bounds.y()),
                    f64::from(bounds.y() + bounds.height()),
                )
            } else {
                let row_height = 41.0;
                let top = selected as f64 * row_height;
                (top, top + row_height)
            };
            let visible_top = adjustment.value();
            let visible_bottom = visible_top + adjustment.page_size();
            if row_top < visible_top {
                adjustment.set_value((row_top - 6.0).max(0.0));
            } else if row_bottom > visible_bottom {
                adjustment.set_value((row_bottom + 6.0 - adjustment.page_size()).max(0.0));
            }
        });
    }
}

fn favorite_label(path: &VPath, labels: &BTreeMap<String, String>) -> String {
    labels
        .get(&path.to_storage_string())
        .filter(|name| !name.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            path.file_name()
                .map_or_else(|| path.to_string(), display_name)
        })
}

pub(super) fn remove_sidebar_popovers(widget: &gtk::Widget) {
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Some(menu) = widget.downcast_ref::<gtk::Popover>() {
            // Popovers are manually parented, so a rebuilt Favorite row must
            // release their actions and unparent them before the row is dropped.
            menu.popdown();
            menu.set_child(None::<&gtk::Widget>);
            menu.unparent();
        } else {
            remove_sidebar_popovers(&widget);
        }
    }
}

fn append_favorite_rename_action(
    menu: &gtk::Popover,
    actions: &gtk::Box,
    group: Option<usize>,
    path: &VPath,
    label: &str,
    sender: &ComponentSender<AppModel>,
) {
    let rename = context_menu_item_button(tr("Rename…"), "commander-file-pen-line-symbolic", None);
    let menu = menu.clone();
    let input = sender.input_sender().clone();
    let path = path.clone();
    let label = label.to_owned();
    rename.connect_clicked(move |_| {
        menu.popdown();
        super::dialogs::show_rename_favorite_dialog(group, &path, &label, input.clone());
    });
    actions.append(&rename);
}

/// Creates sidebar popovers with the same surface and action insets as file menus.
fn sidebar_context_menu(parent: &impl IsA<gtk::Widget>, name: &str) -> (gtk::Popover, gtk::Box) {
    menus::new(parent, name)
}

/// The keys of a shortcut such as `Ctrl+A`. The last one can be a plus itself.
fn key_names(shortcut: &str) -> Vec<&str> {
    let end = shortcut.strip_suffix('+').unwrap_or(shortcut);
    let last = end.rfind('+').map_or(0, |separator| separator + 1);
    let modifiers = shortcut[..last].split('+');
    modifiers
        .chain([&shortcut[last..]])
        .filter(|key| !key.is_empty())
        .collect()
}

/// Renders an accelerator label such as `Ctrl+Shift+P / F1` as individual key caps.
pub(super) fn binding_keycaps(binding: &str) -> gtk::Box {
    let keys = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    keys.add_css_class("command-row-keys");
    keys.set_valign(gtk::Align::Center);
    for (alternative_index, alternative) in binding.split(" / ").enumerate() {
        if alternative_index > 0 {
            let separator = gtk::Label::new(Some(tr("or")));
            separator.add_css_class("command-row-key-sep");
            keys.append(&separator);
        }
        for part in key_names(alternative) {
            let cap = gtk::Label::new(Some(part));
            cap.add_css_class("command-key");
            keys.append(&cap);
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::key_names;

    #[test]
    fn shortcuts_split_into_the_keys_to_press() {
        for (shortcut, keys) in [
            ("F1", &["F1"][..]),
            ("+", &["+"]),
            ("Ctrl+Shift+P", &["Ctrl", "Shift", "P"]),
            ("Ctrl++", &["Ctrl", "+"]),
            ("Ctrl+Num +", &["Ctrl", "Num +"]),
            ("Ctrl+Page Up", &["Ctrl", "Page Up"]),
        ] {
            assert_eq!(key_names(shortcut), keys, "{shortcut}");
        }
    }
}
