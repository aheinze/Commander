//! Engine job orchestration: transfers, retries, clipboard pastes, and undo history.

use super::*;
use crate::admin_fs::{self, Attributes};

/// A running engine job, before the window follows it.
struct StartedJob {
    pane: PaneId,
    kind: JobKind,
    handle: JobHandle,
    /// The files it works on as administrator, if the user approved that.
    elevated: Option<Arc<dyn Vfs>>,
}

impl AppModel {
    pub(super) fn start_operation(&mut self, command: CommandId, sender: &ComponentSender<Self>) {
        let pane = self.active_pane;
        self.start_operation_on_paths(
            command,
            pane,
            self.operation_sources(pane),
            self.pane(pane.other()).current_directory().clone(),
            sender,
        );
    }

    pub(super) fn start_operation_on_paths(
        &mut self,
        command: CommandId,
        source_pane: PaneId,
        sources: Vec<VPath>,
        destination: VPath,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy {
            self.pane_mut(source_pane).error =
                Some(tr("Wait for undo or redo to finish before changing files").to_owned());
            return;
        }
        if sources.is_empty() {
            self.pane_mut(source_pane).error =
                Some(tr("No item is available to operate on").to_owned());
            return;
        }
        if command == CommandId::Copy && self.is_archive_browse_path(&destination) {
            self.archive_copy(source_pane, sources, destination, sender);
            return;
        }
        if matches!(command, CommandId::Trash | CommandId::DeletePermanent)
            && sources
                .iter()
                .any(|source| self.is_archive_browse_path(source))
        {
            self.archive_remove(source_pane, sources, sender);
            return;
        }
        // GVfs paths look local, but our same-filesystem XDG trash cannot be
        // created at the shared GVfs mount root. Never silently turn Trash into
        // permanent deletion; keep the exact reviewed targets in the response.
        if command == CommandId::Trash
            && sources
                .iter()
                .any(|path| !gio::File::for_path(path.as_path()).is_native())
        {
            show_permanent_delete_dialog(source_pane, sources, true, sender.input_sender().clone());
            return;
        }
        if matches!(command, CommandId::Copy | CommandId::Move)
            && let Some(reason) = sources.iter().find_map(|source| {
                action_policy::transfer(
                    self.location_policy(source),
                    self.location_policy(&destination),
                    command == CommandId::Move,
                )
                .err()
            })
        {
            self.pane_mut(source_pane).error = Some(reason.into());
            return;
        }
        let confirmed_count = sources.len();
        let retry = match command {
            CommandId::Copy => OperationRetry::Copy {
                pane: source_pane,
                sources: sources.clone(),
                destination: destination.clone(),
            },
            CommandId::Move => OperationRetry::Move {
                pane: source_pane,
                sources: sources.clone(),
                destination: destination.clone(),
            },
            CommandId::Trash => OperationRetry::Trash {
                pane: source_pane,
                sources: sources.clone(),
            },
            CommandId::DeletePermanent => OperationRetry::Delete {
                pane: source_pane,
                sources: sources.clone(),
            },
            _ => return,
        };
        let history = match command {
            CommandId::Copy => Some(HistoryEntry::Copy {
                records: Vec::new(),
                trashed: Vec::new(),
            }),
            CommandId::Move => Some(HistoryEntry::Move {
                records: Vec::new(),
            }),
            _ => None,
        };
        let transfer = TransferOptions {
            conflict_policy: ConflictPolicy::Ask,
            verify: true,
            durable: true,
            parallel: self.parallel_transfers,
        };
        let (kind, handle) = match command {
            CommandId::Copy => (
                JobKind::Copy,
                self.operation_engine.spawn_copy(
                    sources,
                    destination,
                    ScanOptions::default(),
                    transfer,
                ),
            ),
            CommandId::Move => (
                JobKind::Move,
                self.operation_engine.spawn_move(
                    sources,
                    destination,
                    ScanOptions::default(),
                    transfer,
                ),
            ),
            CommandId::Trash => (JobKind::Trash, self.operation_engine.spawn_trash(sources)),
            CommandId::DeletePermanent => {
                if !sources.is_empty() && sources.iter().all(crate::features::trash::is_in_trash) {
                    let vfs = Arc::clone(&self.vfs);
                    let input = sender.input_sender().clone();
                    match thread::Builder::new()
                        .name("commander-trash-delete".to_owned())
                        .spawn(move || {
                            let result =
                                crate::features::trash::delete_from_trash(vfs.as_ref(), &sources)
                                    .map(|count| {
                                        tr_n!(
                                            count,
                                            "Deleted {count} item from Trash",
                                            "Deleted {count} items from Trash"
                                        )
                                    });
                            let _ = input.send(AppMsg::TrashActionFinished(result));
                        }) {
                        Ok(worker) => self.aux_workers.push(worker),
                        Err(error) => {
                            self.pane_mut(source_pane).error =
                                Some(tr!("Could not delete from Trash: {error}", error));
                        }
                    }
                    return;
                }
                (
                    JobKind::DeletePermanent,
                    self.operation_engine
                        .spawn_delete_permanently(sources, confirmed_count),
                )
            }
            _ => return,
        };
        self.monitor_operation(source_pane, kind, handle, history, retry, sender);
    }

    /// Starts a failed job again with its unfinished items.
    pub(super) fn retry_operation(
        &mut self,
        id: JobId,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        let Some(operation) = self.operations.get(&id) else {
            return;
        };
        if !matches!(operation.state, JobState::Cancelled | JobState::Failed)
            || operation.recovery.retried
            || (matches!(operation.kind, OperationKind::Files(_)) && !operation.recovery.ready)
        {
            return;
        }
        if matches!(operation.retry, OperationRetry::SecureDelete { .. }) {
            self.pane_mut(self.active_pane).error = Some(tr("Secure deletion requires a new review. Select the remaining files and choose Secure delete again.").into());
            return;
        }
        if operation.nothing_left() {
            return;
        }
        let retry = operation.open_retry();
        let records = operation.recovery.records.clone();
        let elevated = (access == Access::Administrator).then(|| {
            // Moved files keep their owner; copies belong to the new folder's.
            self.files_for(
                access,
                if matches!(retry, OperationRetry::Move { .. }) {
                    Attributes::Original
                } else {
                    Attributes::Folder
                },
            ) as Arc<dyn Vfs>
        });
        let engine = elevated.as_ref().map_or_else(
            || self.operation_engine.clone(),
            |files| self.operation_engine.with_vfs(Arc::clone(files)),
        );
        let transfer = TransferOptions {
            conflict_policy: ConflictPolicy::Ask,
            verify: true,
            durable: true,
            parallel: self.parallel_transfers,
        };
        let (pane, kind, handle, history) = match &retry {
            OperationRetry::SecureDelete { .. } => return,
            OperationRetry::UpdateArchive { pane, request } => {
                self.operations.get_mut(&id).unwrap().recovery.retried = true;
                self.start_archive_update(*pane, request.clone(), sender);
                return;
            }
            OperationRetry::Copy {
                pane,
                sources,
                destination,
            } => (
                *pane,
                JobKind::Copy,
                engine.spawn_copy_retry(
                    sources.clone(),
                    destination.clone(),
                    ScanOptions::default(),
                    transfer,
                    records.clone(),
                ),
                Some(HistoryEntry::Copy {
                    records: Vec::new(),
                    trashed: Vec::new(),
                }),
            ),
            OperationRetry::Move {
                pane,
                sources,
                destination,
            } => (
                *pane,
                JobKind::Move,
                engine.spawn_move_retry(
                    sources.clone(),
                    destination.clone(),
                    ScanOptions::default(),
                    transfer,
                    records.clone(),
                ),
                Some(HistoryEntry::Move {
                    records: Vec::new(),
                }),
            ),
            OperationRetry::Trash { pane, sources } => {
                let active = self.active_operations;
                self.start_operation_on_paths(
                    CommandId::Trash,
                    *pane,
                    sources.clone(),
                    self.pane(pane.other()).current_directory().clone(),
                    sender,
                );
                if self.active_operations > active
                    && let Some(previous) = self.operations.get_mut(&id)
                {
                    previous.recovery.retried = true;
                }
                return;
            }
            OperationRetry::Delete { pane, sources } => (
                *pane,
                JobKind::DeletePermanent,
                engine.spawn_delete_permanently(sources.clone(), sources.len()),
                None,
            ),
            OperationRetry::Archive { .. } => {
                self.operations.get_mut(&id).unwrap().recovery.retried = true;
                self.start_archive_operation(retry, sender);
                return;
            }
        };
        let next_id = handle.id();
        self.monitor_job(
            StartedJob {
                pane,
                kind,
                handle,
                elevated,
            },
            history,
            retry,
            sender,
        );
        self.operations.get_mut(&next_id).unwrap().recovery.records = records;
        if let Some(previous) = self.operations.get_mut(&id) {
            previous.recovery.retried = true;
        }
    }

    /// Deletes for good what the system kept out of the trash.
    pub(super) fn delete_as_administrator(
        &mut self,
        pane: PaneId,
        sources: Vec<VPath>,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy || sources.is_empty() {
            return;
        }
        let files: Arc<dyn Vfs> = self.files_for(Access::Administrator, Attributes::Folder);
        let handle = self
            .operation_engine
            .with_vfs(Arc::clone(&files))
            .spawn_delete_permanently(sources.clone(), sources.len());
        self.monitor_job(
            StartedJob {
                pane,
                kind: JobKind::DeletePermanent,
                handle,
                elevated: Some(files),
            },
            None,
            OperationRetry::Delete { pane, sources },
            sender,
        );
    }

    pub(super) fn monitor_operation(
        &mut self,
        source_pane: PaneId,
        kind: JobKind,
        handle: JobHandle,
        history: Option<HistoryEntry>,
        retry: OperationRetry,
        sender: &ComponentSender<Self>,
    ) {
        let job = StartedJob {
            pane: source_pane,
            kind,
            handle,
            elevated: None,
        };
        self.monitor_job(job, history, retry, sender);
    }

    fn monitor_job(
        &mut self,
        job: StartedJob,
        history: Option<HistoryEntry>,
        retry: OperationRetry,
        sender: &ComponentSender<Self>,
    ) {
        let StartedJob {
            pane: source_pane,
            kind,
            handle,
            elevated,
        } = job;
        self.active_operations = self.active_operations.saturating_add(1);
        let id = handle.id();
        if let Some(history) = history {
            self.pending_history.insert(id, history);
        }
        let (job_commands, job_command_receiver) = std::sync::mpsc::channel();
        self.operations.insert(
            id,
            OperationStatus {
                recovery: RetryState {
                    elevated: elevated.is_some(),
                    ..RetryState::default()
                },
                phase: JobPhase::Preparing,
                kind: OperationKind::Files(kind),
                state: JobState::Scanning,
                progress: JobProgress::default(),
                control: handle.control(),
                commands: job_commands,
                retry,
                waiting_for_conflict: false,
                error: None,
            },
        );
        let input = sender.input_sender().clone();
        let events = handle.events().clone();
        let vfs = elevated.unwrap_or_else(|| Arc::clone(&self.vfs));
        match thread::Builder::new()
            .name(format!("dualpane-job-bridge-{}", handle.id().get()))
            .spawn(move || {
                while let Ok(event) = events.recv() {
                    let finished = matches!(event, JobEvent::Finished { .. });
                    let pending_conflict = match &event {
                        JobEvent::Conflict {
                            conflict_id,
                            conflict,
                            ..
                        } => Some((*conflict_id, conflict.clone())),
                        _ => None,
                    };
                    let _ = input.send(AppMsg::OperationEvent { kind, event });
                    if let Some((expected_id, conflict)) = pending_conflict {
                        loop {
                            if handle.control().cancel_token().is_cancelled() {
                                break;
                            }
                            let command = match job_command_receiver
                                .recv_timeout(Duration::from_millis(100))
                            {
                                Ok(command) => command,
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                    handle.cancel();
                                    break;
                                }
                            };
                            let JobBridgeCommand::Resolve {
                                conflict_id,
                                choice,
                                apply_to_all,
                            } = command;
                            if conflict_id != expected_id {
                                continue;
                            }
                            let action = match choice {
                                ConflictChoice::Replace => ConflictAction::Overwrite,
                                ConflictChoice::Skip => ConflictAction::Skip,
                                ConflictChoice::KeepBoth => ConflictAction::Rename(
                                    unique_renamed_path(&conflict.destination, |candidate| {
                                        vfs.stat(candidate, false).is_ok()
                                    }),
                                ),
                                ConflictChoice::ReplaceIfNewer => ConflictAction::OverwriteIfNewer,
                            };
                            let _ = handle.resolve_conflict(
                                conflict_id,
                                ConflictDecision {
                                    action,
                                    apply_to_all,
                                },
                            );
                            break;
                        }
                    }
                    if finished {
                        break;
                    }
                }
                let summary = handle.join();
                // Clean up remote overwrite backups before reporting completion
                // so panes refresh without showing hidden `.commander-undo-…`
                // files and servers never keep lingering backups.
                let remote_backups_discarded = summary.state == JobState::Done
                    && summary.outcome.errors.is_empty()
                    && fileops::discard_remote_backups(vfs.as_ref(), &summary.outcome.backups);
                let _ = input.send(AppMsg::OperationFinished(FinishedOperation {
                    id: summary.id,
                    source_pane,
                    kind: summary.kind,
                    state: summary.state,
                    errors: summary.outcome.errors,
                    trash_records: summary.outcome.trash_records,
                    transfers: summary.outcome.transfers,
                    deleted: summary.outcome.deleted,
                    incomplete_items: summary.outcome.incomplete_items,
                    backups: summary.outcome.backups,
                    remote_backups_discarded,
                    completed_items: summary.outcome.completed_items,
                }));
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.active_operations = self.active_operations.saturating_sub(1);
                self.operations.remove(&id);
                self.pending_history.remove(&id);
                self.pane_mut(source_pane).error =
                    Some(tr!("failed to monitor operation: {error}", error));
            }
        }
    }

    pub(super) fn start_drop_transfer(
        &mut self,
        mut sources: Vec<VPath>,
        destination: VPath,
        action: FileDropAction,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy {
            self.pane_mut(self.active_pane).error =
                Some(tr("Wait for undo or redo to finish before changing files").to_owned());
            return;
        }
        sources.sort();
        sources.dedup();
        if action == FileDropAction::Move {
            sources.retain(|source| source.parent().as_ref() != Some(&destination));
        }
        if sources.is_empty() {
            return;
        }
        if action == FileDropAction::Copy && self.is_archive_browse_path(&destination) {
            self.archive_copy(self.active_pane, sources, destination, sender);
            return;
        }
        if let Some(reason) = sources.iter().find_map(|source| {
            action_policy::transfer(
                self.location_policy(source),
                self.location_policy(&destination),
                action == FileDropAction::Move,
            )
            .err()
        }) {
            self.pane_mut(self.active_pane).error = Some(reason.into());
            return;
        }
        if let Some(source) = sources.iter().find(|source| {
            destination == **source || destination.as_path().starts_with(source.as_path())
        }) {
            self.pane_mut(self.active_pane).error = Some(match action {
                FileDropAction::Copy => tr!("Cannot copy {source} into itself", source),
                FileDropAction::Move => tr!("Cannot move {source} into itself", source),
            });
            return;
        }
        let source_pane = [PaneId::Left, PaneId::Right]
            .into_iter()
            .find(|pane| {
                sources.iter().any(|source| {
                    source.parent().as_ref() == Some(self.pane(*pane).current_directory())
                })
            })
            .unwrap_or(self.active_pane);
        let transfer = TransferOptions {
            conflict_policy: ConflictPolicy::Ask,
            verify: true,
            durable: true,
            parallel: self.parallel_transfers,
        };
        let (kind, handle, history, retry) = match action {
            FileDropAction::Copy => {
                let history = HistoryEntry::Copy {
                    records: Vec::new(),
                    trashed: Vec::new(),
                };
                let retry = OperationRetry::Copy {
                    pane: source_pane,
                    sources: sources.clone(),
                    destination: destination.clone(),
                };
                (
                    JobKind::Copy,
                    self.operation_engine.spawn_copy(
                        sources,
                        destination,
                        ScanOptions::default(),
                        transfer,
                    ),
                    Some(history),
                    retry,
                )
            }
            FileDropAction::Move => {
                let history = common_parent(&sources).ok().map(|_| HistoryEntry::Move {
                    records: Vec::new(),
                });
                let retry = OperationRetry::Move {
                    pane: source_pane,
                    sources: sources.clone(),
                    destination: destination.clone(),
                };
                (
                    JobKind::Move,
                    self.operation_engine.spawn_move(
                        sources,
                        destination,
                        ScanOptions::default(),
                        transfer,
                    ),
                    history,
                    retry,
                )
            }
        };
        self.monitor_operation(source_pane, kind, handle, history, retry, sender);
    }

    pub(super) fn start_clipboard_transfer(
        &mut self,
        pane: PaneId,
        sources: Vec<VPath>,
        cut: bool,
        destination: VPath,
        owner: Option<u64>,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy {
            self.pane_mut(self.active_pane).error =
                Some(tr("Wait for undo or redo to finish before changing files").to_owned());
            return;
        }
        if !cut && self.is_archive_browse_path(&destination) {
            self.archive_copy(pane, sources, destination, sender);
            return;
        }
        if let Some(reason) = sources.iter().find_map(|source| {
            action_policy::transfer(
                self.location_policy(source),
                self.location_policy(&destination),
                cut,
            )
            .err()
        }) {
            self.pane_mut(pane).error = Some(reason.into());
            return;
        }
        let transfer = TransferOptions {
            conflict_policy: ConflictPolicy::Ask,
            verify: true,
            durable: true,
            parallel: self.parallel_transfers,
        };
        let (kind, handle, history, retry) = if cut {
            let history = HistoryEntry::Move {
                records: Vec::new(),
            };
            let retry = OperationRetry::Move {
                pane,
                sources: sources.clone(),
                destination: destination.clone(),
            };
            (
                JobKind::Move,
                self.operation_engine.spawn_move(
                    sources,
                    destination,
                    ScanOptions::default(),
                    transfer,
                ),
                history,
                retry,
            )
        } else {
            let history = HistoryEntry::Copy {
                records: Vec::new(),
                trashed: Vec::new(),
            };
            let retry = OperationRetry::Copy {
                pane,
                sources: sources.clone(),
                destination: destination.clone(),
            };
            (
                JobKind::Copy,
                self.operation_engine.spawn_copy(
                    sources,
                    destination,
                    ScanOptions::default(),
                    transfer,
                ),
                history,
                retry,
            )
        };
        if cut && let Some(owner) = owner {
            self.clipboard_cut_jobs.insert(handle.id(), owner);
        }
        self.monitor_operation(pane, kind, handle, Some(history), retry, sender);
    }

    pub(super) fn start_batch_rename(
        &mut self,
        items: Vec<(VPath, String)>,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy {
            self.pane_mut(self.active_pane).error =
                Some(tr("Wait for undo or redo to finish before changing files").to_owned());
            return;
        }
        if items
            .iter()
            .any(|(path, _)| self.is_archive_browse_path(path))
        {
            self.pane_mut(self.active_pane).error =
                Some(tr("Batch rename is not supported inside archives. Rename entries individually or copy them out first.").to_owned());
            return;
        }
        if let Some(cancel) = self.tool_cancel.take() {
            cancel.cancel();
        }
        let cancel = CancelToken::new();
        self.tool_cancel = Some(cancel.clone());
        self.run_protected(
            "dualpane-batch-rename",
            (access, AdminAction::BatchRename(items.clone())),
            sender,
            move |vfs| batch_rename(vfs, &items, &cancel),
            AppMsg::BatchRenameFinished,
        );
    }

    pub(super) fn operation_sources(&self, pane: PaneId) -> Vec<VPath> {
        if let Some(target) = &self.folder_action_target
            && target.pane == pane
        {
            return vec![target.path.clone()];
        }
        let state = self.pane(pane);
        let selected = state.selected_paths();
        if !selected.is_empty() {
            selected
        } else if state.view_mode == PaneViewMode::Columns {
            state
                .miller_focus
                .as_ref()
                .map(|(path, _)| vec![path.clone()])
                .unwrap_or_default()
        } else {
            state
                .display_row_info(state.cursor_row)
                .map(|row| vec![row.path])
                .unwrap_or_default()
        }
    }

    pub(super) fn record_history(&mut self, entry: HistoryEntry) {
        const HISTORY_LIMIT: usize = 100;
        self.withdraw_undo_offer();
        self.settle_undone_jobs();
        self.undo_stack.push(entry);
        if self.undo_stack.len() > HISTORY_LIMIT {
            let evicted = self.undo_stack.remove(0);
            self.forget_job_history(1);
            self.discard_history([evicted]);
        }
        // Redo entries hold no backups: undoing put the originals back.
        self.redo_stack.clear();
        self.persist_history();
    }

    /// Removes the undo backups of entries that leave history for good.
    fn discard_history(&mut self, entries: impl IntoIterator<Item = HistoryEntry>) {
        let backups = entries
            .into_iter()
            .flat_map(|entry| match entry {
                HistoryEntry::Replaced { backups, .. } => backups,
                _ => Vec::new(),
            })
            .collect();
        self.discard_backups(backups);
    }

    /// Deletes backups no history entry can restore. They are hidden copies of
    /// replaced files; left alone they would accumulate, also on servers.
    fn discard_backups(&mut self, backups: Vec<dualpane_engine::journal::BackupRecord>) {
        if backups.is_empty() {
            return;
        }
        let vfs = Arc::clone(&self.vfs);
        match thread::Builder::new()
            .name("commander-discard-backups".to_owned())
            .spawn(move || {
                let removed = fileops::discard_backups(vfs.as_ref(), &backups);
                tracing::debug!(
                    removed,
                    retained = backups.len() - removed,
                    "undo backups discarded"
                );
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => tracing::warn!(%error, "could not start removing undo backups"),
        }
    }

    pub(super) fn start_history(
        &mut self,
        direction: HistoryDirection,
        access: Access,
        sender: &ComponentSender<Self>,
    ) {
        if self.history_busy || self.active_operations > 0 {
            self.pane_mut(self.active_pane).error =
                Some(tr("Wait for file operations to finish before undo or redo").to_owned());
            return;
        }
        let entry = match direction {
            HistoryDirection::Undo => self.undo_stack.pop(),
            HistoryDirection::Redo => self.redo_stack.pop(),
        };
        let Some(entry) = entry else {
            self.pane_mut(self.active_pane).error = Some(match direction {
                HistoryDirection::Undo => tr("There is nothing to undo").to_owned(),
                HistoryDirection::Redo => tr("There is nothing to redo").to_owned(),
            });
            return;
        };
        self.withdraw_undo_offer();
        self.history_busy = true;
        // Undoing a move takes the files back as they are.
        let vfs = self.files_for(access, Attributes::Original);
        // Its engine reports refusals through `vfs` too, the trash included.
        let engine = self.operation_engine.with_vfs(vfs.clone());
        let input = sender.input_sender().clone();
        let mut worker_entry = entry.clone();
        let writer = self.session_worker.history_writer();
        let pending = crate::history_store::HistoryState {
            undo: self.undo_stack.clone(),
            redo: self.redo_stack.clone(),
            pending: Some((entry.clone(), direction)),
        };
        match thread::Builder::new()
            .name("dualpane-history".to_owned())
            .spawn(move || {
                let result = writer.save_confirmed(pending).and_then(|()| {
                    apply_history(engine, vfs.as_ref(), &mut worker_entry, direction)
                });
                let denied =
                    result.is_err() && vfs.denied() && admin_fs::administrator().available();
                let _ = input.send(AppMsg::HistoryFinished {
                    entry: worker_entry,
                    direction,
                    result,
                    denied,
                });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.history_busy = false;
                match direction {
                    HistoryDirection::Undo => self.undo_stack.push(entry),
                    HistoryDirection::Redo => self.redo_stack.push(entry),
                }
                self.pane_mut(self.active_pane).error =
                    Some(tr!("Could not start history operation: {error}", error));
            }
        }
    }

    pub(super) fn on_dismiss_operation(&mut self, id: JobId) {
        if self
            .operations
            .get(&id)
            .is_some_and(OperationStatus::is_finished)
        {
            self.operations.remove(&id);
        }
    }

    pub(super) fn move_rename_tags(&mut self, moves: &[RenameRecord], direction: HistoryDirection) {
        // Remove all source keys before writing any destination. Another
        // source can be the target of an earlier rename in a chain or cycle.
        let tags: Vec<_> = moves
            .iter()
            .filter_map(|record| {
                let (source, destination) = record.paths(direction);
                self.tags
                    .remove(&source.to_storage_string())
                    .map(|color| (destination.to_storage_string(), color))
            })
            .collect();
        if !tags.is_empty() {
            self.tags.extend(tags);
            self.tags_revision = self.tags_revision.wrapping_add(1);
            self.persist_session();
        }
    }

    pub(super) fn on_batch_rename_finished(
        &mut self,
        result: Result<Vec<RenameRecord>, String>,
        sender: &ComponentSender<Self>,
    ) {
        self.tool_cancel = None;
        match result {
            Ok(moves) => {
                if !moves.is_empty() {
                    let renamed = tr_n!(
                        count = moves.len(),
                        "Renamed {count} item",
                        "Renamed {count} items"
                    );
                    self.move_rename_tags(&moves, HistoryDirection::Redo);
                    self.record_history(HistoryEntry::BatchRename { moves });
                    self.offer_undo(&renamed, sender);
                }
                self.start_listing(PaneId::Left, sender);
                self.start_listing(PaneId::Right, sender);
            }
            Err(error) => self.pane_mut(self.active_pane).error = Some(error),
        }
        self.refresh_search(sender);
    }

    pub(super) fn on_operation_event(
        &mut self,
        kind: JobKind,
        event: JobEvent,
        sender: &ComponentSender<Self>,
    ) {
        match event {
            JobEvent::SpaceChanged { .. } => {}
            JobEvent::Phase { id, phase, path } => {
                if let Some(operation) = self.operations.get_mut(&id) {
                    operation.phase = phase;
                    if path.is_some() {
                        operation.progress.current_path = path;
                    }
                }
            }
            JobEvent::State { id, state } => {
                if let Some(operation) = self.operations.get_mut(&id) {
                    operation.state = state;
                }
            }
            JobEvent::Progress { id, progress } => {
                if let Some(operation) = self.operations.get_mut(&id) {
                    operation.progress = progress;
                }
            }
            JobEvent::Conflict {
                id,
                conflict_id,
                conflict,
            } => {
                if self.shutdown.started.is_some()
                    || self
                        .operations
                        .get(&id)
                        .is_none_or(|operation| !operation.can_control())
                {
                    return;
                }
                if let Some(operation) = self.operations.get_mut(&id) {
                    operation.waiting_for_conflict = true;
                }
                self.push_operation_log(
                    OperationLogTopic::Files,
                    OperationLogStatus::Info,
                    tr!(
                        "{action} needs a decision for {path}",
                        action = job_kind_label(kind),
                        path = self.archive_mounts.display(&conflict.destination)
                    ),
                );
                show_conflict_dialog(self.active_pane, id, conflict_id, &conflict, sender);
            }
            JobEvent::Finished { id, state, errors } => {
                if let Some(operation) = self.operations.get_mut(&id) {
                    operation.state = state;
                    operation.waiting_for_conflict = false;
                    operation.error = errors.first().map(|error| error.message.clone());
                }
                let mut line = format!(
                    "{} · {}",
                    job_kind_label(kind),
                    recovery::state_label(state)
                );
                if !errors.is_empty() {
                    line.push_str(&tr_n!(
                        count = errors.len(),
                        " · {count} error",
                        " · {count} errors"
                    ));
                }
                let status = match state {
                    JobState::Failed => OperationLogStatus::Error,
                    JobState::Cancelled => OperationLogStatus::Warning,
                    _ if errors.is_empty() => OperationLogStatus::Success,
                    _ => OperationLogStatus::Error,
                };
                self.push_operation_log(OperationLogTopic::Files, status, line);
            }
        }
    }

    pub(super) fn on_resolve_conflict(
        &mut self,
        job_id: JobId,
        conflict_id: ConflictId,
        choice: ConflictChoice,
        apply_to_all: bool,
    ) {
        if let Some(operation) = self.operations.get_mut(&job_id) {
            operation.waiting_for_conflict = false;
            operation.recovery.kept_existing |=
                !matches!(choice, ConflictChoice::Replace | ConflictChoice::KeepBoth);
            let _ = operation.commands.send(JobBridgeCommand::Resolve {
                conflict_id,
                choice,
                apply_to_all,
            });
        }
    }

    pub(super) fn on_compare_conflict_checksum(
        &mut self,
        pane: PaneId,
        job_id: JobId,
        conflict_id: ConflictId,
        source: VPath,
        destination: VPath,
        sender: &ComponentSender<Self>,
    ) {
        let vfs = Arc::clone(&self.vfs);
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("dualpane-conflict-checksum".to_owned())
            .spawn(move || {
                let cancel = CancelToken::new();
                let result = sha256(vfs.as_ref(), &source, &cancel).and_then(|left| {
                    sha256(vfs.as_ref(), &destination, &cancel).map(|right| left == right)
                });
                match result {
                    Ok(equal) => {
                        let _ = input.send(AppMsg::ResolveConflict {
                            job_id,
                            conflict_id,
                            choice: if equal {
                                ConflictChoice::Skip
                            } else {
                                ConflictChoice::Replace
                            },
                            apply_to_all: false,
                        });
                    }
                    Err(error) => {
                        let _ = input.send(AppMsg::OpenFailed(
                            pane,
                            tr!("Could not compare conflicting files: {error}", error),
                        ));
                        let _ = input.send(AppMsg::ResolveConflict {
                            job_id,
                            conflict_id,
                            choice: ConflictChoice::Skip,
                            apply_to_all: false,
                        });
                    }
                }
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.pane_mut(pane).error =
                    Some(tr!("Could not start checksum comparison: {error}", error));
                let _ = sender.input_sender().send(AppMsg::ResolveConflict {
                    job_id,
                    conflict_id,
                    choice: ConflictChoice::Skip,
                    apply_to_all: false,
                });
            }
        }
    }

    pub(super) fn on_toggle_pause_first_operation(&mut self) {
        if let Some(id) = job_view::first_active_operation(&self.operations) {
            self.on_toggle_pause_operation(id);
        }
    }

    pub(super) fn on_toggle_pause_operation(&mut self, id: JobId) {
        if let Some(operation) = self.operations.get_mut(&id)
            && operation.can_control()
            && !operation.waiting_for_conflict
        {
            if operation.control.is_paused() {
                operation.control.resume();
                if operation.state == JobState::Paused {
                    operation.state = JobState::Running;
                }
            } else {
                operation.control.pause();
            }
        }
    }

    pub(super) fn on_operation_finished(
        &mut self,
        finished: FinishedOperation,
        sender: &ComponentSender<Self>,
    ) {
        let FinishedOperation {
            backups,
            remote_backups_discarded,
            completed_items,
            id,
            source_pane,
            kind,
            state,
            errors,
            trash_records,
            transfers,
            deleted,
            incomplete_items,
        } = finished;
        self.active_operations = self.active_operations.saturating_sub(1);
        if let Some(operation) = self.operations.get_mut(&id) {
            operation.state = state;
            operation.recovery.ready = true;
            operation.recovery.nothing_done =
                matches!(kind, JobKind::Copy | JobKind::Move) && transfers.is_empty();
            if matches!(state, JobState::Cancelled | JobState::Failed) {
                let mut records = std::mem::take(&mut operation.recovery.records)
                    .into_iter()
                    .map(|record| (record.source.clone(), record))
                    .collect::<HashMap<_, _>>();
                records.extend(
                    transfers
                        .iter()
                        .map(|record| (record.source.clone(), record.clone())),
                );
                operation.recovery.records = records.into_values().collect();
            } else {
                operation.recovery.records = Vec::new();
            }
            operation.waiting_for_conflict = false;
            operation.error = errors.first().map(|error| error.message.clone());
            operation.recovery.removed = trash_records
                .iter()
                .map(|record| record.original.clone())
                .chain(deleted)
                .collect();
            operation.recovery.denied = state == JobState::Failed
                && !operation.recovery.elevated
                && errors.iter().any(|error| {
                    error.kind == dualpane_engine::JobErrorKind::PermissionDenied
                        && admin_fs::helps_with(&error.path)
                });
        }
        if let Some(owner) = self.clipboard_cut_jobs.remove(&id)
            && let Some(display) = gdk::Display::default()
            && owner == self.clipboard_generation
            && self.clipboard_provider.is_some()
            && display.clipboard().content() == self.clipboard_provider
            && let Some(OperationStatus {
                retry: OperationRetry::Move { sources, .. },
                ..
            }) = self.operations.get(&id)
        {
            let remaining = clipboard::remaining_cut_sources(sources, &transfers);
            self.cut_files = remaining.iter().cloned().collect();
            self.cut_revision = self.cut_revision.wrapping_add(1);
            if remaining.is_empty() {
                let _ = display
                    .clipboard()
                    .set_content(None::<&gdk::ContentProvider>);
            } else if remaining.len() != sources.len()
                && let Some(provider) = clipboard::provider(&remaining, true)
                && display.clipboard().set_content(Some(&provider)).is_ok()
            {
                self.clipboard_generation = self.clipboard_generation.wrapping_add(1);
                self.clipboard_provider = Some(provider);
            }
        }
        // A copy still has its original to look at; a move has not.
        if kind == JobKind::Move
            && incomplete_items > 0
            && transfers.iter().any(|record| record.source_removed)
        {
            let message = tr_n!(
                count = incomplete_items,
                "{count} moved item lost some attributes, such as tags or permissions. Its new place could not store them.",
                "{count} moved items lost some attributes, such as tags or permissions. Their new place could not store them."
            );
            self.push_operation_log(
                OperationLogTopic::Files,
                OperationLogStatus::Info,
                message.clone(),
            );
            notifications::info(&message);
        }
        let history = self.pending_history.remove(&id);
        if state == JobState::Done && errors.is_empty() {
            // Search, clipboard, and drops may operate on paths unrelated to
            // the visible selection. Only clear the selection used by this job.
            let selected: BTreeSet<_> = self.operation_sources(source_pane).into_iter().collect();
            let operated = self
                .operations
                .get(&id)
                .and_then(|operation| match &operation.retry {
                    OperationRetry::Copy { sources, .. }
                    | OperationRetry::Move { sources, .. }
                    | OperationRetry::Trash { sources, .. }
                    | OperationRetry::Delete { sources, .. } => {
                        Some(sources.iter().cloned().collect::<BTreeSet<_>>())
                    }
                    _ => None,
                });
            if operated.as_ref() == Some(&selected) {
                self.clear_selection(source_pane);
            }
            // Backups of a finished job serve undo only; recovery needs them
            // just for jobs that failed. Without an entry keeping them, they go.
            // Remote overwrite backups were already removed before completion.
            let mut unclaimed: Vec<_> = backups
                .iter()
                .filter(|backup| {
                    !remote_backups_discarded || !fileops::on_remote_storage(&backup.backup)
                })
                .cloned()
                .collect();
            if kind == JobKind::Trash && !trash_records.is_empty() {
                self.record_job_history(
                    id,
                    HistoryEntry::Trash {
                        records: trash_records,
                    },
                );
            } else if history.is_some() && !transfers.is_empty() {
                match fileops::classify_transfer(kind, transfers, backups) {
                    fileops::TransferHistory::Record(history) => {
                        unclaimed.clear();
                        self.record_job_history(id, history);
                    }
                    fileops::TransferHistory::Unchanged => {}
                    fileops::TransferHistory::Invalidate => {
                        self.withdraw_undo_offer();
                        self.settle_undone_jobs();
                        let dropped = std::mem::take(&mut self.undo_stack);
                        self.forget_job_history(dropped.len());
                        self.discard_history(dropped);
                        self.redo_stack.clear();
                        self.persist_history();
                        let message = if remote_backups_discarded {
                            tr("Undo is unavailable after overwriting files on remote storage")
                        } else {
                            tr(
                                "Undo is unavailable for transfers that replace or merge existing items",
                            )
                        };
                        self.push_operation_log(
                            OperationLogTopic::Files,
                            OperationLogStatus::Info,
                            message.to_owned(),
                        );
                    }
                }
            }
            self.discard_backups(unclaimed);
        } else {
            let action = job_kind_label(kind);
            let summary = errors.first().map_or_else(
                || format!("{action} · {}", recovery::state_label(state)),
                |error| {
                    tr_n!(
                        count = errors.len(),
                        "{action} completed with {count} error: {error}",
                        "{action} completed with {count} errors: {error}",
                        action,
                        error = error.message
                    )
                },
            );
            self.pane_mut(source_pane).error = Some(tr_n!(
                count = completed_items,
                "{summary}. {count} item completed; open Recovery for recorded destinations and retained originals.",
                "{summary}. {count} items completed; open Recovery for recorded destinations and retained originals.",
                summary
            ));
            self.offer_job_administrator(id, sender);
        }
        self.prune_finished_operations();
        self.refresh_search(sender);
        self.start_listing(PaneId::Left, sender);
        self.start_listing(PaneId::Right, sender);
    }

    pub(super) fn prune_finished_operations(&mut self) {
        let finished_ids = self
            .operations
            .iter()
            .filter_map(|(id, operation)| operation.is_finished().then_some(*id))
            .collect::<Vec<_>>();
        for old_id in finished_ids
            .iter()
            .take(finished_ids.len().saturating_sub(20))
        {
            self.operations.remove(old_id);
        }
    }

    pub(super) fn on_history_finished(
        &mut self,
        entry: HistoryEntry,
        direction: HistoryDirection,
        result: Result<fileops::Reversal, String>,
        denied: bool,
        sender: &ComponentSender<Self>,
    ) {
        self.history_busy = false;
        let archive = match &entry {
            HistoryEntry::Archive { change } => Some(change.source.clone()),
            _ => None,
        };
        match result {
            Ok(reversal) => {
                match &entry {
                    HistoryEntry::BatchRename { moves } => self.move_rename_tags(moves, direction),
                    HistoryEntry::Rename(record) => {
                        self.move_rename_tags(std::slice::from_ref(record), direction)
                    }
                    _ => {}
                }
                match (direction, reversal) {
                    (HistoryDirection::Undo, fileops::Reversal::Unavailable { leftovers }) => {
                        // Later operations were redone on top of the copies just
                        // deleted; replaying them now would act on a different state.
                        self.settle_undone_jobs();
                        self.redo_stack.clear();
                        let mut message = tr("Undone. Redo is not available: the copies could not go to a trash there, so they were deleted.").to_owned();
                        if leftovers > 0 {
                            message.push_str(&tr_n!(count = leftovers, " {count} hidden copy named .commander-undo-… could not be deleted.", " {count} hidden copies named .commander-undo-… could not be deleted."));
                        }
                        self.push_operation_log(
                            OperationLogTopic::Files,
                            OperationLogStatus::Info,
                            message.clone(),
                        );
                        notifications::info(&message);
                    }
                    (HistoryDirection::Undo, _) => self.redo_stack.push(entry),
                    (HistoryDirection::Redo, _) => self.undo_stack.push(entry),
                }
            }
            Err(error) => {
                let key = denied.then(|| administrator::history_key(&entry));
                match direction {
                    HistoryDirection::Undo => self.undo_stack.push(entry),
                    HistoryDirection::Redo => self.redo_stack.push(entry),
                }
                if let Some(entry) = key {
                    let action = AdminAction::History { direction, entry };
                    self.on_offer_administrator(action, error, sender);
                } else {
                    notifications::error(&error);
                }
            }
        }
        self.persist_history();
        if let Some(source) = archive {
            self.on_archive_edited(source, sender);
        } else {
            self.refresh_search(sender);
            self.start_listing(PaneId::Left, sender);
            self.start_listing(PaneId::Right, sender);
        }
    }
}

impl AppModel {
    fn persist_history(&self) {
        if !self.history_busy {
            self.session_worker
                .history_writer()
                .save(crate::history_store::HistoryState {
                    undo: self.undo_stack.clone(),
                    redo: self.redo_stack.clone(),
                    pending: None,
                });
        }
    }
}
