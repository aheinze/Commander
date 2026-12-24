//! Where the files of an earlier listing are in a newer one of the same folder.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::sync::Arc;

use dualpane_core::FileIdentity;

use super::Listing;

/// A file whose name is gone, and what is known about it in both listings.
struct Moved<'a> {
    old: (u32, &'a OsStr),
    old_names: usize,
    new: Option<(u32, &'a OsStr)>,
    new_names: usize,
}

impl Listing {
    /// Returns the visible row of a name.
    #[must_use]
    pub fn row_of(&self, name: &OsStr) -> Option<u32> {
        self.rows()
            .position(|entry| entry.name() == name)
            .and_then(|row| u32::try_from(row).ok())
    }

    /// Returns the row that takes the place of `row` in an earlier view: the same
    /// name, or else the next one that is still shown, or the last one before it.
    #[must_use]
    pub fn nearest_row(&self, previous: &Self, row: u32) -> Option<u32> {
        if self.parent != previous.parent {
            return None;
        }
        let row = row as usize;
        if let Some(found) = previous
            .row(row)
            .and_then(|entry| self.row_of(entry.name()))
        {
            return Some(found);
        }
        let rows: HashMap<_, _> = self.rows().map(|entry| entry.name()).zip(0_u32..).collect();
        let find = |row| rows.get(previous.row(row)?.name()).copied();
        (row..previous.len())
            .find_map(find)
            .or_else(|| (0..row.min(previous.len())).rev().find_map(find))
    }

    /// Finds the new names of those `names` that another program renamed since the
    /// earlier listing. Only files with a single name in both listings qualify: the
    /// other name of a hard link is not a new name.
    #[must_use]
    pub fn renamed_since<'a>(
        &'a self,
        previous: &'a Self,
        names: impl IntoIterator<Item = &'a OsStr>,
    ) -> Vec<(OsString, OsString)> {
        if self.parent != previous.parent || Arc::ptr_eq(&self.chunks, &previous.chunks) {
            return Vec::new();
        }
        let mut missing: HashSet<_> = names.into_iter().collect();
        for entry in self.entries() {
            if missing.is_empty() {
                return Vec::new();
            }
            missing.remove(entry.name());
        }
        let mut moved: HashMap<FileIdentity, Moved<'_>> = HashMap::new();
        for (index, entry) in (0..).zip(previous.entries()) {
            if let Some(identity) = entry.identity()
                && missing.contains(entry.name())
            {
                moved.entry(identity).or_insert(Moved {
                    old: (index, entry.name()),
                    old_names: 0,
                    new: None,
                    new_names: 0,
                });
            }
        }
        if moved.is_empty() {
            return Vec::new();
        }
        for entry in previous.entries() {
            if let Some(file) = entry.identity().and_then(|id| moved.get_mut(&id)) {
                file.old_names += 1;
            }
        }
        for (index, entry) in (0..).zip(self.entries()) {
            if let Some(file) = entry.identity().and_then(|id| moved.get_mut(&id)) {
                file.new = Some((index, entry.name()));
                file.new_names += 1;
            }
        }
        moved
            .into_values()
            .filter(|file| file.old_names == 1 && file.new_names == 1)
            .filter_map(|file| {
                let (index, name) = file.new?;
                let (old_index, old_name) = file.old;
                // A deleted file's number is soon given to a new file.
                let created = |listing: &Self, index| listing.metadata(index)?.created;
                let same_kind = self.entry(index)?.kind() == previous.entry(old_index)?.kind();
                let reused = created(self, index)
                    .zip(created(previous, old_index))
                    .is_some_and(|(new, old)| new != old);
                (same_kind && !reused).then(|| (old_name.to_owned(), name.to_owned()))
            })
            .collect()
    }

    /// Every entry, including those the view leaves out, by source index.
    fn entries(&self) -> impl Iterator<Item = &dualpane_core::Entry> {
        self.chunks
            .iter()
            .flat_map(|chunk| chunk.iter())
            .map(|indexed| &indexed.entry)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::sync::Arc;

    use dualpane_core::{Entry, EntryKind, FileIdentity, Metadata, Timestamp, VPath};

    use super::Listing;

    fn listing(entries: &[(&str, u64)]) -> Arc<Listing> {
        let entries = entries
            .iter()
            .map(|&(name, inode)| {
                let identity = (inode > 0).then_some(FileIdentity { device: 1, inode });
                Entry::new(name.into(), EntryKind::File, identity)
            })
            .collect();
        let parent = Arc::new(VPath::from("/folder"));
        Arc::new(Listing::from_entries(parent, entries, Default::default()))
    }

    fn renamed(old: &Listing, new: &Listing, names: &[&str]) -> Vec<(String, String)> {
        let mut renamed: Vec<_> = new
            .renamed_since(old, names.iter().map(OsStr::new))
            .into_iter()
            .map(|(from, to)| (from.into_string().unwrap(), to.into_string().unwrap()))
            .collect();
        renamed.sort();
        renamed
    }

    #[test]
    fn the_cursor_moves_to_the_nearest_surviving_row() {
        let old = listing(&[("a", 1), ("b", 2), ("c", 3), ("d", 4), ("e", 5)]);
        let new = listing(&[("0", 9), ("a", 1), ("b", 2), ("e", 5)]);
        let name = |row| {
            let row = new.nearest_row(&old, row).unwrap();
            new.row(row as usize).unwrap().name().to_str().unwrap()
        };
        assert_eq!([0, 1, 2, 3, 4].map(name), ["a", "b", "e", "e", "e"]);
        let new = listing(&[("a", 1), ("b", 2)]);
        assert_eq!(new.nearest_row(&old, 4), Some(1));
        assert_eq!(new.nearest_row(&old, 99), Some(1));
        assert_eq!(listing(&[]).nearest_row(&old, 2), None);
        assert_eq!(listing(&[("x", 8)]).nearest_row(&old, 2), None);
    }

    #[test]
    fn a_hidden_file_gives_way_to_its_neighbour() {
        let shown = listing(&[(".x", 1), (".y", 2), ("a", 3), ("b", 4)]);
        let hidden = shown.without_hidden();
        assert_eq!(hidden.nearest_row(&shown, 1), Some(0));
        assert_eq!(hidden.nearest_row(&shown, 3), Some(1));
        assert_eq!(shown.nearest_row(&hidden, 1), Some(3));
    }

    #[test]
    fn only_unambiguous_renames_are_followed() {
        let old = listing(&[("a", 1), ("b", 2), ("one", 3), ("two", 3), ("remote", 0)]);
        // `a` was renamed, `b` was saved by replacing it, and one hard link is gone.
        let new = listing(&[("z", 1), ("b", 7), ("two", 3), ("other", 0)]);
        assert_eq!(
            renamed(&old, &new, &["a", "b", "one", "two", "remote"]),
            [("a".to_owned(), "z".to_owned())]
        );
        assert!(renamed(&old, &new, &["b"]).is_empty());
        // A new hard link does not make either name the successor.
        let linked = listing(&[("y", 1), ("z", 1), ("b", 2)]);
        assert!(renamed(&old, &linked, &["a"]).is_empty());
    }

    #[test]
    fn a_reused_file_number_is_not_a_rename() {
        let with_birth = |name: &str, seconds| {
            let listing = listing(&[(name, 1)]);
            let metadata = Metadata {
                kind: EntryKind::File,
                identity: None,
                size: 0,
                allocated_size: 0,
                modified: None,
                created: Some(Timestamp {
                    seconds,
                    nanoseconds: 0,
                }),
                accessed: None,
                mode: None,
                owner: None,
                group: None,
                hard_links: None,
            };
            listing.with_metadata_updates(&[(0, metadata)], listing.sort())
        };
        let old = with_birth("a", 10);
        assert_eq!(renamed(&old, &with_birth("b", 10), &["a"]).len(), 1);
        assert!(renamed(&old, &with_birth("b", 20), &["a"]).is_empty());
    }
}
