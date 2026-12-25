//! Directory navigation: listings, tabs, Miller columns, archive browsing, and item creation.

use super::*;

#[derive(PartialEq)]
enum NavigationMode {
    RestoreBranch,
    Exact,
    FollowShell,
}

/// What opening a link does with a folder or a file at its end. One double click
/// asks for several of these; the later ones include the earlier.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum LinkUse {
    /// Show a folder in the next column.
    Show,
    /// Go into a folder.
    Enter,
    /// Go into a folder, or open a file.
    Open,
}

/// Finds out what a link leads to, or why it leads nowhere.
fn follow(vfs: &dyn Vfs, link: &VPath) -> Result<EntryKind, String> {
    let error = match vfs.stat(link, true) {
        Ok(metadata) => return Ok(metadata.kind),
        Err(error) => error,
    };
    if error.io_kind() == Some(std::io::ErrorKind::NotFound)
        && let Ok(target) = vfs.read_link(link)
    {
        return Err(tr!(
            "“{name}” is a link to {target}, which does not exist.",
            name = link.file_name().map(display_name).unwrap_or_default(),
            target = target.display()
        ));
    }
    Err(tr!("Could not open the selected item: {error}", error))
}

impl AppModel {
    pub(super) fn create_directory(&mut self, name: String, sender: &ComponentSender<Self>) {
        if self.history_busy {
            self.pane_mut(self.active_pane).error =
                Some(tr("Wait for undo or redo to finish before changing files").to_owned());
            return;
        }
        let name = name.trim();
        if !valid_file_name(name) {
            self.pane_mut(self.active_pane).error =
                Some(tr("Folder name must be a single valid file name").to_owned());
            return;
        }
        let pane = self.active_pane;
        let path = self
            .pane(pane)
            .current_directory()
            .join_name(OsStr::new(name));
        if self.is_archive_browse_path(&path) {
            self.archive_create(pane, path, true, sender);
            return;
        }
        self.create_directory_at(pane, path, Access::User, sender);
    }

    pub(super) fn create_directory_at(
        &mut self,
        pane: PaneId,
        path: VPath,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        let action = AdminAction::CreateDirectory {
            pane,
            path: path.clone(),
        };
        self.run_protected(
            "dualpane-create-directory",
            (access, action),
            sender,
            move |vfs| {
                vfs.create_dir(&path)
                    .map_err(|error| tr!("Could not create folder {path}: {error}", path, error))
            },
            move |result| AppMsg::DirectoryCreated { pane, result },
        );
    }

    pub(super) fn create_file(&mut self, name: String, sender: &ComponentSender<Self>) {
        if self.history_busy {
            self.pane_mut(self.active_pane).error =
                Some(tr("Wait for undo or redo to finish before changing files").to_owned());
            return;
        }
        let name = name.trim();
        if !valid_file_name(name) {
            self.pane_mut(self.active_pane).error =
                Some(tr("File name must be a single valid name").to_owned());
            return;
        }
        let pane = self.active_pane;
        let path = self
            .pane(pane)
            .current_directory()
            .join_name(OsStr::new(name));
        if self.is_archive_browse_path(&path) {
            self.archive_create(pane, path, false, sender);
            return;
        }
        self.create_file_at(pane, path, Access::User, sender);
    }

    pub(super) fn create_file_at(
        &mut self,
        pane: PaneId,
        path: VPath,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        let action = AdminAction::CreateFile {
            pane,
            path: path.clone(),
        };
        self.run_protected(
            "dualpane-create-file",
            (access, action),
            sender,
            move |vfs| {
                vfs.create_write(&path, SizeHint::Exact(0))
                    .map(drop)
                    .map_err(|error| tr!("Could not create file {path}: {error}", path, error))
            },
            move |result| AppMsg::FileCreated { pane, result },
        );
    }

    pub(super) fn rename_path(
        &mut self,
        source: VPath,
        name: String,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy {
            self.pane_mut(self.active_pane).error =
                Some(tr("Wait for undo or redo to finish before changing files").to_owned());
            return;
        }
        let name = name.trim();
        if !valid_file_name(name) {
            self.pane_mut(self.active_pane).error =
                Some(tr("New name must be a single valid file name").to_owned());
            return;
        }
        let pane = self.active_pane;
        let Some(parent) = source.parent() else {
            self.pane_mut(pane).error = Some(tr("The selected item cannot be renamed").to_owned());
            return;
        };
        let destination = parent.join_name(OsStr::new(name));
        if self.is_archive_browse_path(&source) {
            self.archive_rename(pane, source, destination, sender);
            return;
        }
        if source == destination {
            return;
        }
        self.rename_to(pane, source, destination, Access::User, sender);
    }

    pub(super) fn rename_to(
        &mut self,
        pane: PaneId,
        source: VPath,
        destination: VPath,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        let action = AdminAction::Rename {
            pane,
            source: source.clone(),
            destination: destination.clone(),
        };
        self.run_protected(
            "dualpane-rename",
            (access, action),
            sender,
            move |vfs| {
                fileops::rename_item(vfs, &source, &destination).map_err(|error| {
                    tr!(
                        "Could not rename {source} to {destination}: {error}",
                        source,
                        destination,
                        error
                    )
                })
            },
            move |result| AppMsg::RenameFinished { pane, result },
        );
    }

    pub(super) fn start_listing(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        if self.shutdown.started.is_some() {
            return;
        }
        self.pane_mut(pane).archive_browse.cancel();
        let current = self.pane(pane).active().path.clone();
        let resolved = self.archive_mounts.resolve(&current);
        if resolved != current {
            self.replace_archive_location(pane, resolved);
        }
        self.pane_mut(pane).git.invalidate();
        self.sync_directory_watches(sender);
        if self.pane(pane).view_mode == PaneViewMode::Columns
            && !archive_browser::has_archive_component(&current)
            && (self.pane(pane).miller_columns.len() > 1
                || self
                    .pane(pane)
                    .miller_columns
                    .first()
                    .is_some_and(|column| column.listing.is_some()))
        {
            self.refresh_miller(pane, true, sender);
            return;
        }
        let (path, sort, generation) = {
            let state = self.pane_mut(pane);
            state.cancel_work();
            state.reap_workers();
            state.thumbnail_cancel = CancelToken::new();
            state.generation = state.generation.wrapping_add(1);
            state.loading = true;
            state.listing_error = None;
            state.error = None;
            if state.relist.is_none() {
                state.relist = Some(view_position::ViewPosition::of(state));
            }
            state.active_mut().base_listing = None;
            state.active_mut().listing = None;
            state.revision = state.revision.wrapping_add(1);
            (state.active().path.clone(), state.sort, state.generation)
        };
        if pane == self.active_pane {
            self.preview_state.clear();
        }
        self.sync_miller_root(pane);
        let task = match ListingTask::spawn(Arc::clone(&self.vfs), ListingRequest { path, sort }) {
            Ok(task) => task,
            Err(error) => {
                let state = self.pane_mut(pane);
                state.loading = false;
                state.listing_error = Some(error.to_string());
                self.sync_miller_root(pane);
                return;
            }
        };
        self.pane_mut(pane).listing_cancel = Some(task.cancel_token());
        let (presentation_ack, presented) = sync_channel(1);
        self.pane_mut(pane).presentation_ack = Some(presentation_ack);
        let input = sender.input_sender().clone();
        let worker = thread::Builder::new()
            .name(format!("dualpane-{}-bridge", pane.label().to_lowercase()))
            .spawn(move || {
                let mut first_publication = true;
                loop {
                    let mut event = match task.next_event() {
                        Ok(event) => event,
                        Err(IndexError::Cancelled) => ListingEvent::Cancelled,
                        Err(error) => ListingEvent::Failed(error),
                    };
                    if !first_publication && matches!(&event, ListingEvent::Snapshot { .. }) {
                        for newer in task.receiver().try_iter() {
                            event = newer;
                            if matches!(
                                &event,
                                ListingEvent::Complete { .. }
                                    | ListingEvent::Cancelled
                                    | ListingEvent::Failed(_)
                            ) {
                                break;
                            }
                        }
                    }
                    let terminal = matches!(
                        &event,
                        ListingEvent::Complete { .. }
                            | ListingEvent::Cancelled
                            | ListingEvent::Failed(_)
                    );
                    if input
                        .send(AppMsg::Listing {
                            pane,
                            generation,
                            event,
                        })
                        .is_err()
                    {
                        task.cancel();
                        break;
                    }
                    if terminal {
                        break;
                    }
                    first_publication = false;
                    let _ = presented.recv_timeout(PRESENTATION_ACK_TIMEOUT);
                }
            });
        match worker {
            Ok(worker) => self.pane_mut(pane).workers.push(worker),
            Err(error) => {
                if let Some(cancel) = self.pane_mut(pane).listing_cancel.take() {
                    cancel.cancel();
                }
                self.pane_mut(pane).loading = false;
                self.pane_mut(pane).listing_error =
                    Some(tr!("failed to bridge listing: {error}", error));
                self.sync_miller_root(pane);
            }
        }
    }

    pub(super) fn navigate(&mut self, pane: PaneId, path: VPath, sender: &ComponentSender<Self>) {
        self.navigate_to(pane, path, None, NavigationMode::RestoreBranch, sender);
    }

    pub(super) fn navigate_exact(
        &mut self,
        pane: PaneId,
        path: VPath,
        sender: &ComponentSender<Self>,
    ) {
        if self.pane(pane).current_directory() == &path {
            self.active_pane = pane;
            self.focus_active_files();
            return;
        }
        self.navigate_to(pane, path, None, NavigationMode::Exact, sender);
    }

    /// Opens a folder that dragged files rest on. In column view it opens beside
    /// its parent, as a click would, so the other columns stay reachable.
    pub(super) fn open_for_drop(
        &mut self,
        pane: PaneId,
        path: VPath,
        sender: &ComponentSender<Self>,
    ) {
        let state = self.pane(pane);
        match state.miller_row_of(&path) {
            Some((column, row)) => self.open_miller_row(pane, column, row, false, sender),
            None => self.navigate_exact(pane, path, sender),
        }
    }

    pub(super) fn follow_terminal_folder(&mut self, sender: &ComponentSender<Self>) {
        if self.terminal_visible
            && let Some(tab) = self
                .terminal_tabs
                .iter()
                .find(|t| Some(t.id) == self.active_terminal)
            && tab.follow_shell
            && !tab.exited
            && let Some(path) = &tab.local_cwd
            && self.pane(self.active_pane).current_directory() != path
        {
            self.navigate_to(
                self.active_pane,
                path.clone(),
                None,
                NavigationMode::FollowShell,
                sender,
            );
        }
    }

    pub(super) fn reveal_path(
        &mut self,
        pane: PaneId,
        path: VPath,
        sender: &ComponentSender<Self>,
    ) {
        if let Some(parent) = path.parent() {
            self.navigate_to(pane, parent, Some(path), NavigationMode::Exact, sender);
        } else {
            self.navigate(pane, path, sender);
        }
    }

    fn navigate_to(
        &mut self,
        pane: PaneId,
        path: VPath,
        reveal: Option<VPath>,
        mode: NavigationMode,
        sender: &ComponentSender<Self>,
    ) {
        let path = self.archive_mounts.resolve(&path);
        let restore_branch = mode == NavigationMode::RestoreBranch;
        if mode != NavigationMode::FollowShell {
            self.active_pane = pane;
            self.focus_active_files();
        }
        self.record_recent(path.clone());
        let state = self.pane_mut(pane);
        state.remember_navigation();
        if !restore_branch && state.current_directory() != &state.active().path {
            // Back should return to the folder we were browsing, including a Miller leaf.
            let previous = state.current_directory().clone();
            let selected_names = state
                .locations
                .get(&state.active().path.to_storage_string())
                .map(|location| location.selected_names.clone())
                .unwrap_or_default();
            state.locations.insert(
                previous.to_storage_string(),
                NavigationSession {
                    selection_marked: state.selection.is_marked(),
                    columns: vec![previous.to_storage_string()],
                    selected_names,
                    horizontal_scroll: 0,
                    ..NavigationSession::default()
                },
            );
            state.active_mut().navigate(previous);
        }
        state.active_mut().navigate(path);
        state.reset_for_folder_entry();
        if !restore_branch {
            // An explicit breadcrumb or location must end at the requested folder.
            if state.miller_columns.len() > 1 {
                state.clear_restore_selection();
            }
            state.miller_columns.truncate(1);
        }
        if let Some(target) = reveal {
            let state = self.pane_mut(pane);
            // A search hit takes priority over the folder's saved cursor and branch.
            state.restore_cursor = None;
            state.clear_restore_selection();
            if let Some(column) = state.miller_columns.first_mut() {
                column.restore_name = None;
                column.selected_row = None;
            }
            if target
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
            {
                state.show_hidden = true;
            }
            state.pending_reveal = Some(target);
        }
        self.pane_mut(pane).tabs_revision = self.pane(pane).tabs_revision.wrapping_add(1);
        self.start_listing(pane, sender);
        self.persist_session();
    }

    pub(super) fn close_tab(&mut self, pane: PaneId, tab: usize, sender: &ComponentSender<Self>) {
        let closing_active = {
            let state = self.pane_mut(pane);
            if state.tabs.len() <= 1 || tab >= state.tabs.len() {
                return;
            }

            let closing_active = tab == state.active_tab;
            if closing_active {
                state.remember_navigation();
                state.cancel_work();
            }
            state.tabs.remove(tab);
            if closing_active {
                state.active_tab = tab.min(state.tabs.len() - 1);
                state.reset_directory_view();
            } else if tab < state.active_tab {
                state.active_tab -= 1;
            }
            state.tabs_revision = state.tabs_revision.wrapping_add(1);
            closing_active
        };

        if self.remote_requests[pane.index()]
            .as_ref()
            .is_some_and(|request| !self.pane(pane).tabs.iter().any(|tab| tab.id == request.tab))
            && let Some(request) = self.remote_requests[pane.index()].take()
        {
            // Folders in the other pane may wait for this connection.
            self.leave_reopen(&request, tr("Connection cancelled"));
        }
        if closing_active {
            self.start_listing(pane, sender);
        }
        self.persist_session();
    }

    pub(super) fn record_recent(&mut self, path: VPath) {
        if !self.workflow.remember_recent {
            return;
        }
        let path = self.archive_mounts.display(&path);
        let visits = self
            .folder_visits
            .entry(path.to_storage_string())
            .or_default();
        *visits = visits.saturating_add(1);
        self.recent.retain(|candidate| candidate != &path);
        self.recent.insert(0, path);
        self.trim_recent();
    }

    pub(super) fn trim_recent(&mut self) {
        self.searches
            .recent
            .truncate(self.workflow.recent_limit.clamp(5, 100) as usize);
        self.recent
            .truncate(self.workflow.recent_limit.clamp(5, 100) as usize);
        let retained: HashSet<_> = self.recent.iter().map(VPath::to_storage_string).collect();
        self.folder_visits.retain(|key, _| retained.contains(key));
    }

    pub(super) fn open_row(&mut self, pane: PaneId, row: u32, sender: &ComponentSender<Self>) {
        let Some(target) = self
            .pane(pane)
            .display_row_info(row)
            .map(|info| (info.kind, info.path))
        else {
            return;
        };
        self.open_path(pane, target.0, target.1, sender);
    }

    pub(super) fn open_path(
        &mut self,
        pane: PaneId,
        kind: EntryKind,
        target: VPath,
        sender: &ComponentSender<Self>,
    ) {
        match kind {
            EntryKind::Directory => {
                self.navigate(pane, target, sender);
                return;
            }
            EntryKind::Symlink => {
                self.follow_link(pane, target, LinkUse::Open, sender);
                return;
            }
            _ => {}
        }
        if self.workflow.browse_archives && is_archive_path(&target) {
            self.start_archive_browse(pane, target, sender);
            return;
        }
        let uri = gio::File::for_path(target.as_path()).uri();
        let input = sender.input_sender().clone();
        gio::AppInfo::launch_default_for_uri_async(
            &uri,
            None::<&gio::AppLaunchContext>,
            None::<&gio::Cancellable>,
            move |result| {
                if let Err(error) = result {
                    let _ = input.send(AppMsg::OpenFailed(
                        pane,
                        tr!("Could not open the selected item: {error}", error),
                    ));
                }
            },
        );
    }

    /// Looks up what a link leads to. A slow drive must not stop the window.
    pub(super) fn follow_link(
        &mut self,
        pane: PaneId,
        path: VPath,
        link_use: LinkUse,
        sender: &ComponentSender<Self>,
    ) {
        if let Some((pending, pending_use)) = &mut self.pane_mut(pane).pending_link
            && *pending == path
        {
            *pending_use = link_use.max(*pending_use);
            return;
        }
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        let link = path.clone();
        match thread::Builder::new()
            .name("commander-follow-link".to_owned())
            .spawn(move || {
                let result = follow(vfs.as_ref(), &link);
                let _ = input.send(AppMsg::LinkFollowed {
                    pane,
                    path: link,
                    result,
                });
            }) {
            Ok(worker) => {
                self.aux_workers.push(worker);
                self.pane_mut(pane).pending_link = Some((path, link_use));
            }
            Err(error) => {
                self.pane_mut(pane).error =
                    Some(tr!("Could not open the selected item: {error}", error));
            }
        }
    }

    pub(super) fn on_link_followed(
        &mut self,
        pane: PaneId,
        path: VPath,
        result: Result<EntryKind, String>,
        sender: &ComponentSender<Self>,
    ) {
        let pending = &mut self.pane_mut(pane).pending_link;
        let Some((_, link_use)) = pending.take_if(|(link, _)| *link == path) else {
            // Something else was opened or selected meanwhile.
            return;
        };
        match result {
            Ok(EntryKind::Directory) => {
                if self.search_open {
                    self.on_close_search();
                }
                match self.pane(pane).miller_row_of(&path) {
                    Some((column, row)) => {
                        let enter = link_use > LinkUse::Show;
                        self.open_miller_entry(pane, column, row, enter, true, sender);
                        if enter {
                            self.enter_open_column(pane, column + 1);
                        }
                    }
                    None => self.navigate(pane, path, sender),
                }
            }
            Ok(kind) if link_use == LinkUse::Open => self.open_path(pane, kind, path, sender),
            Err(error) if link_use == LinkUse::Open => self.pane_mut(pane).error = Some(error),
            Ok(_) | Err(_) => {}
        }
    }

    pub(super) fn sync_miller_root(&mut self, pane: PaneId) {
        if self.pane(pane).view_mode != PaneViewMode::Columns {
            return;
        }
        let path = self.pane(pane).active().path.clone();
        let listing = self.pane(pane).active().listing.clone();
        let state = self.pane_mut(pane);
        if let Some(root) = state.miller_columns.first_mut()
            && root.path == path
        {
            // Keep the visible branch intact until a refresh has a complete snapshot.
            // A selected folder may not be present in an early listing batch yet.
            if state.loading && root.listing.is_some() {
                root.loading = true;
                root.error.clone_from(&state.listing_error);
                state.miller_revision = state.miller_revision.wrapping_add(1);
                return;
            }
            root.loading = state.loading;
            root.error.clone_from(&state.listing_error);
            let base = state.active().base_listing.clone();
            if let (false, Some(base), Some(listing)) = (state.loading, base, listing.clone()) {
                state.show_column(0, base, listing);
            } else {
                let base = state.active().base_listing.clone();
                let root = &mut state.miller_columns[0];
                root.selected_row = listing.as_ref().and_then(|listing| {
                    root.restore_name
                        .as_ref()
                        .and_then(|name| listing.row_of(name))
                        .or_else(|| (!listing.is_empty()).then_some(0))
                });
                root.base_listing = base;
                root.listing = listing;
            }
        } else {
            let saved_width = state
                .folder_views
                .get(&path.to_storage_string())
                .map_or_else(text_size::default_miller_width, |saved| {
                    text_size::clamp_miller_width(saved.column_width)
                });
            state.miller_columns.clear();
            state.miller_columns.push(MillerColumnState {
                base_listing: state.active().base_listing.clone(),
                restore_name: None,
                scroll_y: 0,
                path,
                listing,
                selected_row: None,
                loading: state.loading,
                error: state.listing_error.clone(),
                width: saved_width,
            });
            state.miller_focus = None;
        }
        let root_focus = state.miller_columns.first().and_then(|root| {
            let entry = root.listing.as_ref()?.row(root.selected_row? as usize)?;
            Some((root.path.join_name(entry.name()), entry.kind()))
        });
        if state.miller_columns.get(1).is_some_and(|child| {
            root_focus
                .as_ref()
                .is_none_or(|(path, _)| path != &child.path)
        }) {
            if let Some(cancel) = state.miller_cancel.take() {
                cancel.cancel();
            }
            state.miller_generation = state.miller_generation.wrapping_add(1);
            state.miller_columns.truncate(1);
            state.selection.clear();
            state.selection_revision = state.selection_revision.wrapping_add(1);
        }
        if state.miller_columns.len() == 1 {
            state.miller_focus = root_focus;
        }
        if state.miller_columns.len() == 1
            && state.miller_focus.is_none()
            && let Some(root) = state.miller_columns.first_mut()
            && let Some(listing) = root.listing.as_ref()
            && let Some(entry) = listing.row(0)
        {
            root.selected_row = Some(0);
            state.miller_focus = Some((root.path.join_name(entry.name()), entry.kind()));
        }
        state.miller_revision = state.miller_revision.wrapping_add(1);
    }

    pub(super) fn open_miller_row(
        &mut self,
        pane: PaneId,
        column: usize,
        row: u32,
        enter_child: bool,
        sender: &ComponentSender<Self>,
    ) {
        if let Some(link) = self.open_miller_entry(pane, column, row, enter_child, false, sender) {
            let link_use = if enter_child {
                LinkUse::Enter
            } else {
                LinkUse::Show
            };
            self.follow_link(pane, link, link_use, sender);
        }
    }

    /// Opens a row and moves the cursor into its folder.
    pub(super) fn enter_miller_row(
        &mut self,
        pane: PaneId,
        column: usize,
        row: u32,
        sender: &ComponentSender<Self>,
    ) {
        self.open_miller_row(pane, column, row, true, sender);
        self.enter_open_column(pane, column + 1);
    }

    fn enter_open_column(&mut self, pane: PaneId, column: usize) {
        let next = self.pane(pane).miller_columns.get(column);
        if let Some(row) = next.and_then(|next| next.selected_row) {
            self.set_miller_cursor(pane, column, row, false);
        }
    }

    /// Selects a row, and opens it beside its column if it is a folder. Returns a
    /// link that first has to be followed; `followed` means this one leads to one.
    fn open_miller_entry(
        &mut self,
        pane: PaneId,
        column: usize,
        row: u32,
        enter_child: bool,
        followed: bool,
        sender: &ComponentSender<Self>,
    ) -> Option<VPath> {
        let target = self
            .pane(pane)
            .miller_columns
            .get(column)
            .and_then(|column| column.listing.as_ref())
            .and_then(|listing| listing.row(row as usize))
            .map(|entry| {
                let parent = &self.pane(pane).miller_columns[column].path;
                (
                    parent.join_name(entry.name()),
                    entry.kind(),
                    SelectionKey::for_entry(parent, entry),
                )
            });
        let (path, kind, key) = target?;
        self.active_pane = pane;
        self.pane_mut(pane).remember_navigation();
        let next_width = self
            .pane(pane)
            .miller_columns
            .get(column + 1)
            .filter(|next| next.path == path)
            .map_or_else(
                || {
                    self.pane(pane)
                        .folder_views
                        .get(&path.to_storage_string())
                        .map_or_else(text_size::default_miller_width, |saved| {
                            text_size::clamp_miller_width(saved.column_width)
                        })
                },
                |next| next.width,
            );
        // Re-activating an already open folder must not discard its scroll position.
        if self
            .pane(pane)
            .miller_columns
            .get(column + 1)
            .is_some_and(|next| next.path == path && next.error.is_none())
        {
            let state = self.pane_mut(pane);
            state.selection.replace([key]);
            state.selection_revision = state.selection_revision.wrapping_add(1);
            state.clear_restore_selection();
            state.range_anchor = None;
            state.focus_miller_column(column);
            state.miller_focus = Some((path, kind));
            state.miller_revision = state.miller_revision.wrapping_add(1);
            return None;
        }
        let folder = followed || kind == EntryKind::Directory;
        {
            let state = self.pane_mut(pane);
            if column + 1 < state.miller_columns.len() || folder {
                state.selection.replace([key]);
                state.selection_revision = state.selection_revision.wrapping_add(1);
                state.clear_restore_selection();
                state.range_anchor = None;
            }
            state.interrupt_miller();
            state.miller_columns.truncate(column + 1);
            if let Some(current) = state.miller_columns.get_mut(column) {
                current.selected_row = Some(row);
            }
            state.focus_miller_column(column);
            state.miller_focus = Some((path.clone(), kind));
            state.miller_generation = state.miller_generation.wrapping_add(1);
            if folder {
                state.miller_columns.push(MillerColumnState {
                    base_listing: None,
                    restore_name: state
                        .folder_views
                        .get(&path.to_storage_string())
                        .and_then(|saved| saved.cursor_name.as_ref())
                        .map(|name| crate::session::restored_name(name)),
                    scroll_y: state
                        .folder_views
                        .get(&path.to_storage_string())
                        .map_or(0, |saved| saved.scroll_y),
                    path: path.clone(),
                    listing: None,
                    selected_row: None,
                    loading: true,
                    error: None,
                    width: next_width,
                });
            }
            if folder {
                if enter_child {
                    state.miller_active_column = Some(path.clone());
                    state.miller_enter_pending = Some(path.clone());
                } else {
                    state.miller_enter_pending = None;
                }
            } else {
                state.miller_enter_pending = None;
            }
            state.miller_revision = state.miller_revision.wrapping_add(1);
        }
        self.start_preview(sender);
        if !folder {
            return (kind == EntryKind::Symlink).then_some(path);
        }
        self.pane_mut(pane).filter_query.clear();
        self.refresh_miller(pane, false, sender);
        self.persist_session();
        None
    }

    pub(super) fn handle_listing(
        &mut self,
        pane: PaneId,
        generation: u64,
        event: ListingEvent,
        sender: &ComponentSender<Self>,
    ) {
        if generation != self.pane(pane).generation {
            return;
        }
        if matches!(event, ListingEvent::Failed(_)) {
            let path = self.pane(pane).active().path.clone();
            if archive_browser::has_archive_component(&path) {
                self.start_archive_location(pane, path, true, sender);
                return;
            }
            if self.reconnect_remote(pane, &path, sender) {
                self.pane_mut(pane).listing_cancel = None;
                return;
            }
        }
        if matches!(event, ListingEvent::Complete { .. }) {
            self.remote_reconnected[pane.index()] = None;
        }
        let shared_complete = match &event {
            ListingEvent::Complete { listing, .. } => self
                .pane(pane.other())
                .active()
                .base_listing
                .as_ref()
                .filter(|other| other.has_same_rows_as(listing))
                .cloned(),
            ListingEvent::Snapshot { .. } | ListingEvent::Cancelled | ListingEvent::Failed(_) => {
                None
            }
        };
        let state = self.pane_mut(pane);
        match event {
            ListingEvent::Snapshot { listing, .. } => {
                state.active_mut().base_listing = Some(Arc::clone(&listing));
                state.active_mut().listing =
                    Some(if state.filter_query.is_empty() && !state.show_hidden {
                        listing.without_hidden()
                    } else {
                        listing
                    });
                state.revision = state.revision.wrapping_add(1);
            }
            ListingEvent::Complete { listing, timings } => {
                let listing = shared_complete.unwrap_or(listing);
                tracing::info!(
                    pane = pane.log_name(),
                    entries = listing.len(),
                    first_snapshot_ms = timings
                        .first_snapshot
                        .map_or(0.0, |value| value.as_secs_f64() * 1_000.0),
                    total_ms = timings.total.as_secs_f64() * 1_000.0,
                    "directory listing complete"
                );
                if state.filter_query.is_empty() {
                    let visible = if state.show_hidden {
                        listing.clone()
                    } else {
                        listing.without_hidden()
                    };
                    state.show_listing(listing, visible);
                } else {
                    // The filter runs next, and the cursor returns with its rows.
                    if state.relist.is_none() {
                        state.relist = Some(view_position::ViewPosition::of(state));
                    }
                    state.clear_tree_expansion();
                    state.active_mut().base_listing = Some(Arc::clone(&listing));
                    state.active_mut().listing = Some(listing);
                }
                state.loading = false;
                state.listing_cancel = None;
                state.revision = state.revision.wrapping_add(1);
            }
            ListingEvent::Cancelled => {
                state.loading = false;
                state.listing_cancel = None;
            }
            ListingEvent::Failed(error) => {
                state.loading = false;
                state.listing_cancel = None;
                if matches!(error, IndexError::ListingTimeout { .. })
                    && state
                        .active()
                        .listing
                        .as_ref()
                        .is_some_and(|listing| listing.is_complete())
                {
                    // As with stalled live updates, keep a complete snapshot usable.
                    state.error = Some(error.to_string());
                } else {
                    // A failed stream may already have published a partial listing.
                    state.listing_error = Some(error.to_string());
                    state.active_mut().listing = None;
                    state.active_mut().base_listing = None;
                    state.revision = state.revision.wrapping_add(1);
                }
            }
        }
        let should_filter = state
            .active()
            .listing
            .as_ref()
            .is_some_and(|listing| listing.is_complete() && !state.filter_query.is_empty());
        let listing_complete = state
            .active()
            .base_listing
            .as_ref()
            .is_some_and(|listing| listing.is_complete());
        let _ = state;
        if listing_complete && pane == self.active_pane {
            self.ensure_filter_worker(pane, sender);
        }
        if should_filter {
            self.start_filter(pane, sender);
        }
        self.sync_miller_root(pane);
        // Column view needs its new root listing before restoring history selections.
        self.pane_mut(pane).restore_selection();
        self.pane_mut(pane).reveal_pending_item();
        if pane == self.active_pane {
            self.start_preview(sender);
        }
        if listing_complete {
            self.schedule_inline_folder_sizes(pane, sender);
        }
    }

    pub(super) fn on_rename_finished(
        &mut self,
        pane: PaneId,
        result: Result<RenameRecord, String>,
        sender: &ComponentSender<Self>,
    ) {
        match result {
            Ok(record) => {
                self.pane_mut(pane).follow_rename(&record.from, &record.to);
                let mut panes =
                    self.follow_renames(std::slice::from_ref(&record), HistoryDirection::Redo);
                let renamed = record.to.file_name().map(display_name);
                self.record_history(HistoryEntry::Rename(Box::new(record)));
                if let Some(name) = renamed {
                    self.offer_undo(&tr!("Renamed to “{name}”", name), sender);
                }
                if !panes.contains(&pane) {
                    panes.push(pane);
                }
                for pane in panes {
                    self.start_listing(pane, sender);
                }
            }
            Err(error) => self.pane_mut(pane).error = Some(error),
        }
        self.refresh_search(sender);
    }

    pub(super) fn on_open_cursor(&mut self, sender: &ComponentSender<Self>) {
        let pane = self.active_pane;
        if self.pane(pane).view_mode == PaneViewMode::Columns {
            // Column view keeps its context: a folder opens in the next column, the
            // same as Right, rather than re-rooting the pane. Files open as usual.
            let state = self.pane(pane);
            let Some(column) = state.active_miller_column() else {
                return;
            };
            let Some(row) = state.miller_columns[column].selected_row else {
                return;
            };
            let Some(entry) = state.miller_columns[column]
                .listing
                .as_ref()
                .and_then(|listing| listing.row(row as usize))
            else {
                return;
            };
            let path = state.miller_columns[column].path.join_name(entry.name());
            let kind = entry.kind();
            if kind.is_directory() {
                self.open_miller_row(pane, column, row, true, sender);
            } else {
                self.open_path(pane, kind, path, sender);
            }
        } else {
            let row = self.pane(pane).cursor_row;
            self.open_row(pane, row, sender);
        }
    }

    pub(super) fn on_back(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        self.pane_mut(pane).remember_navigation();
        if self.pane_mut(pane).active_mut().back() {
            let state = self.pane_mut(pane);
            state.reset_directory_view();
            state.tabs_revision = state.tabs_revision.wrapping_add(1);
            self.start_listing(pane, sender);
            self.persist_session();
        }
    }

    pub(super) fn on_forward(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        self.pane_mut(pane).remember_navigation();
        if self.pane_mut(pane).active_mut().forward() {
            let state = self.pane_mut(pane);
            state.reset_directory_view();
            state.tabs_revision = state.tabs_revision.wrapping_add(1);
            self.start_listing(pane, sender);
            self.persist_session();
        }
    }

    pub(super) fn on_new_tab(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        let path = self.pane(pane).current_directory().clone();
        let state = self.pane_mut(pane);
        state.remember_navigation();
        state.tabs.push(TabState::new(path));
        state.active_tab = state.tabs.len() - 1;
        state.reset_for_folder_entry();
        state.tabs_revision = state.tabs_revision.wrapping_add(1);
        self.start_listing(pane, sender);
        self.persist_session();
    }

    pub(super) fn on_select_tab(
        &mut self,
        pane: PaneId,
        tab: usize,
        sender: &ComponentSender<Self>,
    ) {
        let state = self.pane_mut(pane);
        if tab < state.tabs.len() && tab != state.active_tab {
            state.cancel_work();
            state.remember_navigation();
            state.active_tab = tab;
            state.reset_directory_view();
            state.tabs_revision = state.tabs_revision.wrapping_add(1);
            state.revision = state.revision.wrapping_add(1);
            self.start_listing(pane, sender);
            self.persist_session();
        }
    }

    pub(super) fn on_save_workspace(&mut self, name: String) {
        let name = name.trim();
        if !name.is_empty() {
            let snapshot = self.workspace_snapshot(name);
            if let Some(index) = self
                .workspaces
                .iter()
                .position(|workspace| workspace.name.eq_ignore_ascii_case(name))
            {
                self.workspaces[index] = snapshot;
            } else {
                self.workspaces.push(snapshot);
            }
            self.persist_session();
        }
    }

    pub(super) fn on_update_workspace(&mut self, name: &str) {
        if let Some(index) = self
            .workspaces
            .iter()
            .position(|workspace| workspace.name == name)
        {
            self.workspaces[index] = self.workspace_snapshot(name);
            self.persist_session();
        }
    }

    pub(super) fn on_rename_workspace(&mut self, index: usize, name: String) {
        let name = name.trim();
        if name.is_empty() || index >= self.workspaces.len() {
            return;
        }
        if self
            .workspaces
            .iter()
            .enumerate()
            .any(|(other, workspace)| other != index && workspace.name.eq_ignore_ascii_case(name))
        {
            self.pane_mut(self.active_pane).error =
                Some(tr!("A workspace named “{name}” already exists", name));
        } else {
            self.workspaces[index].name = name.to_owned();
            self.persist_session();
        }
    }

    pub(super) fn on_open_workspace(&mut self, index: usize, sender: &ComponentSender<Self>) {
        if let Some(workspace) = self.workspaces.get(index).cloned() {
            let legacy_pane = |path: &str| PaneSession {
                tabs: vec![path.to_owned()],
                active_tab: 0,
                ..PaneSession::default()
            };
            let left = workspace
                .left_pane
                .unwrap_or_else(|| legacy_pane(&workspace.left));
            let right = workspace
                .right_pane
                .unwrap_or_else(|| legacy_pane(&workspace.right));
            self.pane_mut(PaneId::Left)
                .apply_session(&left, VPath::from_storage_string(&workspace.left));
            self.pane_mut(PaneId::Right)
                .apply_session(&right, VPath::from_storage_string(&workspace.right));
            if let Some(dual_pane) = workspace.dual_pane {
                self.dual_pane = dual_pane;
            }
            if let Some(vertical_split) = workspace.vertical_split {
                self.vertical_split = vertical_split;
            }
            if let Some(split_position) = workspace.split_position {
                self.split_position = split_position.max(120);
            }
            if let Some(sidebar_visible) = workspace.sidebar_visible {
                self.sidebar_visible = sidebar_visible;
            }
            if let Some(preview_visible) = workspace.preview_visible {
                self.preview_visible = preview_visible;
            }
            if let Some(width) = workspace.sidebar_width {
                self.sidebar_width = width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
            }
            if let Some(preview_width) = workspace.preview_width {
                self.preview_width = preview_width.clamp(PREVIEW_MIN_WIDTH, PREVIEW_MAX_WIDTH);
            }
            self.active_pane = if workspace.active_pane == Some(1) {
                PaneId::Right
            } else {
                PaneId::Left
            };
            self.refresh_grid_column_estimates();
            self.start_listing(PaneId::Left, sender);
            self.start_listing(PaneId::Right, sender);
            self.start_preview(sender);
            self.focus_active_files();
            self.persist_session();
        }
    }

    pub(super) fn on_move_bookmark(&mut self, from: usize, before: usize) {
        if from < self.bookmarks.len() && before < self.bookmarks.len() && from != before {
            let bookmark = self.bookmarks.remove(from);
            let target = if from < before { before - 1 } else { before };
            self.bookmarks.insert(target, bookmark);
            self.persist_session();
        }
    }

    pub(super) fn on_move_bookmark_to_end(&mut self, from: usize) {
        if from < self.bookmarks.len() && from + 1 != self.bookmarks.len() {
            let bookmark = self.bookmarks.remove(from);
            self.bookmarks.push(bookmark);
            self.persist_session();
        }
    }

    pub(super) fn on_create_favorite_group(&mut self, name: String) {
        let name = name.trim();
        if !name.is_empty()
            && !self
                .favorite_groups
                .iter()
                .any(|group| group.name.eq_ignore_ascii_case(name))
        {
            self.favorite_groups.push(FavoriteGroupSession {
                name: name.to_owned(),
                paths: Vec::new(),
                labels: BTreeMap::new(),
            });
            self.collapsed_sidebar_groups.remove("favorites");
            self.persist_session();
        }
    }

    pub(super) fn on_add_current_to_favorite_group(&mut self, index: usize) {
        let path = self
            .archive_mounts
            .display(self.pane(self.active_pane).current_directory())
            .to_storage_string();
        if let Some(group) = self.favorite_groups.get_mut(index)
            && !group.paths.contains(&path)
        {
            group.paths.push(path);
            self.collapsed_sidebar_groups
                .remove(&sidebar::favorite_group_key(&group.name));
            self.persist_session();
        }
    }

    pub(super) fn on_remove_grouped_favorite(&mut self, group: usize, item: usize) {
        if let Some(group) = self.favorite_groups.get_mut(group)
            && item < group.paths.len()
        {
            let path = group.paths.remove(item);
            group.labels.remove(&path);
            self.persist_session();
        }
    }

    pub(super) fn on_rename_favorite(&mut self, group: Option<usize>, path: &VPath, name: &str) {
        let name = name.trim();
        let path_string = path.to_storage_string();
        let labels = if let Some(index) = group {
            let Some(group) = self
                .favorite_groups
                .get_mut(index)
                .filter(|group| group.paths.contains(&path_string))
            else {
                return;
            };
            &mut group.labels
        } else {
            if !self.bookmarks.contains(path) {
                return;
            }
            &mut self.bookmark_labels
        };
        if name.is_empty() {
            labels.remove(&path_string);
        } else {
            labels.insert(path_string, name.to_owned());
        }
        self.persist_session();
    }

    pub(super) fn on_connect_remote(&mut self, uri: String, sender: &ComponentSender<Self>) {
        match remote::RemoteConnection::parse(&uri) {
            Ok(connection) => self.on_connect_remote_with_options(connection, None, None, sender),
            Err(error) => self.pane_mut(self.active_pane).error = Some(error.to_owned()),
        }
    }

    pub(super) fn on_connect_remote_with_options(
        &mut self,
        connection: remote::RemoteConnection,
        replacing: Option<String>,
        name: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        if self.save_remote(&connection.uri, replacing.as_deref(), name.as_deref()) {
            self.begin_remote_request(self.active_pane, connection, sender.input_sender());
        }
    }

    pub(super) fn save_remote(
        &mut self,
        uri: &str,
        replacing: Option<&str>,
        name: Option<&str>,
    ) -> bool {
        match remote::save_location(
            &mut self.remote_uris,
            &mut self.remote_names,
            uri,
            replacing,
            name,
        ) {
            Ok(()) => {
                // A changed address may mount somewhere else; a new name does not.
                if let Some(old) = replacing.filter(|old| {
                    remote::RemoteConnection::parse(uri)
                        .map_or(true, |connection| connection.uri.as_str() != *old)
                }) {
                    self.remote_mounts.remove(old);
                }
                self.persist_session();
                if replacing.is_some() {
                    notifications::success(tr("Remote connection saved"));
                }
                true
            }
            Err(error) => {
                self.pane_mut(self.active_pane).error = Some(error.to_owned());
                false
            }
        }
    }
}
