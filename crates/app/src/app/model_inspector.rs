//! Inspector data sources: previews, selection summaries, folder sizes, and Git context.

use super::*;

impl PaneState {
    /// The inspector follows the cursor even with one deliberate mark elsewhere.
    /// Batch operations retain their independent selection target.
    pub(super) fn preview_item(&self) -> Option<(VPath, EntryKind, bool)> {
        if self.view_mode == PaneViewMode::Columns {
            let (path, kind) = self.miller_focus.clone()?;
            let selected = self.active_miller_column().is_some_and(|index| {
                let col = &self.miller_columns[index];
                col.selected_row
                    .and_then(|row| col.listing.as_ref()?.row(row as usize))
                    .is_some_and(|entry| {
                        self.selection
                            .contains(&SelectionKey::for_entry(&col.path, entry))
                    })
            });
            return Some((path, kind, selected));
        }
        let row = self.display_row_info(self.cursor_row)?;
        Some((row.path, row.kind, self.selection.contains(&row.key)))
    }
}

impl AppModel {
    pub(super) fn focused_path(&self, pane: PaneId) -> Option<VPath> {
        self.focused_item(pane).map(|(path, _)| path)
    }

    pub(super) fn focused_item(&self, pane: PaneId) -> Option<(VPath, EntryKind)> {
        if let Some(target) = &self.folder_action_target
            && target.pane == pane
        {
            return Some((target.path.clone(), EntryKind::Directory));
        }
        let state = self.pane(pane);
        if state.view_mode == PaneViewMode::Columns {
            if state.selection.len() == 1 {
                return state
                    .miller_columns
                    .iter()
                    .filter_map(|column| column.listing.as_ref())
                    .find_map(|listing| {
                        listing
                            .rows()
                            .find(|entry| {
                                state
                                    .selection
                                    .contains(&SelectionKey::for_entry(listing.parent(), entry))
                            })
                            .map(|entry| (listing.parent().join_name(entry.name()), entry.kind()))
                    });
            }
            return state.miller_focus.clone();
        }
        if state.selection.len() == 1 {
            if let Some(row) = state.display_row_info(state.cursor_row)
                && state.selection.contains(&row.key)
            {
                return Some((row.path, row.kind));
            }
            if let Some(anchor) = state.selection.anchor()
                && let Some(row_idx) = state.find_display_row_by_key(anchor)
                && let Some(row) = state.display_row_info(row_idx)
            {
                return Some((row.path, row.kind));
            }
            if let Some(SelectionKey::Path(path)) = state.selection.anchor() {
                return Some((path.clone(), EntryKind::Unknown));
            }
            return None;
        }
        state
            .display_row_info(state.cursor_row)
            .map(|row| (row.path, row.kind))
    }

    /// Previews feed only the inspector and Quick Look; nothing loads for a hidden one.
    fn preview_wanted(&self) -> bool {
        self.preview_visible || self.quick_look_open
    }

    /// Starts the preview whenever the inspector or Quick Look appears, however it
    /// was opened, and releases it, loaded media included, once neither shows it.
    pub(super) fn sync_preview_demand(&mut self, sender: &ComponentSender<Self>) {
        let wanted = self.preview_wanted();
        let restore_cursor = !self.quick_look_open && self.quick_look_folder.take().is_some();
        if wanted && (!self.preview_demand || restore_cursor) {
            // Closing a tab preview restores the cursor in a still-open inspector.
            self.start_preview(sender);
        } else if !wanted && self.preview_demand {
            self.preview_demand = false;
            self.preview_state.clear();
            self.preview_state.image_cache.clear();
            self.inspector_git.reset();
            self.folder_measure.reset();
        }
    }

    pub(super) fn start_preview(&mut self, sender: &ComponentSender<Self>) {
        if !self.preview_wanted() {
            return;
        }
        self.preview_demand = true;
        let target = if let Some(target) = self
            .quick_look_folder
            .as_ref()
            .or(self.folder_action_target.as_ref())
            .filter(|t| t.pane == self.active_pane)
        {
            Some((target.path.clone(), EntryKind::Directory, false))
        } else {
            self.pane(self.active_pane).preview_item()
        };
        let Some((path, kind, selected)) = target else {
            if self.preview_state.path.is_some() {
                self.preview_state.clear();
            }
            self.inspector_git.reset();
            self.folder_measure.reset();
            return;
        };
        let source_changed = self.preview_state.in_selection != selected;
        self.preview_state.in_selection = selected;
        if self.preview_state.path.as_ref() == Some(&path)
            && (self.preview_state.loading || self.preview_state.content.is_some())
        {
            if source_changed && kind.is_directory() {
                self.folder_measure.reset();
                if !selected && self.workflow.inspector_folder_sizes {
                    // The pane clears its totals after this update. Keep the
                    // focused folder's finished subtotal when clearing marks.
                    if let Some(size) = self
                        .pane(self.active_pane)
                        .selection_size
                        .result
                        .as_ref()
                        .and_then(|r| r.folders.get(&path))
                        .copied()
                    {
                        self.folder_measure.result = Some(FolderMeasureResult {
                            folders: BTreeMap::from([(path, size)]),
                            bytes: size.bytes,
                            items: size.items,
                            skipped: size.skipped,
                            files: 0,
                        });
                    } else {
                        self.start_folder_measurement(path, sender);
                    }
                }
            }
            return;
        }
        let first_preview = self.preview_state.path.is_none();
        self.preview_state.cancel();
        self.folder_measure.reset();
        self.preview_state.generation = self.preview_state.generation.wrapping_add(1);
        self.preview_state.path = Some(path.clone());
        self.preview_state.content = None;
        self.preview_state.error = None;
        if let Some(pos) = self
            .preview_state
            .image_cache
            .iter()
            .position(|entry| entry.path == path)
        {
            let fresh = std::fs::metadata(path.as_path()).ok().is_some_and(|meta| {
                let cached = &self.preview_state.image_cache[pos].metadata;
                let mtime_secs = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64);
                meta.len() == cached.size && cached.modified.map(|t| t.seconds) == mtime_secs
            });
            if fresh && let Some(cached) = self.preview_state.image_cache.remove(pos) {
                self.preview_state.content = Some(cached.clone());
                self.preview_state.loading = false;
                self.preview_state.image_cache.push_front(cached);
                self.start_git_info(path, sender);
                return;
            }
            self.preview_state.image_cache.remove(pos);
        }
        self.preview_state.loading = true;
        let generation = self.preview_state.generation;
        if kind == EntryKind::Directory && !selected {
            self.start_folder_measurement(path.clone(), sender);
        }
        let input = sender.input_sender().clone();
        let delay = if first_preview || self.quick_look_open {
            Duration::ZERO
        } else {
            PREVIEW_SETTLE_DELAY
        };
        glib::timeout_add_local_once(delay, move || {
            let _ = input.send(AppMsg::LoadPreview { generation, path });
        });
    }

    pub(super) fn begin_preview_load(
        &mut self,
        generation: u64,
        path: VPath,
        sender: &ComponentSender<Self>,
    ) {
        if generation != self.preview_state.generation
            || self.preview_state.path.as_ref() != Some(&path)
        {
            return;
        }
        let cancel = CancelToken::new();
        self.preview_state.cancel = Some(cancel.clone());
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        self.start_git_info(path.clone(), sender);
        match thread::Builder::new()
            .name("dualpane-preview".to_owned())
            .spawn(move || {
                let result = load_preview(vfs.as_ref(), path.clone(), &cancel);
                let _ = input.send(AppMsg::PreviewReady {
                    generation,
                    path,
                    result,
                });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.preview_state.loading = false;
                self.preview_state.cancel = None;
                self.preview_state.error = Some(tr!("Could not start preview: {error}", error));
            }
        }
    }

    pub(super) fn start_folder_measurement(&mut self, path: VPath, sender: &ComponentSender<Self>) {
        self.folder_measure.reset();
        if !self.workflow.inspector_folder_sizes {
            return;
        }
        self.folder_measure.loading = true;
        let generation = self.folder_measure.generation;
        let cancel = CancelToken::new();
        self.folder_measure.cancel = Some(cancel.clone());
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("dualpane-folder-measure".to_owned())
            .spawn(move || {
                let result = measure_folder_paths(vfs.as_ref(), BTreeSet::from([path]), &cancel);
                let _ = input.send(AppMsg::FolderMeasureReady { generation, result });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.folder_measure.loading = false;
                self.folder_measure.cancel = None;
                self.folder_measure.error = Some(tr!("Could not measure folder: {error}", error));
            }
        }
    }

    pub(super) fn start_git_info(&mut self, path: VPath, sender: &ComponentSender<Self>) {
        if !self.workflow.inspector_git {
            self.inspector_git.reset();
            return;
        }
        self.inspector_git.reset();
        self.inspector_git.loading = true;
        let generation = self.inspector_git.generation;
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("dualpane-git-inspector".to_owned())
            .spawn(move || {
                let info = git_info_for_path(&path);
                let _ = input.send(AppMsg::GitInfoReady { generation, info });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(_) => {
                self.inspector_git.loading = false;
            }
        }
    }

    pub(super) fn on_pdf_ready(
        &mut self,
        result: Result<Vec<VPath>, String>,
        sender: &ComponentSender<Self>,
    ) {
        self.tool_cancel = None;
        match result {
            Ok(outputs) => self.push_operation_log(
                OperationLogTopic::Pdf,
                OperationLogStatus::Success,
                tr_n!(
                    count = outputs.len(),
                    "PDF operation created {count} file",
                    "PDF operation created {count} files"
                ),
            ),
            Err(error) => self.pane_mut(self.active_pane).error = Some(error),
        }
        self.start_listing(PaneId::Left, sender);
        self.start_listing(PaneId::Right, sender);
    }

    pub(super) fn on_preview_ready(
        &mut self,
        generation: u64,
        path: VPath,
        result: Result<Preview, PreviewError>,
        sender: &ComponentSender<Self>,
    ) {
        if generation == self.preview_state.generation
            && self.preview_state.path.as_ref() == Some(&path)
        {
            self.preview_state.loading = false;
            self.preview_state.cancel = None;
            match result {
                Ok(preview) => {
                    let measure_path = (preview.metadata.kind == EntryKind::Directory
                        && !self.preview_state.in_selection
                        && !self.folder_measure.loading
                        && self.folder_measure.result.is_none()
                        && self.folder_measure.error.is_none())
                    .then(|| preview.path.clone());
                    if matches!(preview.payload, PreviewPayload::Image { .. }) {
                        self.preview_state
                            .image_cache
                            .retain(|entry| entry.path != preview.path);
                        self.preview_state.image_cache.push_front(preview.clone());
                        while self.preview_state.image_cache.len() > 8 {
                            self.preview_state.image_cache.pop_back();
                        }
                    }
                    self.preview_state.content = Some(preview);
                    self.preview_state.error = None;
                    if let Some(path) = measure_path {
                        self.start_folder_measurement(path, sender);
                    }
                }
                Err(PreviewError::Cancelled) => {}
                Err(error) => {
                    self.preview_state.content = None;
                    self.preview_state.error = Some(error.to_string());
                }
            }
        }
    }

    pub(super) fn on_folder_measure_ready(
        &mut self,
        generation: u64,
        result: Result<FolderMeasureResult, String>,
    ) {
        if generation == self.folder_measure.generation {
            self.folder_measure.loading = false;
            self.folder_measure.cancel = None;
            match result {
                Ok(result) => {
                    self.folder_measure.result = Some(result);
                    self.folder_measure.error = None;
                }
                Err(error) => {
                    self.folder_measure.result = None;
                    self.folder_measure.error = Some(error);
                }
            }
        }
    }

    pub(super) fn on_request_thumbnail(&mut self, pane: PaneId, generation: u64, path: VPath) {
        if self.pane(pane).generation != generation {
            return;
        }
        self.thumbnail_request_id = self.thumbnail_request_id.wrapping_add(1);
        let request = ThumbnailRequest {
            id: self.thumbnail_request_id,
            path: path.clone(),
            max_edge: GRID_THUMBNAIL_EDGE,
            cancel: self.pane(pane).thumbnail_cancel.clone(),
        };
        let scheduled = self
            .thumbnail_scheduler
            .as_ref()
            .is_some_and(|scheduler| scheduler.try_schedule(request).is_ok());
        if scheduled {
            self.thumbnail_outstanding
                .entry(path)
                .or_default()
                .insert(self.thumbnail_request_id);
        } else {
            self.thumbnail_revision = self.thumbnail_revision.wrapping_add(1);
            self.thumbnail_event = Some(ThumbnailUiEvent {
                path,
                thumbnail: None,
            });
        }
    }

    pub(super) fn on_thumbnail_ready(&mut self, response: ThumbnailResponse) {
        let ThumbnailResponse { id, path, result } = response;
        let known_request = self
            .thumbnail_outstanding
            .get_mut(&path)
            .is_some_and(|requests| requests.remove(&id));
        if !known_request {
            return;
        }
        match result {
            Ok(thumbnail) => {
                let newest_applied = self
                    .thumbnail_applied
                    .get(&path)
                    .is_some_and(|applied| *applied >= id);
                if !newest_applied {
                    self.thumbnail_applied.insert(path.clone(), id);
                    self.thumbnail_revision = self.thumbnail_revision.wrapping_add(1);
                    self.thumbnail_event = Some(ThumbnailUiEvent {
                        path: path.clone(),
                        thumbnail: Some(thumbnail),
                    });
                }
            }
            Err(ThumbnailError::Cancelled) => {}
            Err(error) => {
                tracing::debug!(%path, %error, "thumbnail generation failed");
            }
        }
        if self
            .thumbnail_outstanding
            .get(&path)
            .is_none_or(BTreeSet::is_empty)
        {
            self.thumbnail_outstanding.remove(&path);
            self.thumbnail_applied.remove(&path);
        }
    }
}
