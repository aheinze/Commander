use dualpane_core::tr;
use dualpane_core::{CancelToken, EntryKind, Metadata, Timestamp, VPath};
use dualpane_engine::{
    ConflictAction, ConflictDecision, ConflictPolicy, JobEvent, JobHandle, JobState,
    OperationEngine, ScanOptions, TransferOptions, TransferRecord, TrashRecord,
    journal::BackupRecord,
};
use dualpane_vfs::Vfs;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

mod review;
pub use review::{Filter, Review, ReviewKind};

/// Match whole names or path components with the same wildcard rules as Search.
#[derive(Clone, Debug)]
pub struct Exclusions(Option<regex::RegexSet>);

impl Exclusions {
    pub fn parse(text: &str) -> Result<Self, String> {
        let patterns: Vec<_> = text
            .split([',', ';', '\n'])
            .map(|p| p.trim().trim_end_matches('/'))
            .filter(|p| !p.is_empty())
            .map(super::search::wildcard_pattern)
            .collect();
        if patterns.is_empty() {
            return Ok(Self(None));
        }
        regex::RegexSetBuilder::new(patterns)
            .dot_matches_new_line(true)
            .build()
            .map(|set| Self(Some(set)))
            .map_err(|e| tr!("Invalid exclusion pattern. {e}", e))
    }

    fn matches(&self, path: &Path) -> bool {
        self.0
            .as_ref()
            .is_some_and(|set| set.is_match(&path.to_string_lossy()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompareStatus {
    LeftOnly,
    RightOnly,
    Different,
    Same,
}

#[derive(Clone, Debug)]
pub struct CompareEntry {
    pub relative_path: PathBuf,
    pub status: CompareStatus,
    pub left: Option<Metadata>,
    pub right: Option<Metadata>,
    pub left_digest: Option<String>,
    pub right_digest: Option<String>,
    pub left_link: Option<PathBuf>,
    pub right_link: Option<PathBuf>,
    /// Removing this directory wholesale would also remove an excluded path.
    pub protected: bool,
}

#[cfg(test)]
pub fn compare_directories(
    vfs: &dyn Vfs,
    left: &VPath,
    right: &VPath,
    cancel: &CancelToken,
) -> Result<Vec<CompareEntry>, String> {
    compare_with_contents(vfs, left, right, false, cancel)
}

#[cfg(test)]
pub fn compare_with_contents(
    vfs: &dyn Vfs,
    left: &VPath,
    right: &VPath,
    verify: bool,
    cancel: &CancelToken,
) -> Result<Vec<CompareEntry>, String> {
    compare_filtered(vfs, left, right, verify, &Exclusions(None), cancel)
}

pub fn compare_filtered(
    vfs: &dyn Vfs,
    left: &VPath,
    right: &VPath,
    verify: bool,
    exclusions: &Exclusions,
    cancel: &CancelToken,
) -> Result<Vec<CompareEntry>, String> {
    let mut protected = BTreeSet::new();
    let left_entries =
        collect_tree_checked(vfs, left, cancel, Scan::Compare(exclusions, &mut protected))?;
    let right_entries = collect_tree_checked(
        vfs,
        right,
        cancel,
        Scan::Compare(exclusions, &mut protected),
    )?;
    let mut paths: Vec<_> = left_entries
        .keys()
        .chain(right_entries.keys())
        .cloned()
        .collect();
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .map(|relative_path| {
            check_cancelled(cancel)?;
            let left_meta = left_entries.get(&relative_path).cloned();
            let right_meta = right_entries.get(&relative_path).cloned();
            let left_path = VPath::from(left.as_path().join(&relative_path));
            let right_path = VPath::from(right.as_path().join(&relative_path));
            let fingerprint = |path: &VPath,
                               metadata: &Option<Metadata>|
             -> Result<(Option<String>, Option<PathBuf>), String> {
                match metadata.as_ref().map(|meta| meta.kind) {
                    Some(EntryKind::File) if verify => {
                        let digest = super::sha256(vfs, path, cancel)?;
                        let current = vfs.stat(path, false).map_err(|error| error.to_string())?;
                        if !same_metadata(metadata.as_ref(), Some(&current)) {
                            return Err(tr!(
                                "{path} changed during comparison. Compare again.",
                                path
                            ));
                        }
                        Ok((Some(digest), None))
                    }
                    Some(EntryKind::Symlink) => Ok((
                        None,
                        Some(vfs.read_link(path).map_err(|error| error.to_string())?),
                    )),
                    _ => Ok((None, None)),
                }
            };
            let (left_digest, left_link) = fingerprint(&left_path, &left_meta)?;
            let (right_digest, right_link) = fingerprint(&right_path, &right_meta)?;
            let status = match (&left_meta, &right_meta) {
                (Some(_), None) => CompareStatus::LeftOnly,
                (None, Some(_)) => CompareStatus::RightOnly,
                (Some(left), Some(right))
                    if left.kind == EntryKind::Directory && right.kind == EntryKind::Directory =>
                {
                    CompareStatus::Same
                }
                (Some(left), Some(right))
                    if left.kind == EntryKind::Symlink && right.kind == EntryKind::Symlink =>
                {
                    if left_link == right_link {
                        CompareStatus::Same
                    } else {
                        CompareStatus::Different
                    }
                }
                (Some(left), Some(right))
                    if verify && left.kind == EntryKind::File && right.kind == EntryKind::File =>
                {
                    if left_digest == right_digest {
                        CompareStatus::Same
                    } else {
                        CompareStatus::Different
                    }
                }
                (Some(left), Some(right))
                    if left.kind != right.kind
                        || left.size != right.size
                        || !same_time(left.modified, right.modified) =>
                {
                    CompareStatus::Different
                }
                (Some(_), Some(_)) => CompareStatus::Same,
                (None, None) => unreachable!("path originated in one of the maps"),
            };
            Ok(CompareEntry {
                protected: protected.contains(&relative_path),
                relative_path,
                status,
                left: left_meta,
                right: right_meta,
                left_digest,
                right_digest,
                left_link,
                right_link,
            })
        })
        .collect::<Result<Vec<_>, String>>()
}

enum Scan<'a> {
    /// Collects the folders that hold excluded items.
    Compare(&'a Exclusions, &'a mut BTreeSet<PathBuf>),
    /// A final check immediately before a whole-folder Trash action must see
    /// *everything*. Collects the files that are hidden from the comparison.
    BeforeTrash(&'a mut Vec<VPath>),
}

fn collect_tree_checked(
    vfs: &dyn Vfs,
    root: &VPath,
    cancel: &CancelToken,
    mut scan: Scan<'_>,
) -> Result<BTreeMap<PathBuf, Metadata>, String> {
    let mut result = BTreeMap::new();
    let mut pending = vec![(root.clone(), PathBuf::new())];
    while let Some((directory, relative)) = pending.pop() {
        cancel
            .check()
            .map_err(|_| tr("Compare cancelled").to_owned())?;
        let entries = vfs
            .read_dir(&directory, cancel)
            .map_err(|error| tr!("Could not compare {directory}: {error}", directory, error))?;
        for entry in entries {
            check_cancelled(cancel)?;
            let entry = entry.map_err(|error| error.to_string())?;
            if is_recovery_artifact(entry.name()) {
                if let Scan::BeforeTrash(hidden) = &mut scan {
                    hidden.push(directory.join_name(entry.name()));
                }
                continue;
            }
            let path = directory.join_name(entry.name());
            let child_relative = relative.join(Path::new(entry.name()));
            if let Scan::Compare(exclusions, protected) = &mut scan
                && exclusions.matches(&child_relative)
            {
                for ancestor in relative.ancestors() {
                    if ancestor.as_os_str().is_empty() || !protected.insert(ancestor.to_owned()) {
                        break;
                    }
                }
                continue;
            }
            let metadata = vfs.stat(&path, false).map_err(|error| error.to_string())?;
            if metadata.kind == EntryKind::Directory {
                pending.push((path, child_relative.clone()));
            }
            result.insert(child_relative, metadata);
        }
    }
    Ok(result)
}

fn is_recovery_artifact(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let hex = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_hexdigit());
    if let Some((_, suffix)) = name.rsplit_once(".dualpane-tmp-") {
        return suffix.len() == 16 && hex(suffix);
    }
    name.strip_prefix(".commander-undo-")
        .and_then(|suffix| suffix.split_once('-'))
        .is_some_and(|(nonce, id)| hex(nonce) && hex(id))
}

fn check_cancelled(cancel: &CancelToken) -> Result<(), String> {
    cancel
        .check()
        .map_err(|_| tr("Folder operation cancelled").to_owned())
}

/// Whether two dates are the same one, kept by drives of different precision. FAT
/// stores every second second, exFAT hundredths and many remote drives whole
/// seconds. They cut off the rest, so only an exactly cut date counts as equal.
pub fn same_time(left: Option<Timestamp>, right: Option<Timestamp>) -> bool {
    const PRECISIONS: [u32; 5] = [100, 1_000, 1_000_000, 10_000_000, 1_000_000_000];
    let (Some(left), Some(right)) = (left, right) else {
        return left == right;
    };
    let (cut, exact) = (left.min(right), left.max(right));
    if cut.seconds == exact.seconds {
        cut == exact
            || PRECISIONS
                .iter()
                .any(|step| cut.nanoseconds == exact.nanoseconds / step * step)
    } else {
        cut.nanoseconds == 0
            && cut.seconds % 2 == 0
            && cut.seconds.checked_add(1) == Some(exact.seconds)
    }
}

fn same_metadata(left: Option<&Metadata>, right: Option<&Metadata>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            left.kind == right.kind
                && left.size == right.size
                && left.modified == right.modified
                && left.mode == right.mode
                && left.identity == right.identity
        }
        (None, None) => true,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncDirection {
    LeftToRight,
    RightToLeft,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncActionKind {
    Copy,
    Replace,
    CreateDirectory,
    Trash,
    Blocked,
}

impl SyncActionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Copy => tr("Copy new"),
            Self::Replace => tr("Replace"),
            Self::CreateDirectory => tr("Create folder"),
            Self::Trash => tr("Move to Trash"),
            Self::Blocked => tr("Resolve type conflict"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SyncAction {
    pub relative_path: PathBuf,
    pub kind: SyncActionKind,
    pub source: Option<Metadata>,
    pub destination: Option<Metadata>,
}

#[derive(Clone, Debug)]
pub struct SyncPlan {
    pub left: VPath,
    pub right: VPath,
    pub entries: Vec<CompareEntry>,
    pub direction: SyncDirection,
    pub verified: bool,
    pub actions: Vec<SyncAction>,
    exclusions: Exclusions,
}

impl SyncPlan {
    pub fn roots(&self) -> (&VPath, &VPath) {
        match self.direction {
            SyncDirection::LeftToRight => (&self.left, &self.right),
            SyncDirection::RightToLeft => (&self.right, &self.left),
        }
    }
    pub fn blocked(&self) -> bool {
        self.actions
            .iter()
            .any(|action| action.kind == SyncActionKind::Blocked)
    }
}

#[cfg(test)]
pub fn plan_sync(
    left: VPath,
    right: VPath,
    entries: Vec<CompareEntry>,
    direction: SyncDirection,
    mirror: bool,
    verified: bool,
) -> Result<SyncPlan, String> {
    Ok(Review::new(
        left,
        right,
        entries,
        direction,
        mirror,
        verified,
        Exclusions(None),
    )?
    .into_plan())
}

/// What a sync changed, also when it stopped early. Undo needs it, and the
/// replaced originals must not be left behind without anyone knowing them.
#[derive(Debug, Default)]
pub struct SyncRecord {
    pub transfers: Vec<TransferRecord>,
    pub backups: Vec<BackupRecord>,
    pub trashed: Vec<TrashRecord>,
}

#[cfg(test)]
pub fn execute_sync_plan(
    vfs: &dyn Vfs,
    engine: &OperationEngine,
    plan: &SyncPlan,
    cancel: &CancelToken,
    progress: impl FnMut(usize, &str),
) -> Result<usize, String> {
    execute_recorded(
        vfs,
        engine,
        plan,
        cancel,
        &mut SyncRecord::default(),
        progress,
    )
}

/// Apply only a still-current reviewed plan. Copies use staging, verification,
/// durable writes and the engine's retained replacement backups.
pub fn execute_recorded(
    vfs: &dyn Vfs,
    engine: &OperationEngine,
    plan: &SyncPlan,
    cancel: &CancelToken,
    record: &mut SyncRecord,
    progress: impl FnMut(usize, &str),
) -> Result<usize, String> {
    let mut created = Vec::new();
    let result = apply_actions(vfs, engine, plan, cancel, (record, &mut created), progress);
    // Folders change while they are filled, so they are recorded at the end.
    for (source, destination) in created {
        if let Ok(metadata) = vfs.stat(&destination, false) {
            record.transfers.push(TransferRecord {
                source,
                destination,
                metadata,
                created: true,
                source_removed: false,
                fingerprint: None,
                source_metadata: None,
            });
        }
    }
    result
}

fn apply_actions(
    vfs: &dyn Vfs,
    engine: &OperationEngine,
    plan: &SyncPlan,
    cancel: &CancelToken,
    (record, created): (&mut SyncRecord, &mut Vec<(VPath, VPath)>),
    mut progress: impl FnMut(usize, &str),
) -> Result<usize, String> {
    check_cancelled(cancel)?;
    if plan.actions.iter().any(|action| {
        action.relative_path.as_os_str().is_empty()
            || action
                .relative_path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
    }) {
        return Err(tr("Sync plan contains an invalid relative path").into());
    }
    if plan.blocked() {
        return Err(tr(
            "Resolve file/folder type conflicts and unsupported entries before syncing",
        )
        .into());
    }
    let (source_root, destination_root) = plan.roots();
    let source_real = vfs
        .canonicalize(source_root)
        .map_err(|error| error.to_string())?;
    let destination_real = vfs
        .canonicalize(destination_root)
        .map_err(|error| error.to_string())?;
    if source_real
        .as_path()
        .starts_with(destination_real.as_path())
        || destination_real
            .as_path()
            .starts_with(source_real.as_path())
    {
        return Err(tr(
            "Sync requires separate folders; identical or nested folders cannot be synchronized",
        )
        .into());
    }
    progress(
        0,
        tr("Checking that the reviewed folders have not changed…"),
    );
    let current = compare_filtered(
        vfs,
        &plan.left,
        &plan.right,
        plan.verified,
        &plan.exclusions,
        cancel,
    )?;
    if current.len() != plan.entries.len()
        || !current.iter().zip(&plan.entries).all(|(now, old)| {
            now.relative_path == old.relative_path
                && now.protected == old.protected
                && same_metadata(now.left.as_ref(), old.left.as_ref())
                && same_metadata(now.right.as_ref(), old.right.as_ref())
                && now.left_digest == old.left_digest
                && now.right_digest == old.right_digest
                && now.left_link == old.left_link
                && now.right_link == old.right_link
        })
    {
        return Err(tr("The folders changed after comparison. Compare again before syncing; no changes were applied.").into());
    }
    let mut completed = 0;
    let entries: BTreeMap<_, _> = plan
        .entries
        .iter()
        .map(|entry| (entry.relative_path.as_path(), entry))
        .collect();
    for action in &plan.actions {
        let result = (|| {
            check_cancelled(cancel)?;
            let source = VPath::from(source_root.as_path().join(&action.relative_path));
            let destination = VPath::from(destination_root.as_path().join(&action.relative_path));
            progress(
                completed,
                &format!(
                    "{}: {}",
                    action.kind.label(),
                    action.relative_path.display()
                ),
            );
            for (root, expected) in [
                (source_root, &source_real),
                (destination_root, &destination_real),
            ] {
                if vfs.canonicalize(root).map_err(|error| error.to_string())? != *expected {
                    return Err(tr!("{root} changed since review. Compare again.", root));
                }
            }
            check_parents(vfs, destination_root, &action.relative_path)?;
            let entry = entries
                .get(action.relative_path.as_path())
                .ok_or(tr("Sync action was not part of the comparison"))?;
            let (source_digest, destination_digest, source_link, destination_link) =
                match plan.direction {
                    SyncDirection::LeftToRight => (
                        &entry.left_digest,
                        &entry.right_digest,
                        &entry.left_link,
                        &entry.right_link,
                    ),
                    SyncDirection::RightToLeft => (
                        &entry.right_digest,
                        &entry.left_digest,
                        &entry.right_link,
                        &entry.left_link,
                    ),
                };
            if action.source.is_some() {
                check_parents(vfs, source_root, &action.relative_path)?;
                require_reviewed(
                    vfs,
                    &source,
                    action.source.as_ref(),
                    source_digest.as_deref(),
                    source_link.as_deref(),
                    cancel,
                )?;
            }
            require_reviewed(
                vfs,
                &destination,
                action.destination.as_ref(),
                destination_digest.as_deref(),
                destination_link.as_deref(),
                cancel,
            )?;
            match action.kind {
                SyncActionKind::CreateDirectory => {
                    vfs.create_dir(&destination)
                        .map_err(|error| error.to_string())?;
                    created.push((source, destination));
                    Ok(())
                }
                SyncActionKind::Copy | SyncActionKind::Replace => {
                    let job = engine.spawn_copy(
                        vec![source],
                        destination
                            .parent()
                            .ok_or(tr("Destination has no parent"))?,
                        ScanOptions::default(),
                        TransferOptions {
                            conflict_policy: ConflictPolicy::Ask,
                            verify: true,
                            durable: true,
                            parallel: false,
                        },
                    );
                    await_sync_job(
                        vfs,
                        job,
                        cancel,
                        record,
                        Some((
                            destination,
                            action.destination.as_ref(),
                            destination_digest.as_deref(),
                            destination_link.as_deref(),
                        )),
                    )
                }
                SyncActionKind::Trash => {
                    if action
                        .destination
                        .as_ref()
                        .is_some_and(|meta| meta.kind == EntryKind::Directory)
                    {
                        if entry.protected {
                            return Err(tr!(
                                "{destination} contains excluded items. Compare again.",
                                destination
                            ));
                        }
                        let mut hidden = Vec::new();
                        let descendants = collect_tree_checked(
                            vfs,
                            &destination,
                            cancel,
                            Scan::BeforeTrash(&mut hidden),
                        )?;
                        if !kept_for_undo_only(vfs, engine, hidden) {
                            return Err(tr!(
                                "{root} contains recovery files. Restore or remove them before mirroring this folder.",
                                root = destination
                            ));
                        }
                        let expected: Vec<_> = plan
                            .entries
                            .iter()
                            .filter(|entry| {
                                entry.relative_path != action.relative_path
                                    && entry.relative_path.starts_with(&action.relative_path)
                            })
                            .collect();
                        if descendants.len() != expected.len() {
                            return Err(tr!(
                                "{destination} changed since review. Compare again.",
                                destination
                            ));
                        }
                        for entry in expected {
                            let relative = entry
                                .relative_path
                                .strip_prefix(&action.relative_path)
                                .map_err(|error| error.to_string())?;
                            let (metadata, digest, link) = match plan.direction {
                                SyncDirection::LeftToRight => {
                                    (&entry.right, &entry.right_digest, &entry.right_link)
                                }
                                SyncDirection::RightToLeft => {
                                    (&entry.left, &entry.left_digest, &entry.left_link)
                                }
                            };
                            if !same_metadata(descendants.get(relative), metadata.as_ref()) {
                                return Err(tr!(
                                    "{destination} changed since review. Compare again.",
                                    destination
                                ));
                            }
                            require_reviewed(
                                vfs,
                                &VPath::from(destination.as_path().join(relative)),
                                metadata.as_ref(),
                                digest.as_deref(),
                                link.as_deref(),
                                cancel,
                            )?;
                        }
                    }
                    // The absence of the source is part of the reviewed plan.
                    // Check after inspecting descendants, just before moving to Trash.
                    // A partial mirror can remove a child of a folder missing
                    // entirely on the source. Check the first absent ancestor
                    // rather than traversing a newly created directory or link.
                    let mut absent = action.relative_path.as_path();
                    while let Some(parent) = absent.parent()
                        && let Some(entry) = entries.get(parent)
                        && match plan.direction {
                            SyncDirection::LeftToRight => entry.left.is_none(),
                            SyncDirection::RightToLeft => entry.right.is_none(),
                        }
                    {
                        absent = parent;
                    }
                    check_parents(vfs, source_root, absent)?;
                    let missing = VPath::from(source_root.as_path().join(absent));
                    require_reviewed(vfs, &missing, None, None, None, cancel)?;
                    let job = engine.spawn_trash(vec![destination]);
                    await_sync_job(vfs, job, cancel, record, None)
                }
                SyncActionKind::Blocked => unreachable!("blocked plans were rejected"),
            }
        })();
        result.map_err(|error| {
            tr!(
                "Stopped after {completed} of {count} changes: {error}",
                completed,
                count = plan.actions.len(),
                error
            )
        })?;
        completed += 1;
    }
    Ok(completed)
}

/// Whether the hidden files are unchanged originals of completed operations. Those
/// serve only Undo, which finds them again once the folder is back from the Trash.
/// Files of interrupted operations may be the only copy and have to stay.
fn kept_for_undo_only(vfs: &dyn Vfs, engine: &OperationEngine, mut hidden: Vec<VPath>) -> bool {
    if hidden.is_empty() {
        return true;
    }
    let journals = engine
        .journal_directory()
        .and_then(|directory| std::fs::read_dir(directory).ok());
    for journal in journals.into_iter().flatten().flatten() {
        let path = journal.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "jsonl")
        {
            continue;
        }
        let Ok(job) = dualpane_engine::journal::read_journal(&path) else {
            continue;
        };
        if job.state == Some(JobState::Done) && job.errors.is_empty() {
            hidden.retain(|path| {
                !job.backups.iter().any(|backup| {
                    backup.backup == *path
                        && vfs.stat(path, false).is_ok_and(|current| {
                            same_metadata(Some(&current), Some(&backup.metadata))
                        })
                })
            });
            if hidden.is_empty() {
                return true;
            }
        }
    }
    false
}

type ReviewedTarget<'a> = (
    VPath,
    Option<&'a Metadata>,
    Option<&'a str>,
    Option<&'a Path>,
);

fn require_reviewed(
    vfs: &dyn Vfs,
    path: &VPath,
    expected: Option<&Metadata>,
    digest: Option<&str>,
    link: Option<&Path>,
    cancel: &CancelToken,
) -> Result<(), String> {
    check_cancelled(cancel)?;
    let current = match vfs.stat(path, false) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => None,
        Err(error) => return Err(error.to_string()),
    };
    if !same_metadata(current.as_ref(), expected)
        || digest
            .is_some_and(|expected| super::sha256(vfs, path, cancel).as_deref() != Ok(expected))
        || link.is_some_and(|expected| !vfs.read_link(path).is_ok_and(|link| link == expected))
    {
        return Err(tr!(
            "{path} changed or became unreadable since review. Compare again.",
            path
        ));
    }
    Ok(())
}

fn check_parents(vfs: &dyn Vfs, root: &VPath, relative: &Path) -> Result<(), String> {
    let mut path = root.as_path().to_path_buf();
    if let Some(parent) = relative.parent() {
        for component in parent.components() {
            path.push(component);
            if vfs
                .stat(&VPath::from(path.as_path()), false)
                .map_err(|error| error.to_string())?
                .kind
                != EntryKind::Directory
            {
                return Err(tr!(
                    "{path} is no longer a directory. Compare again.",
                    path = path.display()
                ));
            }
        }
    }
    Ok(())
}

fn await_sync_job(
    vfs: &dyn Vfs,
    job: JobHandle,
    cancel: &CancelToken,
    record: &mut SyncRecord,
    expected: Option<ReviewedTarget<'_>>,
) -> Result<(), String> {
    let mut space_error = None;
    loop {
        if cancel.is_cancelled() {
            job.cancel();
        }
        match job.events().recv_timeout(Duration::from_millis(40)) {
            Ok(JobEvent::Finished { .. }) => break,
            Ok(JobEvent::SpaceChanged { .. }) => {
                // Sync owns this job privately. No Jobs row can resume it.
                if let Some(issue) = job.control().space_issue() {
                    let available = issue
                        .available_bytes
                        .map_or_else(|| tr("unknown").to_owned(), |bytes| bytes.to_string());
                    space_error = Some(tr!(
                        "Insufficient space on {destination}. Need {required} bytes, {available} available.",
                        destination = issue.destination,
                        required = issue.required_bytes,
                        available
                    ));
                    job.cancel();
                }
            }
            Ok(JobEvent::Conflict {
                conflict_id,
                conflict,
                ..
            }) => {
                let acceptable = expected
                    .as_ref()
                    .is_some_and(|(path, metadata, digest, link)| {
                        conflict.destination == *path
                            && metadata.is_some()
                            && require_reviewed(vfs, path, *metadata, *digest, *link, cancel)
                                .is_ok()
                    });
                if !acceptable {
                    job.cancel();
                } else {
                    let _ = job.resolve_conflict(
                        conflict_id,
                        ConflictDecision {
                            action: ConflictAction::Overwrite,
                            apply_to_all: false,
                        },
                    );
                }
            }
            Ok(_) => {}
            Err(error) if error.is_timeout() => {}
            Err(_) => break,
        }
    }
    let summary = job.join();
    if let Some(error) = space_error {
        return Err(error);
    }
    if summary.state != JobState::Done || !summary.outcome.errors.is_empty() {
        return Err(summary.outcome.errors.first().map_or_else(
            || tr("The transfer did not finish.").to_owned(),
            |error| error.message.clone(),
        ));
    }
    let outcome = summary.outcome;
    record.transfers.extend(outcome.transfers);
    record.trashed.extend(outcome.trash_records);
    if !crate::app::fileops::discard_remote_backups(vfs, &outcome.backups) {
        record.backups.extend(outcome.backups);
    }
    Ok(())
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
