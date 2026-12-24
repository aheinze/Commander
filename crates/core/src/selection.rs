use std::borrow::Borrow;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};

use crate::{Entry, VPath};

/// Names one row, whatever its position. It is the row's path and not the file
/// behind it: hard links are separate rows, and a file that a program saves by
/// replacing it is still the same row.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SelectionKey {
    // The name decides nearly every comparison, so it comes first.
    name: OsString,
    parent: VPath,
}

impl SelectionKey {
    #[must_use]
    pub fn for_entry(parent: &VPath, entry: &Entry) -> Self {
        Self::new(parent, entry.name())
    }

    #[must_use]
    pub fn new(parent: &VPath, name: &OsStr) -> Self {
        Self {
            name: name.to_os_string(),
            parent: parent.clone(),
        }
    }

    #[must_use]
    pub fn name(&self) -> &OsStr {
        &self.name
    }

    #[must_use]
    pub const fn parent(&self) -> &VPath {
        &self.parent
    }

    #[must_use]
    pub fn path(&self) -> VPath {
        self.parent.join_name(&self.name)
    }
}

/// Looks a row up without copying its path, which matters in large folders.
/// Must order like `SelectionKey`.
trait RowName {
    fn parts(&self) -> (&OsStr, &VPath);
}

impl RowName for SelectionKey {
    fn parts(&self) -> (&OsStr, &VPath) {
        (&self.name, &self.parent)
    }
}

impl RowName for (&OsStr, &VPath) {
    fn parts(&self) -> (&OsStr, &VPath) {
        *self
    }
}

impl<'a> Borrow<dyn RowName + 'a> for SelectionKey {
    fn borrow(&self) -> &(dyn RowName + 'a) {
        self
    }
}

impl PartialEq for dyn RowName + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn RowName + '_ {}

impl PartialOrd for dyn RowName + '_ {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for dyn RowName + '_ {
    fn cmp(&self, other: &Self) -> Ordering {
        self.parts().cmp(&other.parts())
    }
}

/// Pane-local selection independent of row position.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Selection {
    keys: BTreeSet<SelectionKey>,
    anchor: Option<SelectionKey>,
    marked: bool,
}

impl Selection {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            keys: BTreeSet::new(),
            anchor: None,
            marked: false,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    #[must_use]
    pub fn contains(&self, key: &SelectionKey) -> bool {
        self.keys.contains(key)
    }

    /// Whether the row of this entry is selected.
    #[must_use]
    pub fn contains_entry(&self, parent: &VPath, entry: &Entry) -> bool {
        !self.keys.is_empty() && self.keys.contains(&(entry.name(), parent) as &dyn RowName)
    }

    #[must_use]
    pub fn anchor(&self) -> Option<&SelectionKey> {
        self.anchor.as_ref()
    }

    /// Marked files remain selected while the keyboard cursor moves.
    #[must_use]
    pub fn is_marked(&self) -> bool {
        self.marked && !self.keys.is_empty()
    }

    /// Record a batch-selection gesture, including one that marks only one file.
    pub fn mark(&mut self) {
        self.marked = !self.keys.is_empty();
    }

    /// Ordinary navigation replaces the selection; deliberate marks stay put.
    pub fn follow_cursor(&mut self, key: SelectionKey) {
        if !self.is_marked() {
            self.replace([key]);
        }
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.anchor = None;
        self.marked = false;
    }

    pub fn select(&mut self, key: SelectionKey) -> bool {
        self.anchor = Some(key.clone());
        let changed = self.keys.insert(key);
        self.marked |= self.keys.len() > 1;
        changed
    }

    pub fn select_preserving_anchor(&mut self, key: SelectionKey) -> bool {
        let changed = self.keys.insert(key);
        self.marked |= self.keys.len() > 1;
        changed
    }

    pub fn deselect(&mut self, key: &SelectionKey) -> bool {
        let removed = self.keys.remove(key);
        if self.anchor.as_ref() == Some(key) {
            self.anchor = None;
        }
        if self.keys.is_empty() {
            self.marked = false;
        }
        removed
    }

    pub fn toggle(&mut self, key: SelectionKey) -> bool {
        self.anchor = Some(key.clone());
        let selected = !self.keys.remove(&key);
        if selected {
            self.keys.insert(key);
        }
        self.mark();
        selected
    }

    pub fn set_anchor(&mut self, anchor: Option<SelectionKey>) {
        self.anchor = anchor;
    }

    pub fn retain_available(&mut self, available: &BTreeSet<SelectionKey>) {
        self.keys.retain(|key| available.contains(key));
        if self.keys.is_empty() {
            self.marked = false;
        }
        if self
            .anchor
            .as_ref()
            .is_some_and(|anchor| !available.contains(anchor))
        {
            self.anchor = None;
        }
    }

    /// Follows a row to its new name.
    pub fn rename(&mut self, from: &SelectionKey, to: SelectionKey) {
        if self.anchor.as_ref() == Some(from) {
            self.anchor = Some(to.clone());
        }
        if self.keys.remove(from) {
            self.keys.insert(to);
        }
    }

    pub fn replace<I>(&mut self, keys: I)
    where
        I: IntoIterator<Item = SelectionKey>,
    {
        self.keys = keys.into_iter().collect();
        self.anchor = self.keys.last().cloned();
        self.marked = self.keys.len() > 1;
    }

    pub fn invert<I>(&mut self, available: I)
    where
        I: IntoIterator<Item = SelectionKey>,
    {
        let available: BTreeSet<_> = available.into_iter().collect();
        self.keys = available
            .into_iter()
            .filter(|key| !self.keys.contains(key))
            .collect();
        self.anchor = self.keys.last().cloned();
        self.mark();
    }

    pub fn iter(&self) -> impl Iterator<Item = &SelectionKey> {
        self.keys.iter()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ffi::OsString;

    use crate::{Entry, EntryKind, FileIdentity, VPath};

    use super::{Selection, SelectionKey};

    fn key(path: &str) -> SelectionKey {
        let path = VPath::from(path);
        SelectionKey::new(&path.parent().unwrap(), path.file_name().unwrap())
    }

    #[test]
    fn one_row_is_one_name() {
        let entry = |name: &str, inode| {
            let identity = FileIdentity { device: 7, inode };
            Entry::new(OsString::from(name), EntryKind::File, Some(identity))
        };
        let folder = VPath::from("/left");
        let mut selection = Selection::new();
        selection.select(SelectionKey::for_entry(&folder, &entry("one", 42)));

        // A hard link beside it, or below another folder, is another row.
        assert!(!selection.contains_entry(&folder, &entry("two", 42)));
        assert!(!selection.contains_entry(&VPath::from("/left/one"), &entry("one", 42)));
        // A program that saves by replacing the file leaves the row as it is.
        assert!(selection.contains_entry(&folder, &entry("one", 43)));
        assert!(selection.contains(&key("/left/one")));
        assert_eq!(selection.anchor().unwrap().path(), VPath::from("/left/one"));
    }

    #[test]
    fn a_renamed_row_stays_selected_and_marked() {
        let mut selection = Selection::new();
        selection.replace([key("/a"), key("/b")]);
        selection.set_anchor(Some(key("/a")));
        selection.rename(&key("/a"), key("/z"));
        selection.rename(&key("/other"), key("/y"));
        assert_eq!(
            selection.iter().cloned().collect::<Vec<_>>(),
            [key("/b"), key("/z")]
        );
        assert_eq!(selection.anchor(), Some(&key("/z")));
        assert!(selection.is_marked());
    }

    #[test]
    fn path_fallback_and_invert_are_stable() {
        let parent = VPath::from("/tmp");
        let one = Entry::new(OsString::from("one"), EntryKind::File, None);
        let two = Entry::new(OsString::from("two"), EntryKind::File, None);
        let one = SelectionKey::for_entry(&parent, &one);
        let two = SelectionKey::for_entry(&parent, &two);
        let mut selection = Selection::new();
        selection.select(one.clone());

        selection.invert([one.clone(), two.clone()]);

        assert!(!selection.contains(&one));
        assert!(selection.contains(&two));
    }

    #[test]
    fn cursor_selection_follows_focus_but_one_marked_file_stays_selected() {
        let one = key("/one");
        let two = key("/two");
        let mut selection = Selection::new();
        selection.select(one.clone());
        selection.follow_cursor(two.clone());
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![&two]);
        assert!(!selection.is_marked());
        selection.mark();
        selection.follow_cursor(one.clone());
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![&two]);
        selection.replace([one.clone()]);
        selection.follow_cursor(two.clone());
        assert_eq!(selection.iter().collect::<Vec<_>>(), vec![&two]);
        assert!(!selection.is_marked());
    }

    #[test]
    fn marks_survive_reduction_to_one_but_not_an_empty_selection() {
        let one = key("/one");
        let two = key("/two");
        let mut selection = Selection::new();
        selection.replace([one.clone(), two.clone()]);
        selection.retain_available(&BTreeSet::from([one.clone()]));
        selection.follow_cursor(two.clone());
        assert!(selection.is_marked() && selection.contains(&one));
        selection.deselect(&one);
        selection.follow_cursor(two.clone());
        assert!(!selection.is_marked() && selection.contains(&two));
        selection.clear();
        selection.toggle(one.clone());
        selection.follow_cursor(two);
        assert!(selection.is_marked() && selection.contains(&one));
    }
}
