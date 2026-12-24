//! Cursor movement, type-ahead, and selection commands on the active pane.

use super::model_navigation::LinkUse;
use super::*;

impl PaneState {
    pub(super) fn active_miller_column(&self) -> Option<usize> {
        self.miller_active_column
            .as_ref()
            .and_then(|path| {
                self.miller_columns
                    .iter()
                    .position(|column| &column.path == path)
            })
            .or_else(|| self.miller_columns.len().checked_sub(1))
    }

    /// The column and row that show this file.
    pub(super) fn miller_row_of(&self, path: &VPath) -> Option<(usize, u32)> {
        if self.view_mode != PaneViewMode::Columns {
            return None;
        }
        let parent = path.parent()?;
        let mut columns = self.miller_columns.iter();
        let column = columns.position(|column| column.path == parent)?;
        let listing = self.miller_columns[column].listing.as_ref()?;
        Some((column, listing.row_of(path.file_name()?)?))
    }

    pub(super) fn focus_miller_column(&mut self, column: usize) {
        let Some(current) = self.miller_columns.get(column) else {
            return;
        };
        if self.miller_active_column.as_ref() != Some(&current.path) {
            self.range_anchor = None;
            self.typeahead_query.clear();
            self.typeahead_updated = None;
        }
        self.miller_active_column = Some(current.path.clone());
        self.miller_focus = current
            .listing
            .as_ref()
            .and_then(|listing| listing.row(current.selected_row? as usize))
            .map(|entry| (current.path.join_name(entry.name()), entry.kind()));
        self.pending_link.take_if(|(link, _)| {
            self.miller_focus
                .as_ref()
                .is_none_or(|(path, _)| path != link)
        });
    }

    pub(super) fn reconcile_miller_focus(&mut self) {
        if let Some(column) = self.active_miller_column() {
            self.focus_miller_column(column);
        } else {
            self.miller_active_column = None;
            self.miller_focus = None;
        }
    }

    pub(super) fn clear_restore_selection(&mut self) {
        self.restore_names.clear();
        self.restore_paths.clear();
        self.restore_marked = false;
    }

    /// Discard a branch without leaving a cancelled listing/filter marked busy.
    /// What the remaining columns still need is started again after this message.
    pub(super) fn truncate_miller_branch(&mut self, length: usize) {
        if self.miller_columns.len() <= length {
            return;
        }
        self.remember_navigation();
        self.interrupt_miller();
        self.miller_generation = self.miller_generation.wrapping_add(1);
        self.miller_columns.truncate(length);
        // Ancestors were unfiltered; the discarded leaf owned this query.
        self.filter_query.clear();
        self.loading = false;
        self.filtering = false;
        for column in &mut self.miller_columns {
            column.loading = false;
        }
        self.reconcile_miller_focus();
    }

    pub(super) fn interrupt_miller(&mut self) {
        if let Some(cancel) = self.miller_cancel.take() {
            cancel.cancel();
            self.miller_interrupted = Some(self.loading);
        }
    }

    // Use display order (including expanded folders), not SelectionKey order.
    // The column index distinguishes a selected ancestor from the open leaf.
    pub(super) fn selected_rows(&self) -> Box<dyn Iterator<Item = (usize, u32, VPath)> + '_> {
        if self.selection.is_empty() {
            return Box::new(std::iter::empty());
        }
        if self.uses_tree_rows() {
            return Box::new(
                self.all_display_rows()
                    .into_iter()
                    .enumerate()
                    .filter(|(_, row)| self.selection.contains(&row.key))
                    .map(|(row, item)| (0, row as u32, item.path)),
            );
        }
        let listings = if self.view_mode == PaneViewMode::Columns {
            self.miller_columns
                .iter()
                .map(|col| col.listing.as_deref())
                .collect::<Vec<_>>()
        } else {
            vec![self.active().listing.as_deref()]
        };
        Box::new(
            listings
                .into_iter()
                .enumerate()
                .filter_map(|(column, listing)| Some((column, listing?)))
                .flat_map(move |(column, listing)| {
                    listing
                        .rows()
                        .enumerate()
                        .filter(move |(_, entry)| {
                            self.selection.contains_entry(listing.parent(), entry)
                        })
                        .map(move |(row, entry)| {
                            (column, row as u32, listing.parent().join_name(entry.name()))
                        })
                }),
        )
    }

    pub(super) fn selected_paths(&self) -> Vec<VPath> {
        self.selected_rows().map(|(_, _, path)| path).collect()
    }

    pub(super) fn selection_target(&self, jump: SelectionJump) -> Option<(usize, u32)> {
        let cursor = if self.view_mode == PaneViewMode::Columns {
            let column = self.active_miller_column()?;
            (
                column,
                self.miller_columns[column].selected_row.unwrap_or(0),
            )
        } else {
            (0, self.cursor_row)
        };
        // Re-resolve on activation. Sorting, filtering and live updates can
        // change positions or remove a mark while the review is open.
        let mut rows = self.selected_rows();
        let (column, row, _) = match jump {
            SelectionJump::File(target) => rows.find(|(_, _, path)| *path == target),
            SelectionJump::Next => {
                rows.min_by_key(|&(col, row, _)| ((col, row) <= cursor, col, row))
            }
            SelectionJump::Previous => {
                rows.max_by_key(|&(col, row, _)| ((col, row) < cursor, col, row))
            }
        }?;
        Some((column, row))
    }

    pub(super) fn retain_miller_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        // Opening a child column keeps its folder selected in the parent.
        // Refreshes and filesystem updates must retain selections in that column too.
        let available = self
            .miller_columns
            .iter()
            .filter_map(|column| column.listing.as_ref())
            .flat_map(|listing| view_position::selected_keys(&self.selection, listing))
            .collect();
        self.selection.retain_available(&available);
    }

    pub(super) fn retain_miller_column_selection(&mut self, column: usize) {
        if self.selection.is_empty() {
            return;
        }
        let available = self.miller_columns[column]
            .listing
            .iter()
            .flat_map(|listing| view_position::selected_keys(&self.selection, listing))
            .collect();
        self.selection.retain_available(&available);
    }

    pub(super) fn select_miller_rows(
        &mut self,
        column: usize,
        path: &VPath,
        selection: Selection,
        row: Option<u32>,
    ) -> bool {
        let Some(current) = self
            .miller_columns
            .get(column)
            .filter(|current| &current.path == path)
        else {
            return false;
        };
        let target = row.and_then(|row| {
            current
                .listing
                .as_ref()?
                .row(row as usize)
                .map(|entry| (path.join_name(entry.name()), entry.kind()))
        });
        if row.is_some() && target.is_none() {
            return false;
        }
        // Clicking an ancestor that is already open must not discard the rest
        // of the branch before its activation gets the chance to reuse it.
        if selection.len() == 1
            && self
                .miller_columns
                .get(column + 1)
                .is_some_and(|child| target.as_ref().is_some_and(|(path, _)| child.path == *path))
            && current
                .listing
                .as_ref()
                .zip(row)
                .is_some_and(|(listing, row)| {
                    listing
                        .row(row as usize)
                        .is_some_and(|entry| selection.contains_entry(listing.parent(), entry))
                })
        {
            self.miller_columns[column].selected_row = row;
            self.focus_miller_column(column);
            self.miller_focus = target;
            self.selection = selection;
            self.selection_revision = self.selection_revision.wrapping_add(1);
            self.clear_restore_selection();
            self.range_anchor = None;
            self.miller_revision = self.miller_revision.wrapping_add(1);
            return true;
        }
        self.truncate_miller_branch(column + 1);
        self.miller_columns[column].selected_row = row;
        self.focus_miller_column(column);
        self.miller_focus = target;
        self.selection = selection;
        self.clear_restore_selection();
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.range_anchor = None;
        self.miller_revision = self.miller_revision.wrapping_add(1);
        true
    }
}

impl AppModel {
    pub(super) fn focus_context_target(
        &mut self,
        pane: PaneId,
        target: Option<(VPath, EntryKind)>,
    ) {
        self.active_pane = pane;
        if self.pane(pane).view_mode == PaneViewMode::Columns {
            let state = self.pane_mut(pane);
            let Some((path, kind)) = target else {
                state.miller_focus = None;
                state.miller_active_column = state
                    .miller_columns
                    .last()
                    .map(|column| column.path.clone());
                state.clear_restore_selection();
                state.selection.clear();
                state.selection_revision = state.selection_revision.wrapping_add(1);
                state.miller_revision = state.miller_revision.wrapping_add(1);
                return;
            };
            let selected =
                state
                    .miller_columns
                    .iter()
                    .enumerate()
                    .find_map(|(column_index, column)| {
                        column.listing.as_ref().and_then(|listing| {
                            listing.rows().enumerate().find_map(|(row, entry)| {
                                (column.path.join_name(entry.name()) == path)
                                    .then_some((column_index, row as u32))
                            })
                        })
                    });
            if let Some((column_index, row)) = selected {
                let column = &state.miller_columns[column_index];
                let parent = column.path.clone();
                let listing = column.listing.as_ref().expect("located row has a listing");
                let key = SelectionKey::for_entry(
                    listing.parent(),
                    listing.row(row as usize).expect("located row exists"),
                );
                let selection = if state.selection.contains(&key) {
                    state.selection.clone()
                } else {
                    let mut selection = Selection::new();
                    selection.select(key);
                    selection
                };
                state.select_miller_rows(column_index, &parent, selection, Some(row));
            } else {
                state.miller_focus = Some((path, kind));
                state.miller_revision = state.miller_revision.wrapping_add(1);
            }
            return;
        }

        let row_and_key = target
            .as_ref()
            .and_then(|(path, _)| self.pane(pane).find_display_row_by_path(path));
        let state = self.pane_mut(pane);
        state.relist = None;
        if let Some((row, key)) = row_and_key {
            state.cursor_row = row;
            if !state.selection.contains(&key) {
                state.selection.replace([key]);
                state.selection_revision = state.selection_revision.wrapping_add(1);
            }
        } else if !state.selection.is_empty() {
            state.selection.clear();
            state.selection_revision = state.selection_revision.wrapping_add(1);
        }
    }

    pub(super) fn typeahead(&mut self, character: char) {
        const RESET_AFTER: Duration = Duration::from_millis(850);
        let pane = self.active_pane;
        let now = Instant::now();
        let state = self.pane_mut(pane);
        let expired = state
            .typeahead_updated
            .is_none_or(|updated| now.duration_since(updated) > RESET_AFTER);
        let repeated = !expired
            && state.typeahead_query.chars().count() == 1
            && state
                .typeahead_query
                .chars()
                .next()
                .is_some_and(|previous| previous.eq_ignore_ascii_case(&character));
        if expired {
            state.typeahead_query.clear();
        }
        if !repeated {
            state.typeahead_query.push(character);
        }
        state.typeahead_updated = Some(now);
        let query = state.typeahead_query.to_lowercase();
        let column = (state.view_mode == PaneViewMode::Columns)
            .then(|| state.active_miller_column())
            .flatten();
        let match_row = if let Some(column_index) = column {
            let column_state = &state.miller_columns[column_index];
            let Some(listing) = column_state.listing.as_ref() else {
                return;
            };
            let length = listing.len();
            if length == 0 {
                return;
            }
            let current = column_state.selected_row.unwrap_or(0) as usize;
            let start = if repeated {
                current.saturating_add(1) % length
            } else {
                current.min(length - 1)
            };
            (0..length)
                .map(|offset| (start + offset) % length)
                .find(|&row| {
                    listing.row(row).is_some_and(|entry| {
                        entry
                            .name()
                            .to_string_lossy()
                            .to_lowercase()
                            .starts_with(&query)
                    })
                })
        } else {
            let rows = state.all_display_rows();
            let length = rows.len();
            if length == 0 {
                return;
            }
            let current = state.cursor_row as usize;
            let start = if repeated {
                current.saturating_add(1) % length
            } else {
                current.min(length - 1)
            };
            (0..length)
                .map(|offset| (start + offset) % length)
                .find(|&row| {
                    rows[row]
                        .name
                        .to_string_lossy()
                        .to_lowercase()
                        .starts_with(&query)
                })
        };
        if let Some(row) = match_row {
            let row = u32::try_from(row).unwrap_or(u32::MAX);
            if let Some(column) = column {
                self.set_miller_cursor(pane, column, row, false);
            } else {
                self.set_cursor(pane, row, false);
            }
        }
    }

    pub(super) fn move_cursor(&mut self, pane: PaneId, delta: i32, extend: bool) {
        let length = self.pane(pane).display_row_count();
        if length == 0 {
            return;
        }
        let last = u32::try_from(length - 1).unwrap_or(u32::MAX);
        let old = self.pane(pane).cursor_row.min(last);
        let new = if delta < 0 {
            old.saturating_sub(delta.unsigned_abs())
        } else {
            old.saturating_add(delta as u32).min(last)
        };
        self.set_cursor(pane, new, extend);
    }

    pub(super) fn move_cursor_vertical(&mut self, pane: PaneId, delta: i32, extend: bool) {
        match self.pane(pane).view_mode {
            PaneViewMode::List => self.move_cursor(pane, delta, extend),
            PaneViewMode::Grid => {
                let stride = i32::try_from(self.pane(pane).grid_columns).unwrap_or(1);
                self.move_cursor(pane, delta.saturating_mul(stride), extend);
            }
            PaneViewMode::Columns => self.move_miller_cursor(pane, delta, extend),
        }
    }

    pub(super) fn move_cursor_horizontal(
        &mut self,
        pane: PaneId,
        delta: i32,
        extend: bool,
        sender: &ComponentSender<Self>,
    ) {
        match self.pane(pane).view_mode {
            PaneViewMode::Grid => self.move_cursor(pane, delta.signum(), extend),
            PaneViewMode::List if extend => self.move_cursor(pane, delta.signum(), true),
            PaneViewMode::List if delta < 0 => {
                let _ = sender.input_sender().send(AppMsg::Up(pane));
            }
            PaneViewMode::List => match self.focused_item(pane) {
                Some((path, EntryKind::Directory)) => self.navigate(pane, path, sender),
                Some((path, EntryKind::Symlink)) => {
                    self.follow_link(pane, path, LinkUse::Enter, sender);
                }
                _ => {}
            },
            PaneViewMode::Columns if extend => {
                self.move_miller_cursor(pane, delta.signum(), true);
            }
            PaneViewMode::Columns if delta < 0 => self.move_miller_left(pane, sender),
            PaneViewMode::Columns => {
                let target = self.pane(pane).active_miller_column().and_then(|column| {
                    self.pane(pane).miller_columns[column]
                        .selected_row
                        .map(|row| (column, row))
                });
                if let Some((column, row)) = target {
                    self.enter_miller_row(pane, column, row, sender);
                }
            }
        }
    }

    pub(super) fn move_miller_cursor(&mut self, pane: PaneId, delta: i32, extend: bool) {
        let Some(column) = self.pane(pane).active_miller_column() else {
            return;
        };
        let Some(length) = self.pane(pane).miller_columns[column]
            .listing
            .as_ref()
            .map(|listing| listing.len())
        else {
            return;
        };
        if length == 0 {
            return;
        }
        let last = u32::try_from(length - 1).unwrap_or(u32::MAX);
        let current = self.pane(pane).miller_columns[column]
            .selected_row
            .unwrap_or(0)
            .min(last);
        let new = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current.saturating_add(delta as u32).min(last)
        };
        self.set_miller_cursor(pane, column, new, extend);
    }

    pub(super) fn set_miller_cursor(
        &mut self,
        pane: PaneId,
        column: usize,
        new: u32,
        extend: bool,
    ) {
        let current = self.pane(pane).miller_columns[column]
            .selected_row
            .unwrap_or(new);
        let anchor = if extend {
            self.pane(pane).range_anchor.unwrap_or(current)
        } else {
            new
        };
        let (target, keys, next_key) = {
            let column_state = &self.pane(pane).miller_columns[column];
            let Some(listing) = column_state.listing.as_ref() else {
                return;
            };
            let target = listing
                .row(new as usize)
                .map(|entry| (column_state.path.join_name(entry.name()), entry.kind()));
            let keys = if extend {
                let start = anchor.min(new);
                let end = anchor.max(new);
                (start..=end)
                    .filter_map(|row| {
                        listing
                            .row(row as usize)
                            .map(|entry| SelectionKey::for_entry(listing.parent(), entry))
                    })
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let next_key = listing
                .row(new as usize)
                .map(|entry| SelectionKey::for_entry(listing.parent(), entry));
            (target, keys, next_key)
        };
        let state = self.pane_mut(pane);
        if target.is_none() {
            return;
        }
        let keep_branch = !extend
            && state
                .miller_columns
                .get(column + 1)
                .is_some_and(|child| target.as_ref().is_some_and(|(path, _)| child.path == *path));
        if !keep_branch {
            state.truncate_miller_branch(column + 1);
        }
        state.miller_columns[column].selected_row = Some(new);
        state.focus_miller_column(column);
        state.miller_focus = target;
        let old_marks = state.selection.is_marked().then_some(state.selection.len());
        state.range_anchor = extend.then_some(anchor);
        if extend {
            state.selection.replace(keys);
            state.selection.mark();
        } else {
            // Moving into a child column leaves its parent's selection behind,
            // while keeping marked items within the column being navigated.
            state.retain_miller_column_selection(column);
            if let Some(key) = next_key {
                state.selection.follow_cursor(key);
            }
        }
        // Moving through the same marks must not restart their size worker.
        if extend || !state.selection.is_marked() || old_marks != Some(state.selection.len()) {
            state.selection_revision = state.selection_revision.wrapping_add(1);
        }
        state.clear_restore_selection();
        state.miller_revision = state.miller_revision.wrapping_add(1);
        state.focus_files_epoch = state.focus_files_epoch.wrapping_add(1);
    }

    pub(super) fn move_miller_left(&mut self, pane: PaneId, sender: &ComponentSender<Self>) {
        let Some(column) = self.pane(pane).active_miller_column() else {
            return;
        };
        if self.pane(pane).miller_columns.len() <= 1 {
            let _ = sender.input_sender().send(AppMsg::Up(pane));
            return;
        }
        let length = column.max(1);
        let state = self.pane_mut(pane);
        state.truncate_miller_branch(length);
        state.clear_restore_selection();
        state.selection.clear();
        state.selection_revision = state.selection_revision.wrapping_add(1);
        state.range_anchor = None;
        state.focus_miller_column(length - 1);
        state.miller_revision = state.miller_revision.wrapping_add(1);
        self.persist_session();
    }

    pub(super) fn move_cursor_to(&mut self, pane: PaneId, target: CursorTarget, extend: bool) {
        const PAGE_ROWS: u32 = 12;
        if self.pane(pane).view_mode == PaneViewMode::Columns {
            let Some(column) = self.pane(pane).active_miller_column() else {
                return;
            };
            let Some(length) = self.pane(pane).miller_columns[column]
                .listing
                .as_ref()
                .map(|listing| listing.len())
            else {
                return;
            };
            if length == 0 {
                return;
            }
            let last = u32::try_from(length - 1).unwrap_or(u32::MAX);
            let current = self.pane(pane).miller_columns[column]
                .selected_row
                .unwrap_or(0)
                .min(last);
            let new = match target {
                CursorTarget::First => 0,
                CursorTarget::Last => last,
                CursorTarget::PageUp => current.saturating_sub(PAGE_ROWS),
                CursorTarget::PageDown => current.saturating_add(PAGE_ROWS).min(last),
            };
            self.set_miller_cursor(pane, column, new, extend);
            return;
        }
        let length = self.pane(pane).display_row_count();
        if length == 0 {
            return;
        }
        let last = u32::try_from(length - 1).unwrap_or(u32::MAX);
        let current = self.pane(pane).cursor_row.min(last);
        let page = if self.pane(pane).view_mode == PaneViewMode::Grid {
            PAGE_ROWS.saturating_mul(self.pane(pane).grid_columns)
        } else {
            PAGE_ROWS
        };
        let new = match target {
            CursorTarget::First => 0,
            CursorTarget::Last => last,
            CursorTarget::PageUp => current.saturating_sub(page),
            CursorTarget::PageDown => current.saturating_add(page).min(last),
        };
        self.set_cursor(pane, new, extend);
    }

    pub(super) fn set_cursor(&mut self, pane: PaneId, new: u32, extend: bool) {
        let Some(key) = self.selection_key_at(pane, new) else {
            return;
        };
        let old = self.pane(pane).cursor_row;
        let anchor = if extend {
            self.pane(pane).range_anchor.unwrap_or(old)
        } else {
            new
        };
        let keys = if extend {
            self.pane(pane)
                .display_keys(anchor.min(new) as usize..=anchor.max(new) as usize)
        } else {
            Vec::new()
        };
        let state = self.pane_mut(pane);
        state.cursor_row = new;
        state.relist = None;
        let keep_marks = !extend && state.selection.is_marked();
        state.range_anchor = extend.then_some(anchor);
        if extend {
            state.selection.replace(keys);
            state.selection.mark();
        } else {
            state.selection.follow_cursor(key);
        }
        state.clear_restore_selection();
        if !keep_marks {
            state.selection_revision = state.selection_revision.wrapping_add(1);
        }
        state.focus_files_epoch = state.focus_files_epoch.wrapping_add(1);
    }

    pub(super) fn toggle_cursor(&mut self, pane: PaneId) {
        if self.pane(pane).view_mode == PaneViewMode::Columns {
            self.toggle_miller_cursor(pane);
            return;
        }
        let row = self.pane(pane).cursor_row;
        let Some(key) = self.selection_key_at(pane, row) else {
            return;
        };
        let length = self.pane(pane).display_row_count();
        let state = self.pane_mut(pane);
        state.clear_restore_selection();
        if !state.selection.is_marked() {
            state.selection.clear();
        }
        state.selection.toggle(key);
        state.selection_revision = state.selection_revision.wrapping_add(1);
        state.relist = None;
        state.range_anchor = None;
        if length > 0 {
            state.cursor_row = state
                .cursor_row
                .saturating_add(1)
                .min(u32::try_from(length - 1).unwrap_or(u32::MAX));
        }
    }

    pub(super) fn toggle_miller_cursor(&mut self, pane: PaneId) {
        let Some(column) = self.pane(pane).active_miller_column() else {
            return;
        };
        let (key, next, next_target) = {
            let column_state = &self.pane(pane).miller_columns[column];
            let Some(listing) = column_state.listing.as_ref() else {
                return;
            };
            if listing.is_empty() {
                return;
            }
            let row = column_state.selected_row.unwrap_or(0);
            let Some(entry) = listing.row(row as usize) else {
                return;
            };
            let key = SelectionKey::for_entry(listing.parent(), entry);
            let last = u32::try_from(listing.len() - 1).unwrap_or(u32::MAX);
            let next = row.saturating_add(1).min(last);
            let next_target = listing
                .row(next as usize)
                .map(|entry| (column_state.path.join_name(entry.name()), entry.kind()));
            (key, next, next_target)
        };
        let state = self.pane_mut(pane);
        state.retain_miller_column_selection(column);
        state.clear_restore_selection();
        if !state.selection.is_marked() {
            state.selection.clear();
        }
        state.selection.toggle(key);
        state.selection_revision = state.selection_revision.wrapping_add(1);
        state.range_anchor = None;
        if state.miller_columns[column].selected_row != Some(next) {
            state.truncate_miller_branch(column + 1);
        }
        state.miller_columns[column].selected_row = Some(next);
        state.focus_miller_column(column);
        state.miller_focus = next_target;
        state.miller_revision = state.miller_revision.wrapping_add(1);
    }

    pub(super) fn select_all(&mut self, pane: PaneId) {
        let keys = if self.pane(pane).view_mode == PaneViewMode::Columns {
            self.selection_listing(pane)
                .map(|listing| {
                    listing
                        .rows()
                        .map(|entry| SelectionKey::for_entry(listing.parent(), entry))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        } else {
            self.pane(pane)
                .all_display_rows()
                .into_iter()
                .map(|row| row.key)
                .collect()
        };
        let state = self.pane_mut(pane);
        state.clear_restore_selection();
        state.selection.replace(keys);
        state.selection.mark();
        state.selection_revision = state.selection_revision.wrapping_add(1);
    }

    pub(super) fn clear_selection(&mut self, pane: PaneId) {
        let state = self.pane_mut(pane);
        state.clear_restore_selection();
        if !state.selection.is_empty() {
            state.selection.clear();
            state.selection_revision = state.selection_revision.wrapping_add(1);
        }
        state.range_anchor = None;
    }

    pub(super) fn invert_selection(&mut self, pane: PaneId) {
        let keys = if self.pane(pane).view_mode == PaneViewMode::Columns {
            self.selection_listing(pane)
                .map(|listing| {
                    listing
                        .rows()
                        .map(|entry| SelectionKey::for_entry(listing.parent(), entry))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        } else {
            self.pane(pane)
                .all_display_rows()
                .into_iter()
                .map(|row| row.key)
                .collect()
        };
        let state = self.pane_mut(pane);
        state.selection.invert(keys);
        state.clear_restore_selection();
        state.selection_revision = state.selection_revision.wrapping_add(1);
    }

    pub(super) fn on_selection_changed(
        &mut self,
        pane: PaneId,
        selection: Selection,
        cursor_row: Option<u32>,
        sender: &ComponentSender<Self>,
    ) {
        let preserved_anchor = (selection.len() > 1)
            .then(|| selection.anchor())
            .flatten()
            .and_then(|key| self.pane(pane).find_display_row_by_key(key));
        let state = self.pane_mut(pane);
        state.clear_restore_selection();
        state.selection = selection;
        state.selection_revision = state.selection_revision.wrapping_add(1);
        if let Some(cursor_row) = cursor_row {
            state.relist = None;
            state.cursor_row = cursor_row;
            state.range_anchor = preserved_anchor;
        }
        if pane == self.active_pane {
            self.start_preview(sender);
        }
    }

    pub(super) fn on_move_cursor(
        &mut self,
        delta: i32,
        extend: bool,
        sender: &ComponentSender<Self>,
    ) {
        if self.pane(self.active_pane).view_mode == PaneViewMode::Columns {
            self.move_miller_cursor(self.active_pane, delta, extend);
        } else {
            self.move_cursor(self.active_pane, delta, extend);
        }
        self.start_preview(sender);
    }
}
