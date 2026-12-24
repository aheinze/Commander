//! Cancellable pure-Rust disk usage scanner with hardlink deduplication.

use dualpane_core::tr;
use std::collections::HashSet;

use dualpane_core::{CancelToken, EntryKind, FileIdentity, VPath};
use dualpane_vfs::Vfs;

/// One node in an analyzed folder size tree, sorted largest-first.
#[derive(Clone, Debug)]
pub struct DiskNode {
    pub path: VPath,
    pub name: String,
    pub bytes: u64,
    pub item_count: u64,
    pub is_dir: bool,
    pub children: Vec<DiskNode>,
}

/// Scans `root` recursively without following symlinks and deduplicating
/// hardlinks by `(device, inode)`.
pub fn analyze_directory(
    vfs: &dyn Vfs,
    root: &VPath,
    cancel: &CancelToken,
) -> Result<DiskNode, String> {
    let mut seen_inodes = HashSet::<FileIdentity>::new();
    scan_node(vfs, root, &mut seen_inodes, cancel, 0)
}

fn scan_node(
    vfs: &dyn Vfs,
    path: &VPath,
    seen_inodes: &mut HashSet<FileIdentity>,
    cancel: &CancelToken,
    depth: usize,
) -> Result<DiskNode, String> {
    cancel
        .check()
        .map_err(|_| tr("Disk usage analysis cancelled").to_owned())?;
    let name = path
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
    let meta = vfs.stat(path, false).map_err(|e| e.to_string())?;
    if meta.kind != EntryKind::Directory {
        let bytes = if meta.kind == EntryKind::File {
            if let Some(id) = meta.identity {
                if seen_inodes.insert(id) { meta.size } else { 0 }
            } else {
                meta.size
            }
        } else {
            0
        };
        return Ok(DiskNode {
            path: path.clone(),
            name,
            bytes,
            item_count: 1,
            is_dir: false,
            children: Vec::new(),
        });
    }

    let mut children = Vec::new();
    let mut total_bytes = 0_u64;
    let mut total_items = 0_u64;
    if depth < 64
        && let Ok(entries) = vfs.read_dir(path, cancel)
    {
        for entry in entries {
            cancel
                .check()
                .map_err(|_| tr("Disk usage analysis cancelled").to_owned())?;
            let Ok(entry) = entry else { continue };
            let child_path = path.join_name(entry.name());
            if let Ok(child) = scan_node(vfs, &child_path, seen_inodes, cancel, depth + 1) {
                total_bytes = total_bytes.saturating_add(child.bytes);
                total_items = total_items.saturating_add(child.item_count);
                children.push(child);
            }
        }
    }
    children.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    Ok(DiskNode {
        path: path.clone(),
        name,
        bytes: total_bytes,
        item_count: total_items,
        is_dir: true,
        children,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use dualpane_vfs::LocalFs;

    use super::*;

    #[test]
    fn analyzes_directory_sizes_sorted_descending_and_deduplicates_hardlinks() {
        let fixture = tempfile::tempdir().unwrap();
        fs::create_dir_all(fixture.path().join("big")).unwrap();
        fs::create_dir_all(fixture.path().join("small")).unwrap();
        let big_file = fixture.path().join("big/data.bin");
        fs::write(&big_file, vec![0_u8; 4096]).unwrap();
        fs::hard_link(&big_file, fixture.path().join("big/hardlink.bin")).unwrap();
        fs::write(fixture.path().join("small/note.txt"), vec![1_u8; 512]).unwrap();

        let tree =
            analyze_directory(&LocalFs, &VPath::from(fixture.path()), &CancelToken::new()).unwrap();
        assert_eq!(tree.bytes, 4096 + 512);
        assert_eq!(tree.children.len(), 2);
        assert_eq!(tree.children[0].name, "big");
        assert_eq!(tree.children[0].bytes, 4096);
        assert_eq!(tree.children[1].name, "small");
        assert_eq!(tree.children[1].bytes, 512);
    }
}
