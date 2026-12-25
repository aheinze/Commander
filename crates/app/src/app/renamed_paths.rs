//! Keeps tabs, remembered folder views, and tags with the folders that this program renames.

use super::*;

/// Where paths lead after a rename, including everything inside a renamed folder.
pub(super) struct RenamedPaths<'a>(HashMap<&'a std::path::Path, &'a VPath>);

impl<'a> RenamedPaths<'a> {
    pub(super) fn new(moves: &'a [RenameRecord], direction: HistoryDirection) -> Self {
        let paths = moves.iter().map(|record| record.paths(direction));
        Self(paths.map(|(from, to)| (from.as_path(), to)).collect())
    }

    /// The new path, or nothing when the rename did not change it. A folder and
    /// something inside it are never renamed together, so one step is enough.
    pub(super) fn resolve(&self, path: &VPath) -> Option<VPath> {
        path.as_path().ancestors().find_map(|ancestor| {
            let to = *self.0.get(ancestor)?;
            let below = path.as_path().strip_prefix(ancestor).ok()?;
            Some(
                below
                    .iter()
                    .fold(to.clone(), |path, name| path.join_name(name)),
            )
        })
    }

    fn resolve_stored(&self, path: &str) -> Option<String> {
        self.resolve(&VPath::from_storage_string(path))
            .map(|path| path.to_storage_string())
    }

    /// Moves the values of renamed paths, and returns whether there were any.
    fn move_keys<T>(&self, values: &mut BTreeMap<String, T>) -> bool {
        let renamed: Vec<_> = values
            .keys()
            .filter_map(|path| Some((path.clone(), self.resolve_stored(path)?)))
            .collect();
        // Remove all source keys before writing any destination. Another
        // source can be the target of an earlier rename in a chain or cycle.
        let moved: Vec<_> = renamed
            .into_iter()
            .filter_map(|(from, to)| Some((to, values.remove(&from)?)))
            .collect();
        let any = !moved.is_empty();
        values.extend(moved);
        any
    }
}

impl PaneState {
    /// Returns whether anything changed. The caller lists the folder again if the
    /// pane now shows it under a new path.
    fn follow_renamed_folders(&mut self, renamed: &RenamedPaths<'_>) -> bool {
        let shown = renamed.resolve(&self.active().path).is_some();
        if shown {
            // The cursor and the selection return with the listing of the new path.
            self.cancel_work();
            self.remember_navigation();
        }
        let mut changed = renamed.move_keys(&mut self.folder_views);
        changed |= renamed.move_keys(&mut self.locations);
        for location in self.locations.values_mut() {
            for path in location
                .columns
                .iter_mut()
                .chain(&mut location.selected_paths)
                .chain(&mut location.focused_column)
            {
                if let Some(to) = renamed.resolve_stored(path) {
                    *path = to;
                    changed = true;
                }
            }
        }
        for tab in &mut self.tabs {
            if let Some(to) = renamed.resolve(&tab.path) {
                tab.path = to;
                tab.base_listing = None;
                tab.listing = None;
                self.tabs_revision = self.tabs_revision.wrapping_add(1);
                changed = true;
            }
            for path in &mut tab.history {
                if let Some(to) = renamed.resolve(path) {
                    *path = to;
                    changed = true;
                }
            }
        }
        if shown {
            self.reset_directory_view();
            self.revision = self.revision.wrapping_add(1);
        }
        changed
    }
}

impl AppModel {
    /// Returns the panes that show a renamed folder, or one inside it. They need
    /// a new listing.
    pub(super) fn follow_renames(
        &mut self,
        moves: &[RenameRecord],
        direction: HistoryDirection,
    ) -> Vec<PaneId> {
        let renamed = RenamedPaths::new(moves, direction);
        let shown = [PaneId::Left, PaneId::Right]
            .into_iter()
            .filter(|pane| {
                renamed
                    .resolve(self.pane(*pane).current_directory())
                    .is_some()
            })
            .collect();
        let tags_changed = renamed.move_keys(&mut self.tags);
        if tags_changed {
            self.tags_revision = self.tags_revision.wrapping_add(1);
        }
        let mut changed = tags_changed;
        for state in &mut self.panes {
            changed |= state.follow_renamed_folders(&renamed);
        }
        if changed {
            self.persist_session();
        }
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renamed_folders_carry_what_is_inside_them_and_nothing_else() {
        let record = |from: &str, to: &str| RenameRecord {
            from: from.into(),
            to: to.into(),
            metadata: None,
        };
        // Two folders that trade names, and one with a similar name.
        let moves = [record("/a/one", "/a/two"), record("/a/two", "/a/one")];
        let renamed = RenamedPaths::new(&moves, HistoryDirection::Redo);
        let resolve = |path: &str| renamed.resolve(&path.into());
        assert_eq!(resolve("/a/one"), Some("/a/two".into()));
        assert_eq!(resolve("/a/one/x/y"), Some("/a/two/x/y".into()));
        assert_eq!(resolve("/a/two/x"), Some("/a/one/x".into()));
        for unchanged in ["/", "/a", "/a/one-more", "/b/one"] {
            assert_eq!(resolve(unchanged), None);
        }
        let mut values = BTreeMap::from([
            ("/a/one/x".to_owned(), 1),
            ("/a/two/x".to_owned(), 2),
            ("/a/one-more".to_owned(), 3),
        ]);
        assert!(renamed.move_keys(&mut values));
        assert_eq!(
            values,
            BTreeMap::from([
                ("/a/two/x".to_owned(), 1),
                ("/a/one/x".to_owned(), 2),
                ("/a/one-more".to_owned(), 3),
            ])
        );
        let moves = [record("/a/one", "/a/two")];
        let undone = RenamedPaths::new(&moves, HistoryDirection::Undo);
        assert_eq!(undone.resolve(&"/a/two/x".into()), Some("/a/one/x".into()));
        assert!(!undone.move_keys(&mut BTreeMap::from([("/a/one".to_owned(), 1)])));
    }
}
