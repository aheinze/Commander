//! Keeps the cursor and the selection on their files while the rows change.

use super::*;

/// The files under the cursor and at the start of a keyboard range.
#[derive(Default)]
pub(super) struct ViewPosition {
    cursor: Option<SelectionKey>,
    anchor: Option<SelectionKey>,
    /// The rows that were shown.
    rows: Option<Arc<Listing>>,
}

/// The new name of a file that was renamed, or its unchanged one.
fn current_name(renamed: &[(OsString, OsString)], name: &OsStr) -> OsString {
    renamed
        .iter()
        .find(|(from, _)| from == name)
        .map_or(name, |(_, to)| to)
        .to_os_string()
}

/// The selected rows of a listing.
pub(super) fn selected_keys(
    selection: &Selection,
    listing: &Listing,
) -> impl Iterator<Item = SelectionKey> {
    listing
        .rows()
        .filter(|entry| selection.contains_entry(listing.parent(), entry))
        .map(|entry| SelectionKey::for_entry(listing.parent(), entry))
}

/// Whether the folder still holds this subfolder, or a link that leads to one.
pub(super) fn holds_folder(listing: &Listing, folder: &VPath) -> bool {
    folder.file_name().is_some_and(|name| {
        listing.rows().any(|entry| {
            entry.name() == name
                && matches!(entry.kind(), EntryKind::Directory | EntryKind::Symlink)
        })
    })
}

impl ViewPosition {
    pub(super) fn of(state: &PaneState) -> Self {
        let columns = state.view_mode == PaneViewMode::Columns;
        let rows = if columns {
            state
                .active_miller_column()
                .and_then(|index| state.miller_columns[index].listing.clone())
        } else {
            state.active().listing.clone()
        };
        let key = |row: u32| {
            if columns {
                let listing = rows.as_ref()?;
                let entry = listing.row(row as usize)?;
                Some(SelectionKey::for_entry(listing.parent(), entry))
            } else {
                state.display_row_info(row).map(|row| row.key)
            }
        };
        Self {
            cursor: key(state.cursor_row),
            anchor: state.range_anchor.and_then(key),
            rows,
        }
    }

    /// Whether the cursor starts at the first row.
    pub(super) fn is_top(&self) -> bool {
        self.rows.is_none()
    }

    /// Follows a file that this program renamed. A folder without stable file
    /// numbers cannot tell afterwards.
    pub(super) fn rename(&mut self, from: &SelectionKey, to: &SelectionKey) {
        for key in [&mut self.cursor, &mut self.anchor] {
            if key.as_ref() == Some(from) {
                *key = Some(to.clone());
            }
        }
    }

    /// Returns to the same files in the rows shown now, and drops selected files
    /// that are gone. The nearest file replaces one that is gone under the cursor.
    pub(super) fn restore(self, state: &mut PaneState) {
        let Some(listing) = state.active().listing.clone() else {
            state.range_anchor = None;
            return;
        };
        if state.view_mode == PaneViewMode::Columns {
            // Each column keeps its own cursor.
            state.range_anchor = self.anchor.as_ref().and_then(|key| {
                let column = &state.miller_columns[state.active_miller_column()?];
                let listing = column.listing.as_ref()?;
                (key.parent() == listing.parent())
                    .then(|| listing.row_of(key.name()))
                    .flatten()
            });
            return;
        }
        let renamed = self.rows.as_ref().map_or_else(Vec::new, |rows| {
            let keys = state.selection.iter().chain(&self.cursor);
            listing.renamed_since(
                rows,
                keys.chain(&self.anchor)
                    .filter(|key| key.parent() == listing.parent())
                    .map(SelectionKey::name),
            )
        });
        state.follow_renamed(listing.parent(), &renamed);
        let find = |key: &SelectionKey| {
            let key = if key.parent() == listing.parent() {
                SelectionKey::new(key.parent(), &current_name(&renamed, key.name()))
            } else {
                key.clone()
            };
            state.find_display_row_by_key(&key)
        };
        let cursor = self.cursor.as_ref().and_then(|key| {
            find(key).or_else(|| {
                if state.uses_tree_rows() {
                    return None;
                }
                // The row of a folder that is no longer expanded stands for its files.
                let path = key.path();
                let below = path.as_path().strip_prefix(listing.parent().as_path());
                let name = below.ok()?.iter().next()?;
                listing.row_of(&current_name(&renamed, name)).or_else(|| {
                    let rows = self.rows.as_ref()?;
                    listing.nearest_row(rows, rows.row_of(name)?)
                })
            })
        });
        let anchor = self.anchor.as_ref().and_then(find);
        state.cursor_row = cursor.unwrap_or(state.cursor_row);
        state.range_anchor = anchor;
        state.clamp_cursor_and_prune_selection();
    }
}

impl PaneState {
    /// Highlights the file under the cursor, unless files are marked.
    pub(super) fn highlight_cursor(&mut self) {
        if let Some(row) = self.display_row_info(self.cursor_row) {
            self.selection.follow_cursor(row.key);
            self.selection_revision = self.selection_revision.wrapping_add(1);
        }
    }

    /// Shows a new listing of the folder, sorted or filtered as it now is.
    pub(super) fn show_listing(&mut self, base: Arc<Listing>, visible: Arc<Listing>) {
        // The rows a relisted folder had are gone by now.
        let position = self.relist.take().unwrap_or_else(|| ViewPosition::of(self));
        self.clear_tree_expansion();
        self.active_mut().base_listing = Some(base);
        self.active_mut().listing = Some(visible);
        position.restore(self);
    }

    /// Shows a new listing in a column. The folder open beside it keeps the cursor.
    pub(super) fn show_column(&mut self, index: usize, base: Arc<Listing>, visible: Arc<Listing>) {
        let open = self
            .miller_columns
            .get(index + 1)
            .and_then(|child| child.path.file_name())
            .and_then(|name| visible.row_of(name));
        let filtered = index + 1 == self.miller_columns.len() && !self.filter_query.is_empty();
        let column = &mut self.miller_columns[index];
        let restored = column
            .restore_name
            .take()
            .and_then(|name| visible.row_of(&name));
        // The first rows of a folder that is still loading are in no useful order.
        let old = column
            .listing
            .take()
            .filter(|old| old.is_complete() || column.selected_row != Some(0));
        let cursor = old
            .as_ref()
            .zip(column.selected_row)
            .and_then(|(old, row)| Some((row, old.row(row as usize)?.name().to_os_string())));
        let renamed = old.as_ref().map_or_else(Vec::new, |old| {
            visible.renamed_since(
                old,
                self.selection
                    .iter()
                    .filter(|key| key.parent() == visible.parent())
                    .map(SelectionKey::name)
                    .chain(cursor.iter().map(|(_, name)| name.as_os_str())),
            )
        });
        column.selected_row = open
            .or(restored)
            .or_else(|| {
                let (row, name) = cursor.as_ref()?;
                let name = current_name(&renamed, name);
                visible.row_of(&name).or_else(|| {
                    // A search shows its best match first.
                    let hidden = filtered && base.row_of(&name).is_some();
                    (!hidden)
                        .then(|| visible.nearest_row(old.as_ref()?, *row))
                        .flatten()
                })
            })
            .or_else(|| (!visible.is_empty()).then_some(0));
        let parent = column.path.clone();
        column.base_listing = Some(base);
        column.listing = Some(visible);
        self.follow_renamed(&parent, &renamed);
    }

    fn follow_renamed(&mut self, parent: &VPath, renamed: &[(OsString, OsString)]) {
        for (from, to) in renamed {
            self.selection.rename(
                &SelectionKey::new(parent, from),
                SelectionKey::new(parent, to),
            );
        }
        if !renamed.is_empty() {
            self.selection_revision = self.selection_revision.wrapping_add(1);
        }
    }

    /// Keeps the cursor and the selection on a file that this program renamed.
    pub(super) fn follow_rename(&mut self, from: &VPath, to: &VPath) {
        let key = |path: &VPath| Some(SelectionKey::new(&path.parent()?, path.file_name()?));
        let (Some(from), Some(to)) = (key(from), key(to)) else {
            return;
        };
        if self.view_mode != PaneViewMode::Columns {
            let mut position = self.relist.take().unwrap_or_else(|| ViewPosition::of(self));
            position.rename(&from, &to);
            self.relist = Some(position);
        } else if from.parent() == to.parent()
            && let Some(column) = self
                .miller_columns
                .iter_mut()
                .find(|column| &column.path == from.parent())
            && column
                .selected_row
                .and_then(|row| column.listing.as_ref()?.row(row as usize))
                .is_some_and(|entry| entry.name() == from.name())
        {
            column.restore_name = Some(to.name().to_os_string());
        }
        self.selection.rename(&from, to);
        self.selection_revision = self.selection_revision.wrapping_add(1);
    }
}
