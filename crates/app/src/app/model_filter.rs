//! Fuzzy filtering, glob selection, and the pane-local filter workers.

use super::*;

impl AppModel {
    pub(super) fn set_filter(
        &mut self,
        pane: PaneId,
        query: String,
        sender: &ComponentSender<Self>,
    ) {
        if self.pane(pane).filter_query == query {
            return;
        }
        let state = self.pane_mut(pane);
        state.filter_query = query;
        state.filter_elapsed = None;
        if !state.filter_query.is_empty() {
            // The best match is the first row.
            state.relist = Some(view_position::ViewPosition::default());
            state.cursor_row = 0;
            state.range_anchor = None;
        }
        self.start_filter(pane, sender);
    }

    pub(super) fn start_filter(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        if self.pane(pane).view_mode == PaneViewMode::Columns
            && !self.pane(pane).miller_columns.is_empty()
        {
            self.refresh_miller(pane, false, sender);
            return;
        }
        if self.pane(pane).filter_query.is_empty() {
            let state = self.pane_mut(pane);
            if let Some(cancel) = state.metadata_cancel.take() {
                cancel.cancel();
            }
            state.metadata_inflight = false;
            state.metadata_pending.clear();
            state.filter_generation = state.filter_generation.wrapping_add(1);
            let Some(base_listing) = state.active().base_listing.clone() else {
                state.filtering = false;
                return;
            };
            let visible = if state.show_hidden {
                base_listing.clone()
            } else {
                base_listing.without_hidden()
            };
            state.show_listing(base_listing, visible);
            state.filtering = false;
            state.revision = state.revision.wrapping_add(1);
            let _ = state;
            self.sync_miller_root(pane);
            if pane == self.active_pane {
                self.start_preview(sender);
            }
            return;
        }
        if self.pane(pane).filter_sender.is_none() {
            self.ensure_filter_worker(pane, sender);
        }
        let (query, generation, filter_sender) = {
            let state = self.pane_mut(pane);
            if let Some(cancel) = state.metadata_cancel.take() {
                cancel.cancel();
            }
            state.metadata_inflight = false;
            state.metadata_pending.clear();
            state.filter_generation = state.filter_generation.wrapping_add(1);
            let generation = state.filter_generation;
            if state.active().base_listing.is_none() {
                state.filtering = false;
                return;
            }
            state.filtering = true;
            (
                state.filter_query.clone(),
                generation,
                state.filter_sender.clone(),
            )
        };
        let Some(filter_sender) = filter_sender else {
            self.pane_mut(pane).filtering = false;
            return;
        };
        if filter_sender
            .send(PaneFilterCommand::Query {
                generation,
                query,
                queued_at: Instant::now(),
            })
            .is_err()
        {
            let state = self.pane_mut(pane);
            state.filtering = false;
            state.filter_sender = None;
            state.error = Some(tr("filter worker stopped unexpectedly").to_owned());
        }
    }

    pub(super) fn ensure_filter_worker(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        if self.pane(pane).view_mode == PaneViewMode::Columns
            || self.pane(pane).filter_sender.is_some()
        {
            return;
        }
        let Some(listing) = self.pane(pane).active().base_listing.clone() else {
            return;
        };
        if !listing.is_complete() {
            return;
        }
        let include_hidden = self.pane(pane).show_hidden;
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let (command_sender, command_receiver) = std::sync::mpsc::channel();
        let input = sender.input_sender().clone();
        let worker = thread::Builder::new()
            .name(format!("dualpane-{}-filter", pane.label().to_lowercase()))
            .spawn(move || {
                let mut engine = match FuzzyFilter::try_new(
                    &listing,
                    &Filter {
                        query: String::new(),
                        include_hidden,
                    },
                    &worker_cancel,
                ) {
                    Ok(engine) => engine,
                    Err(_) => return,
                };
                if engine.finish_cancellable(&worker_cancel).is_err() {
                    return;
                }
                if input.send(AppMsg::FilterWorkerReady(pane)).is_err() {
                    return;
                }
                while let Ok(mut command) = command_receiver.recv() {
                    loop {
                        for newer in command_receiver.try_iter() {
                            command = newer;
                        }
                        let PaneFilterCommand::Query {
                            generation,
                            query,
                            queued_at,
                        } = command;
                        let queue_delay = queued_at.elapsed();
                        let started = Instant::now();
                        engine.update_query(&query);
                        if engine.finish_cancellable(&worker_cancel).is_err() {
                            return;
                        }
                        if let Some(newer) = command_receiver.try_iter().last() {
                            command = newer;
                            continue;
                        }
                        let row_order = engine.matched_indices();
                        let result = FilterResult {
                            listing: listing.with_row_order(row_order),
                            elapsed: started.elapsed(),
                        };
                        let _ = input.send(AppMsg::FilterReady {
                            pane,
                            generation,
                            queue_delay,
                            result: Ok(result),
                        });
                        break;
                    }
                }
            });
        match worker {
            Ok(worker) => {
                let state = self.pane_mut(pane);
                state.filter_cancel = Some(cancel);
                state.filter_sender = Some(command_sender);
                state.workers.push(worker);
            }
            Err(error) => {
                self.pane_mut(pane).error = Some(tr!("failed to start filter: {error}", error));
            }
        }
    }

    pub(super) fn handle_filter(
        &mut self,
        pane: PaneId,
        generation: u64,
        queue_delay: Duration,
        result: Result<FilterResult, IndexError>,
    ) {
        let is_benchmark = self.filter_benchmark_started
            && self
                .benchmark_filter
                .as_deref()
                .is_some_and(|query| query == self.pane(pane).filter_query);
        let mut completed_elapsed = None;
        let state = self.pane_mut(pane);
        if generation != state.filter_generation {
            return;
        }
        state.filtering = false;
        match result {
            Ok(result) => {
                tracing::info!(
                    pane = pane.log_name(),
                    query = %state.filter_query,
                    matches = result.listing.len(),
                    elapsed_ms = result.elapsed.as_secs_f64() * 1_000.0,
                    queue_ms = queue_delay.as_secs_f64() * 1_000.0,
                    "type-ahead results ready"
                );
                state.filter_elapsed = Some(result.elapsed);
                completed_elapsed = Some(result.elapsed);
                if let Some(base) = state.active().base_listing.clone() {
                    let highlighted = !state.selection.is_empty()
                        && state.relist.as_ref().is_some_and(|new| new.is_top());
                    state.show_listing(base, result.listing);
                    if highlighted {
                        state.highlight_cursor();
                    }
                }
                state.revision = state.revision.wrapping_add(1);
            }
            Err(IndexError::Cancelled) => {}
            Err(error) => state.error = Some(error.to_string()),
        }
        let _ = state;
        self.sync_miller_root(pane);
        if is_benchmark && completed_elapsed.is_some() {
            let index = pane.index();
            self.filter_benchmark_worker_results[index] = completed_elapsed;
            self.filter_benchmark_results[index] = self.filter_benchmark_started_at[index]
                .map(|started| started.elapsed())
                .or(completed_elapsed);
            let response = self.filter_benchmark_results[index]
                .unwrap_or_default()
                .as_secs_f64()
                * 1_000.0;
            let worker = self.filter_benchmark_worker_results[index]
                .unwrap_or_default()
                .as_secs_f64()
                * 1_000.0;
            println!(
                "DUALPANE_FILTER active_response_ms={response:.3} worker_ms={worker:.3} \
                 queue_ms={:.3} budget_ms=30.000",
                queue_delay.as_secs_f64() * 1_000.0
            );
            relm4::main_application().quit();
        }
    }

    pub(super) fn clear_layered(&mut self, sender: &ComponentSender<Self>) {
        let pane = self.active_pane;
        if self.palette_open {
            self.palette_open = false;
            self.palette_query.clear();
            self.palette_selection = 0;
            self.focus_active_files();
        } else if self.quick_look_open {
            self.quick_look_open = false;
        } else if self.pane(pane).archive_browse.source.is_some() {
            self.cancel_archive_open(pane, sender);
        } else if !self.pane(pane).filter_query.is_empty() {
            self.set_filter(pane, String::new(), sender);
        } else if !self.pane(pane).selection.is_empty() {
            self.clear_selection(pane);
            self.start_preview(sender);
        } else if self.pane(pane).glob_open {
            let state = self.pane_mut(pane);
            state.glob_open = false;
            state.glob_query.clear();
        }
    }

    pub(super) fn start_glob(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        let (candidates, pattern, select, generation) = {
            let state = self.pane_mut(pane);
            if let Some(cancel) = state.glob_cancel.take() {
                cancel.cancel();
            }
            if state.glob_query.is_empty() {
                return;
            }
            let candidates: Vec<(OsString, SelectionKey)> =
                if state.view_mode == PaneViewMode::Columns {
                    let Some(listing) = state
                        .active_miller_column()
                        .and_then(|index| state.miller_columns[index].listing.clone())
                    else {
                        return;
                    };
                    listing
                        .rows()
                        .map(|entry| {
                            (
                                entry.name().to_os_string(),
                                SelectionKey::for_entry(listing.parent(), entry),
                            )
                        })
                        .collect()
                } else {
                    if state.active().listing.is_none() {
                        return;
                    }
                    state
                        .all_display_rows()
                        .into_iter()
                        .map(|row| (row.name, row.key))
                        .collect()
                };
            state.glob_generation = state.glob_generation.wrapping_add(1);
            (
                candidates,
                state.glob_query.to_lowercase(),
                state.glob_select,
                state.glob_generation,
            )
        };
        let cancel = CancelToken::new();
        self.pane_mut(pane).glob_cancel = Some(cancel.clone());
        let input = sender.input_sender().clone();
        let worker = thread::Builder::new()
            .name(format!("dualpane-{}-glob", pane.label().to_lowercase()))
            .spawn(move || {
                let started = Instant::now();
                let mut keys = Vec::new();
                for (index, (name, key)) in candidates.into_iter().enumerate() {
                    if index.is_multiple_of(256) && cancel.is_cancelled() {
                        return;
                    }
                    if wildcard_matches(&pattern, &name.to_string_lossy().to_lowercase()) {
                        keys.push(key);
                    }
                }
                let _ = input.send(AppMsg::GlobReady {
                    pane,
                    generation,
                    select,
                    keys,
                    elapsed: started.elapsed(),
                });
            });
        match worker {
            Ok(worker) => self.pane_mut(pane).workers.push(worker),
            Err(error) => {
                self.pane_mut(pane).glob_cancel = None;
                self.pane_mut(pane).error = Some(tr!("failed to match glob: {error}", error));
            }
        }
    }

    pub(super) fn handle_glob(
        &mut self,
        pane: PaneId,
        generation: u64,
        select: bool,
        keys: Vec<SelectionKey>,
        elapsed: Duration,
    ) {
        let state = self.pane_mut(pane);
        if generation != state.glob_generation {
            return;
        }
        tracing::info!(
            pane = pane.log_name(),
            matches = keys.len(),
            elapsed_ms = elapsed.as_secs_f64() * 1_000.0,
            "glob selection ready"
        );
        state.clear_restore_selection();
        if state.view_mode == PaneViewMode::Columns
            && let Some(column) = state.active_miller_column()
        {
            state.retain_miller_column_selection(column);
        }
        if select && !state.selection.is_marked() {
            state.selection.clear();
        }
        for key in keys {
            if select {
                state.selection.select_preserving_anchor(key);
            } else {
                state.selection.deselect(&key);
            }
        }
        if !state.selection.is_empty() {
            state.selection.mark();
        }
        state.selection_revision = state.selection_revision.wrapping_add(1);
        state.glob_cancel = None;
        state.glob_open = false;
        state.glob_query.clear();
    }

    pub(super) fn selection_key_at(&self, pane: PaneId, row: u32) -> Option<SelectionKey> {
        if self.pane(pane).view_mode == PaneViewMode::Columns {
            let listing = self.selection_listing(pane)?;
            let entry = listing.row(row as usize)?;
            Some(SelectionKey::for_entry(listing.parent(), entry))
        } else {
            self.pane(pane).display_row_info(row).map(|item| item.key)
        }
    }

    pub(super) fn selection_listing(&self, pane: PaneId) -> Option<&Listing> {
        let state = self.pane(pane);
        if state.view_mode == PaneViewMode::Columns {
            state
                .active_miller_column()
                .and_then(|index| state.miller_columns[index].listing.as_deref())
        } else {
            state.active().listing.as_deref()
        }
    }

    pub(super) fn on_open_glob(&mut self, select: bool) {
        let pane = self.active_pane;
        let state = self.pane_mut(pane);
        state.glob_select = select;
        state.glob_open = true;
        state.glob_query.clear();
    }

    pub(super) fn on_glob_ready(
        &mut self,
        pane: PaneId,
        generation: u64,
        select: bool,
        keys: Vec<SelectionKey>,
        elapsed: Duration,
    ) {
        self.handle_glob(pane, generation, select, keys, elapsed)
    }
}
