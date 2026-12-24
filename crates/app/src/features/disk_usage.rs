//! Cancellable pure-Rust disk usage scanner with hardlink deduplication.

use dualpane_core::tr;
use std::collections::HashSet;

use dualpane_core::{CancelToken, EntryKind, FileIdentity, Metadata, VPath};
use dualpane_vfs::Vfs;

/// One node in an analyzed folder size tree, sorted largest-first.
#[derive(Clone, Debug)]
pub struct DiskNode {
    pub path: VPath,
    pub name: String,
    pub bytes: u64,
    pub item_count: u64,
    /// Folders and items inside whose size could not be found out.
    pub unread: u64,
    pub is_dir: bool,
    pub children: Vec<DiskNode>,
}

impl DiskNode {
    fn new(path: VPath, is_dir: bool) -> Self {
        let name = path
            .file_name()
            .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
        Self {
            path,
            name,
            bytes: 0,
            item_count: u64::from(!is_dir),
            unread: 0,
            is_dir,
            children: Vec::new(),
        }
    }

    fn add(&mut self, child: Self) {
        self.bytes = self.bytes.saturating_add(child.bytes);
        self.item_count = self.item_count.saturating_add(child.item_count);
        self.unread = self.unread.saturating_add(child.unread);
        self.children.push(child);
    }

    fn sort(&mut self) {
        self.children
            .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    }
}

/// Takes an item out of the last of the opened folders. Every folder holds its own
/// copy of the next one, so the change has to reach all of them.
pub fn remove_child(opened: &mut [DiskNode], index: usize) -> Option<DiskNode> {
    let current = opened.last_mut()?;
    if index >= current.children.len() {
        return None;
    }
    let removed = current.children.remove(index);
    let items = removed.item_count.max(1);
    for folder in opened.iter_mut() {
        folder.bytes = folder.bytes.saturating_sub(removed.bytes);
        folder.item_count = folder.item_count.saturating_sub(items);
        folder.unread = folder.unread.saturating_sub(removed.unread);
    }
    for level in (1..opened.len()).rev() {
        let changed = opened[level].clone();
        let parent = &mut opened[level - 1];
        if let Some(copy) = parent
            .children
            .iter_mut()
            .find(|child| child.path == changed.path)
        {
            *copy = changed;
            parent.sort();
        }
    }
    Some(removed)
}

/// The space a file takes up. Holes in sparse files take none.
fn used_bytes(vfs: &dyn Vfs, path: &VPath, metadata: &Metadata) -> u64 {
    if metadata.allocated_size > 0 || metadata.size == 0 {
        return metadata.size.min(metadata.allocated_size);
    }
    // No blocks at all: a file of holes, one so small that it is stored with its
    // name, or a drive that does not tell. Opening files on servers takes too long.
    if metadata.size >= 4096
        && vfs.local_file(path).is_some()
        && let Ok(Some(ranges)) = vfs.sparse_ranges(path, metadata.size)
    {
        return ranges
            .iter()
            .map(|(start, end)| end.saturating_sub(*start))
            .sum();
    }
    metadata.size
}

/// Scans `root` recursively without following symlinks and deduplicating
/// hardlinks by `(device, inode)`. Other drives below `root` are included, but not
/// folders like `/proc` that only show the state of the system.
pub fn analyze_directory(
    vfs: &dyn Vfs,
    root: &VPath,
    cancel: &CancelToken,
) -> Result<DiskNode, String> {
    let check = || {
        cancel
            .check()
            .map_err(|_| tr("Disk usage analysis cancelled").to_owned())
    };
    let list = |folder: &VPath| {
        vfs.read_dir(folder, cancel)
            .map(|entries| entries.collect::<Vec<_>>().into_iter())
    };
    let is_pseudo = |folder: &VPath| dualpane_platform::is_pseudo_filesystem(folder.as_path());
    let mut seen_inodes = HashSet::<FileIdentity>::new();
    check()?;
    let device = |metadata: &Metadata| metadata.identity.map(|identity| identity.device);
    let metadata = vfs.stat(root, false).map_err(|e| e.to_string())?;
    let uses_drive = !is_pseudo(root);
    // Folders are kept in a list, as they can be nested deeper than calls.
    let mut opened = vec![(
        DiskNode::new(root.clone(), true),
        device(&metadata),
        list(root).map_err(|e| e.to_string())?,
    )];
    while let Some((folder, folder_device, entries)) = opened.last_mut() {
        check()?;
        let Some(entry) = entries.next() else {
            let Some((mut done, ..)) = opened.pop() else {
                break;
            };
            done.sort();
            match opened.last_mut() {
                Some((parent, ..)) => parent.add(done),
                None => return Ok(done),
            }
            continue;
        };
        let Ok(entry) = entry else {
            folder.unread += 1;
            continue;
        };
        let path = folder.path.join_name(entry.name());
        let metadata = match vfs.stat(&path, false) {
            Ok(metadata) => metadata,
            // Deleted since the folder was read.
            Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => continue,
            Err(_) => {
                folder.unread += 1;
                continue;
            }
        };
        let mut node = DiskNode::new(path, metadata.kind == EntryKind::Directory);
        if node.is_dir {
            let device = device(&metadata);
            if device == *folder_device || !is_pseudo(&node.path) {
                match list(&node.path) {
                    Ok(entries) => {
                        opened.push((node, device, entries));
                        continue;
                    }
                    Err(_) => node.unread = 1,
                }
            }
        } else if metadata.kind == EntryKind::File
            && uses_drive
            && metadata
                .identity
                .is_none_or(|identity| seen_inodes.insert(identity))
        {
            node.bytes = used_bytes(vfs, &node.path, &metadata);
        }
        folder.add(node);
    }
    Err(tr("Disk usage analysis cancelled").to_owned())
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

    fn analyze(root: &std::path::Path) -> DiskNode {
        analyze_directory(&LocalFs, &root.into(), &CancelToken::new()).unwrap()
    }

    #[test]
    fn sparse_files_count_with_the_space_they_use() {
        let fixture = tempfile::tempdir().unwrap();
        let create = |name: &str| fs::File::create(fixture.path().join(name)).unwrap();
        create("holes").set_len(1 << 40).unwrap();
        let mut partly = create("partly");
        std::io::Write::write_all(&mut partly, &vec![1; 256 * 1024]).unwrap();
        partly.set_len(1 << 40).unwrap();
        partly.sync_all().unwrap();
        let tree = analyze(fixture.path());
        assert_eq!(tree.children[0].name, "partly");
        assert!((256 * 1024..1024 * 1024).contains(&tree.children[0].bytes));
        assert_eq!(tree.children[1].bytes, 0);
    }

    #[test]
    fn unread_and_deep_folders_are_not_passed_over_in_silence() {
        use std::os::unix::fs::PermissionsExt as _;
        let fixture = tempfile::tempdir().unwrap();
        let mut deep = fixture.path().join("deep");
        for _ in 0..100 {
            deep.push("d");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("file"), vec![1; 5000]).unwrap();
        let closed = fixture.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read_dir(&closed).is_ok();
        let tree = analyze(fixture.path());
        assert_eq!(tree.bytes, 5000);
        assert_eq!(tree.item_count, 1);
        // The administrator can read everything.
        assert_eq!(tree.unread, u64::from(!readable));
        assert_eq!(tree.children[0].unread, 0);
        let error = |path: &std::path::Path| {
            analyze_directory(&LocalFs, &path.into(), &CancelToken::new()).is_err()
        };
        assert_eq!(error(&closed), !readable);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn folders_that_only_show_the_system_state_take_no_space() {
        use std::os::unix::fs::MetadataExt as _;
        let device = |path: &str| fs::metadata(path).ok().map(|metadata| metadata.dev());
        if std::path::Path::new("/sys/fs").is_dir() {
            // Every file there claims to have 4 KiB.
            let tree = analyze(std::path::Path::new("/sys/fs"));
            assert_eq!(tree.bytes, 0);
            let groups = tree.children.iter().find(|child| child.name == "cgroup");
            if let Some(groups) = groups
                && device("/sys/fs/cgroup") != device("/sys/fs")
            {
                assert!(groups.children.is_empty());
            }
        }
        for (path, pseudo) in [
            ("/proc", true),
            ("/sys", true),
            ("/", false),
            ("/tmp", false),
        ] {
            if std::path::Path::new(path).is_dir() {
                assert_eq!(
                    dualpane_platform::is_pseudo_filesystem(path.as_ref()),
                    pseudo,
                    "{path}"
                );
            }
        }
    }

    #[test]
    fn removed_items_are_gone_from_every_opened_folder() {
        let fixture = tempfile::tempdir().unwrap();
        fs::create_dir_all(fixture.path().join("a/b")).unwrap();
        fs::write(fixture.path().join("a/b/large"), vec![1; 9000]).unwrap();
        fs::write(fixture.path().join("a/b/small"), vec![1; 10]).unwrap();
        fs::write(fixture.path().join("other"), vec![1; 500]).unwrap();
        let root = analyze(fixture.path());
        let a = root.children[0].clone();
        let b = a.children[0].clone();
        let mut opened = vec![root, a, b];
        assert_eq!(remove_child(&mut opened, 0).unwrap().name, "large");
        assert!(remove_child(&mut opened, 1).is_none());
        // Going up and opening the folder again shows the same.
        assert_eq!(opened[2].children.len(), 1);
        opened.pop();
        assert_eq!((opened[1].bytes, opened[1].item_count), (10, 1));
        assert_eq!(opened[1].children[0].children.len(), 1);
        opened.pop();
        assert_eq!((opened[0].bytes, opened[0].item_count), (510, 2));
        let names: Vec<_> = opened[0].children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["other", "a"]);
        assert_eq!(opened[0].children[1].children[0].children.len(), 1);
    }
}
