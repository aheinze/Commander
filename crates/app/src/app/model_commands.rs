//! Command dispatch: one handler per keyboard command or palette entry.

use super::*;

/// Measures the folders shown in one pane.
pub(super) struct FolderSizeRun {
    id: u64,
    folder: VPath,
    control: JobControl,
    /// Rows changed since it started.
    again: bool,
}

impl AppModel {
    pub(super) fn unlock_pdf_preview(
        &mut self,
        path: VPath,
        password: String,
        sender: &ComponentSender<Self>,
    ) {
        self.preview_visible = true;
        self.inspector_page = InspectorPage::Info;
        self.preview_state.clear();
        let generation = self.preview_state.generation;
        self.preview_state.path = Some(path.clone());
        self.preview_state.loading = true;
        self.preview_state.error = None;
        let cancel = CancelToken::new();
        self.preview_state.cancel = Some(cancel.clone());
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-pdf-unlock-preview".to_owned())
            .spawn(move || {
                let outcome = (|| -> Result<Preview, PreviewError> {
                    let metadata = vfs.stat(&path, false)?;
                    let mut bytes = Vec::new();
                    std::io::Read::read_to_end(&mut vfs.open_read(&path)?, &mut bytes)?;
                    let doc = dualpane_thumbs::pdf::PdfDocument::load_with_password(
                        bytes, &password, &cancel,
                    )?;
                    Ok(Preview {
                        path: path.clone(),
                        metadata,
                        payload: PreviewPayload::Pdf(doc),
                    })
                })();
                let _ = input.send(AppMsg::PreviewReady {
                    generation,
                    path,
                    result: outcome,
                });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.preview_state.loading = false;
                self.preview_state.error =
                    Some(tr!("Could not unlock PDF preview: {error}", error));
            }
        }
    }

    pub(super) fn on_toggle_expand_folder(
        &mut self,
        pane: PaneId,
        path: VPath,
        sender: &ComponentSender<Self>,
    ) {
        if self.pane(pane).view_mode != PaneViewMode::List {
            return;
        }
        self.active_pane = pane;
        let previous_cursor_key = self
            .pane(pane)
            .display_row_info(self.pane(pane).cursor_row)
            .map(|row| row.key);
        let state = self.pane_mut(pane);
        if state.tree_expansion.collapse(&path) {
            state.tree_revision = state.tree_revision.wrapping_add(1);
            state.clamp_cursor_and_prune_selection();
            if let Some(new_row) = previous_cursor_key
                .as_ref()
                .and_then(|key| state.find_display_row_by_key(key))
                .or_else(|| state.find_display_row_by_path(&path).map(|(row, _)| row))
            {
                state.cursor_row = new_row;
            }
            return;
        }
        if state.selection.is_empty()
            && let Some((row, _)) = state.find_display_row_by_path(&path)
        {
            state.cursor_row = row;
        }
        let show_hidden = state.show_hidden;
        let sort = state.sort;
        let generation = state.generation;
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-expand-folder".to_owned())
            .spawn(move || {
                let cancel = CancelToken::new();
                let result = crate::features::list_tree::load_tree_children(
                    &vfs,
                    &path,
                    show_hidden,
                    sort,
                    &cancel,
                )
                .map_err(|error| error.to_string());
                let _ = input.send(AppMsg::FolderExpanded {
                    pane,
                    path,
                    generation,
                    result,
                });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.pane_mut(pane).error = Some(tr!("Could not expand folder: {error}", error));
            }
        }
    }

    pub(super) fn schedule_inline_folder_sizes(
        &mut self,
        pane: PaneId,
        sender: &ComponentSender<Self>,
    ) {
        if !self.list_columns.inline_folder_sizes {
            return;
        }
        let Some(listing) = self.pane(pane).active().listing.clone() else {
            return;
        };
        let run = &mut self.folder_size_runs[pane.index()];
        if let Some(running) = run {
            if &running.folder == listing.parent() {
                running.again = true;
                return;
            }
            running.control.cancel();
            *run = None;
        }
        if crate::gvfs_fs::under_gvfs(listing.parent()) {
            return;
        }
        let dirs: Vec<VPath> = listing
            .rows()
            .filter(|entry| entry.kind() == EntryKind::Directory)
            .map(|entry| listing.parent().join_name(entry.name()))
            .filter(|path| !self.folder_sizes.contains_key(path))
            .collect();
        if dirs.is_empty() {
            return;
        }
        let control = JobControl::default();
        self.folder_size_run = self.folder_size_run.wrapping_add(1);
        let id = self.folder_size_run;
        self.folder_size_runs[pane.index()] = Some(FolderSizeRun {
            id,
            folder: listing.parent().clone(),
            control: control.clone(),
            again: false,
        });
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        if let Ok(worker) = thread::Builder::new()
            .name("commander-inline-folder-sizes".to_owned())
            .spawn(move || {
                for dir in dirs {
                    if control.cancel_token().is_cancelled() {
                        break;
                    }
                    if let Ok(plan) = dualpane_engine::scan_sources(
                        vfs.as_ref(),
                        std::slice::from_ref(&dir),
                        ScanOptions::default(),
                        &control,
                        |_| {},
                    ) {
                        let _ = input.send(AppMsg::InlineFolderSizeReady {
                            path: dir,
                            bytes: plan.total_bytes,
                        });
                    }
                }
                let _ = input.send(AppMsg::InlineFolderSizesDone(pane, id));
            })
        {
            self.aux_workers.push(worker);
        } else {
            self.folder_size_runs[pane.index()] = None;
        }
    }

    pub(super) fn on_inline_folder_sizes_done(
        &mut self,
        pane: PaneId,
        id: u64,
        sender: &ComponentSender<Self>,
    ) {
        let run = self.folder_size_runs[pane.index()].take_if(|run| run.id == id);
        if run.is_some_and(|run| run.again) {
            self.schedule_inline_folder_sizes(pane, sender);
        }
    }

    pub(super) fn cancel_inline_folder_sizes(&mut self) {
        for run in self.folder_size_runs.iter_mut().filter_map(Option::take) {
            run.control.cancel();
        }
    }

    pub(super) fn invalidate_inline_folder_sizes(&mut self, parent: Option<&VPath>) {
        if self.folder_sizes.is_empty() {
            return;
        }
        let before = self.folder_sizes.len();
        if let Some(parent) = parent {
            self.folder_sizes
                .retain(|path, _| path.parent().as_ref() != Some(parent));
        } else {
            self.folder_sizes.clear();
        }
        if self.folder_sizes.len() != before {
            self.folder_sizes_revision = self.folder_sizes_revision.wrapping_add(1);
        }
    }

    pub(super) fn on_create_link(
        &mut self,
        pane: PaneId,
        target: VPath,
        destination: VPath,
        name: String,
        symbolic: bool,
        sender: &ComponentSender<Self>,
    ) {
        if symbolic {
            self.create_symlink(pane, target, destination, name, Access::User, sender);
            return;
        }
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-create-link".to_owned())
            .spawn(move || {
                let result = crate::features::links::create_hard_link(
                    vfs.as_ref(),
                    &target,
                    &destination,
                    OsStr::new(name.trim()),
                );
                let _ = input.send(link_created(pane, result, tr("Created hard link")));
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.pane_mut(pane).error = Some(tr!("Could not create link: {error}", error));
            }
        }
    }

    pub(super) fn create_symlink(
        &mut self,
        pane: PaneId,
        target: VPath,
        folder: VPath,
        name: String,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        let action = AdminAction::Link {
            pane,
            target: target.clone(),
            folder: folder.clone(),
            name: name.clone(),
        };
        self.run_protected(
            "commander-create-link",
            (access, action),
            sender,
            move |vfs| {
                let name = OsStr::new(name.trim());
                crate::features::links::create_symlink(vfs, &target, &folder, name)
            },
            move |result| link_created(pane, result, tr("Created symbolic link")),
        );
    }

    pub(super) fn on_retarget_symlink(
        &mut self,
        pane: PaneId,
        link: VPath,
        new_target: VPath,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        let action = AdminAction::Retarget {
            pane,
            link: link.clone(),
            new_target: new_target.clone(),
        };
        let reveal = link.clone();
        self.run_protected(
            "commander-retarget-link",
            (access, action),
            sender,
            move |vfs| crate::features::links::retarget_symlink(vfs, &link, &new_target),
            move |result| AppMsg::LinkActionFinished {
                pane,
                reveal: Some(reveal),
                result: result.map(|()| tr("Updated symlink target").to_owned()),
            },
        );
    }

    pub(super) fn on_open_trash(&mut self, sender: &ComponentSender<Self>) {
        match crate::features::trash::ensure_trash_files_dir() {
            Ok(trash_dir) => self.navigate(self.active_pane, trash_dir, sender),
            Err(error) => self.pane_mut(self.active_pane).error = Some(error),
        }
    }

    pub(super) fn on_restore_from_trash(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        let items = self.operation_sources(pane);
        if items.is_empty() {
            self.pane_mut(pane).error =
                Some(tr("Select one or more trashed items to restore").into());
            return;
        }
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-trash-restore".to_owned())
            .spawn(move || {
                let result =
                    crate::features::trash::restore_from_trash(vfs.as_ref(), &items).map(|count| {
                        tr_n!(
                            count,
                            "Restored {count} item from Trash",
                            "Restored {count} items from Trash"
                        )
                    });
                let _ = input.send(AppMsg::TrashActionFinished(result));
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.pane_mut(pane).error =
                    Some(tr!("Could not start Trash restore: {error}", error));
            }
        }
    }

    pub(super) fn on_empty_trash(&mut self, sender: &ComponentSender<Self>) {
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-trash-empty".to_owned())
            .spawn(move || {
                let result = crate::features::trash::empty_trash(vfs.as_ref()).map(|count| {
                    if count == 0 {
                        tr("Trash is already empty").to_owned()
                    } else {
                        tr_n!(
                            count,
                            "Emptied {count} item from Trash",
                            "Emptied {count} items from Trash"
                        )
                    }
                });
                let _ = input.send(AppMsg::TrashActionFinished(result));
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.pane_mut(self.active_pane).error =
                    Some(tr!("Could not empty Trash: {error}", error));
            }
        }
    }

    pub(super) fn on_create_from_template(
        &mut self,
        pane: PaneId,
        template: VPath,
        name: String,
        sender: &ComponentSender<Self>,
    ) {
        let folder = self.pane(pane).current_directory().clone();
        self.create_from_template(pane, template, folder, name, Access::User, sender);
    }

    pub(super) fn create_from_template(
        &mut self,
        pane: PaneId,
        template: VPath,
        folder: VPath,
        name: String,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        let action = AdminAction::Template {
            pane,
            template: template.clone(),
            folder: folder.clone(),
            name: name.clone(),
        };
        self.run_protected(
            "commander-new-template",
            (access, action),
            sender,
            move |vfs| {
                let name = OsStr::new(name.trim());
                crate::features::templates::create_from_template(vfs, &template, &folder, name)
            },
            move |result| AppMsg::TemplateCreated { pane, result },
        );
    }

    pub(super) fn on_new_window(&mut self) -> Option<AppMsg> {
        let current = self
            .archive_mounts
            .display(self.pane(self.active_pane).current_directory());
        let other = self
            .archive_mounts
            .display(self.pane(self.active_pane.other()).current_directory());
        let program = crate::updates::executable().unwrap_or(std::path::Path::new("commander"));
        match util::launch_detached(
            Command::new(program)
                .arg("--new-window")
                .arg("--left")
                .arg(current.as_path())
                .arg("--right")
                .arg(other.as_path()),
        ) {
            Ok(()) => {}
            Err(error) => {
                self.pane_mut(self.active_pane).error =
                    Some(tr!("Could not open a new window: {error}", error));
            }
        }
        None
    }

    pub(super) fn on_external_request(
        &mut self,
        request: crate::file_manager_dbus::ExternalRequest,
        sender: &ComponentSender<Self>,
    ) {
        use crate::file_manager_dbus::ExternalRequest;
        let pane = self.active_pane;
        match request {
            ExternalRequest::Folders(paths) => {
                if let Some((first, rest)) = paths.split_first() {
                    self.navigate(pane, first.clone(), sender);
                    for extra in rest {
                        let state = self.pane_mut(pane);
                        state.tabs.push(TabState::new(extra.clone()));
                        state.tabs_revision = state.tabs_revision.wrapping_add(1);
                    }
                    if !rest.is_empty() {
                        self.persist_session();
                    }
                }
            }
            ExternalRequest::Items(paths) => {
                if let Some((first, rest)) = paths.split_first() {
                    self.reveal_path(pane, first.clone(), sender);
                    for extra in rest {
                        if let Some(parent) = extra.parent() {
                            let state = self.pane_mut(pane);
                            state.tabs.push(TabState::new(parent));
                            state.tabs_revision = state.tabs_revision.wrapping_add(1);
                        }
                    }
                    if !rest.is_empty() {
                        self.persist_session();
                    }
                }
            }
            ExternalRequest::ItemProperties(paths) => {
                if let Some(first) = paths.first() {
                    self.reveal_path(pane, first.clone(), sender);
                    self.preview_visible = true;
                    self.inspector_page = InspectorPage::Info;
                    self.refresh_grid_column_estimates();
                }
            }
        }
        self.present_window_epoch = self.present_window_epoch.wrapping_add(1);
    }

    pub(super) fn on_cycle_tab(&mut self, command: CommandId) -> Option<AppMsg> {
        let pane = self.active_pane;
        let state = self.pane(pane);
        let count = state.tabs.len();
        if count > 1 {
            let next = if command == CommandId::PreviousTab {
                state.active_tab.checked_sub(1).unwrap_or(count - 1)
            } else {
                (state.active_tab + 1) % count
            };
            Some(AppMsg::SelectTab(pane, next))
        } else {
            None
        }
    }

    pub(super) fn on_bookmark(&mut self) -> Option<AppMsg> {
        let path = self
            .archive_mounts
            .display(self.pane(self.active_pane).current_directory());
        if !self.bookmarks.contains(&path) {
            self.bookmarks.push(path);
            self.persist_session();
        }
        None
    }

    pub(super) fn on_swap_panes(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        self.panes[0].cancel_work();
        self.panes[1].cancel_work();
        self.panes.swap(0, 1);
        for pane in &mut self.panes {
            pane.tabs_revision = pane.tabs_revision.wrapping_add(1);
            pane.selection_revision = pane.selection_revision.wrapping_add(1);
            pane.scroll_restore_epoch = pane.scroll_restore_epoch.wrapping_add(1);
            pane.scroll_hold = false;
            pane.tree_revision = pane.tree_revision.wrapping_add(1);
            pane.miller_revision = pane.miller_revision.wrapping_add(1);
        }
        self.start_listing(PaneId::Left, sender);
        self.start_listing(PaneId::Right, sender);
        self.persist_session();
        None
    }

    pub(super) fn on_focus_sidebar(&mut self) -> Option<AppMsg> {
        self.sidebar_visible = true;
        self.refresh_grid_column_estimates();
        self.focus_sidebar_epoch = self.focus_sidebar_epoch.wrapping_add(1);
        self.persist_session();
        None
    }

    pub(super) fn on_focus_inspector(&mut self) -> Option<AppMsg> {
        self.preview_visible = true;
        self.refresh_grid_column_estimates();
        self.focus_inspector_epoch = self.focus_inspector_epoch.wrapping_add(1);
        self.persist_session();
        None
    }

    pub(super) fn open_palette(&mut self, folders: bool) {
        self.folder_jumper = folders;
        self.palette_query.clear();
        self.palette_open = true;
        self.palette_selection = 0;
    }

    fn on_command_palette(&mut self, folders: bool) -> Option<AppMsg> {
        if !self.palette_open || self.folder_jumper != folders {
            self.open_palette(folders);
            return None;
        }
        self.palette_open = false;
        self.palette_selection = 0;
        self.palette_query.clear();
        self.focus_active_files();
        None
    }

    pub(super) fn on_rename(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        let sources = self.operation_sources(self.active_pane);
        if let [source] = sources.as_slice() {
            show_rename_dialog(source.clone(), sender);
        } else {
            self.pane_mut(self.active_pane).error =
                Some(tr("Select exactly one item to rename").to_owned());
        }
        None
    }

    pub(super) fn on_batch_rename(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        let sources = self.operation_sources(self.active_pane);
        if sources.is_empty() {
            self.pane_mut(self.active_pane).error =
                Some(tr("Select one or more items to rename").to_owned());
        } else {
            batch_rename_view::show(sources, self.rename_presets.clone(), sender);
        }
        None
    }

    pub(super) fn on_open_in_new_tab(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        if let Some((path, kind)) = self.focused_item(self.active_pane)
            && (kind == EntryKind::Directory || is_archive_path(&path))
        {
            let pane = self.active_pane;
            let state = self.pane_mut(pane);
            state.remember_navigation();
            state.tabs.push(TabState::new(path));
            state.active_tab = state.tabs.len() - 1;
            state.reset_for_folder_entry();
            state.tabs_revision = state.tabs_revision.wrapping_add(1);
            self.start_listing(pane, sender);
            self.persist_session();
        }
        None
    }

    pub(super) fn on_open_other_pane(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        if let Some((path, kind)) = self.focused_item(self.active_pane) {
            if kind != EntryKind::Directory && is_archive_path(&path) {
                let other = self.active_pane.other();
                self.active_pane = other;
                self.start_archive_browse(other, path, sender);
                return None;
            }
            let destination = if kind == EntryKind::Directory {
                path
            } else {
                path.parent().unwrap_or(path)
            };
            let other = self.active_pane.other();
            self.navigate(other, destination, sender);
            self.active_pane = other;
            self.focus_active_files();
        }
        None
    }

    pub(super) fn on_copy_path(&mut self) -> Option<AppMsg> {
        let paths = self.operation_sources(self.active_pane);
        if let Some(display) = gdk::Display::default()
            && !paths.is_empty()
        {
            display.clipboard().set_text(
                &paths
                    .iter()
                    .map(|path| self.archive_mounts.display(path).to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        None
    }

    pub(super) fn on_copy_directory_path(&mut self) -> Option<AppMsg> {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(
                &self
                    .archive_mounts
                    .display(self.pane(self.active_pane).current_directory())
                    .to_string(),
            );
        }
        None
    }

    pub(super) fn on_copy_or_cut(&mut self, command: CommandId) -> Option<AppMsg> {
        let paths = self.operation_sources(self.active_pane);
        self.copy_paths_to_clipboard(&paths, command == CommandId::Cut);
        None
    }

    pub(super) fn copy_paths_to_clipboard(&mut self, paths: &[VPath], cut: bool) {
        if let Some(display) = gdk::Display::default()
            && let Some(provider) = clipboard::provider(paths, cut)
        {
            match display.clipboard().set_content(Some(&provider)) {
                Ok(()) => {
                    self.clipboard_generation = self.clipboard_generation.wrapping_add(1);
                    self.clipboard_provider = Some(provider);
                    self.cut_files = paths.iter().filter(|_| cut).cloned().collect();
                    self.cut_revision = self.cut_revision.wrapping_add(1);
                }
                Err(error) => {
                    self.pane_mut(self.active_pane).error =
                        Some(tr!("Could not copy files to the clipboard: {error}", error))
                }
            }
        }
    }

    pub(super) fn on_delete_permanent(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        let sources = self.operation_sources(self.active_pane);
        if sources.iter().any(|path| self.is_archive_browse_path(path)) {
            self.review_archive_removal(sender);
            return None;
        }
        if sources.is_empty() {
            self.pane_mut(self.active_pane).error =
                Some(tr("No item is available to delete").to_owned());
        } else {
            show_permanent_delete_dialog(
                self.active_pane,
                sources,
                false,
                sender.input_sender().clone(),
            );
        }
        None
    }

    pub(super) fn on_permissions(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        let (pane, path) = if let Some(target) = self.folder_action_target.clone() {
            (target.pane, target.path)
        } else if let Some(path) = self.focused_path(self.active_pane) {
            (self.active_pane, path)
        } else {
            self.pane_mut(self.active_pane).error =
                Some(tr("Focus an item before editing permissions").to_owned());
            return None;
        };
        self.inspect_permissions(pane, path, sender);
        None
    }

    /// Reads what the permissions dialog starts from. Account names can come
    /// from a directory service, so this never runs on the window's thread.
    pub(super) fn inspect_permissions(
        &mut self,
        pane: PaneId,
        path: VPath,
        sender: &ComponentSender<Self>,
    ) {
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("dualpane-permissions".to_owned())
            .spawn(move || {
                let result = vfs
                    .stat(&path, false)
                    .map_err(|error| tr!("Could not read permissions: {error}", error))
                    .and_then(|metadata| dialogs::CurrentPermissions::read(&path, &metadata));
                let _ = input.send(AppMsg::PermissionsInspected { pane, path, result });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.pane_mut(self.active_pane).error =
                    Some(tr!("Could not inspect permissions: {error}", error))
            }
        }
    }

    pub(super) fn on_create_archive(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        if self.operation_sources(self.active_pane).is_empty() {
            self.pane_mut(self.active_pane).error =
                Some(tr("Select one or more items to archive").to_owned());
        } else {
            show_create_archive_dialog(self.folder_action_input(sender));
        }
        None
    }

    pub(super) fn on_convert_image(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        if self
            .focused_item(self.active_pane)
            .is_some_and(|(path, kind)| supports_image_conversion(&path, kind))
        {
            show_image_conversion_dialog(sender);
        } else {
            self.pane_mut(self.active_pane).error =
                Some(tr("Focus a supported image file to convert").to_owned());
        }
        None
    }

    pub(super) fn on_pdf_tools(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        let sources = self
            .operation_sources(self.active_pane)
            .into_iter()
            .filter(|path| {
                path.as_path()
                    .extension()
                    .and_then(OsStr::to_str)
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
            })
            .collect::<Vec<_>>();
        if sources.is_empty() {
            self.pane_mut(self.active_pane).error =
                Some(tr("Select one or more PDF files").to_owned());
        } else {
            show_pdf_tools_dialog(sources.len(), sender);
        }
        None
    }

    pub(super) fn on_select_inspector_page(&mut self, command: CommandId) -> Option<AppMsg> {
        self.preview_visible = true;
        self.refresh_grid_column_estimates();
        self.inspector_page = match command {
            CommandId::InspectorInfo => InspectorPage::Info,
            CommandId::InspectorWork => InspectorPage::Work,
            CommandId::InspectorLog => InspectorPage::Log,
            _ => unreachable!(),
        };
        self.focus_inspector_epoch = self.focus_inspector_epoch.wrapping_add(1);
        self.persist_session();
        None
    }

    pub(super) fn on_settings(&mut self, sender: &ComponentSender<Self>) -> Option<AppMsg> {
        settings::show(self, sender);
        None
    }

    pub(super) fn on_compare_directories(
        &mut self,
        sender: &ComponentSender<Self>,
    ) -> Option<AppMsg> {
        self.start_compare(sender);
        None
    }

    pub(super) fn execute_command(&mut self, command: CommandId, sender: &ComponentSender<Self>) {
        if !matches!(command, CommandId::CommandPalette | CommandId::JumpFolder) {
            self.palette_open = false;
            self.palette_query.clear();
            self.palette_selection = 0;
        }
        let decision = self.action_context(self.active_pane).action(command);
        if let Some(reason) = decision.reason {
            if decision.notify {
                self.pane_mut(self.active_pane).error = Some(reason.to_owned());
            }
            return;
        }
        let message = match command {
            CommandId::SwitchPane => Some(AppMsg::SwitchPane),
            CommandId::Open => Some(AppMsg::OpenCursor),
            CommandId::Parent => Some(AppMsg::UpActive),
            CommandId::Back => Some(AppMsg::BackActive),
            CommandId::Forward => Some(AppMsg::ForwardActive),
            CommandId::CursorUp => Some(AppMsg::MoveCursorVertical(-1, false)),
            CommandId::CursorDown => Some(AppMsg::MoveCursorVertical(1, false)),
            CommandId::CursorLeft => Some(AppMsg::MoveCursorHorizontal(-1, false)),
            CommandId::CursorRight => Some(AppMsg::MoveCursorHorizontal(1, false)),
            CommandId::CursorFirst => Some(AppMsg::MoveCursorTo(CursorTarget::First, false)),
            CommandId::CursorLast => Some(AppMsg::MoveCursorTo(CursorTarget::Last, false)),
            CommandId::CursorPageUp => Some(AppMsg::MoveCursorTo(CursorTarget::PageUp, false)),
            CommandId::CursorPageDown => Some(AppMsg::MoveCursorTo(CursorTarget::PageDown, false)),
            CommandId::ToggleSelection => Some(AppMsg::ToggleCursor),
            CommandId::SelectAll => Some(AppMsg::SelectAllActive),
            CommandId::ClearSelection => Some(AppMsg::ClearSelectionActive),
            CommandId::InvertSelection => Some(AppMsg::InvertSelectionActive),
            CommandId::ClearLayered => Some(AppMsg::ClearLayered),
            CommandId::NewWindow => self.on_new_window(),
            CommandId::NewTab => Some(AppMsg::NewTabActive),
            CommandId::CloseTab => Some(AppMsg::CloseTabActive),
            CommandId::PreviousTab | CommandId::NextTab => self.on_cycle_tab(command),
            CommandId::Refresh => Some(AppMsg::RefreshActive),
            CommandId::ToggleOrientation => Some(AppMsg::ToggleOrientation),
            CommandId::ToggleDualPane => Some(AppMsg::ToggleDualPane),
            CommandId::FocusFilter => {
                self.focus_filter_epoch = self.focus_filter_epoch.wrapping_add(1);
                None
            }
            CommandId::FocusLocation => {
                self.focus_location_epoch = self.focus_location_epoch.wrapping_add(1);
                None
            }
            CommandId::Bookmark => self.on_bookmark(),
            CommandId::NewFavoriteGroup => {
                show_new_favorite_group_dialog(sender);
                None
            }
            CommandId::MatchOtherPane => {
                let path = self
                    .pane(self.active_pane.other())
                    .current_directory()
                    .clone();
                Some(AppMsg::Navigate(self.active_pane, path))
            }
            CommandId::SwapPanes => self.on_swap_panes(sender),
            CommandId::ToggleSidebar => {
                self.sidebar_visible = !self.sidebar_visible;
                self.refresh_grid_column_estimates();
                self.persist_session();
                None
            }
            CommandId::FocusSidebar => self.on_focus_sidebar(),
            CommandId::TogglePreview => Some(AppMsg::TogglePreview),
            CommandId::ToggleInspectorFloat => Some(AppMsg::ToggleInspectorFloat),
            CommandId::FocusInspector => self.on_focus_inspector(),
            CommandId::QuickLook => Some(AppMsg::ToggleQuickLook),
            CommandId::ToggleHidden => Some(AppMsg::ToggleHiddenActive),
            CommandId::FocusFiles => {
                self.focus_active_files();
                None
            }
            CommandId::CommandPalette | CommandId::JumpFolder => {
                self.on_command_palette(command == CommandId::JumpFolder)
            }
            CommandId::ClassicKeymap => {
                self.keymap.set_profile(KeymapProfile::Classic);
                self.persist_session();
                None
            }
            CommandId::ModernKeymap => {
                self.keymap.set_profile(KeymapProfile::Modern);
                self.persist_session();
                None
            }
            CommandId::IncreaseTextSize
            | CommandId::DecreaseTextSize
            | CommandId::ResetTextSize => {
                self.set_text_size(text_size::after(command, self.text_size));
                self.persist_session();
                None
            }
            CommandId::DetailsView => Some(AppMsg::SetViewMode(PaneViewMode::List)),
            CommandId::CompactView => Some(AppMsg::SetViewMode(PaneViewMode::Columns)),
            CommandId::IconsView => Some(AppMsg::SetViewMode(PaneViewMode::Grid)),
            CommandId::ConfigureColumns => {
                dialogs::show_columns_dialog(self.list_columns.clone(), sender);
                None
            }
            CommandId::ToggleExpandFolder => {
                let pane = self.active_pane;
                if self.pane(pane).view_mode == PaneViewMode::List
                    && let Some((path, EntryKind::Directory)) = self.focused_item(pane)
                {
                    Some(AppMsg::ToggleExpandFolder(pane, path))
                } else {
                    None
                }
            }
            CommandId::ToggleInlineFolderSizes => {
                let mut updated = self.list_columns.clone();
                updated.inline_folder_sizes = !updated.inline_folder_sizes;
                Some(AppMsg::UpdateListColumns(updated))
            }
            CommandId::SortByName => Some(AppMsg::SetSort(self.active_pane, SortKey::Name)),
            CommandId::SortBySize => Some(AppMsg::SetSort(self.active_pane, SortKey::Size)),
            CommandId::SortByModified => Some(AppMsg::SetSort(self.active_pane, SortKey::Modified)),
            CommandId::SortByType => Some(AppMsg::SetSort(self.active_pane, SortKey::Kind)),
            CommandId::ToggleSortDirection => Some(AppMsg::ToggleSortDirection(self.active_pane)),
            CommandId::SelectGlob => Some(AppMsg::OpenGlob(true)),
            CommandId::DeselectGlob => Some(AppMsg::OpenGlob(false)),
            CommandId::Copy | CommandId::Move | CommandId::Trash => {
                if command == CommandId::Trash
                    && self
                        .operation_sources(self.active_pane)
                        .iter()
                        .any(|path| self.is_archive_browse_path(path))
                {
                    self.review_archive_removal(sender);
                } else {
                    self.start_operation(command, sender);
                }
                None
            }
            CommandId::Rename => self.on_rename(sender),
            CommandId::BatchRename => self.on_batch_rename(sender),
            CommandId::OpenWith => {
                if let Some((path, kind)) = self.focused_item(self.active_pane) {
                    show_open_with_dialog(path, kind);
                }
                None
            }
            CommandId::OpenInNewTab => self.on_open_in_new_tab(sender),
            CommandId::OpenOtherPane => self.on_open_other_pane(sender),
            CommandId::Reveal => {
                if let Some(path) = self.focused_path(self.active_pane) {
                    reveal_in_file_manager(path);
                }
                None
            }
            CommandId::CopyPath => self.on_copy_path(),
            CommandId::CopyDirectoryPath => self.on_copy_directory_path(),
            CommandId::CopyClipboard | CommandId::Cut => self.on_copy_or_cut(command),
            CommandId::Paste => {
                self.paste_file_clipboard(sender);
                None
            }
            CommandId::NewFile => {
                show_new_file_dialog(sender);
                None
            }
            CommandId::NewFromTemplate => {
                let pane = self.active_pane;
                let directory = self.pane(pane).current_directory().clone();
                dialogs::show_new_from_template_dialog(pane, directory, sender);
                None
            }
            CommandId::OpenTrash => Some(AppMsg::OpenTrash),
            CommandId::RestoreFromTrash => Some(AppMsg::RestoreFromTrash(self.active_pane)),
            CommandId::EmptyTrash => Some(AppMsg::ConfirmEmptyTrash),
            CommandId::NewDirectory => {
                show_new_directory_dialog(sender);
                None
            }
            CommandId::CreateSymlink | CommandId::CreateHardlink => {
                let pane = self.active_pane;
                let symbolic = command == CommandId::CreateSymlink;
                if let Some((target, _)) = self.focused_item(pane) {
                    let destination = if self.dual_pane {
                        self.pane(pane.other()).current_directory().clone()
                    } else {
                        self.pane(pane).current_directory().clone()
                    };
                    if self.is_archive_browse_path(&destination) {
                        self.pane_mut(pane).error = Some(action_policy::not_in_archives().into());
                        return;
                    }
                    let dest_pane = if self.dual_pane { pane.other() } else { pane };
                    dialogs::show_create_link_dialog(
                        dest_pane,
                        target,
                        destination,
                        symbolic,
                        sender,
                    );
                } else {
                    self.pane_mut(pane).error = Some(tr("Select an item to link").to_owned());
                }
                None
            }
            CommandId::EditSymlinkTarget => {
                let pane = self.active_pane;
                if let Some((link, EntryKind::Symlink)) = self.focused_item(pane) {
                    let current = self.vfs.read_link(&link).unwrap_or_default();
                    dialogs::show_edit_symlink_dialog(pane, link, current, sender);
                } else {
                    self.pane_mut(pane).error =
                        Some(tr("Select a symbolic link to edit its target").to_owned());
                }
                None
            }
            CommandId::DeletePermanent => self.on_delete_permanent(sender),
            CommandId::SecureDelete => {
                self.review_secure_delete(sender);
                None
            }
            CommandId::Undo => {
                self.start_history(HistoryDirection::Undo, Access::User, sender);
                None
            }
            CommandId::Redo => {
                self.start_history(HistoryDirection::Redo, Access::User, sender);
                None
            }
            CommandId::ViewFile | CommandId::EditFile => Some(AppMsg::OpenCursor),
            CommandId::QuickEdit => {
                let pane = self.active_pane;
                if let Some((path, EntryKind::File)) = self.focused_item(pane) {
                    editor_view::show(Arc::clone(&self.vfs), path, sender);
                } else {
                    self.pane_mut(pane).error =
                        Some(tr("Select a regular file to open in Quick Edit").to_owned());
                }
                None
            }
            CommandId::UnlockPreviewPdf => {
                let pane = self.active_pane;
                if let Some((path, EntryKind::File)) = self.focused_item(pane) {
                    dialogs::show_unlock_pdf_preview_dialog(path, sender);
                } else {
                    self.pane_mut(pane).error =
                        Some(tr("Select a PDF file to unlock its preview").to_owned());
                }
                None
            }
            CommandId::RecursiveSearch => Some(AppMsg::OpenSearch(true)),
            CommandId::UnifiedSearch => Some(AppMsg::OpenSearch(false)),
            CommandId::Checksum => {
                self.start_checksum(sender);
                None
            }
            CommandId::GenerateChecksumManifest => {
                let pane = self.active_pane;
                let base_dir = self.pane(pane).current_directory().clone();
                let sources = self.operation_sources(pane);
                if sources.is_empty() {
                    self.pane_mut(pane).error =
                        Some(tr("Select one or more items to generate SHA256SUMS").to_owned());
                    return;
                }
                let vfs = Arc::clone(&self.vfs);
                let input = sender.input_sender().clone();
                if let Ok(worker) = thread::Builder::new()
                    .name("commander-checksum-manifest".to_owned())
                    .spawn(move || {
                        let cancel = CancelToken::new();
                        let algo = crate::features::checksums::ChecksumAlgorithm::Sha256;
                        let outcome = crate::features::checksums::generate_manifest(
                            vfs.as_ref(),
                            &base_dir,
                            &sources,
                            algo,
                            &cancel,
                        )
                        .and_then(|(content, count)| {
                            let target = unique_renamed_path(
                                &base_dir.join_name(OsStr::new(algo.default_filename())),
                                |candidate| vfs.stat(candidate, false).is_ok(),
                            );
                            let mut writer = vfs
                                .create_write(
                                    &target,
                                    dualpane_core::SizeHint::Exact(content.len() as u64),
                                )
                                .map_err(|e| tr!("Could not create manifest: {e}", e))?;
                            std::io::Write::write_all(&mut writer, &content)
                                .map_err(|e| tr!("Could not write manifest: {e}", e))?;
                            Ok(tr_n!(
                                count,
                                "Wrote {name} ({count} file)",
                                "Wrote {name} ({count} files)",
                                name = target
                                    .file_name()
                                    .map_or_else(|| target.to_string(), display_name)
                            ))
                        });
                        let _ = input.send(AppMsg::ChecksumManifestFinished(outcome));
                    })
                {
                    self.aux_workers.push(worker);
                }
                None
            }
            CommandId::VerifyChecksumManifest => {
                let pane = self.active_pane;
                let Some((manifest, EntryKind::File)) = self.focused_item(pane) else {
                    self.pane_mut(pane).error =
                        Some(tr("Select a checksum manifest file (e.g. SHA256SUMS)").to_owned());
                    return;
                };
                let vfs = Arc::clone(&self.vfs);
                let input = sender.input_sender().clone();
                if let Ok(worker) = thread::Builder::new()
                    .name("commander-verify-manifest".to_owned())
                    .spawn(move || {
                        let cancel = CancelToken::new();
                        let outcome = crate::features::checksums::verify_manifest(
                            vfs.as_ref(),
                            &manifest,
                            &cancel,
                        )
                        .map(|report| report.summary());
                        let _ = input.send(AppMsg::ChecksumManifestFinished(outcome));
                    })
                {
                    self.aux_workers.push(worker);
                }
                None
            }
            CommandId::AnalyzeDiskUsage => {
                let pane = self.active_pane;
                let target = match self.focused_item(pane) {
                    Some((path, EntryKind::Directory)) => path,
                    _ => self.pane(pane).current_directory().clone(),
                };
                disk_usage_view::show(Arc::clone(&self.vfs), target, sender);
                None
            }
            CommandId::Permissions => self.on_permissions(sender),
            CommandId::CreateArchive => self.on_create_archive(sender),
            CommandId::BrowseArchive => {
                if let Some((path, kind)) = self.focused_item(self.active_pane)
                    && kind != EntryKind::Directory
                    && is_archive_path(&path)
                {
                    self.start_archive_browse(self.active_pane, path, sender);
                } else {
                    self.pane_mut(self.active_pane).error = Some(
                        tr("Select a ZIP, 7Z, TAR, TAR.GZ or TGZ archive to browse").to_owned(),
                    );
                }
                None
            }
            CommandId::ExtractArchive => {
                self.start_extract_archive(sender);
                None
            }
            CommandId::ConvertImage => self.on_convert_image(sender),
            CommandId::PdfTools => self.on_pdf_tools(sender),
            CommandId::ToggleTerminal => Some(AppMsg::ToggleTerminal),
            CommandId::NewTerminal => Some(AppMsg::NewTerminal),
            CommandId::OpenInTerminal => {
                let pane = self.active_pane;
                let folder = match self.focused_item(pane) {
                    Some((path, EntryKind::Directory)) => path,
                    _ => self.pane(pane).current_directory().clone(),
                };
                self.show_new_terminal(folder, sender);
                None
            }
            CommandId::TogglePauseFirstOperation => Some(AppMsg::TogglePauseFirstOperation),
            CommandId::CancelFirstOperation => Some(AppMsg::CancelFirstOperation),
            CommandId::InspectorInfo | CommandId::InspectorWork | CommandId::InspectorLog => {
                self.on_select_inspector_page(command)
            }
            CommandId::SaveWorkspace => {
                show_save_workspace_dialog(sender);
                None
            }
            CommandId::ConnectRemote => {
                show_remote_dialog(
                    self.remote_uris.clone(),
                    self.remote_names.clone(),
                    None,
                    sender,
                );
                None
            }
            CommandId::Settings => self.on_settings(sender),
            CommandId::ShortcutReference => {
                show_shortcut_reference(&self.keymap);
                None
            }
            CommandId::TagRed => {
                self.set_focused_tag(Some("red"));
                None
            }
            CommandId::TagOrange => {
                self.set_focused_tag(Some("orange"));
                None
            }
            CommandId::TagYellow => {
                self.set_focused_tag(Some("yellow"));
                None
            }
            CommandId::TagGreen => {
                self.set_focused_tag(Some("green"));
                None
            }
            CommandId::TagBlue => {
                self.set_focused_tag(Some("blue"));
                None
            }
            CommandId::TagPurple => {
                self.set_focused_tag(Some("purple"));
                None
            }
            CommandId::ClearTag => {
                self.set_focused_tag(None);
                None
            }
            CommandId::FindDuplicates => {
                let folder = self.folder_action_target.as_ref().map_or_else(
                    || self.pane(self.active_pane).current_directory(),
                    |target| &target.path,
                );
                power_tools::duplicates(
                    self.active_pane,
                    Arc::clone(&self.vfs),
                    folder.clone(),
                    sender.input_sender().clone(),
                );
                None
            }
            CommandId::CompareFiles => {
                let selected = self.operation_sources(self.active_pane);
                let other = self
                    .focused_item(self.active_pane.other())
                    .map(|(path, _)| path);
                let pair = if selected.len() == 2 {
                    Some((selected[0].clone(), selected[1].clone()))
                } else {
                    selected.first().cloned().zip(other)
                };
                if let Some((left, right)) = pair {
                    power_tools::compare(Arc::clone(&self.vfs), left, right);
                } else {
                    self.pane_mut(self.active_pane).error =
                        Some(tr("Select two files, or focus one file in each panel").into());
                }
                None
            }
            CommandId::ConnectS3 => {
                let pane = self.active_pane;
                let dir = self.pane(pane).current_directory().clone();
                let selected = self.operation_sources(pane);
                s3_view::show(dir, selected, sender);
                None
            }
            CommandId::CompareDirectories => self.on_compare_directories(sender),
        };
        if let Some(message) = message {
            let message = match &self.folder_action_target {
                Some(target) => target.message(message),
                None => message,
            };
            let _ = sender.input_sender().send(message);
        }
    }
}

fn link_created(pane: PaneId, result: Result<VPath, String>, message: &str) -> AppMsg {
    match result {
        Ok(path) => AppMsg::LinkActionFinished {
            pane,
            reveal: Some(path),
            result: Ok(message.to_owned()),
        },
        Err(error) => AppMsg::LinkActionFinished {
            pane,
            reveal: None,
            result: Err(error),
        },
    }
}
