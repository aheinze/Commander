//! Native directory notifications, bounded batching, and background snapshot updates.
//!
//! Network folders have no notifications and are listed again every few seconds.
//! Almost always nothing changed, so a worker compares each refreshed folder with
//! the rows on screen, and only rows that really differ may disturb the view.

use super::*;
use crate::features::list_tree::{ExpandedNode, load_tree_children};
use dualpane_core::{Entry, Metadata};
use dualpane_index::{
    WatchApplyResult, WatchBatch, WatchChange, WatchChangeKind, apply_watch_batch,
};

const SETTLE: Duration = Duration::from_millis(200);
const MAX_CHANGES: usize = 4_096;

#[derive(Default, Debug)]
struct Pending {
    paths: BTreeSet<VPath>,
    rescan: bool,
}

impl Pending {
    fn add(&mut self, path: VPath) {
        if !self.rescan {
            self.paths.insert(path);
            if self.paths.len() > MAX_CHANGES {
                self.rescan = true;
                self.paths.clear();
            }
        }
    }

    fn merge(&mut self, batch: WatchBatch) {
        self.rescan |= batch.rescan_required;
        if self.rescan {
            self.paths.clear();
        } else {
            for change in batch.changes {
                self.add(change.path);
            }
        }
    }

    fn batch(self) -> WatchBatch {
        WatchBatch {
            changes: self
                .paths
                .into_iter()
                .map(|path| WatchChange {
                    path,
                    kind: WatchChangeKind::Changed,
                })
                .collect(),
            rescan_required: self.rescan,
            errors: Vec::new(),
        }
    }
}

struct Watch {
    id: u64,
    monitor: Option<gio::FileMonitor>,
    timer: Rc<RefCell<Option<glib::SourceId>>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(monitor) = &self.monitor {
            monitor.cancel();
        }
        if let Some(timer) = self.timer.borrow_mut().take() {
            timer.remove();
        }
    }
}

impl Watch {
    fn new(path: VPath, id: u64, input: &relm4::Sender<AppMsg>) -> Self {
        let file = gio::File::for_path(path.as_path());
        // Remote GIO backends may block while setting up a monitor, and SFTP
        // does not support it. Keep network requests off the GTK thread.
        if !file.is_native() {
            return Self::poll(path, id, input);
        }
        let timer = Rc::new(RefCell::new(None));
        let monitor =
            file.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE);
        match monitor {
            Ok(monitor) => {
                let input = input.clone();
                let pending = Rc::new(RefCell::new(Pending::default()));
                let source = timer.clone();
                monitor.connect_changed(move |_, file, other, event| {
                    let mut changes = pending.borrow_mut();
                    for file in std::iter::once(file).chain(other) {
                        if let Some(changed) = file.path() {
                            if changed == path.as_path() {
                                changes.rescan = true;
                            } else if changed.parent() == Some(path.as_path()) {
                                changes.add(VPath::from(changed));
                            }
                        }
                    }
                    if matches!(
                        event,
                        gio::FileMonitorEvent::Unmounted | gio::FileMonitorEvent::PreUnmount
                    ) {
                        changes.rescan = true;
                    }
                    if source.borrow().is_some() || (changes.paths.is_empty() && !changes.rescan) {
                        return;
                    }
                    let pending = pending.clone();
                    let source_for_callback = source.clone();
                    let path = path.clone();
                    let input = input.clone();
                    *source.borrow_mut() = Some(glib::timeout_add_local_once(SETTLE, move || {
                        source_for_callback.borrow_mut().take();
                        let batch = std::mem::take(&mut *pending.borrow_mut()).batch();
                        let _ = input.send(AppMsg::FilesystemChanged {
                            path,
                            watch_id: id,
                            batch,
                        });
                    }));
                });
                Self {
                    id,
                    monitor: Some(monitor),
                    timer,
                }
            }
            Err(error) => {
                tracing::warn!(%path, %error, "native directory monitoring unavailable; checking every five seconds");
                Self::poll(path, id, input)
            }
        }
    }

    fn poll(path: VPath, id: u64, input: &relm4::Sender<AppMsg>) -> Self {
        let input = input.clone();
        let timer = glib::timeout_add_local(Duration::from_secs(5), move || {
            let _ = input.send(AppMsg::FilesystemChanged {
                path: path.clone(),
                watch_id: id,
                batch: Pending {
                    rescan: true,
                    ..Pending::default()
                }
                .batch(),
            });
            glib::ControlFlow::Continue
        });
        Self {
            id,
            monitor: None,
            timer: Rc::new(RefCell::new(Some(timer))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp(u64, u64, u64);

fn stamp(state: &PaneState) -> Stamp {
    Stamp(
        state.generation,
        state.miller_generation,
        state.filter_generation,
    )
}

#[derive(Default)]
pub(super) struct LiveUpdates {
    watches: BTreeMap<VPath, Watch>,
    targets: [BTreeSet<VPath>; 2],
    pending: [BTreeMap<VPath, Pending>; 2],
    inflight: [Option<(u64, Stamp, CancelToken)>; 2],
    serial: u64,
    preview_dirty: Option<VPath>,
    /// What a preview that failed to load was last seen as.
    preview_seen: Option<(VPath, Option<Metadata>)>,
}

impl LiveUpdates {
    pub(super) fn stop(&mut self) {
        self.watches.clear();
        for (_, _, cancel) in self.inflight.iter().flatten() {
            cancel.cancel();
        }
    }
}

/// How a refreshed folder differs from the rows its view shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Change {
    None,
    /// The same rows in the same order, some with a new size or date.
    Details,
    Rows,
}

/// Fresh children of folders expanded in place. `None` collapses a folder that
/// can no longer be read.
type ExpandedChildren = Vec<(VPath, Option<Vec<ExpandedNode>>)>;

#[derive(Debug)]
struct UpdatedDirectory {
    base: Arc<Listing>,
    visible: Arc<Listing>,
    change: Change,
    /// Positions by selection key, only when the rows changed.
    rows: HashMap<SelectionKey, u32>,
    children: ExpandedChildren,
}

/// A previewed item in a refreshed folder, and whether it needs to load again.
#[derive(Debug)]
struct PreviewCheck {
    path: VPath,
    metadata: Option<Metadata>,
    changed: bool,
}

#[derive(Debug)]
pub(crate) struct LiveResult {
    pane: PaneId,
    id: u64,
    stamp: Stamp,
    batches: BTreeMap<VPath, WatchBatch>,
    directories: Vec<(VPath, Result<UpdatedDirectory, IndexError>)>,
    preview: Option<PreviewCheck>,
}

/// One folder to bring up to date, as its view showed it when the work started.
struct Refresh {
    path: VPath,
    batch: WatchBatch,
    base: Option<Arc<Listing>>,
    visible: Option<Arc<Listing>>,
    sort: SortSpec,
    query: String,
    hidden: bool,
    /// Whether the view shows sizes and dates.
    details: bool,
    expanded: Vec<VPath>,
}

impl Refresh {
    fn run(
        &self,
        vfs: &Arc<dyn Vfs>,
        cancel: &CancelToken,
    ) -> Result<UpdatedDirectory, IndexError> {
        let old = self
            .base
            .as_ref()
            .filter(|base| base.is_complete() && base.sort() == self.sort)
            .map(|base| match &self.visible {
                Some(view) => base.with_cached_metadata_from(view),
                None => Arc::clone(base),
            });
        let relist = |old: &Arc<Listing>| {
            ListingTask::spawn_refresh(Arc::clone(vfs), Arc::clone(old), self.details)?
                .wait_complete_cancellable(cancel)
        };
        let base = match &old {
            Some(old) if self.batch.rescan_required => relist(old)?,
            Some(old) => match apply_watch_batch(vfs.as_ref(), old, &self.batch, cancel)? {
                WatchApplyResult::Updated(updated) => updated,
                WatchApplyResult::RescanRequired => relist(old)?,
            },
            None => {
                model_miller::load_column(Arc::clone(vfs), self.path.clone(), self.sort, cancel)?
            }
        };
        let kept = old
            .as_ref()
            .filter(|old| base.shares_rows_with(old))
            .zip(self.visible.as_ref())
            .and_then(|(old, view)| {
                if Arc::ptr_eq(&base, old) {
                    Some((Change::None, Arc::clone(view)))
                } else {
                    Some((Change::Details, base.with_view_order_from(view)?))
                }
            });
        let (change, visible) = match kept {
            Some(kept) => kept,
            None => (
                Change::Rows,
                model_miller::visible_column(&base, &self.query, self.hidden, cancel)?,
            ),
        };
        let mut rows = HashMap::new();
        if change == Change::Rows {
            for (row, entry) in visible.rows().enumerate() {
                cancel.check().map_err(|_| IndexError::Cancelled)?;
                rows.entry(SelectionKey::for_entry(visible.parent(), entry))
                    .or_insert(row as u32);
            }
        }
        Ok(UpdatedDirectory {
            base,
            visible,
            change,
            rows,
            children: self.children(vfs, cancel)?,
        })
    }

    /// Reads the folders expanded in place again. They have no watch of their own.
    fn children(
        &self,
        vfs: &Arc<dyn Vfs>,
        cancel: &CancelToken,
    ) -> Result<ExpandedChildren, IndexError> {
        let mut children = Vec::new();
        for folder in &self.expanded {
            let affected = self.batch.rescan_required
                || self
                    .batch
                    .changes
                    .iter()
                    .any(|change| folder.as_path().starts_with(change.path.as_path()));
            if !affected {
                continue;
            }
            match load_tree_children(vfs, folder, self.hidden, self.sort, cancel) {
                Ok(nodes) => children.push((folder.clone(), Some(nodes))),
                Err(IndexError::Cancelled) => return Err(IndexError::Cancelled),
                // It may answer again; its last rows stay.
                Err(IndexError::ListingTimeout { .. }) => {}
                Err(error) => {
                    tracing::debug!(path = %folder, %error, "expanded folder unavailable");
                    children.push((folder.clone(), None));
                }
            }
        }
        Ok(children)
    }
}

/// Finds out whether a previewed item changed, from the refreshed folders where
/// they hold its details. `known` is what the preview was loaded from.
fn check_preview(
    vfs: &dyn Vfs,
    path: VPath,
    known: Option<Option<Metadata>>,
    directories: &[(VPath, Result<UpdatedDirectory, IndexError>)],
) -> Option<PreviewCheck> {
    // Asking a folder that just failed to answer would block this worker.
    if directories.iter().any(|(_, update)| update.is_err()) {
        return None;
    }
    let listed = directories
        .iter()
        .filter_map(|(_, update)| update.as_ref().ok())
        .find_map(|update| {
            update
                .children
                .iter()
                .filter_map(|(_, nodes)| nodes.as_ref())
                .flatten()
                .find(|node| node.path == path)
                .map(|node| node.metadata.clone())
                .or_else(|| {
                    (path.parent().as_ref() == Some(update.base.parent())).then(|| {
                        (0..update.base.source_len() as u32)
                            .find(|&index| {
                                update.base.entry(index).map(Entry::name) == path.file_name()
                            })
                            .and_then(|index| update.base.metadata(index).cloned())
                    })
                })
        })
        .flatten();
    let differs = |metadata: &Option<Metadata>| match (&known, metadata) {
        (Some(Some(known)), Some(metadata)) => !known.same_details(metadata),
        (Some(None), None) => false,
        _ => true,
    };
    // The preview was loaded from a direct lookup, so only another one decides.
    let metadata = listed
        .filter(|listed| !differs(&Some(listed.clone())))
        .or_else(|| vfs.stat(&path, false).ok());
    let changed = differs(&metadata);
    Some(PreviewCheck {
        path,
        metadata,
        changed,
    })
}

fn directory_snapshot(
    state: &PaneState,
    path: &VPath,
) -> (Option<Arc<Listing>>, Option<Arc<Listing>>) {
    if state.view_mode == PaneViewMode::Columns {
        if let Some(column) = state
            .miller_columns
            .iter()
            .find(|column| &column.path == path)
        {
            return (column.base_listing.clone(), column.listing.clone());
        }
    } else if &state.active().path == path {
        return (
            state.active().base_listing.clone(),
            state.active().listing.clone(),
        );
    }
    (None, None)
}

type DirectorySlot<'a> = (
    &'a mut Option<Arc<Listing>>,
    &'a mut Option<Arc<Listing>>,
    &'a mut Option<String>,
);

/// The listings and error notice of a folder shown in this pane.
fn directory_slot<'a>(state: &'a mut PaneState, path: &VPath) -> Option<DirectorySlot<'a>> {
    if state.view_mode == PaneViewMode::Columns {
        let column = state
            .miller_columns
            .iter_mut()
            .find(|column| &column.path == path)?;
        Some((
            &mut column.base_listing,
            &mut column.listing,
            &mut column.error,
        ))
    } else {
        let tab = &mut state.tabs[state.active_tab];
        (&tab.path == path).then_some((&mut tab.base_listing, &mut tab.listing, &mut state.error))
    }
}

impl AppModel {
    pub(super) fn sync_directory_watches(&mut self, sender: &ComponentSender<Self>) {
        let mut targets: [BTreeSet<VPath>; 2] = Default::default();
        for pane in [PaneId::Left, PaneId::Right] {
            let state = self.pane(pane);
            if self.dual_pane || self.active_pane == pane {
                if state.view_mode == PaneViewMode::Columns && !state.miller_columns.is_empty() {
                    targets[pane.index()].extend(
                        state
                            .miller_columns
                            .iter()
                            .map(|column| column.path.clone()),
                    );
                } else {
                    targets[pane.index()].insert(state.active().path.clone());
                }
            }
            if let Some((_, previous, cancel)) = &self.live_updates.inflight[pane.index()]
                && (*previous != stamp(state)
                    || targets[pane.index()] != self.live_updates.targets[pane.index()])
            {
                cancel.cancel();
            }
            // Reopening a cached/hidden view must cover changes made while unwatched.
            for path in targets[pane.index()].difference(&self.live_updates.targets[pane.index()]) {
                if !self.pane(pane).loading && directory_snapshot(self.pane(pane), path).0.is_some()
                {
                    self.live_updates.pending[pane.index()].insert(
                        path.clone(),
                        Pending {
                            rescan: true,
                            ..Pending::default()
                        },
                    );
                }
            }
            self.live_updates.pending[pane.index()]
                .retain(|path, _| targets[pane.index()].contains(path));
        }
        let all = targets
            .iter()
            .flat_map(|paths| paths.iter().cloned())
            .collect::<BTreeSet<_>>();
        self.live_updates
            .watches
            .retain(|path, _| all.contains(path));
        for path in all {
            if !self.live_updates.watches.contains_key(&path) {
                self.live_updates.serial = self.live_updates.serial.wrapping_add(1);
                self.live_updates.watches.insert(
                    path.clone(),
                    Watch::new(path, self.live_updates.serial, sender.input_sender()),
                );
            }
        }
        self.live_updates.targets = targets;
    }

    pub(super) fn on_filesystem_changed(
        &mut self,
        path: VPath,
        watch_id: u64,
        batch: WatchBatch,
        sender: &ComponentSender<Self>,
    ) {
        if self
            .live_updates
            .watches
            .get(&path)
            .is_none_or(|watch| watch.id != watch_id)
        {
            return;
        }
        if batch.rescan_required && self.live_updates.watches[&path].monitor.is_some() {
            // Reattach after a watched directory is replaced, removed, or remounted.
            // Polling already covers unmonitored folders; do not retry unsupported
            // monitor setup on the GTK thread on every polling tick.
            self.live_updates.watches.remove(&path);
            self.live_updates.watches.insert(
                path.clone(),
                Watch::new(path.clone(), watch_id, sender.input_sender()),
            );
        }
        // A notification names what changed. A periodic check does not, and its
        // worker compares the previewed item instead.
        let polled = self.live_updates.watches[&path].monitor.is_none();
        if let Some(preview) = &self.preview_state.path
            && !polled
            && (preview == &path
                || (batch.rescan_required && preview.parent().as_ref() == Some(&path))
                || batch.changes.iter().any(|change| &change.path == preview))
        {
            self.live_updates.preview_dirty = Some(preview.clone());
            self.preview_state.cancel();
            self.preview_state.generation = self.preview_state.generation.wrapping_add(1);
        }
        for pane in [PaneId::Left, PaneId::Right] {
            if self.live_updates.targets[pane.index()].contains(&path) {
                self.live_updates.pending[pane.index()]
                    .entry(path.clone())
                    .or_default()
                    .merge(batch.clone());
            }
        }
    }

    pub(super) fn flush_filesystem_changes(&mut self, sender: &ComponentSender<Self>) {
        for pane in [PaneId::Left, PaneId::Right] {
            let index = pane.index();
            let state = self.pane(pane);
            if self.live_updates.inflight[index].is_some()
                || state.loading
                || state.filtering
                || self.live_updates.pending[index].is_empty()
            {
                continue;
            }
            let version = stamp(state);
            // A folder whose last listing is still blocked in the kernel waits
            // until that I/O returns, keeping its changes; the others refresh now.
            let (blocked, ready): (BTreeMap<_, _>, BTreeMap<_, _>) =
                std::mem::take(&mut self.live_updates.pending[index])
                    .into_iter()
                    .partition(|(path, _)| dualpane_index::listing_blocked(path));
            self.live_updates.pending[index] = blocked;
            if ready.is_empty() {
                continue;
            }
            let batches = ready
                .into_iter()
                .map(|(path, pending)| (path, pending.batch()))
                .collect::<BTreeMap<_, _>>();
            let refreshes = batches
                .iter()
                .map(|(path, batch)| self.directory_refresh(pane, path, batch))
                .collect::<Vec<_>>();
            let preview = self.preview_to_check(pane, &refreshes);
            let vfs = self.vfs.clone();
            let cancel = CancelToken::new();
            let worker_cancel = cancel.clone();
            self.live_updates.serial = self.live_updates.serial.wrapping_add(1);
            let id = self.live_updates.serial;
            let input = sender.input_sender().clone();
            let retry = batches.clone();
            let worker = thread::Builder::new()
                .name("commander-live-update".to_owned())
                .spawn(move || {
                    let directories = refreshes
                        .into_iter()
                        .map(|refresh| {
                            let result = refresh.run(&vfs, &worker_cancel);
                            (refresh.path, result)
                        })
                        .collect::<Vec<_>>();
                    let preview = preview.and_then(|(path, known)| {
                        check_preview(vfs.as_ref(), path, known, &directories)
                    });
                    let _ = input.send(AppMsg::FilesystemUpdated(LiveResult {
                        pane,
                        id,
                        stamp: version,
                        batches,
                        directories,
                        preview,
                    }));
                });
            match worker {
                Ok(worker) => {
                    self.live_updates.inflight[index] = Some((id, version, cancel));
                    self.pane_mut(pane).reap_workers();
                    self.pane_mut(pane).workers.push(worker);
                }
                Err(error) => {
                    for (path, batch) in retry {
                        self.live_updates.pending[index]
                            .entry(path)
                            .or_default()
                            .merge(batch);
                    }
                    self.pane_mut(pane).error =
                        Some(tr!("Could not update folder: {error}", error));
                }
            }
        }
    }

    fn directory_refresh(&self, pane: PaneId, path: &VPath, batch: &WatchBatch) -> Refresh {
        let state = self.pane(pane);
        let (base, visible) = directory_snapshot(state, path);
        let root = state.view_mode != PaneViewMode::Columns;
        Refresh {
            path: path.clone(),
            batch: batch.clone(),
            base,
            visible,
            sort: state.sort,
            query: if path == state.current_directory() {
                state.filter_query.clone()
            } else {
                String::new()
            },
            hidden: state.show_hidden,
            details: root,
            expanded: if root && state.uses_tree_rows() {
                state.tree_expansion.expanded().cloned().collect()
            } else {
                Vec::new()
            },
        }
    }

    /// The loaded preview of an item in one of these folders, with the metadata
    /// it was loaded from.
    fn preview_to_check(
        &self,
        pane: PaneId,
        refreshes: &[Refresh],
    ) -> Option<(VPath, Option<Option<Metadata>>)> {
        let path = self.preview_state.path.as_ref()?;
        if pane != self.active_pane || self.preview_state.loading {
            return None;
        }
        let parent = path.parent();
        refreshes
            .iter()
            .filter(|refresh| refresh.batch.rescan_required)
            .any(|refresh| {
                path == &refresh.path
                    || parent.as_ref().is_some_and(|parent| {
                        parent == &refresh.path || refresh.expanded.contains(parent)
                    })
            })
            .then(|| {
                let known = match &self.preview_state.content {
                    Some(preview) => Some(Some(preview.metadata.clone())),
                    None => self
                        .live_updates
                        .preview_seen
                        .as_ref()
                        .filter(|(seen, _)| seen == path)
                        .map(|(_, metadata)| metadata.clone()),
                };
                (path.clone(), known)
            })
    }

    pub(super) fn on_filesystem_updated(
        &mut self,
        result: LiveResult,
        sender: &ComponentSender<Self>,
    ) {
        let pane = result.pane;
        let index = pane.index();
        if self.live_updates.inflight[index]
            .as_ref()
            .is_none_or(|(id, _, _)| *id != result.id)
        {
            return;
        }
        let (_, _, cancel) = self.live_updates.inflight[index].take().unwrap();
        if cancel.is_cancelled() || stamp(self.pane(pane)) != result.stamp {
            // Rebase on the current view after navigation, filtering, or a manual refresh.
            for (path, batch) in result.batches {
                if self.live_updates.targets[index].contains(&path) {
                    self.live_updates.pending[index]
                        .entry(path)
                        .or_default()
                        .merge(batch);
                }
            }
            return;
        }
        let failed = if result
            .directories
            .iter()
            .all(|(path, update)| keeps_rows(self.pane(pane), path, update))
        {
            self.apply_details(pane, result.directories, &result.batches, sender);
            None
        } else {
            self.apply_rows(pane, result.directories, sender)
        };
        match failed {
            // The folder vanished with its mount: remount and reopen it.
            Some(path) if &path == self.pane(pane).current_directory() => {
                self.reconnect_remote(pane, &path, sender);
            }
            Some(_) => {}
            None => self.remote_reconnected[index] = None,
        }
        if pane == self.active_pane {
            let current = self.preview_state.path.as_ref();
            let dirty = self.live_updates.preview_dirty.take();
            let mut reload = dirty.is_some() && dirty.as_ref() == current;
            if let Some(check) = result.preview
                && Some(&check.path) == current
                && !self.preview_state.loading
            {
                reload |= check.changed;
                self.live_updates.preview_seen = Some((check.path, check.metadata));
            }
            // A preview that failed is tried again once its file changes.
            let failed = self.preview_state.error.is_some()
                && self.preview_state.path
                    == self.pane(pane).preview_item().map(|(path, _, _)| path);
            if reload {
                self.preview_state.clear();
            }
            if reload || !failed {
                self.start_preview(sender);
            }
        }
    }

    /// Applies refreshed folders whose rows stay as they are. The cursor,
    /// selection, scroll position and running work all remain valid.
    fn apply_details(
        &mut self,
        pane: PaneId,
        directories: Vec<(VPath, Result<UpdatedDirectory, IndexError>)>,
        batches: &BTreeMap<VPath, WatchBatch>,
        sender: &ComponentSender<Self>,
    ) {
        let state = self.pane_mut(pane);
        let mut changed = Vec::new();
        let mut children = Vec::new();
        for (path, update) in directories {
            let Some((base, visible, notice)) = directory_slot(state, &path) else {
                continue;
            };
            let stalled = IndexError::ListingTimeout { path: path.clone() }.to_string();
            let update = match update {
                Ok(update) => update,
                Err(_) => {
                    // The server may answer again, and the notice explains the
                    // stale view until then.
                    *notice = Some(stalled);
                    continue;
                }
            };
            if notice.as_ref() == Some(&stalled) {
                *notice = None;
            }
            children = update.children;
            if update.change == Change::None {
                continue;
            }
            let notified = !batches[&path].rescan_required;
            let mut resize = notified;
            *base = Some(update.base);
            if let Some(shown) = visible {
                let keys: Vec<_> = update
                    .visible
                    .changed_since(shown)
                    .map(|entry| SelectionKey::for_entry(shown.parent(), entry))
                    .collect();
                // Rows may have received their details while the worker ran.
                *shown = update.visible.with_missing_metadata_from(shown);
                resize |= keys.iter().any(|key| state.selection.contains(key));
            }
            if resize {
                state.selection_size_stamp = None;
            }
            changed.push(path);
        }
        if state.view_mode == PaneViewMode::Columns
            && let Some(root) = state.miller_columns.first()
        {
            let (base, visible) = (root.base_listing.clone(), root.listing.clone());
            state.active_mut().base_listing = base;
            state.active_mut().listing = visible;
        }
        if !changed.is_empty() {
            state.metadata_revision = state.metadata_revision.wrapping_add(1);
        }
        if !children.is_empty() {
            let position = ViewPosition::of(state);
            if refresh_children(state, children) {
                position.restore(state, None);
                state.clamp_cursor_and_prune_selection();
                state.selection_size_stamp = None;
                state.scroll_restore_epoch = state.scroll_restore_epoch.wrapping_add(1);
                state.scroll_hold = true;
            }
        }
        for path in &changed {
            self.invalidate_inline_folder_sizes(Some(path));
        }
        if !changed.is_empty() {
            self.schedule_inline_folder_sizes(pane, sender);
        }
    }

    /// Applies refreshed folders of which at least one has different rows, and
    /// returns a folder that could not be read.
    fn apply_rows(
        &mut self,
        pane: PaneId,
        directories: Vec<(VPath, Result<UpdatedDirectory, IndexError>)>,
        sender: &ComponentSender<Self>,
    ) -> Option<VPath> {
        let state = self.pane_mut(pane);
        let position = ViewPosition::of(state);
        let mut positions = HashMap::new();
        state.cancel_work();
        state.thumbnail_cancel = CancelToken::new();
        state.generation = state.generation.wrapping_add(1);
        state.filter_generation = state.filter_generation.wrapping_add(1);
        state.miller_generation = state.miller_generation.wrapping_add(1);
        let mut updated_paths = HashSet::new();
        let mut failed = None;
        for (path, update) in directories {
            updated_paths.insert(path.clone());
            // A stalled folder keeps its last rows and selection: the server may
            // answer again, and the timeout notice explains the stale view.
            let stalled = matches!(&update, Err(IndexError::ListingTimeout { .. }));
            if update.is_err() && !stalled {
                failed = Some(path.clone());
            }
            if state.view_mode == PaneViewMode::Columns {
                if let Some(column) = state
                    .miller_columns
                    .iter_mut()
                    .find(|column| column.path == path)
                {
                    match update {
                        Ok(update) => {
                            column.selected_row = retained_cursor(
                                column.listing.as_deref(),
                                column.selected_row,
                                &update,
                            );
                            column.error = None;
                            column.base_listing = Some(update.base);
                            column.listing = Some(update.visible);
                        }
                        Err(error) if stalled => column.error = Some(error.to_string()),
                        Err(error) => {
                            column.error = Some(error.to_string());
                            column.base_listing = None;
                            column.listing = None;
                            column.selected_row = None;
                        }
                    }
                }
            } else if state.active().path == path {
                match update {
                    Ok(update) => {
                        if !state.tree_expansion.is_empty() {
                            let folders = update
                                .base
                                .rows()
                                .filter(|entry| entry.kind().is_directory())
                                .map(|entry| path.join_name(entry.name()))
                                .collect();
                            if state.tree_expansion.retain_children(&path, &folders) {
                                state.tree_revision = state.tree_revision.wrapping_add(1);
                            }
                            refresh_children(state, update.children);
                        }
                        // Expanded children are not in `rows`; those selections
                        // are checked against the displayed rows below.
                        if !state.uses_tree_rows() {
                            retain_selection(&mut state.selection, &update.rows, update.change);
                        }
                        positions = update.rows;
                        state.active_mut().base_listing = Some(update.base);
                        state.active_mut().listing = Some(update.visible);
                        state.error = None;
                        state.listing_error = None;
                    }
                    Err(error) if stalled && state.active().listing.is_some() => {
                        state.error = Some(error.to_string())
                    }
                    Err(error) => {
                        state.listing_error = Some(error.to_string());
                        state.active_mut().base_listing = None;
                        state.active_mut().listing = None;
                        state.selection.clear();
                        state.cursor_row = 0;
                    }
                }
            }
        }
        if state.view_mode == PaneViewMode::Columns {
            for index in 1..state.miller_columns.len() {
                let parent = &state.miller_columns[index - 1];
                let child = &state.miller_columns[index];
                if updated_paths.contains(&parent.path)
                    && !parent.base_listing.as_ref().is_some_and(|listing| {
                        listing.rows().any(|entry| {
                            entry.kind() == EntryKind::Directory
                                && child.path.file_name() == Some(entry.name())
                        })
                    })
                {
                    state.miller_columns.truncate(index);
                    break;
                }
            }
            state.retain_miller_selection();
            state.reconcile_miller_focus();
            if let Some(root) = state.miller_columns.first() {
                let base = root.base_listing.clone();
                let visible = root.listing.clone();
                state.listing_error = root.error.clone().filter(|_| visible.is_none());
                state.active_mut().base_listing = base;
                state.active_mut().listing = visible;
            }
            state.miller_revision = state.miller_revision.wrapping_add(1);
        }
        position.restore(state, Some(&positions));
        if state.view_mode != PaneViewMode::Columns {
            state.clamp_cursor_and_prune_selection();
        }
        state.revision = state.revision.wrapping_add(1);
        state.selection_revision = state.selection_revision.wrapping_add(1);
        state.scroll_restore_epoch = state.scroll_restore_epoch.wrapping_add(1);
        state.scroll_hold = true;
        for updated in &updated_paths {
            self.invalidate_inline_folder_sizes(Some(updated));
        }
        self.schedule_inline_folder_sizes(pane, sender);
        failed
    }
}

/// Whether applying this update leaves every row of the view in place. A stalled
/// folder keeps its last rows and selection.
fn keeps_rows(
    state: &PaneState,
    path: &VPath,
    update: &Result<UpdatedDirectory, IndexError>,
) -> bool {
    match update {
        Ok(update) => update.change != Change::Rows,
        Err(IndexError::ListingTimeout { .. }) => directory_snapshot(state, path).1.is_some(),
        Err(_) => false,
    }
}

fn retained_cursor(
    old: Option<&Listing>,
    row: Option<u32>,
    update: &UpdatedDirectory,
) -> Option<u32> {
    if update.visible.is_empty() {
        return None;
    }
    if update.change != Change::Rows {
        return row;
    }
    row.and_then(|row| old?.row(row as usize))
        .and_then(|entry| {
            update
                .rows
                .get(&SelectionKey::for_entry(update.visible.parent(), entry))
                .copied()
        })
        .or_else(|| {
            Some(
                row.unwrap_or(0)
                    .min(update.visible.len().saturating_sub(1) as u32),
            )
        })
}

fn retain_selection(selection: &mut Selection, rows: &HashMap<SelectionKey, u32>, change: Change) {
    if change == Change::Rows && !selection.is_empty() {
        let retained = selection
            .iter()
            .filter(|key| rows.contains_key(*key))
            .cloned()
            .collect();
        selection.retain_available(&retained);
    }
}

/// Applies fresh children of folders expanded in place. Returns whether the
/// displayed rows or their details changed.
fn refresh_children(state: &mut PaneState, children: ExpandedChildren) -> bool {
    let mut changed = false;
    for (path, nodes) in children {
        changed |= match nodes {
            Some(nodes) => state.tree_expansion.refresh(&path, nodes),
            None => state.tree_expansion.collapse(&path),
        };
    }
    if changed {
        state.tree_revision = state.tree_revision.wrapping_add(1);
    }
    changed
}

/// The files under the cursor and at the start of a keyboard range, which stay
/// with those files when rows move.
struct ViewPosition {
    cursor: Option<SelectionKey>,
    anchor: Option<SelectionKey>,
}

impl ViewPosition {
    fn of(state: &PaneState) -> Self {
        let key = |row: u32| {
            if state.view_mode == PaneViewMode::Columns {
                let column = &state.miller_columns[state.active_miller_column()?];
                let entry = column.listing.as_ref()?.row(row as usize)?;
                Some(SelectionKey::for_entry(&column.path, entry))
            } else {
                state.display_row_info(row).map(|row| row.key)
            }
        };
        Self {
            cursor: key(state.cursor_row),
            anchor: state.range_anchor.and_then(key),
        }
    }

    /// `rows` are the known positions of a changed folder without expanded ones.
    fn restore(&self, state: &mut PaneState, rows: Option<&HashMap<SelectionKey, u32>>) {
        if state.view_mode == PaneViewMode::Columns {
            // Each column keeps its own cursor.
            state.range_anchor = self.anchor.as_ref().and_then(|key| {
                let column = &state.miller_columns[state.active_miller_column()?];
                let row = column
                    .listing
                    .as_ref()?
                    .rows()
                    .position(|entry| SelectionKey::for_entry(&column.path, entry) == *key)?;
                u32::try_from(row).ok()
            });
            return;
        }
        let find = |key: &SelectionKey| match rows {
            Some(rows) if !rows.is_empty() && !state.uses_tree_rows() => rows.get(key).copied(),
            _ => state.find_display_row_by_key(key),
        };
        let cursor = self.cursor.as_ref().and_then(find);
        let anchor = self.anchor.as_ref().and_then(find);
        state.cursor_row = cursor.unwrap_or(state.cursor_row);
        state.range_anchor = anchor;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use relm4::{Component, ComponentController};

    #[test]
    fn event_bursts_are_deduplicated_and_overflow_requests_one_rescan() {
        let mut pending = Pending::default();
        for _ in 0..10_000 {
            pending.add(VPath::from("/tmp/same"));
        }
        assert_eq!(pending.paths.len(), 1);
        for index in 0..MAX_CHANGES + 100 {
            pending.add(VPath::from(format!("/tmp/file-{index}").as_str()));
        }
        assert!(pending.rescan);
        assert!(pending.paths.is_empty());
        pending.merge(
            Pending {
                paths: BTreeSet::from([VPath::from("/tmp/new")]),
                rescan: false,
            }
            .batch(),
        );
        assert!(pending.batch().rescan_required);
    }

    #[test]
    fn generation_changes_restart_only_pending_thumbnails_in_that_pane() {
        let path = VPath::from("/tmp/image.png");
        let mut thumbnails = ThumbnailUiState::new();
        for pane in 0..2 {
            thumbnails
                .waiting
                .entry(path.clone())
                .or_default()
                .push(ThumbnailTarget {
                    widget_id: pane,
                    key: GridThumbnailKey {
                        pane,
                        generation: 1,
                        path: path.clone(),
                    },
                    stack: glib::WeakRef::new(),
                    picture: glib::WeakRef::new(),
                });
        }
        assert_eq!(
            thumbnails.begin_generation(PaneId::Left, 2),
            HashSet::from([path.clone()])
        );
        assert_eq!(thumbnails.waiting[&path].len(), 1);
        assert_eq!(thumbnails.waiting[&path][0].key.pane, 1);
        assert!(thumbnails.begin_generation(PaneId::Left, 2).is_empty());
    }

    fn thumbnail_rebinding_touches_only_affected_materialized_rows() {
        let fixture = tempfile::tempdir().unwrap();
        for name in ["a.png", "b.png", "c.png"] {
            std::fs::write(fixture.path().join(name), "fixture").unwrap();
        }
        let parent = VPath::from(fixture.path());
        let listing = ListingTask::spawn(
            Arc::new(LocalFs),
            ListingRequest {
                path: parent.clone(),
                sort: SortSpec::default(),
            },
        )
        .unwrap()
        .wait_complete()
        .unwrap()
        .0;
        let model = ListingListModel::new();
        model.set_listing(Some(listing));
        let first = model.item(0).unwrap();
        let second = model.item(1).unwrap();
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let received = notifications.clone();
        model.connect_items_changed(move |_, position, removed, added| {
            received.borrow_mut().push((position, removed, added));
        });
        model.refresh_paths(&HashSet::from([
            parent.join_name("a.png".as_ref()),
            parent.join_name("c.png".as_ref()),
        ]));
        assert_eq!(*notifications.borrow(), [(0, 1, 1)]);
        assert_ne!(first, model.item(0).unwrap());
        assert_eq!(second, model.item(1).unwrap());
        assert_eq!(model.n_items(), 3);
    }

    #[track_caller]
    fn wait_until(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !ready() {
            assert!(
                Instant::now() < deadline,
                "timed out at {}",
                std::panic::Location::caller()
            );
            let context = glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn has_file(app: &relm4::Controller<AppModel>, pane: PaneId, name: &str) -> bool {
        app.model()
            .selection_listing(pane)
            .is_some_and(|listing| listing.rows().any(|entry| entry.name() == name))
    }

    fn text_is(app: &relm4::Controller<AppModel>, expected: &str) -> bool {
        app.model().preview_state.content.as_ref().is_some_and(|preview| {
            matches!(&preview.payload, PreviewPayload::Text { content, .. } if content == expected)
        })
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_stalled_live_updates_keep_rows_and_selection() {
        use crate::app::ux_tests::{launch, wait};
        let fixture = tempfile::tempdir().unwrap();
        std::fs::write(fixture.path().join("kept.txt"), "kept").unwrap();
        let app = launch(fixture.path());
        wait(|| {
            has_file(&app, PaneId::Left, "kept.txt") && !app.model().pane(PaneId::Left).loading
        });
        app.emit(AppMsg::ExecuteCommand(CommandId::SelectAll));
        wait(|| app.model().pane(PaneId::Left).selection.len() == 1);
        let path = VPath::from(fixture.path());
        let result = {
            let model = &mut app.state().get_mut().model;
            let version = stamp(model.pane(PaneId::Left));
            model.live_updates.serial = model.live_updates.serial.wrapping_add(1);
            let id = model.live_updates.serial;
            model.live_updates.inflight[0] = Some((id, version, CancelToken::new()));
            LiveResult {
                pane: PaneId::Left,
                id,
                stamp: version,
                batches: BTreeMap::new(),
                directories: vec![(
                    path.clone(),
                    Err(IndexError::ListingTimeout { path: path.clone() }),
                )],
                preview: None,
            }
        };
        app.emit(AppMsg::FilesystemUpdated(result));
        let stalled = |app: &relm4::Controller<AppModel>| {
            let model = app.model();
            let pane = model.pane(PaneId::Left);
            pane.error
                .iter()
                .chain(
                    pane.miller_columns
                        .iter()
                        .filter_map(|column| column.error.as_ref()),
                )
                .any(|error| error.contains("stopped responding"))
        };
        wait(|| stalled(&app));
        assert!(
            has_file(&app, PaneId::Left, "kept.txt"),
            "a stalled folder keeps its rows"
        );
        assert_eq!(app.model().pane(PaneId::Left).selection.len(), 1);
        // The next successful refresh clears the notice.
        std::fs::write(fixture.path().join("after.txt"), "after").unwrap();
        wait(|| has_file(&app, PaneId::Left, "after.txt") && !stalled(&app));
        app.widget().close();
    }

    /// Lists a folder without notifications again, as its timer does.
    fn poll_once(app: &relm4::Controller<AppModel>, path: &VPath) {
        let (serial, watch_id) = {
            let model = &mut app.state().get_mut().model;
            let id = model.live_updates.watches[path].id;
            if model.live_updates.watches[path].monitor.is_some() {
                let polling = Watch::poll(path.clone(), id, app.sender());
                model.live_updates.watches.insert(path.clone(), polling);
            }
            (model.live_updates.serial, id)
        };
        let batch = Pending {
            rescan: true,
            ..Pending::default()
        }
        .batch();
        app.emit(AppMsg::FilesystemChanged {
            path: path.clone(),
            watch_id,
            batch,
        });
        wait_until(|| {
            let updates = &app.model().live_updates;
            updates.serial != serial
                && updates.inflight.iter().all(Option::is_none)
                && updates.pending.iter().all(BTreeMap::is_empty)
        });
    }

    /// Everything a refresh of an unchanged folder must leave alone.
    fn view_state(app: &relm4::Controller<AppModel>) -> String {
        let model = app.model();
        let pane = model.pane(PaneId::Left);
        let hydrated = pane.active().listing.as_ref().map_or(0, |listing| {
            (0..listing.source_len() as u32)
                .filter(|&index| listing.metadata(index).is_some())
                .count()
        });
        format!(
            "{:?}",
            (
                [
                    pane.generation,
                    pane.revision,
                    pane.selection_revision,
                    pane.tree_revision,
                    pane.miller_revision,
                    pane.scroll_restore_epoch,
                    pane.selection_size.generation,
                    model.preview_state.generation,
                ],
                pane.tree_expansion.expanded().collect::<Vec<_>>(),
                pane.display_row_info(pane.cursor_row).map(|row| row.name),
                pane.range_anchor,
                pane.selection.len(),
                hydrated,
                model.preview_state.content.is_some(),
            )
        )
    }

    fn cursor_name(app: &relm4::Controller<AppModel>) -> OsString {
        let model = app.model();
        let pane = model.pane(PaneId::Left);
        pane.display_row_info(pane.cursor_row).unwrap().name
    }

    fn settle(app: &relm4::Controller<AppModel>) {
        // Longer than the 40 ms after which a saved scroll position returns.
        let until = Instant::now() + Duration::from_millis(400);
        wait_until(|| Instant::now() > until && !app.model().pane(PaneId::Left).metadata_inflight);
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_polling_keeps_the_view_until_files_change() {
        use crate::app::ux_tests::{descendant, launch};
        let fixture = tempfile::tempdir().unwrap();
        let root = VPath::from(fixture.path());
        let file = |name: &str| fixture.path().join(name);
        std::fs::create_dir_all(file("dir/sub")).unwrap();
        std::fs::write(file("dir/child.txt"), "child").unwrap();
        std::fs::write(file("dir/sub/leaf.txt"), "leaf").unwrap();
        for index in 0..600 {
            std::fs::write(file(&format!("f{index:03}.txt")), "x".repeat(index + 1)).unwrap();
        }
        let app = launch(fixture.path());
        app.emit(AppMsg::SetViewMode(PaneViewMode::List));
        for folder in ["dir", "dir/sub"] {
            let path = VPath::from(file(folder));
            app.emit(AppMsg::ToggleExpandFolder(PaneId::Left, path.clone()));
            wait_until(|| {
                app.model()
                    .pane(PaneId::Left)
                    .tree_expansion
                    .is_expanded(&path)
            });
        }
        // Rows: dir, sub, leaf.txt, child.txt, f000.txt, ...
        app.emit(AppMsg::MoveCursorTo(CursorTarget::First, false));
        app.emit(AppMsg::MoveCursor(6, false));
        app.emit(AppMsg::MoveCursor(3, true));
        app.emit(AppMsg::TogglePreview);
        wait_until(|| app.model().preview_state.content.is_some());
        settle(&app);
        assert_eq!(cursor_name(&app), "f005.txt");
        let view = descendant::<gtk::ColumnView>(app.widget()).unwrap();
        let scroll = view.vadjustment().unwrap();
        wait_until(|| scroll.upper() > 2_000.0);
        scroll.set_value(700.0);
        wait_until(|| app.model().pane(PaneId::Left).scroll_y == 700);
        settle(&app);
        // The first check may add details for rows the view had not asked for.
        poll_once(&app, &root);
        settle(&app);

        let before = view_state(&app);
        let listing = || {
            app.model()
                .pane(PaneId::Left)
                .active()
                .listing
                .clone()
                .unwrap()
        };
        let shown = listing();
        for _ in 0..3 {
            poll_once(&app, &root);
            settle(&app);
            assert_eq!(view_state(&app), before, "an unchanged folder");
            assert!((scroll.value() - 700.0).abs() < 1.0, "{}", scroll.value());
        }
        assert!(Arc::ptr_eq(&shown, &listing()));

        // A size that changes elsewhere updates its row and nothing else.
        let size = |name: &str| {
            let listing = listing();
            let index = (0..listing.source_len() as u32)
                .find(|&index| listing.entry(index).unwrap().name() == name)
                .unwrap();
            listing.metadata(index).map(|metadata| metadata.size)
        };
        std::fs::write(file("f010.txt"), "y".repeat(5_000)).unwrap();
        poll_once(&app, &root);
        settle(&app);
        assert_eq!(size("f010.txt"), Some(5_000));
        assert_eq!(view_state(&app), before);

        // The same for a file inside an expanded folder, which only its tree shows.
        std::fs::write(file("dir/child.txt"), "a longer child").unwrap();
        poll_once(&app, &root);
        settle(&app);
        let child = |app: &relm4::Controller<AppModel>| {
            let mut nodes = Vec::new();
            app.model()
                .pane(PaneId::Left)
                .tree_expansion
                .collect_descendants(&VPath::from(file("dir")), &mut nodes);
            nodes
                .into_iter()
                .map(|node| (node.name, node.metadata.unwrap().size))
                .collect::<Vec<_>>()
        };
        assert_eq!(child(&app)[2], ("child.txt".into(), 14));
        assert_eq!(cursor_name(&app), "f005.txt");
        assert!((scroll.value() - 700.0).abs() < 1.0, "{}", scroll.value());

        // The previewed file reloads only once it changed itself.
        std::fs::write(file("f005.txt"), "polled preview").unwrap();
        poll_once(&app, &root);
        wait_until(|| text_is(&app, "polled preview"));
        settle(&app);
        assert!((scroll.value() - 700.0).abs() < 1.0, "{}", scroll.value());

        // One that cannot be shown is not read again and again.
        std::fs::write(file("broken.png"), "not an image").unwrap();
        poll_once(&app, &root);
        settle(&app);
        let clicked = app.model().focused_path(PaneId::Left).unwrap();
        let broken = VPath::from(file("broken.png"));
        app.emit(AppMsg::ContextTarget(
            PaneId::Left,
            Some((broken, EntryKind::File)),
        ));
        wait_until(|| app.model().preview_state.error.is_some());
        poll_once(&app, &root);
        settle(&app);
        wait_until(|| app.model().preview_state.error.is_some());
        let generation = app.model().preview_state.generation;
        for _ in 0..2 {
            poll_once(&app, &root);
            settle(&app);
        }
        assert_eq!(app.model().preview_state.generation, generation);
        std::fs::write(file("broken.png"), "still not an image").unwrap();
        poll_once(&app, &root);
        settle(&app);
        assert_ne!(app.model().preview_state.generation, generation);

        // Back to the range from above.
        std::fs::remove_file(file("broken.png")).unwrap();
        poll_once(&app, &root);
        assert_eq!(clicked, VPath::from(file("f005.txt")));
        app.emit(AppMsg::MoveCursorTo(CursorTarget::First, false));
        app.emit(AppMsg::MoveCursor(6, false));
        app.emit(AppMsg::MoveCursor(3, true));
        wait_until(|| cursor_name(&app) == "f005.txt");
        settle(&app);
        scroll.set_value(700.0);
        settle(&app);

        // New files move rows; the cursor, range and open folders stay with theirs.
        std::fs::write(file("aaa.txt"), "new").unwrap();
        std::fs::write(file("dir/added.txt"), "new").unwrap();
        poll_once(&app, &root);
        settle(&app);
        assert!(has_file(&app, PaneId::Left, "aaa.txt"));
        assert_eq!(child(&app).len(), 4);
        assert_eq!(cursor_name(&app), "f005.txt");
        assert_eq!(app.model().pane(PaneId::Left).selection.len(), 4);
        assert!((scroll.value() - 700.0).abs() < 1.0, "{}", scroll.value());
        app.emit(AppMsg::MoveCursor(1, true));
        wait_until(|| cursor_name(&app) == "f006.txt");
        assert_eq!(
            app.model().pane(PaneId::Left).selection.len(),
            5,
            "the range continues from where it started"
        );

        // Someone reading the top is not taken to a cursor further down.
        app.emit(AppMsg::MoveCursorTo(CursorTarget::Last, false));
        wait_until(|| cursor_name(&app) == "f599.txt" && scroll.value() > 1_000.0);
        settle(&app);
        scroll.set_value(0.0);
        settle(&app);
        std::fs::write(file("bbb.txt"), "new").unwrap();
        poll_once(&app, &root);
        settle(&app);
        assert!(has_file(&app, PaneId::Left, "bbb.txt"));
        assert_eq!(cursor_name(&app), "f599.txt");
        assert!(scroll.value() < 1.0, "{}", scroll.value());

        // Folders that vanish close, along with the ones inside them.
        std::fs::remove_dir_all(file("dir/sub")).unwrap();
        poll_once(&app, &root);
        assert_eq!(
            app.model()
                .pane(PaneId::Left)
                .tree_expansion
                .expanded()
                .count(),
            1
        );
        std::fs::remove_dir_all(file("dir")).unwrap();
        poll_once(&app, &root);
        assert!(app.model().pane(PaneId::Left).tree_expansion.is_empty());
        assert_eq!(cursor_name(&app), "f599.txt");

        // Columns stay as they are too, and size order covers the whole folder.
        app.emit(AppMsg::SetViewMode(PaneViewMode::Columns));
        app.emit(AppMsg::SortBy(
            PaneId::Left,
            SortKey::Size,
            SortDirection::Descending,
        ));
        let first = || {
            let model = app.model();
            let column = model.pane(PaneId::Left).miller_columns.first()?;
            Some(column.listing.as_ref()?.row(0)?.name().to_owned())
        };
        wait_until(|| first().is_some_and(|name| name == "f010.txt"));
        settle(&app);
        let before = view_state(&app);
        poll_once(&app, &root);
        settle(&app);
        assert_eq!(view_state(&app), before);
        std::fs::write(file("f300.txt"), "z".repeat(9_000)).unwrap();
        poll_once(&app, &root);
        assert_eq!(first().unwrap(), "f300.txt");
        app.emit(AppMsg::SetViewMode(PaneViewMode::List));
        app.emit(AppMsg::SortBy(
            PaneId::Left,
            SortKey::Size,
            SortDirection::Ascending,
        ));
        wait_until(|| {
            app.model()
                .selection_listing(PaneId::Left)
                .is_some_and(|listing| {
                    listing.is_complete()
                        && listing.row(0).unwrap().name() == "f000.txt"
                        && listing.row(listing.len() - 1).unwrap().name() == "f300.txt"
                })
        });
        app.widget().close();
    }

    #[test]
    #[ignore = "requires GTK and isolated XDG state; run alone with --ignored --test-threads=1"]
    fn gtk_live_updates_cover_views_previews_and_watch_lifetimes() {
        assert!(
            std::env::var_os("COMMANDER_ISOLATED_TEST").is_some(),
            "run with isolated XDG directories"
        );
        adw::init().unwrap();
        thumbnail_rebinding_touches_only_affected_materialized_rows();
        relm4::main_adw_application()
            .register(gio::Cancellable::NONE)
            .unwrap();
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("root");
        let elsewhere = fixture.path().join("elsewhere");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(root.join("anchor.txt"), "before").unwrap();
        std::fs::write(root.join("other.txt"), "other").unwrap();
        std::fs::write(elsewhere.join("elsewhere.txt"), "elsewhere").unwrap();
        let (session_worker, startup) = SessionWorker::start().unwrap();
        // Previews load only while shown, so the inspector stays open.
        let mut session = SessionState {
            dual_pane: true,
            sidebar_visible: false,
            preview_visible: true,
            ..SessionState::default()
        };
        session.left.view_mode = PaneViewMode::List;
        session.right.view_mode = PaneViewMode::Grid;
        let app = AppModel::builder()
            .launch(AppInit {
                options: AppOptions {
                    left: Some(VPath::from(root.as_path())),
                    right: Some(VPath::from(root.as_path())),
                    ..AppOptions::default()
                },
                session_worker,
                session: Some(session),
                keymap_overrides: startup.keymap_overrides,
                history: startup.history,
                history_warning: startup.history_warning,
                started: Instant::now(),
            })
            .detach();
        // Build real GTK models without showing a window or taking desktop focus.
        wait_until(|| {
            has_file(&app, PaneId::Left, "anchor.txt")
                && has_file(&app, PaneId::Right, "anchor.txt")
                && !app.model().pane(PaneId::Left).loading
                && !app.model().pane(PaneId::Right).loading
        });
        assert_eq!(
            app.model().live_updates.watches.len(),
            1,
            "share native watches between panes"
        );
        app.emit(AppMsg::ContextTarget(
            PaneId::Left,
            Some((VPath::from(root.join("anchor.txt")), EntryKind::File)),
        ));
        app.emit(AppMsg::NavigationScroll {
            pane: PaneId::Left,
            path: VPath::from(root.as_path()),
            x: false,
            value: 450,
        });
        wait_until(|| text_is(&app, "before"));
        std::fs::write(root.join("aaa.txt"), "new").unwrap();
        wait_until(|| {
            has_file(&app, PaneId::Left, "aaa.txt") && has_file(&app, PaneId::Right, "aaa.txt")
        });
        assert_eq!(
            app.model().focused_path(PaneId::Left),
            Some(VPath::from(root.join("anchor.txt")))
        );
        assert_eq!(app.model().pane(PaneId::Left).selection.len(), 1);
        assert_eq!(app.model().pane(PaneId::Left).scroll_y, 450);
        std::fs::write(root.join("anchor.txt"), "externally changed").unwrap();
        wait_until(|| text_is(&app, "externally changed"));
        std::fs::rename(root.join("anchor.txt"), root.join("renamed.txt")).unwrap();
        wait_until(|| {
            has_file(&app, PaneId::Left, "renamed.txt")
                && !has_file(&app, PaneId::Right, "anchor.txt")
        });
        assert_eq!(
            app.model().focused_path(PaneId::Left),
            Some(VPath::from(root.join("renamed.txt")))
        );
        assert_eq!(app.model().pane(PaneId::Left).selection.len(), 1);
        std::fs::remove_file(root.join("other.txt")).unwrap();
        wait_until(|| {
            !has_file(&app, PaneId::Left, "other.txt")
                && !has_file(&app, PaneId::Right, "other.txt")
        });

        app.emit(AppMsg::SetPaneFilter(PaneId::Left, "match".to_owned()));
        for index in 0..120 {
            std::fs::write(root.join(format!("match-{index:03}.txt")), "burst").unwrap();
        }
        std::fs::write(root.join("unrelated.txt"), "unrelated").unwrap();
        std::fs::write(root.join(".match-hidden"), "hidden").unwrap();
        wait_until(|| {
            has_file(&app, PaneId::Left, "match-119.txt")
                && !app.model().pane(PaneId::Left).filtering
        });
        assert!(!has_file(&app, PaneId::Left, "unrelated.txt"));
        assert!(!has_file(&app, PaneId::Left, ".match-hidden"));
        assert_eq!(
            app.model().selection_listing(PaneId::Left).unwrap().len(),
            120
        );

        app.emit(AppMsg::SetPaneFilter(PaneId::Left, String::new()));
        let child = root.join("Child");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("note.txt"), "child before").unwrap();
        wait_until(|| {
            has_file(&app, PaneId::Left, "Child") && !app.model().pane(PaneId::Left).filtering
        });
        app.emit(AppMsg::SetViewMode(PaneViewMode::Columns));
        wait_until(|| !app.model().pane(PaneId::Left).miller_columns.is_empty());
        let row = app.model().pane(PaneId::Left).miller_columns[0]
            .listing
            .as_ref()
            .unwrap()
            .rows()
            .position(|entry| entry.name() == "Child")
            .unwrap() as u32;
        app.emit(AppMsg::MillerOpen(PaneId::Left, 0, row));
        // The parent retains keyboard focus while the new column loads.
        wait_until(|| {
            app.model()
                .pane(PaneId::Left)
                .miller_columns
                .get(1)
                .and_then(|column| column.listing.as_ref())
                .is_some_and(|listing| listing.rows().any(|entry| entry.name() == "note.txt"))
        });
        assert_eq!(
            app.model().focused_path(PaneId::Left),
            Some(VPath::from(child.as_path()))
        );
        app.emit(AppMsg::ContextTarget(
            PaneId::Left,
            Some((VPath::from(child.join("note.txt")), EntryKind::File)),
        ));
        wait_until(|| text_is(&app, "child before"));
        assert_eq!(app.model().live_updates.watches.len(), 2);
        std::fs::write(child.join("note.txt"), "child after").unwrap();
        std::fs::write(root.join("sibling.txt"), "sibling").unwrap();
        wait_until(|| {
            text_is(&app, "child after")
                && app.model().pane(PaneId::Left).miller_columns[0]
                    .listing
                    .as_ref()
                    .unwrap()
                    .rows()
                    .any(|entry| entry.name() == "sibling.txt")
        });
        assert_eq!(app.model().pane(PaneId::Left).miller_columns.len(), 2);
        let old_watch = app.model().live_updates.watches[&VPath::from(child.as_path())].id;
        std::fs::remove_dir_all(&child).unwrap();
        wait_until(|| {
            app.model().pane(PaneId::Left).miller_columns.len() == 1
                && app.model().live_updates.watches.len() == 1
        });
        app.emit(AppMsg::FilesystemChanged {
            path: VPath::from(child.as_path()),
            watch_id: old_watch,
            batch: Pending {
                rescan: true,
                ..Pending::default()
            }
            .batch(),
        });

        app.emit(AppMsg::Navigate(
            PaneId::Left,
            VPath::from(elsewhere.as_path()),
        ));
        wait_until(|| {
            has_file(&app, PaneId::Left, "elsewhere.txt") && !app.model().pane(PaneId::Left).loading
        });
        app.emit(AppMsg::ToggleDualPane);
        wait_until(|| !app.model().dual_pane && app.model().live_updates.watches.len() == 1);
        std::fs::write(root.join("while-hidden.txt"), "hidden pane change").unwrap();
        app.emit(AppMsg::ToggleDualPane);
        wait_until(|| has_file(&app, PaneId::Right, "while-hidden.txt"));
        assert!(!has_file(&app, PaneId::Left, "while-hidden.txt"));
        assert_eq!(app.model().live_updates.watches.len(), 2);

        // Model an SFTP mount without native notifications. Polling must update
        // the listing without replacing its timer or retrying monitor setup.
        let path = VPath::from(elsewhere.as_path());
        let watch_id = app.model().live_updates.watches[&path].id;
        let polling = Watch::poll(path.clone(), watch_id, app.sender());
        let timer = polling.timer.clone();
        app.state()
            .get_mut()
            .model
            .live_updates
            .watches
            .insert(path.clone(), polling);
        std::fs::write(elsewhere.join("polled.txt"), "remote change").unwrap();
        wait_until(|| has_file(&app, PaneId::Left, "polled.txt"));
        assert!(Rc::ptr_eq(
            &timer,
            &app.model().live_updates.watches[&path].timer
        ));
        assert!(app.model().live_updates.watches[&path].monitor.is_none());

        let generation = app.model().pane(PaneId::Left).generation;
        app.state().get_mut().model.pane_mut(PaneId::Left).loading = true;
        app.emit(AppMsg::Listing {
            pane: PaneId::Left,
            generation,
            event: ListingEvent::Failed(IndexError::ListingTimeout { path }),
        });
        wait_until(|| {
            let model = app.model();
            let pane = model.pane(PaneId::Left);
            !pane.loading
                && pane
                    .error
                    .as_ref()
                    .is_some_and(|error| error.contains("Refresh"))
        });
        app.emit(AppMsg::Navigate(PaneId::Left, VPath::from(root.as_path())));
        wait_until(|| {
            let model = app.model();
            let pane = model.pane(PaneId::Left);
            !pane.loading
                && pane.active().path == VPath::from(root.as_path())
                && pane.error.is_none()
        });
        app.widget().close();
    }
}
