//! Pure-Rust column formatters and inline expandable tree state for List view.

use dualpane_core::tr;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::Arc;

use dualpane_core::{
    CancelToken, EntryKind, Metadata, SelectionKey, SortDirection, SortKey, SortSpec, VPath,
};
use dualpane_index::{IndexError, Listing, ListingRequest, ListingTask};
use dualpane_vfs::Vfs;

/// One flattened child row inserted below an expanded folder in List view.
#[derive(Clone, Debug)]
pub struct ExpandedNode {
    pub path: VPath,
    pub name: OsString,
    pub kind: EntryKind,
    pub metadata: Option<Metadata>,
    pub depth: u16,
}

impl ExpandedNode {
    #[must_use]
    pub fn selection_key(&self) -> SelectionKey {
        SelectionKey::Path(self.path.clone())
    }

    /// Returns whether both nodes show the same row, whatever their depth.
    #[must_use]
    pub fn same_details(&self, other: &Self) -> bool {
        self.path == other.path
            && self.kind == other.kind
            && match (&self.metadata, &other.metadata) {
                (Some(left), Some(right)) => left.same_details(right),
                (None, None) => true,
                _ => false,
            }
    }
}

/// One flattened row when inline folder expansion is active in List view.
#[derive(Clone, Debug)]
pub enum TreeRow {
    Root {
        source_index: u32,
        expanded: bool,
    },
    Child {
        node: Box<ExpandedNode>,
        expanded: bool,
    },
}

/// Unified metadata for any visible row in a List/Grid pane (root entry or expanded child).
#[derive(Clone, Debug)]
pub struct ResolvedRow {
    pub path: VPath,
    pub name: OsString,
    pub kind: EntryKind,
    pub key: SelectionKey,
    pub source_index: Option<u32>,
}

/// Projects root `listing` entries and any expanded descendant folders into a
/// single depth-first row list shared by both `ListingListModel` and `PaneState`.
#[must_use]
pub fn build_tree_rows(listing: &Listing, expansion: &TreeExpansionState) -> Vec<TreeRow> {
    let mut rows = Vec::with_capacity(listing.len());
    let mut descendants = Vec::new();
    for pos in 0..listing.len() {
        let Some(source_index) = listing.source_index_at_row(pos) else {
            continue;
        };
        let Some(entry) = listing.entry(source_index) else {
            continue;
        };
        let full_path = listing.parent().join_name(entry.name());
        let expanded = entry.kind().is_directory() && expansion.is_expanded(&full_path);
        rows.push(TreeRow::Root {
            source_index,
            expanded,
        });
        if expanded {
            descendants.clear();
            expansion.collect_descendants(&full_path, &mut descendants);
            for node in descendants.drain(..) {
                let child_expanded = node.kind.is_directory() && expansion.is_expanded(&node.path);
                rows.push(TreeRow::Child {
                    node: Box::new(node),
                    expanded: child_expanded,
                });
            }
        }
    }
    rows
}

/// Resolves a single `TreeRow` into unified row metadata.
#[must_use]
pub fn resolve_tree_row(listing: &Listing, row: &TreeRow) -> Option<ResolvedRow> {
    match row {
        TreeRow::Root { source_index, .. } => {
            let entry = listing.entry(*source_index)?;
            Some(ResolvedRow {
                path: listing.parent().join_name(entry.name()),
                name: entry.name().to_os_string(),
                kind: entry.kind(),
                key: SelectionKey::for_entry(listing.parent(), entry),
                source_index: Some(*source_index),
            })
        }
        TreeRow::Child { node, .. } => Some(ResolvedRow {
            path: node.path.clone(),
            name: node.name.clone(),
            kind: node.kind,
            key: node.selection_key(),
            source_index: None,
        }),
    }
}

/// Manages expanded folders and their cached child rows for a single pane.
#[derive(Clone, Debug, Default)]
pub struct TreeExpansionState {
    expanded: BTreeSet<VPath>,
    children: BTreeMap<VPath, Vec<ExpandedNode>>,
}

impl TreeExpansionState {
    pub fn clear(&mut self) {
        self.expanded.clear();
        self.children.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.expanded.is_empty()
    }

    pub fn is_expanded(&self, path: &VPath) -> bool {
        self.expanded.contains(path)
    }

    /// Collapses `path` and every expanded descendant beneath it.
    pub fn collapse(&mut self, path: &VPath) -> bool {
        let was_expanded = self.expanded.remove(path);
        if was_expanded {
            let prefix = path.as_path();
            self.expanded
                .retain(|candidate| !candidate.as_path().starts_with(prefix));
            self.children
                .retain(|candidate, _| !candidate.as_path().starts_with(prefix));
        }
        was_expanded
    }

    /// Marks `path` as expanded with its sorted child entries.
    pub fn set_expanded(&mut self, path: VPath, mut items: Vec<ExpandedNode>) {
        let parent_depth = self.depth_of(&path).unwrap_or(0);
        for item in &mut items {
            item.depth = parent_depth.saturating_add(1);
        }
        self.expanded.insert(path.clone());
        self.children.insert(path, items);
    }

    /// Marks `path` as expanded only if it is either a direct child of `root_dir`
    /// or a visible child of a still-expanded ancestor folder. Prevents stale
    /// async loads from inserting orphaned wrong-depth entries after a parent collapses.
    pub fn set_expanded_if_valid(
        &mut self,
        root_dir: &VPath,
        path: VPath,
        mut items: Vec<ExpandedNode>,
    ) -> bool {
        let parent_depth = if path.parent().as_ref() == Some(root_dir) {
            0
        } else if let Some(depth) = self.depth_of(&path) {
            depth
        } else {
            return false;
        };
        for item in &mut items {
            item.depth = parent_depth.saturating_add(1);
        }
        self.expanded.insert(path.clone());
        self.children.insert(path, items);
        true
    }

    /// Expanded folders, each one after the folders that contain it.
    pub fn expanded(&self) -> impl Iterator<Item = &VPath> {
        self.expanded.iter()
    }

    /// Replaces the children of a folder that is still expanded. Subfolders that
    /// vanished from it collapse. Returns whether any row changed.
    pub fn refresh(&mut self, path: &VPath, mut items: Vec<ExpandedNode>) -> bool {
        let Some(old) = self.children.get(path) else {
            return false;
        };
        if old.len() == items.len()
            && old
                .iter()
                .zip(&items)
                .all(|(old, item)| old.same_details(item))
        {
            return false;
        }
        let depth = self.depth_of(path).unwrap_or(0).saturating_add(1);
        for item in &mut items {
            item.depth = depth;
        }
        let folders = items
            .iter()
            .filter(|item| item.kind.is_directory())
            .map(|item| item.path.clone())
            .collect();
        self.children.insert(path.clone(), items);
        self.retain_children(path, &folders);
        true
    }

    /// Collapses expanded folders directly inside `parent` that are not in
    /// `folders`. Returns whether there were any.
    pub fn retain_children(&mut self, parent: &VPath, folders: &BTreeSet<VPath>) -> bool {
        let vanished: Vec<_> = self
            .expanded
            .iter()
            .filter(|path| path.parent().as_ref() == Some(parent) && !folders.contains(*path))
            .cloned()
            .collect();
        for path in &vanished {
            self.collapse(path);
        }
        !vanished.is_empty()
    }

    fn depth_of(&self, path: &VPath) -> Option<u16> {
        for nodes in self.children.values() {
            if let Some(found) = nodes.iter().find(|node| &node.path == path) {
                return Some(found.depth);
            }
        }
        None
    }

    /// Appends all visible expanded descendants of `folder` in depth-first order.
    pub fn collect_descendants(&self, folder: &VPath, out: &mut Vec<ExpandedNode>) {
        let Some(direct) = self.children.get(folder) else {
            return;
        };
        for child in direct {
            out.push(child.clone());
            if child.kind.is_directory() && self.expanded.contains(&child.path) {
                self.collect_descendants(&child.path, out);
            }
        }
    }
}

/// Reads direct children of `folder` for inline tree expansion, respecting the
/// pane's active sort order and hidden-file visibility. Like any listing, it
/// fails once the folder stops responding.
pub fn load_tree_children(
    vfs: &Arc<dyn Vfs>,
    folder: &VPath,
    show_hidden: bool,
    sort: SortSpec,
    cancel: &CancelToken,
) -> Result<Vec<ExpandedNode>, IndexError> {
    let request = ListingRequest {
        path: folder.clone(),
        sort,
    };
    let listing =
        ListingTask::spawn_detailed(Arc::clone(vfs), request)?.wait_complete_cancellable(cancel)?;
    let mut nodes = Vec::with_capacity(listing.len());
    for row in 0..listing.len() {
        let Some((entry, metadata)) = listing
            .source_index_at_row(row)
            .and_then(|index| Some((listing.entry(index)?, listing.metadata(index).cloned())))
        else {
            continue;
        };
        let name = entry.name().to_os_string();
        if !show_hidden && name.to_string_lossy().starts_with('.') {
            continue;
        }
        nodes.push(ExpandedNode {
            path: folder.join_name(&name),
            kind: metadata.as_ref().map_or(entry.kind(), |meta| meta.kind),
            name,
            metadata,
            depth: 1,
        });
    }
    sort_expanded_nodes(&mut nodes, sort);
    Ok(nodes)
}

pub fn sort_expanded_nodes(nodes: &mut [ExpandedNode], sort: SortSpec) {
    nodes.sort_by(|left, right| {
        if sort.directories_first {
            let dir_ord = right.kind.is_directory().cmp(&left.kind.is_directory());
            if dir_ord != std::cmp::Ordering::Equal {
                return dir_ord;
            }
        }
        let primary = match sort.key {
            SortKey::Name => left
                .name
                .to_string_lossy()
                .to_lowercase()
                .cmp(&right.name.to_string_lossy().to_lowercase()),
            SortKey::Size => {
                let left_size = left.metadata.as_ref().map_or(0, |meta| meta.size);
                let right_size = right.metadata.as_ref().map_or(0, |meta| meta.size);
                left_size.cmp(&right_size)
            }
            SortKey::Modified => {
                let left_time = left.metadata.as_ref().and_then(|meta| meta.modified);
                let right_time = right.metadata.as_ref().and_then(|meta| meta.modified);
                left_time.cmp(&right_time)
            }
            SortKey::Kind => format_entry_kind(left.kind, &left.name)
                .cmp(&format_entry_kind(right.kind, &right.name)),
        };
        let ordered = match sort.direction {
            SortDirection::Ascending => primary,
            SortDirection::Descending => primary.reverse(),
        };
        ordered.then_with(|| {
            left.name
                .to_string_lossy()
                .to_lowercase()
                .cmp(&right.name.to_string_lossy().to_lowercase())
        })
    });
}

/// Formats a Unix permission mode (e.g. `0o755`) as `rwxr-xr-x`.
pub fn format_unix_mode(mode: u32) -> String {
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    let mut out = String::with_capacity(9);
    for (mask, ch) in bits {
        out.push(if mode & mask != 0 { ch } else { '-' });
    }
    out
}

/// Formats a concise entry type label for the List view Type column.
pub fn format_entry_kind(kind: EntryKind, name: &OsStr) -> String {
    match kind {
        EntryKind::Directory => tr("Folder").to_owned(),
        EntryKind::Symlink => tr("Symlink").to_owned(),
        EntryKind::File => Path::new(name)
            .extension()
            .and_then(OsStr::to_str)
            .filter(|ext| !ext.is_empty() && ext.len() <= 8)
            .map_or_else(
                || tr("File").to_owned(),
                |ext| tr!("{kind} file", kind = ext.to_uppercase()),
            ),
        EntryKind::Fifo => tr("FIFO").to_owned(),
        EntryKind::Socket => tr("Socket").to_owned(),
        EntryKind::BlockDevice => tr("Block device").to_owned(),
        _ => tr("Item").to_owned(),
    }
}

/// Formats the local file owner (`uid:gid`) without blocking on remote paths.
pub fn format_local_owner(path: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(path).map_or_else(
            |_| "—".to_owned(),
            |meta| format!("{}:{}", meta.uid(), meta.gid()),
        )
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        "—".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use dualpane_vfs::LocalFs;

    use super::*;

    #[test]
    fn formats_permissions_and_entry_kinds() {
        assert_eq!(format_unix_mode(0o755), "rwxr-xr-x");
        assert_eq!(format_unix_mode(0o644), "rw-r--r--");
        assert_eq!(
            format_entry_kind(EntryKind::Directory, OsStr::new("src")),
            "Folder"
        );
        assert_eq!(
            format_entry_kind(EntryKind::File, OsStr::new("main.rs")),
            "RS file"
        );
        assert_eq!(
            format_entry_kind(EntryKind::Symlink, OsStr::new("lnk")),
            "Symlink"
        );
    }

    #[test]
    fn tree_expansion_tracks_nested_depths_and_collapses_descendants() {
        let fixture = tempfile::tempdir().unwrap();
        fs::create_dir_all(fixture.path().join("a/b")).unwrap();
        fs::write(fixture.path().join("a/b/leaf.txt"), b"ok").unwrap();
        fs::write(fixture.path().join("a/.hidden"), b"skip").unwrap();

        let root_a = VPath::from(fixture.path().join("a"));
        let root_b = VPath::from(fixture.path().join("a/b"));
        let vfs: Arc<dyn Vfs> = Arc::new(LocalFs);
        let cancel = CancelToken::new();

        let a_children =
            load_tree_children(&vfs, &root_a, false, SortSpec::default(), &cancel).unwrap();
        assert_eq!(a_children.len(), 1);
        assert_eq!(a_children[0].name, OsString::from("b"));

        let b_children =
            load_tree_children(&vfs, &root_b, false, SortSpec::default(), &cancel).unwrap();
        assert_eq!(b_children.len(), 1);

        let mut tree = TreeExpansionState::default();
        tree.set_expanded(root_a.clone(), a_children);
        tree.set_expanded(root_b.clone(), b_children);

        let mut flat = Vec::new();
        tree.collect_descendants(&root_a, &mut flat);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0].depth, 1);
        assert_eq!(flat[1].depth, 2);

        assert!(tree.collapse(&root_a));
        assert!(!tree.is_expanded(&root_b));
        assert!(tree.is_empty());
    }

    #[test]
    fn set_expanded_if_valid_rejects_collapsed_parent_and_respects_sort_order() {
        let fixture = tempfile::tempdir().unwrap();
        let root = VPath::from(fixture.path());
        fs::create_dir_all(fixture.path().join("a/b")).unwrap();
        fs::write(fixture.path().join("a/alpha.txt"), b"1").unwrap();
        fs::write(fixture.path().join("a/zeta.txt"), b"2").unwrap();
        fs::write(fixture.path().join("a/b/leaf.txt"), b"3").unwrap();

        let root_a = VPath::from(fixture.path().join("a"));
        let root_b = VPath::from(fixture.path().join("a/b"));
        let vfs: Arc<dyn Vfs> = Arc::new(LocalFs);
        let cancel = CancelToken::new();

        let desc = SortSpec {
            key: SortKey::Name,
            direction: SortDirection::Descending,
            directories_first: true,
        };
        let a_children = load_tree_children(&vfs, &root_a, false, desc, &cancel).unwrap();
        assert_eq!(a_children[0].name, OsString::from("b"));
        assert_eq!(a_children[1].name, OsString::from("zeta.txt"));
        assert_eq!(a_children[2].name, OsString::from("alpha.txt"));

        let b_children = load_tree_children(&vfs, &root_b, false, desc, &cancel).unwrap();

        let mut tree = TreeExpansionState::default();
        assert!(tree.set_expanded_if_valid(&root, root_a.clone(), a_children));
        // Collapsing `a` before an in-flight load of `a/b` completes must reject `a/b`.
        assert!(tree.collapse(&root_a));
        assert!(!tree.set_expanded_if_valid(&root, root_b.clone(), b_children));
        assert!(tree.is_empty());
    }
}
