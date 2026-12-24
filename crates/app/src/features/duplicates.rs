//! Size-first duplicate discovery. Symlinks and repeated hard links are excluded.
use dualpane_core::tr;
use dualpane_core::{CancelToken, EntryKind, Metadata, VPath};
use dualpane_vfs::Vfs;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug)]
pub struct DuplicateGroup {
    pub size: u64,
    digest: String,
    pub files: Vec<DuplicateFile>,
}

#[derive(Debug)]
pub struct DuplicateFile {
    pub path: VPath,
    pub modified: Option<dualpane_core::Timestamp>,
    identity: Option<dualpane_core::FileIdentity>,
}

#[derive(Clone, Copy)]
pub enum Keep {
    Newest,
    Oldest,
}

impl DuplicateGroup {
    /// An explicitly preferred folder wins. For equal times (or no timestamp),
    /// stable path order breaks ties.
    fn keep(&self, rule: Keep, preferred: Option<&VPath>) -> usize {
        self.files
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let priority = |f: &DuplicateFile| {
                    preferred.is_some_and(|dir| f.path.as_path().starts_with(dir.as_path()))
                };
                priority(b)
                    .cmp(&priority(a))
                    .then_with(|| b.modified.is_some().cmp(&a.modified.is_some()))
                    .then_with(|| match rule {
                        Keep::Newest => b.modified.cmp(&a.modified),
                        Keep::Oldest => a.modified.cmp(&b.modified),
                    })
                    .then_with(|| a.path.cmp(&b.path))
            })
            .map_or(0, |(index, _)| index)
    }
}

/// A group in a validated selection. Indices refer to the original scan so
/// that a partial review can keep its group numbers and row identities.
pub struct AffectedGroup<'a> {
    pub number: usize,
    pub first_row: usize,
    pub selected: usize,
    pub group: &'a DuplicateGroup,
}

impl DuplicateResults {
    pub fn redundant(&self, rule: Keep, preferred: Option<&VPath>) -> Vec<usize> {
        let mut rows = Vec::new();
        let mut base = 0;
        for group in &self.groups {
            let keep = base + group.keep(rule, preferred);
            let end = base + group.files.len();
            rows.extend((base..end).filter(|i| *i != keep));
            base = end;
        }
        rows
    }

    /// Convert a frozen set of table rows to checked groups. Reuse this both
    /// for the confirmation and the worker, never trust the UI alone.
    pub fn affected(&self, selected: &BTreeSet<usize>) -> Result<Vec<AffectedGroup<'_>>, String> {
        if selected.is_empty() {
            return Err(tr("Select files to move to Trash.").into());
        }
        let mut base = 0;
        let mut groups = Vec::new();
        for (index, group) in self.groups.iter().enumerate() {
            let number = index + 1;
            let end = base + group.files.len();
            let count = selected.range(base..end).count();
            if count == group.files.len() {
                return Err(tr!(
                    "Keep at least one copy in group #{number}. Deselect a file to keep it.",
                    number
                ));
            }
            if count > 0 {
                groups.push(AffectedGroup {
                    number,
                    first_row: base,
                    selected: count,
                    group,
                });
            }
            base = end;
        }
        if selected.last().is_some_and(|i| *i >= base) {
            return Err(tr("Selection changed. Scan again.").into());
        }
        Ok(groups)
    }

    pub fn verify(
        &self,
        vfs: &dyn Vfs,
        selected: &BTreeSet<usize>,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        let groups = self.affected(selected)?;
        let check = |file: &DuplicateFile, size: u64| -> Result<(), String> {
            cancel
                .check()
                .map_err(|_| tr("Verification cancelled").to_owned())?;
            let actual = vfs
                .stat(&file.path, false)
                .map_err(|e| tr!("{value}. Scan again.", value = e))?;
            if actual.kind != EntryKind::File
                || actual.size != size
                || actual.identity != file.identity
                || actual.modified != file.modified
            {
                return Err(tr!("{path} changed. Scan again.", path = file.path));
            }
            Ok(())
        };
        // Rehash the chosen files and the surviving copies, even if a writer
        // preserved file length and mtime. Reject the entire request on error.
        for AffectedGroup { group, .. } in &groups {
            for file in &group.files {
                check(file, group.size)?;
                if super::sha256(vfs, &file.path, cancel)? != group.digest {
                    return Err(tr!(
                        "{path} no longer matches. Scan again.",
                        path = file.path
                    ));
                }
            }
        }
        for AffectedGroup { group, .. } in groups {
            for file in &group.files {
                check(file, group.size)?;
            }
        }
        Ok(())
    }
}
#[derive(Default, Debug)]
pub struct DuplicateResults {
    pub groups: Vec<DuplicateGroup>,
    pub scanned: usize,
    pub skipped: usize,
    pub warnings: Vec<String>,
}
impl DuplicateResults {
    pub fn reclaimable(&self) -> u64 {
        self.groups.iter().fold(0_u64, |sum, group| {
            sum.saturating_add(
                group
                    .size
                    .saturating_mul(group.files.len().saturating_sub(1) as u64),
            )
        })
    }
    fn warning(&mut self, text: String) {
        self.skipped += 1;
        if self.warnings.len() < 20 {
            self.warnings.push(text);
        }
    }
}
pub fn find(
    vfs: &dyn Vfs,
    root: &VPath,
    hidden: bool,
    cancel: &CancelToken,
) -> Result<DuplicateResults, String> {
    let mut result = DuplicateResults::default();
    let mut sizes: BTreeMap<u64, Vec<(VPath, Metadata)>> = BTreeMap::new();
    let mut identities = HashSet::new();
    let mut directories = HashSet::new();
    let mut pending = vec![root.clone()];
    while let Some(directory) = pending.pop() {
        cancel
            .check()
            .map_err(|_| tr("Duplicate scan cancelled").to_owned())?;
        if !directories.insert(vfs.canonicalize(&directory).map_err(|e| e.to_string())?) {
            continue;
        }
        let entries = match vfs.read_dir(&directory, cancel) {
            Ok(entries) => entries,
            Err(error) => {
                result.warning(format!("{directory}: {error}"));
                continue;
            }
        };
        for entry in entries {
            cancel
                .check()
                .map_err(|_| tr("Duplicate scan cancelled").to_owned())?;
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    result.warning(error.to_string());
                    continue;
                }
            };
            if !hidden && entry.name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let path = directory.join_name(entry.name());
            let metadata = match vfs.stat(&path, false) {
                Ok(metadata) => metadata,
                Err(error) => {
                    result.warning(format!("{path}: {error}"));
                    continue;
                }
            };
            match metadata.kind {
                EntryKind::Directory => pending.push(path),
                EntryKind::File => {
                    if metadata.identity.is_some_and(|id| !identities.insert(id)) {
                        continue;
                    }
                    result.scanned += 1;
                    if result.scanned > 500_000 {
                        return Err(
                            tr("Scan exceeds 500,000 files. Choose a smaller folder.").into()
                        );
                    }
                    sizes
                        .entry(metadata.size)
                        .or_default()
                        .push((path, metadata));
                }
                _ => {}
            }
        }
    }
    for (size, candidates) in sizes.into_iter().filter(|(_, files)| files.len() > 1) {
        let mut hashes: BTreeMap<String, Vec<DuplicateFile>> = BTreeMap::new();
        for (path, before) in candidates {
            cancel
                .check()
                .map_err(|_| tr("Duplicate scan cancelled").to_owned())?;
            match super::sha256(vfs, &path, cancel).and_then(|hash| {
                let after = vfs.stat(&path, false).map_err(|e| e.to_string())?;
                if after.kind != before.kind
                    || after.identity != before.identity
                    || after.size != before.size
                    || after.modified != before.modified
                {
                    return Err(tr("File changed during scan").into());
                }
                Ok(hash)
            }) {
                Ok(hash) => hashes.entry(hash).or_default().push(DuplicateFile {
                    path,
                    modified: before.modified,
                    identity: before.identity,
                }),
                Err(error) => {
                    cancel
                        .check()
                        .map_err(|_| tr("Duplicate scan cancelled").to_owned())?;
                    result.warning(format!("{path}: {error}"));
                }
            }
        }
        for (digest, mut files) in hashes.into_iter().filter(|(_, files)| files.len() > 1) {
            // GVfs shows a link to a file as that file. It is no second copy.
            files.retain(|file| match crate::gvfs_fs::is_remote_link(&file.path) {
                Ok(link) => !link,
                Err(error) => {
                    result.warning(error.to_string());
                    false
                }
            });
            if files.len() < 2 {
                continue;
            }
            files.sort_by(|a, b| a.path.cmp(&b.path));
            result.groups.push(DuplicateGroup {
                size,
                digest,
                files,
            });
        }
    }
    result
        .groups
        .sort_by_key(|g| std::cmp::Reverse(g.size.saturating_mul(g.files.len() as u64 - 1)));
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_scan_groups_content_not_names_and_excludes_links() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "same").unwrap();
        std::fs::write(dir.path().join("b"), "same").unwrap();
        std::fs::write(dir.path().join("c"), "else").unwrap();
        std::fs::write(dir.path().join(".hidden"), "same").unwrap();
        std::fs::hard_link(dir.path().join("a"), dir.path().join("hard")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();
        let root = VPath::from(dir.path());
        let result = find(&dualpane_vfs::LocalFs, &root, false, &CancelToken::new()).unwrap();
        assert_eq!(result.groups.len(), 1);
        assert_eq!(result.groups[0].files.len(), 2);
        assert_eq!(result.reclaimable(), 4);
        assert_eq!(
            find(&dualpane_vfs::LocalFs, &root, true, &CancelToken::new())
                .unwrap()
                .groups[0]
                .files
                .len(),
            3
        );
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(find(&dualpane_vfs::LocalFs, &root, false, &cancelled).is_err());
    }

    #[test]
    fn selection_uses_dates_and_preferred_subtrees_and_never_empties_a_group() {
        let dir = tempfile::tempdir().unwrap();
        let vfs = dualpane_vfs::LocalFs;
        let cancel = CancelToken::new();
        let stamp = |seconds| std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        for (name, seconds) in [("a", 30), ("b/nested", 20), ("c", 10)] {
            let parent = dir.path().join(name);
            std::fs::create_dir_all(&parent).unwrap();
            let file = parent.join("example");
            std::fs::write(&file, b"same").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(stamp(seconds))
                .unwrap();
        }
        let root = VPath::from(dir.path());
        let res = find(&vfs, &root, false, &cancel).unwrap();
        assert_eq!(res.redundant(Keep::Newest, None), vec![1, 2]);
        assert_eq!(res.redundant(Keep::Oldest, None), vec![0, 1]);
        assert_eq!(
            res.redundant(Keep::Newest, Some(&VPath::from(dir.path().join("b")))),
            vec![0, 2]
        );
        for bad in [
            BTreeSet::new(),
            BTreeSet::from([0, 1, 2]),
            BTreeSet::from([3]),
        ] {
            assert!(res.verify(&vfs, &bad, &cancel).is_err());
        }
        let rows = BTreeSet::from([1, 2]);
        res.verify(&vfs, &rows, &cancel).unwrap();
        let stopped = CancelToken::new();
        stopped.cancel();
        assert!(res.verify(&vfs, &rows, &stopped).is_err());
        let survivor = dir.path().join("a/example");
        std::fs::write(&survivor, "else").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&survivor)
            .unwrap()
            .set_modified(stamp(30))
            .unwrap();
        assert!(
            res.verify(&vfs, &rows, &cancel)
                .unwrap_err()
                .contains("no longer matches")
        );
        std::fs::remove_file(survivor).unwrap();
        assert!(res.verify(&vfs, &rows, &cancel).is_err());
    }
}
