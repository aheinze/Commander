use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use dualpane_core::{Selection, SelectionKey, VPath};
use dualpane_index::Listing;
use gio::prelude::*;
use gio::subclass::prelude::*;
use gtk::subclass::prelude::SelectionModelImpl;
use relm4::gtk;
use relm4::gtk::prelude::SelectionModelExt;
use relm4::gtk::{gio, glib};

pub use crate::features::list_tree::TreeRow;

type SelectionCallback = Box<dyn Fn(Selection, Option<u32>)>;

/// Lightweight object materialized only for rows requested by GTK's virtualized view.
#[derive(Clone, Debug)]
pub struct RowReference {
    pub listing: Arc<Listing>,
    pub source_index: u32,
    pub depth: u16,
    pub expanded: bool,
    pub child: Option<crate::features::list_tree::ExpandedNode>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ListingListModel {
        pub listing: RefCell<Option<Arc<Listing>>>,
        pub tree_rows: RefCell<Option<Vec<TreeRow>>>,
        pub published_items: Cell<u32>,
        pub visible_items: RefCell<HashMap<u32, glib::WeakRef<glib::BoxedAnyObject>>>,
        pub selection: RefCell<Selection>,
        pub selection_callback: RefCell<Option<SelectionCallback>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ListingListModel {
        const NAME: &'static str = "DualpaneListingListModel";
        type Type = super::ListingListModel;
        type Interfaces = (gio::ListModel, gtk::SelectionModel);
    }

    impl ObjectImpl for ListingListModel {}

    impl ListModelImpl for ListingListModel {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            self.published_items.get()
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            if let Some(item) = self
                .visible_items
                .borrow()
                .get(&position)
                .and_then(glib::WeakRef::upgrade)
            {
                return Some(item.upcast());
            }

            let listing = Arc::clone(self.listing.borrow().as_ref()?);
            let row_ref = if let Some(rows) = self.tree_rows.borrow().as_ref() {
                match rows.get(position as usize)? {
                    TreeRow::Root {
                        source_index,
                        expanded,
                    } => RowReference {
                        listing,
                        source_index: *source_index,
                        depth: 0,
                        expanded: *expanded,
                        child: None,
                    },
                    TreeRow::Child { node, expanded } => RowReference {
                        listing,
                        source_index: u32::MAX,
                        depth: node.depth,
                        expanded: *expanded,
                        child: Some((**node).clone()),
                    },
                }
            } else {
                let source_index = listing.source_index_at_row(position as usize)?;
                RowReference {
                    listing,
                    source_index,
                    depth: 0,
                    expanded: false,
                    child: None,
                }
            };
            let item = glib::BoxedAnyObject::new(row_ref);
            let mut visible_items = self.visible_items.borrow_mut();
            if visible_items.len() > 4_096 {
                visible_items.retain(|_, weak| weak.upgrade().is_some());
            }
            visible_items.insert(position, item.downgrade());
            Some(item.upcast())
        }
    }

    impl SelectionModelImpl for ListingListModel {
        fn selection_in_range(&self, position: u32, n_items: u32) -> gtk::Bitset {
            let selected = gtk::Bitset::new_empty();
            if self.selection.borrow().is_empty() {
                return selected;
            }
            let end = position
                .saturating_add(n_items)
                .min(self.published_items.get());
            for row in position..end {
                if self.is_selected(row) {
                    selected.add(row);
                }
            }
            selected
        }

        fn is_selected(&self, position: u32) -> bool {
            self.selection_key(position)
                .is_some_and(|key| self.selection.borrow().contains(&key))
        }

        fn select_all(&self) -> bool {
            let keys =
                (0..self.published_items.get()).filter_map(|position| self.selection_key(position));
            self.selection.borrow_mut().replace(keys);
            self.selection.borrow_mut().mark();
            self.publish_selection(0, self.published_items.get(), None);
            true
        }

        fn select_item(&self, position: u32, unselect_rest: bool) -> bool {
            let Some(key) = self.selection_key(position) else {
                return false;
            };
            let mut selection = self.selection.borrow_mut();
            let changed = if unselect_rest {
                let unchanged = selection.len() == 1 && selection.contains(&key);
                selection.clear();
                selection.select(key);
                !unchanged
            } else {
                let changed = selection.select(key);
                selection.mark();
                changed
            };
            drop(selection);
            if changed {
                self.publish_selection(0, self.published_items.get(), Some(position));
            } else {
                self.publish_selection(0, 0, Some(position));
            }
            // GTK uses this result to decide whether to try a fallback action;
            // an already-applied selection is still a supported operation.
            true
        }

        fn select_range(&self, position: u32, n_items: u32, unselect_rest: bool) -> bool {
            let end = position
                .saturating_add(n_items)
                .min(self.published_items.get());
            let keys: Vec<_> = (position..end)
                .filter_map(|row| self.selection_key(row))
                .collect();
            if keys.is_empty() {
                return true;
            }
            let first_row = position;
            let last_row = end.saturating_sub(1);
            let mut selection = self.selection.borrow_mut();
            let previous = selection.clone();
            let previous_anchor = selection.anchor().cloned();
            let upward = first_row < last_row
                && previous_anchor.is_some()
                && previous_anchor == self.selection_key(last_row);
            let cursor_row = Some(if upward { first_row } else { last_row });
            if unselect_rest {
                selection.clear();
            }
            for key in keys {
                selection.select_preserving_anchor(key);
            }
            if let Some(anchor) = previous_anchor.filter(|anchor| selection.contains(anchor)) {
                selection.set_anchor(Some(anchor));
            } else if selection.anchor().is_none() {
                selection.set_anchor(self.selection_key(first_row));
            }
            selection.mark();
            let changed = *selection != previous;
            drop(selection);
            if changed {
                if unselect_rest {
                    // Rows outside the new range may have been deselected.
                    self.publish_selection(0, self.published_items.get(), cursor_row);
                } else {
                    self.publish_selection(position, end - position, cursor_row);
                }
            } else {
                self.publish_selection(0, 0, cursor_row);
            }
            true
        }

        fn set_selection(&self, selected: &gtk::Bitset, mask: &gtk::Bitset) -> bool {
            let item_count = self.published_items.get();
            let mut selection = self.selection.borrow_mut();
            let full_mask = item_count == 0
                || mask.size_in_range(0, item_count.saturating_sub(1)) == u64::from(item_count);
            if full_mask {
                let mut replacement = Selection::new();
                let mut selected_row = None;
                if let Some((iter, first)) = gtk::BitsetIter::init_first(selected) {
                    for position in std::iter::once(first).chain(iter) {
                        if position >= item_count {
                            break;
                        }
                        if let Some(key) = self.selection_key(position) {
                            replacement.select_preserving_anchor(key);
                            selected_row = Some(position);
                        }
                    }
                }
                replacement.mark();
                let changed = *selection != replacement;
                *selection = replacement;
                drop(selection);
                if changed {
                    self.publish_selection(0, item_count, selected_row);
                } else if selected_row.is_some() {
                    self.publish_selection(0, 0, selected_row);
                }
                return true;
            }

            let mut changed = false;
            let mut changed_row = None;
            let mut selected_row = None;
            let mut requested_selected_row = None;
            let Some((iter, first)) = gtk::BitsetIter::init_first(mask) else {
                return true;
            };
            for position in std::iter::once(first).chain(iter) {
                if position >= item_count {
                    break;
                }
                let Some(key) = self.selection_key(position) else {
                    continue;
                };
                let row_changed = if selected.contains(position) {
                    requested_selected_row = Some(position);
                    selection.select_preserving_anchor(key)
                } else {
                    selection.deselect(&key)
                };
                if row_changed {
                    changed = true;
                    changed_row = Some(position);
                    if selected.contains(position) {
                        selected_row = Some(position);
                    }
                }
            }
            selection.mark();
            drop(selection);
            let cursor_row = selected_row.or(changed_row).or(requested_selected_row);
            if changed {
                self.publish_selection(0, item_count, cursor_row);
            } else if cursor_row.is_some() {
                self.publish_selection(0, 0, cursor_row);
            }
            true
        }

        fn unselect_all(&self) -> bool {
            if self.selection.borrow().is_empty() {
                return true;
            }
            self.selection.borrow_mut().clear();
            self.publish_selection(0, self.published_items.get(), None);
            true
        }

        fn unselect_item(&self, position: u32) -> bool {
            let Some(key) = self.selection_key(position) else {
                return false;
            };
            if !self.selection.borrow_mut().deselect(&key) {
                return true;
            }
            self.publish_selection(position, 1, Some(position));
            true
        }

        fn unselect_range(&self, position: u32, n_items: u32) -> bool {
            let end = position
                .saturating_add(n_items)
                .min(self.published_items.get());
            let keys: Vec<_> = (position..end)
                .filter_map(|row| self.selection_key(row))
                .collect();
            let mut selection = self.selection.borrow_mut();
            let mut changed = false;
            for key in keys {
                changed |= selection.deselect(&key);
            }
            drop(selection);
            if changed {
                self.publish_selection(position, end - position, Some(position));
            }
            true
        }
    }

    impl ListingListModel {
        fn selection_key(&self, position: u32) -> Option<SelectionKey> {
            let listing = self.listing.borrow();
            let listing = listing.as_ref()?;
            if let Some(rows) = self.tree_rows.borrow().as_ref() {
                return match rows.get(position as usize)? {
                    TreeRow::Root { source_index, .. } => {
                        let entry = listing.entry(*source_index)?;
                        Some(SelectionKey::for_entry(listing.parent(), entry))
                    }
                    TreeRow::Child { node, .. } => Some(node.selection_key()),
                };
            }
            let source_index = listing.source_index_at_row(position as usize)?;
            let entry = listing.entry(source_index)?;
            Some(SelectionKey::for_entry(listing.parent(), entry))
        }

        fn publish_selection(&self, position: u32, n_items: u32, cursor_row: Option<u32>) {
            if n_items > 0 {
                self.obj().selection_changed(position, n_items);
            }
            if let Some(callback) = self.selection_callback.borrow().as_ref() {
                callback(self.selection.borrow().clone(), cursor_row);
            }
        }
    }
}

glib::wrapper! {
    /// Custom `GListModel` backed by an immutable `Arc<Listing>` snapshot.
    pub struct ListingListModel(ObjectSubclass<imp::ListingListModel>)
        @implements gio::ListModel, gtk::SelectionModel;
}

impl ListingListModel {
    /// Creates an empty virtual model.
    #[must_use]
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// Publishes a listing snapshot with the smallest valid GTK notification.
    pub fn set_listing(&self, listing: Option<Arc<Listing>>) {
        let old_items = self.n_items();
        let new_items = listing
            .as_ref()
            .map_or(0, |value| u32::try_from(value.len()).unwrap_or(u32::MAX));

        let previous = self.imp().listing.borrow().clone();
        if previous
            .as_ref()
            .zip(listing.as_ref())
            .is_some_and(|(previous, current)| Arc::ptr_eq(previous, current))
        {
            return;
        }
        if let Some(current) = listing.as_ref()
            && previous
                .as_ref()
                .is_some_and(|old| current.shares_rows_with(old))
        {
            self.update_metadata(Arc::clone(current));
            return;
        }
        let had_tree_rows = self.imp().tree_rows.borrow().is_some();
        let append_only = !had_tree_rows
            && previous
                .as_ref()
                .zip(listing.as_ref())
                .is_some_and(|(previous, current)| current.is_append_only_successor_of(previous));

        *self.imp().listing.borrow_mut() = listing;
        *self.imp().tree_rows.borrow_mut() = None;
        self.imp().published_items.set(new_items);

        if append_only {
            let added = new_items.saturating_sub(old_items);
            if added > 0 {
                self.items_changed(old_items, 0, added);
            }
        } else {
            self.imp().visible_items.borrow_mut().clear();
            self.items_changed(0, old_items, new_items);
            if new_items > 0 && !self.imp().selection.borrow().is_empty() {
                self.selection_changed(0, new_items);
            }
        }
    }

    /// Returns whether inline tree rows are currently active in this model.
    #[must_use]
    pub fn has_tree_rows(&self) -> bool {
        self.imp().tree_rows.borrow().is_some()
    }

    /// Projects inline expanded folders into the list model using a minimal
    /// `items_changed` diff so unaffected rows (including row 0) and GTK's
    /// focus/scroll state are preserved across expand/collapse.
    pub fn set_tree_expansion(&self, expansion: &crate::features::list_tree::TreeExpansionState) {
        let Some(listing) = self.imp().listing.borrow().clone() else {
            return;
        };
        let old_items = self.n_items();
        let old_tree_rows = self.imp().tree_rows.borrow().clone();
        if expansion.is_empty() && old_tree_rows.is_none() {
            return;
        }
        let new_tree_rows = if expansion.is_empty() {
            None
        } else {
            Some(crate::features::list_tree::build_tree_rows(
                &listing, expansion,
            ))
        };
        let new_items = new_tree_rows.as_ref().map_or_else(
            || u32::try_from(listing.len()).unwrap_or(u32::MAX),
            |rows| u32::try_from(rows.len()).unwrap_or(u32::MAX),
        );

        let old_len = old_items as usize;
        let new_len = new_items as usize;
        let same_row = |old_idx: usize, new_idx: usize| -> bool {
            let old_root = |idx: usize| -> Option<(u32, bool)> {
                match old_tree_rows.as_ref() {
                    Some(rows) => match rows.get(idx)? {
                        TreeRow::Root {
                            source_index,
                            expanded,
                        } => Some((*source_index, *expanded)),
                        TreeRow::Child { .. } => None,
                    },
                    None => Some((listing.source_index_at_row(idx)?, false)),
                }
            };
            let new_root = |idx: usize| -> Option<(u32, bool)> {
                match new_tree_rows.as_ref() {
                    Some(rows) => match rows.get(idx)? {
                        TreeRow::Root {
                            source_index,
                            expanded,
                        } => Some((*source_index, *expanded)),
                        TreeRow::Child { .. } => None,
                    },
                    None => Some((listing.source_index_at_row(idx)?, false)),
                }
            };
            if let (Some(a), Some(b)) = (old_root(old_idx), new_root(new_idx)) {
                return a == b;
            }
            match (
                old_tree_rows.as_ref().and_then(|rows| rows.get(old_idx)),
                new_tree_rows.as_ref().and_then(|rows| rows.get(new_idx)),
            ) {
                (
                    Some(TreeRow::Child {
                        node: a,
                        expanded: a_exp,
                    }),
                    Some(TreeRow::Child {
                        node: b,
                        expanded: b_exp,
                    }),
                ) => a.path == b.path && a.depth == b.depth && a_exp == b_exp,
                _ => false,
            }
        };

        let mut prefix = 0;
        while prefix < old_len && prefix < new_len && same_row(prefix, prefix) {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < (old_len - prefix)
            && suffix < (new_len - prefix)
            && same_row(old_len - 1 - suffix, new_len - 1 - suffix)
        {
            suffix += 1;
        }
        let removed = old_len - prefix - suffix;
        let added = new_len - prefix - suffix;

        // Children that stay in place may still have a new size or date.
        let changed_children = |visible: &HashMap<u32, glib::WeakRef<glib::BoxedAnyObject>>| {
            let (Some(old), Some(new)) = (old_tree_rows.as_ref(), new_tree_rows.as_ref()) else {
                return Vec::new();
            };
            let mut positions: Vec<_> = visible
                .keys()
                .copied()
                .filter(|&position| {
                    let index = position as usize;
                    let previous = if index < prefix {
                        index
                    } else if index >= prefix + added {
                        index - added + removed
                    } else {
                        return false;
                    };
                    match (old.get(previous), new.get(index)) {
                        (
                            Some(TreeRow::Child { node: old, .. }),
                            Some(TreeRow::Child { node: new, .. }),
                        ) => !old.same_details(new),
                        _ => false,
                    }
                })
                .collect();
            positions.sort_unstable();
            positions
        };
        if removed == 0 && added == 0 {
            let positions = changed_children(&self.imp().visible_items.borrow());
            *self.imp().tree_rows.borrow_mut() = new_tree_rows;
            self.imp().published_items.set(new_items);
            self.rebind_positions(positions);
            return;
        }
        let prefix_u32 = u32::try_from(prefix).unwrap_or(u32::MAX);
        let removed_u32 = u32::try_from(removed).unwrap_or(u32::MAX);
        let added_u32 = u32::try_from(added).unwrap_or(u32::MAX);
        let suffix_start = prefix_u32.saturating_add(removed_u32);
        {
            let mut visible = self.imp().visible_items.borrow_mut();
            let mut updated = HashMap::with_capacity(visible.len());
            for (position, weak) in visible.drain() {
                if weak.upgrade().is_none() {
                    continue;
                }
                if position < prefix_u32 {
                    updated.insert(position, weak);
                } else if position >= suffix_start {
                    let shifted = position - removed_u32 + added_u32;
                    updated.insert(shifted, weak);
                }
            }
            *visible = updated;
        }
        let positions = changed_children(&self.imp().visible_items.borrow());
        *self.imp().tree_rows.borrow_mut() = new_tree_rows;
        self.imp().published_items.set(new_items);
        self.items_changed(prefix_u32, removed_u32, added_u32);
        self.rebind_positions(positions);
    }

    /// Resolves the path and entry kind at a rendered row position, including
    /// inline expanded children.
    pub fn row_target(&self, position: u32) -> Option<(VPath, dualpane_core::EntryKind)> {
        let listing = self.imp().listing.borrow();
        let listing = listing.as_ref()?;
        if let Some(rows) = self.imp().tree_rows.borrow().as_ref() {
            return match rows.get(position as usize)? {
                TreeRow::Root { source_index, .. } => {
                    let entry = listing.entry(*source_index)?;
                    Some((listing.parent().join_name(entry.name()), entry.kind()))
                }
                TreeRow::Child { node, .. } => Some((node.path.clone(), node.kind)),
            };
        }
        let source_index = listing.source_index_at_row(position as usize)?;
        let entry = listing.entry(source_index)?;
        Some((listing.parent().join_name(entry.name()), entry.kind()))
    }

    /// Returns the row object GTK currently keeps alive at `position`.
    pub fn live_row(&self, position: u32) -> Option<glib::BoxedAnyObject> {
        self.imp().visible_items.borrow().get(&position)?.upgrade()
    }

    /// Rebinds only row objects that GTK currently keeps alive.
    pub fn refresh_visible(&self) {
        let mut positions: Vec<_> = self
            .imp()
            .visible_items
            .borrow()
            .iter()
            .filter_map(|(&position, weak)| weak.upgrade().map(|_| position))
            .collect();
        positions.sort_unstable();
        self.imp()
            .visible_items
            .borrow_mut()
            .retain(|position, weak| {
                weak.upgrade().is_some() && positions.binary_search(position).is_err()
            });
        self.notify_positions_changed(positions);
    }

    /// Rebinds visible files whose pending thumbnail work needs to be restarted.
    pub fn refresh_paths(&self, paths: &HashSet<VPath>) {
        if self.imp().listing.borrow().is_none() {
            return;
        }
        let mut positions = self
            .imp()
            .visible_items
            .borrow()
            .iter()
            .filter_map(|(&position, weak)| {
                weak.upgrade()?;
                let (path, _) = self.row_target(position)?;
                paths.contains(&path).then_some(position)
            })
            .collect::<Vec<_>>();
        positions.sort_unstable();
        self.rebind_positions(positions);
    }

    /// Replaces the row objects at these sorted positions.
    fn rebind_positions(&self, positions: Vec<u32>) {
        for position in &positions {
            self.imp().visible_items.borrow_mut().remove(position);
        }
        self.notify_positions_changed(positions);
    }

    /// Replaces metadata while notifying only row objects GTK currently keeps alive.
    pub fn update_metadata(&self, listing: Arc<Listing>) {
        let previous = self.imp().listing.borrow().clone();
        let tree_rows = self.imp().tree_rows.borrow();
        let mut positions: Vec<_> = self
            .imp()
            .visible_items
            .borrow()
            .iter()
            .filter_map(|(&position, weak)| {
                weak.upgrade()?;
                let source_index = if let Some(rows) = tree_rows.as_ref() {
                    match rows.get(position as usize)? {
                        TreeRow::Root { source_index, .. } => *source_index,
                        TreeRow::Child { .. } => return None,
                    }
                } else {
                    listing.source_index_at_row(position as usize)?
                };
                let changed = previous.as_ref().is_none_or(|previous| {
                    let prev_source_changed = tree_rows.is_none()
                        && previous.source_index_at_row(position as usize) != Some(source_index);
                    prev_source_changed
                        || previous.metadata(source_index) != listing.metadata(source_index)
                });
                changed.then_some(position)
            })
            .collect();
        drop(tree_rows);
        positions.sort_unstable();
        *self.imp().listing.borrow_mut() = Some(listing);
        self.imp()
            .visible_items
            .borrow_mut()
            .retain(|position, weak| {
                weak.upgrade().is_some() && positions.binary_search(position).is_err()
            });

        self.notify_positions_changed(positions);
    }

    /// Returns the first currently materialized display row whose root listing entry
    /// is still missing lazy metadata, so hydration resumes after fast scrolls.
    #[must_use]
    pub fn first_unhydrated_visible_row(&self) -> Option<u32> {
        let listing = self.imp().listing.borrow();
        let listing = listing.as_ref()?;
        if !listing.is_complete() {
            return None;
        }
        let tree_rows = self.imp().tree_rows.borrow();
        self.imp()
            .visible_items
            .borrow()
            .iter()
            .filter_map(|(&position, weak)| {
                weak.upgrade()?;
                let source_index = if let Some(rows) = tree_rows.as_ref() {
                    match rows.get(position as usize)? {
                        TreeRow::Root { source_index, .. } => *source_index,
                        TreeRow::Child { .. } => return None,
                    }
                } else {
                    listing.source_index_at_row(position as usize)?
                };
                listing.metadata(source_index).is_none().then_some(position)
            })
            .min()
    }

    fn notify_positions_changed(&self, positions: Vec<u32>) {
        let mut ranges = Vec::new();
        for position in positions {
            match ranges.last_mut() {
                Some((_, end)) if *end == position => *end += 1,
                _ => ranges.push((position, position + 1)),
            }
        }
        for (start, end) in ranges {
            let count = end - start;
            self.items_changed(start, count, count);
        }
    }

    /// Returns the current immutable snapshot.
    #[must_use]
    pub fn listing(&self) -> Option<Arc<Listing>> {
        self.imp().listing.borrow().clone()
    }

    /// Installs the pane callback invoked after pointer or GTK selection changes.
    pub fn set_selection_callback(&self, callback: impl Fn(Selection, Option<u32>) + 'static) {
        *self.imp().selection_callback.borrow_mut() = Some(Box::new(callback));
    }

    /// Replaces stable selection without changing the current listing.
    pub fn set_stable_selection(&self, selection: &Selection) {
        if self.imp().selection.borrow().eq(selection) {
            return;
        }
        *self.imp().selection.borrow_mut() = selection.clone();
        let items = self.n_items();
        if items > 0 {
            self.selection_changed(0, items);
        }
    }

    /// Returns a snapshot of the stable selection.
    #[must_use]
    pub fn stable_selection(&self) -> Selection {
        self.imp().selection.borrow().clone()
    }
}

impl Default for ListingListModel {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::rc::Rc;

    use dualpane_core::{CancelToken, EntryKind, SortSpec};
    use dualpane_index::{ListingRequest, ListingTask, hydrate_metadata_rows};
    use dualpane_vfs::LocalFs;

    use super::*;
    use crate::features::list_tree::{ExpandedNode, TreeExpansionState};

    fn load_listing(path: &VPath) -> Arc<Listing> {
        ListingTask::spawn(
            Arc::new(LocalFs),
            ListingRequest {
                path: path.clone(),
                sort: SortSpec::default(),
            },
        )
        .unwrap()
        .wait_complete()
        .unwrap()
        .0
    }

    #[test]
    #[ignore = "requires GTK; run alone with --ignored --test-threads=1"]
    fn gtk_list_model_tree_rows_range_selection_and_metadata() {
        gtk::init().unwrap();

        // 1. Append-only snapshot while tree rows are expanded preserves GListModel counts.
        let fixture = tempfile::tempdir().unwrap();
        fs::create_dir(fixture.path().join("a")).unwrap();
        fs::write(fixture.path().join("b.txt"), b"b").unwrap();
        let root = VPath::from(fixture.path());
        let dir_a = root.join_name(OsStr::new("a"));
        let initial = load_listing(&root);

        let model = ListingListModel::new();
        let tracked = Rc::new(Cell::new(0_u32));
        let tracked_cb = Rc::clone(&tracked);
        model.connect_items_changed(move |m, pos, removed, added| {
            let before = tracked_cb.get();
            assert!(pos <= before, "pos {pos} > tracked {before}");
            assert!(
                pos + removed <= before,
                "pos {pos} + removed {removed} > tracked {before}"
            );
            let after = before - removed + added;
            assert_eq!(after, m.n_items(), "GListModel count invariant violated");
            tracked_cb.set(after);
        });

        model.set_listing(Some(initial));
        assert_eq!(tracked.get(), 2);

        let mut expansion = TreeExpansionState::default();
        expansion.set_expanded(
            dir_a.clone(),
            vec![
                ExpandedNode {
                    path: dir_a.join_name(OsStr::new("child1.txt")),
                    name: OsString::from("child1.txt"),
                    kind: EntryKind::File,
                    metadata: None,
                    depth: 1,
                },
                ExpandedNode {
                    path: dir_a.join_name(OsStr::new("child2.txt")),
                    name: OsString::from("child2.txt"),
                    kind: EntryKind::File,
                    metadata: None,
                    depth: 1,
                },
            ],
        );
        model.set_tree_expansion(&expansion);
        assert_eq!(tracked.get(), 4);

        // Expanding a second folder must emit a minimal diff starting at that folder,
        // leaving row 0 untouched.
        let diff_fixture = tempfile::tempdir().unwrap();
        fs::create_dir(diff_fixture.path().join("alpha")).unwrap();
        fs::create_dir(diff_fixture.path().join("beta")).unwrap();
        fs::write(diff_fixture.path().join("gamma.txt"), b"g").unwrap();
        let diff_root = VPath::from(diff_fixture.path());
        let diff_beta = diff_root.join_name(OsStr::new("beta"));
        let diff_model = ListingListModel::new();
        diff_model.set_listing(Some(load_listing(&diff_root)));
        let row0_before = diff_model.item(0).unwrap();
        let diff_events = Rc::new(RefCell::new(Vec::new()));
        let diff_events_cb = Rc::clone(&diff_events);
        diff_model.connect_items_changed(move |_, pos, removed, added| {
            diff_events_cb.borrow_mut().push((pos, removed, added));
        });
        let mut beta_exp = TreeExpansionState::default();
        beta_exp.set_expanded(
            diff_beta.clone(),
            vec![ExpandedNode {
                path: diff_beta.join_name(OsStr::new("inside.txt")),
                name: OsString::from("inside.txt"),
                kind: EntryKind::File,
                metadata: None,
                depth: 1,
            }],
        );
        diff_model.set_tree_expansion(&beta_exp);
        assert_eq!(*diff_events.borrow(), [(1, 1, 2)]);
        assert_eq!(diff_model.item(0).unwrap(), row0_before);

        fs::write(fixture.path().join("c.txt"), b"c").unwrap();
        let successor = load_listing(&root);
        model.set_listing(Some(successor));
        assert_eq!(tracked.get(), 3);
        model.set_tree_expansion(&expansion);
        assert_eq!(tracked.get(), 5);

        // 2. Upward Shift+Click places cursor at clicked top row and preserves anchor.
        let range_fixture = tempfile::tempdir().unwrap();
        for name in ["0.txt", "1.txt", "2.txt", "3.txt"] {
            fs::write(range_fixture.path().join(name), b"x").unwrap();
        }
        let range_root = VPath::from(range_fixture.path());
        let range_listing = load_listing(&range_root);
        let expected_anchor =
            SelectionKey::for_entry(range_listing.parent(), range_listing.row(3).unwrap());
        let range_model = ListingListModel::new();
        range_model.set_listing(Some(range_listing));
        let last_cursor = Rc::new(Cell::new(None::<u32>));
        let last_selection = Rc::new(RefCell::new(Selection::new()));
        let cb_cursor = Rc::clone(&last_cursor);
        let cb_selection = Rc::clone(&last_selection);
        range_model.set_selection_callback(move |selection, cursor| {
            *cb_selection.borrow_mut() = selection;
            cb_cursor.set(cursor);
        });
        range_model.select_item(3, true);
        assert_eq!(last_cursor.get(), Some(3));
        range_model.select_range(1, 3, true);
        assert_eq!(last_cursor.get(), Some(1));
        assert_eq!(last_selection.borrow().len(), 3);
        assert_eq!(last_selection.borrow().anchor(), Some(&expected_anchor));

        // 3. Lazy metadata update & unhydrated visible scan map through expanded tree rows.
        let meta_fixture = tempfile::tempdir().unwrap();
        fs::create_dir(meta_fixture.path().join("a")).unwrap();
        fs::write(meta_fixture.path().join("b.txt"), b"hello").unwrap();
        let meta_root = VPath::from(meta_fixture.path());
        let meta_dir_a = meta_root.join_name(OsStr::new("a"));
        let meta_listing = load_listing(&meta_root);
        let meta_model = ListingListModel::new();
        meta_model.set_listing(Some(Arc::clone(&meta_listing)));
        let mut meta_expansion = TreeExpansionState::default();
        meta_expansion.set_expanded(
            meta_dir_a.clone(),
            vec![ExpandedNode {
                path: meta_dir_a.join_name(OsStr::new("c.txt")),
                name: OsString::from("c.txt"),
                kind: EntryKind::File,
                metadata: None,
                depth: 1,
            }],
        );
        meta_model.set_tree_expansion(&meta_expansion);
        let _row2 = meta_model.item(2).expect("shifted root row exists");
        assert_eq!(meta_model.first_unhydrated_visible_row(), Some(2));
        let hydrated =
            hydrate_metadata_rows(&LocalFs, &meta_listing, &CancelToken::new(), 0..2).unwrap();
        meta_model.update_metadata(hydrated.listing);
        assert_eq!(meta_model.first_unhydrated_visible_row(), None);
    }
}
