//! Inspector data sources: previews, selection summaries, folder sizes, and Git context.

use super::*;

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
        if wanted && !self.preview_demand {
            // Only when nothing started it: an explicit start may have used a
            // temporary target, such as a tab's folder, that is gone by now.
            self.start_preview(sender);
        } else if !wanted && self.preview_demand {
            self.preview_demand = false;
            self.preview_state.cancel();
            self.preview_state.generation = self.preview_state.generation.wrapping_add(1);
            self.preview_state.path = None;
            self.preview_state.content = None;
            self.preview_state.error = None;
            self.preview_state.image_cache.clear();
            self.inspector_selection.reset();
            self.inspector_git.reset();
            self.folder_measure.reset();
        }
    }

    pub(super) fn start_preview(&mut self, sender: &ComponentSender<Self>) {
        if !self.preview_wanted() {
            return;
        }
        self.preview_demand = true;
        if self.folder_action_target.is_none() && self.pane(self.active_pane).selection.len() > 1 {
            self.preview_state.cancel();
            self.preview_state.path = None;
            self.preview_state.content = None;
            self.preview_state.error = None;
            self.inspector_git.reset();
            self.folder_measure.reset();
            self.start_selection_summary(sender);
            return;
        }
        self.inspector_selection.reset();
        let Some((path, kind)) = self.focused_item(self.active_pane) else {
            self.preview_state.cancel();
            self.preview_state.path = None;
            self.preview_state.content = None;
            self.preview_state.error = None;
            self.inspector_git.reset();
            self.folder_measure.reset();
            return;
        };
        if self.preview_state.path.as_ref() == Some(&path)
            && (self.preview_state.loading || self.preview_state.content.is_some())
        {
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
        if kind == EntryKind::Directory {
            self.start_folder_measurement(vec![path.clone()], sender);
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
                self.preview_state.error = Some(format!("Could not start preview: {error}"));
            }
        }
    }

    pub(super) fn start_selection_summary(&mut self, sender: &ComponentSender<Self>) {
        let state = self.pane(self.active_pane);
        let selection = state.selection.clone();
        enum SummarySource {
            Listings {
                location: VPath,
                listings: Vec<Arc<Listing>>,
            },
            Resolved {
                location: VPath,
                rows: Vec<crate::features::list_tree::ResolvedRow>,
            },
        }
        let source = if state.view_mode == PaneViewMode::Columns {
            let listings: Vec<_> = state
                .miller_columns
                .iter()
                .filter_map(|column| column.listing.clone())
                .collect();
            if listings.is_empty() {
                self.inspector_selection.reset();
                return;
            }
            let location = state
                .active_miller_column()
                .and_then(|idx| state.miller_columns.get(idx))
                .map_or_else(|| state.current_directory().clone(), |c| c.path.clone());
            SummarySource::Listings { location, listings }
        } else if state.uses_tree_rows() {
            SummarySource::Resolved {
                location: state.active().path.clone(),
                rows: state.all_display_rows(),
            }
        } else {
            let Some(listing) = state.active().listing.clone() else {
                self.inspector_selection.reset();
                return;
            };
            SummarySource::Listings {
                location: listing.parent().clone(),
                listings: vec![listing],
            }
        };
        self.inspector_selection.generation = self.inspector_selection.generation.wrapping_add(1);
        let generation = self.inspector_selection.generation;
        self.inspector_selection.loading = true;
        self.inspector_selection.summary = None;
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("dualpane-selection-summary".to_owned())
            .spawn(move || {
                let mut summary = match &source {
                    SummarySource::Listings { location, .. }
                    | SummarySource::Resolved { location, .. } => SelectionSummary {
                        count: selection.len(),
                        location: Some(location.clone()),
                        ..SelectionSummary::default()
                    },
                };
                match source {
                    SummarySource::Listings { listings, .. } => {
                        for listing in listings {
                            for row in 0..listing.len() {
                                let Some(source_index) = listing.source_index_at_row(row) else {
                                    continue;
                                };
                                let Some(entry) = listing.entry(source_index) else {
                                    continue;
                                };
                                if !selection
                                    .contains(&SelectionKey::for_entry(listing.parent(), entry))
                                {
                                    continue;
                                }
                                match entry.kind() {
                                    EntryKind::File => summary.files += 1,
                                    EntryKind::Directory => {
                                        summary.folders += 1;
                                        summary
                                            .folder_paths
                                            .push(listing.parent().join_name(entry.name()));
                                    }
                                    _ => summary.other += 1,
                                }
                                if entry.kind() != EntryKind::Directory {
                                    if let Some(metadata) = listing.metadata(source_index) {
                                        summary.known_bytes =
                                            summary.known_bytes.saturating_add(metadata.size);
                                    } else {
                                        summary.unknown_sizes += 1;
                                    }
                                }
                            }
                        }
                    }
                    SummarySource::Resolved { rows, .. } => {
                        for row in rows {
                            if !selection.contains(&row.key) {
                                continue;
                            }
                            match row.kind {
                                EntryKind::File => summary.files += 1,
                                EntryKind::Directory => {
                                    summary.folders += 1;
                                    summary.folder_paths.push(row.path);
                                }
                                _ => summary.other += 1,
                            }
                            if row.kind != EntryKind::Directory {
                                if let Some(metadata) = row.metadata {
                                    summary.known_bytes =
                                        summary.known_bytes.saturating_add(metadata.size);
                                } else {
                                    summary.unknown_sizes += 1;
                                }
                            }
                        }
                    }
                }
                let _ = input.send(AppMsg::SelectionSummaryReady {
                    generation,
                    summary,
                });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.inspector_selection.loading = false;
                self.pane_mut(self.active_pane).error =
                    Some(format!("Could not summarize selection: {error}"));
            }
        }
    }

    pub(super) fn start_folder_measurement(
        &mut self,
        paths: Vec<VPath>,
        sender: &ComponentSender<Self>,
    ) {
        self.folder_measure.reset();
        if paths.is_empty() || !self.workflow.inspector_folder_sizes {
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
                let result = measure_folder_paths(vfs.as_ref(), &paths, &cancel);
                let _ = input.send(AppMsg::FolderMeasureReady { generation, result });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.folder_measure.loading = false;
                self.folder_measure.cancel = None;
                self.folder_measure.error = Some(format!("Could not measure folder: {error}"));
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
            Ok(outputs) => self
                .push_operation_log(format!("PDF operation created {} output(s)", outputs.len())),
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
                        && !self.folder_measure.loading)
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
                        self.start_folder_measurement(vec![path], sender);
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

    pub(super) fn on_selection_summary_ready(
        &mut self,
        generation: u64,
        summary: SelectionSummary,
        sender: &ComponentSender<Self>,
    ) {
        if generation == self.inspector_selection.generation {
            self.inspector_selection.loading = false;
            let folder_paths = summary.folder_paths.clone();
            self.inspector_selection.summary = Some(summary);
            self.start_folder_measurement(folder_paths, sender);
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
