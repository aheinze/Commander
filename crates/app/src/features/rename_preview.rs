//! Preflight feedback; the rename engine revalidates immediately before writing.
mod steps;
pub use steps::{CaseMode, Preset, Step, StepError};

use dualpane_core::VPath;
use dualpane_core::tr;
use std::os::unix::fs::MetadataExt;
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
};

/// What the preview needs from the filesystem, read once off the GTK thread so
/// editing never waits on a slow or stalled (for example remote) folder.
#[derive(Debug, Default)]
pub struct Snapshot {
    metadata: HashMap<VPath, Metadata>,
    folders: HashMap<VPath, Result<Folder, String>>,
}

#[derive(Debug)]
struct Metadata {
    is_dir: bool,
    size: u64,
    modified: Option<String>,
}

#[derive(Debug)]
struct Folder {
    names: HashSet<OsString>,
    /// Lowercased names, kept when the folder ignores case (SMB, exFAT).
    folded: Option<HashSet<String>>,
}

impl Folder {
    fn read(parent: &VPath) -> std::io::Result<Self> {
        let names: HashSet<OsString> = std::fs::read_dir(parent.as_path())?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<std::io::Result<_>>()?;
        let folded = ignores_case(parent, &names).then(|| {
            names
                .iter()
                .filter_map(|name| name.to_str())
                .map(str::to_lowercase)
                .collect()
        });
        Ok(Self { names, folded })
    }

    fn contains(&self, name: &OsStr) -> bool {
        self.names.contains(name)
            || self.folded.as_ref().is_some_and(|folded| {
                name.to_str()
                    .is_some_and(|name| folded.contains(&name.to_lowercase()))
            })
    }
}

/// Looks up an existing name with its case changed: only a folder that
/// ignores case finds it.
fn ignores_case(parent: &VPath, names: &HashSet<OsString>) -> bool {
    names
        .iter()
        .filter_map(|name| name.to_str())
        .find_map(|name| {
            let swapped = [name.to_lowercase(), name.to_uppercase()]
                .into_iter()
                .find(|variant| variant != name)?;
            (!names.contains(OsStr::new(&swapped))).then(|| {
                std::fs::symlink_metadata(parent.join_name(OsStr::new(&swapped)).as_path()).is_ok()
            })
        })
        .unwrap_or(false)
}

impl Snapshot {
    /// Reads each source's kind and the names in each parent folder. Blocks.
    pub fn read(sources: &[VPath]) -> Self {
        let mut snapshot = Self::default();
        for source in sources {
            if let Ok(info) = std::fs::metadata(source.as_path()) {
                let modified = relm4::gtk::glib::DateTime::from_unix_local(info.mtime())
                    .and_then(|date| date.format("%Y-%m-%d %H-%M-%S"))
                    .ok()
                    .map(|value| value.to_string());
                snapshot.metadata.insert(
                    source.clone(),
                    Metadata {
                        is_dir: info.is_dir(),
                        size: info.len(),
                        modified,
                    },
                );
            }
            if let Some(parent) = source.parent()
                && !snapshot.folders.contains_key(&parent)
            {
                let folder = Folder::read(&parent).map_err(|error| error.to_string());
                snapshot.folders.insert(parent, folder);
            }
        }
        snapshot
    }

    /// Whether the source is a folder, following symbolic links.
    pub fn is_dir(&self, source: &VPath) -> bool {
        self.metadata.get(source).is_some_and(|info| info.is_dir)
    }

    fn exists(&self, target: &VPath) -> Result<bool, String> {
        let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
            return Ok(false);
        };
        match self.folders.get(&parent) {
            Some(Ok(folder)) => Ok(folder.contains(name)),
            Some(Err(error)) => Err(error.clone()),
            None => Ok(false),
        }
    }
}

pub fn validate(items: &[(VPath, String)], snapshot: &Snapshot) -> Vec<Option<String>> {
    let targets: Vec<_> = items
        .iter()
        .map(|(source, name)| source.parent().map(|p| p.join_name(OsStr::new(name))))
        .collect();
    let destination_key = |target: &VPath| {
        if let Some(parent) = target.parent()
            && let Some(Ok(folder)) = snapshot.folders.get(&parent)
            && folder.folded.is_some()
            && let Some(name) = target.file_name().and_then(OsStr::to_str)
        {
            return parent.join_name(OsStr::new(&name.to_lowercase()));
        }
        target.clone()
    };
    let sources: HashSet<_> = items
        .iter()
        .map(|(source, _)| destination_key(source))
        .collect();
    let mut counts = HashMap::new();
    for target in targets.iter().flatten() {
        *counts.entry(destination_key(target)).or_insert(0_usize) += 1;
    }
    items
        .iter()
        .zip(&targets)
        .map(|((source, name), target)| {
            if source.file_name().and_then(OsStr::to_str).is_none() {
                return Some(tr("Filename is not valid UTF-8").into());
            }
            if name.is_empty() || matches!(name.as_str(), "." | "..") || name.contains(['/', '\0'])
            {
                return Some(tr("Invalid filename").into());
            }
            let Some(target) = target else {
                return Some(tr("Cannot rename a filesystem root").into());
            };
            if counts.get(&destination_key(target)).copied().unwrap_or(0) > 1 {
                return Some(tr("Duplicate destination name").into());
            }
            match snapshot.exists(target) {
                Ok(true) if !sources.contains(&destination_key(target)) => {
                    Some(tr("Destination already exists").into())
                }
                Err(error) => Some(error),
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rename_preview_detects_conflicts_but_allows_swaps() {
        let temp = tempfile::tempdir().unwrap();
        let a = VPath::from(temp.path().join("a"));
        let b = VPath::from(temp.path().join("b"));
        std::fs::write(a.as_path(), "a").unwrap();
        std::fs::write(b.as_path(), "b").unwrap();
        let folder = VPath::from(temp.path().join("folder.d"));
        std::fs::create_dir(folder.as_path()).unwrap();
        let snapshot = Snapshot::read(&[a.clone(), b.clone(), folder.clone()]);
        assert!(snapshot.is_dir(&folder) && !snapshot.is_dir(&a));
        // The snapshot is the only filesystem access: later changes need a new one.
        std::fs::write(temp.path().join("late"), "").unwrap();
        assert!(validate(&[(a.clone(), "late".into())], &snapshot)[0].is_none());
        assert!(
            validate(
                &[(a.clone(), "b".into()), (b.clone(), "a".into())],
                &snapshot
            )
            .iter()
            .all(Option::is_none)
        );
        assert!(validate(&[(a.clone(), "b".into())], &snapshot)[0].is_some());
        assert!(
            validate(&[(a.clone(), "x".into()), (b, "x".into())], &snapshot)
                .iter()
                .all(Option::is_some)
        );
        assert!(validate(&[(a, "../escape".into())], &snapshot)[0].is_some());
    }

    #[test]
    fn case_insensitive_folders_flag_case_only_collisions() {
        let temp = tempfile::tempdir().unwrap();
        let a = VPath::from(temp.path().join("a"));
        std::fs::write(a.as_path(), "a").unwrap();
        std::fs::write(temp.path().join("b"), "b").unwrap();
        // Local test folders distinguish case, so "B" is free beside "b".
        let mut snapshot = Snapshot::read(std::slice::from_ref(&a));
        assert!(validate(&[(a.clone(), "B".into())], &snapshot)[0].is_none());
        // On a folder that ignores case (as SMB shares do) it collides.
        for folder in snapshot.folders.values_mut().flatten() {
            folder.folded = Some(["a".to_owned(), "b".to_owned()].into());
        }
        assert!(validate(&[(a.clone(), "B".into())], &snapshot)[0].is_some());
        // Its own name in another spelling is free, and so are names that swap.
        assert!(validate(&[(a.clone(), "A".into())], &snapshot)[0].is_none());
        let b = VPath::from(temp.path().join("b"));
        let swapped = [(a, "B".into()), (b, "A".into())];
        assert!(validate(&swapped, &snapshot).iter().all(Option::is_none));
    }

    #[test]
    fn unreadable_folders_are_reported_for_each_item() {
        let missing = VPath::from("/nonexistent-commander-folder/item");
        let snapshot = Snapshot::read(std::slice::from_ref(&missing));
        let errors = validate(&[(missing, "renamed".into())], &snapshot);
        assert!(
            errors[0]
                .as_deref()
                .is_some_and(|error| error.contains("No such file"))
        );
    }
}

#[cfg(test)]
mod plan_tests;
