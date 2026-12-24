//! Filesystem edits driven from the UI thread's worker callbacks: history replay, batch
//! rename, recursive mode changes, and folder synchronisation.

use super::*;

/// Only complete transfers into new destinations can be reversed without a
/// pre-operation backup. Never infer effects from the requested source names.
pub(super) fn transfer_history(
    kind: JobKind,
    records: Vec<TransferRecord>,
) -> Option<HistoryEntry> {
    if records.is_empty() || records.iter().any(|record| !record.created) {
        return None;
    }
    match kind {
        JobKind::Copy => Some(HistoryEntry::Copy {
            records,
            trashed: Vec::new(),
        }),
        JobKind::Move if records.iter().all(|record| record.source_removed) => {
            Some(HistoryEntry::Move { records })
        }
        _ => None,
    }
}

/// What a successfully finished transfer means for undo history.
#[derive(Debug)]
pub(super) enum TransferHistory {
    Record(HistoryEntry),
    /// Only existing folders were merged and everything inside was skipped:
    /// nothing was created, replaced, or removed, so earlier entries still
    /// describe the files.
    Unchanged,
    /// The transfer changed files it cannot reverse; earlier entries could
    /// now act on them, so history ends here.
    Invalidate,
}

pub(super) fn classify_transfer(
    kind: JobKind,
    records: Vec<TransferRecord>,
    backups: Vec<dualpane_engine::journal::BackupRecord>,
) -> TransferHistory {
    if backups.is_empty()
        && records.iter().all(|record| {
            !record.created
                && !record.source_removed
                && record.metadata.kind == EntryKind::Directory
        })
    {
        return TransferHistory::Unchanged;
    }
    match transfer_history_with_backups(kind, records, backups) {
        Some(entry) => TransferHistory::Record(entry),
        None => TransferHistory::Invalidate,
    }
}

/// What remains possible after a history entry was applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Reversal {
    Available,
    /// Undo deleted this operation's copies from storage without a trash
    /// (GVfs), so there is nothing to redo from. `leftovers` counts copies that
    /// were set aside but could not be deleted.
    Unavailable {
        leftovers: usize,
    },
}

pub(super) fn apply_history(
    engine: OperationEngine,
    vfs: &dyn Vfs,
    entry: &mut HistoryEntry,
    direction: HistoryDirection,
) -> Result<Reversal, String> {
    match (entry, direction) {
        (HistoryEntry::Archive { change }, _) => {
            *change = recovery::restore_archive_recorded(change)?;
            Ok(Reversal::Available)
        }

        (
            HistoryEntry::Replaced {
                kind,
                records,
                backups,
                trashed,
            },
            direction,
        ) => apply_replaced_history(&engine, vfs, *kind, records, backups, trashed, direction),
        (HistoryEntry::Copy { records, trashed }, HistoryDirection::Undo) => {
            validate_transfer_history(vfs, records, &[])?;
            let roots: Vec<VPath> = transfer_roots(records)
                .into_iter()
                .map(|record| record.destination.clone())
                .collect();
            if !vfs.keeps_undo_copies() || roots.iter().any(on_remote_storage) {
                let leftovers = remove_remote_outputs(vfs, records, || Ok(()))?;
                return Ok(Reversal::Unavailable { leftovers });
            }
            *trashed = trash_for_history(&engine, vfs, roots)?;
            Ok(Reversal::Available)
        }
        (HistoryEntry::Copy { records, trashed }, HistoryDirection::Redo) => {
            validate_transfer_history(vfs, records, trashed)?;
            restore_trash(vfs, trashed)?;
            trashed.clear();
            Ok(Reversal::Available)
        }
        (HistoryEntry::Move { records }, direction) => {
            match direction {
                HistoryDirection::Undo => validate_transfer_history(vfs, records, &[])?,
                HistoryDirection::Redo => validate_move_sources(vfs, records)?,
            }
            let roots = transfer_roots(records);
            let mut paths = Vec::new();
            for record in roots {
                let (source, destination) = match direction {
                    HistoryDirection::Undo => (&record.destination, &record.source),
                    HistoryDirection::Redo => (&record.source, &record.destination),
                };
                require_absent(vfs, destination)?;
                paths.push((source.clone(), destination.clone()));
            }
            relocate_all(vfs, &paths)?;
            for record in records {
                let path = match direction {
                    HistoryDirection::Undo => &record.source,
                    HistoryDirection::Redo => &record.destination,
                };
                record.metadata = vfs.stat(path, false).map_err(|error| error.to_string())?;
            }
            Ok(Reversal::Available)
        }
        (HistoryEntry::Rename(record), direction) => {
            replay_renames(vfs, std::slice::from_ref(record), direction)
        }
        (HistoryEntry::BatchRename { moves }, direction) => replay_renames(vfs, moves, direction),
        (HistoryEntry::Trash { records }, HistoryDirection::Undo) => {
            for record in records.iter() {
                verify_replay_source(vfs, &record.trashed, record.metadata.as_ref())?;
            }
            restore_trash(vfs, records).map(|()| Reversal::Available)
        }
        (HistoryEntry::Trash { records }, HistoryDirection::Redo) => {
            for record in records.iter() {
                verify_replay_source(vfs, &record.original, record.metadata.as_ref())?;
            }
            let sources = records
                .iter()
                .map(|record| record.original.clone())
                .collect();
            *records = trash_for_history(&engine, vfs, sources)?;
            Ok(Reversal::Available)
        }
    }
}

fn verify_replay_source(
    vfs: &dyn Vfs,
    path: &VPath,
    expected: Option<&dualpane_core::Metadata>,
) -> Result<(), String> {
    let metadata = expected.ok_or_else(|| {
        tr!(
            "Cannot verify {path} because this history entry predates file identity checks",
            path
        )
    })?;
    ensure_unchanged(vfs, path, metadata)
}

fn replay_renames(
    vfs: &dyn Vfs,
    moves: &[RenameRecord],
    direction: HistoryDirection,
) -> Result<Reversal, String> {
    let mut paths = Vec::with_capacity(moves.len());
    for record in moves {
        let (source, destination) = record.paths(direction);
        verify_replay_source(vfs, source, record.metadata.as_ref())?;
        paths.push((source.clone(), destination.clone()));
    }
    rename_paths(vfs, &paths, &CancelToken::new())?;
    Ok(Reversal::Available)
}

fn move_history_path(vfs: &dyn Vfs, source: &VPath, destination: &VPath) -> Result<(), String> {
    let outcome = dualpane_engine::move_paths(
        vfs,
        &[(source.clone(), destination.clone())],
        ScanOptions::default(),
        TransferOptions {
            conflict_policy: ConflictPolicy::Skip,
            verify: true,
            durable: true,
            parallel: true,
        },
        &JobControl::new(),
        |_| {},
        |_| {},
        |_| Err(dualpane_core::Cancelled),
    )
    .map_err(|_| tr("History move cancelled").to_owned())?;
    if let Some(error) = outcome.errors.first() {
        return Err(error.message.clone());
    }
    if outcome.transfers.is_empty()
        || outcome
            .transfers
            .iter()
            .any(|record| !record.source_removed)
    {
        return Err(tr!(
            "Could not move {source} back to {destination}; a conflict or changed source was retained",
            source,
            destination
        ));
    }
    Ok(())
}

fn transfer_roots(records: &[TransferRecord]) -> Vec<&TransferRecord> {
    let destinations = records
        .iter()
        .map(|record| record.destination.clone())
        .collect::<BTreeSet<_>>();
    records
        .iter()
        .filter(|record| {
            !record
                .destination
                .as_path()
                .ancestors()
                .skip(1)
                .any(|parent| destinations.contains(parent))
        })
        .collect()
}

fn require_absent(vfs: &dyn Vfs, path: &VPath) -> Result<(), String> {
    match vfs.stat(path, false) {
        Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => Ok(()),
        Err(error) => Err(error.to_string()),
        Ok(_) => Err(tr!("Cannot restore {path}: the path already exists", path)),
    }
}

/// GVfs exposes remote storage as local folders, but it has no trash and
/// invents inode numbers for each mount. The FUSE path decides even when GIO
/// runs without its GVfs client and reports such paths as native.
pub(super) fn on_remote_storage(path: &VPath) -> bool {
    crate::gvfs_fs::under_gvfs(path) || !gio::File::for_path(path.as_path()).is_native()
}

/// Whether `actual` is still the object described by `expected`. Remote
/// objects are compared by type, size and modification time, because their
/// inode numbers change when GVfs remounts.
pub(super) fn same_object(
    actual: &dualpane_core::Metadata,
    expected: &dualpane_core::Metadata,
    remote: bool,
) -> bool {
    actual.kind == expected.kind
        && (remote || actual.identity == expected.identity)
        && (actual.kind == EntryKind::Directory
            || (actual.size == expected.size && actual.modified == expected.modified))
}

/// Attributes as the filesystem reports them now. FUSE may still cache those
/// of a remote file that another client changed.
pub(super) fn current_metadata(
    vfs: &dyn Vfs,
    path: &VPath,
) -> Result<(dualpane_core::Metadata, bool), String> {
    let remote = on_remote_storage(path);
    if remote {
        // A missing path is reported by the stat below. Any other failure
        // would leave cached attributes in place, which must not pass as current.
        if let Err(error) = crate::gvfs_fs::refresh_metadata(path.as_path())
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(tr!(
                "Could not read the current state of {path}: {error}",
                path,
                error
            ));
        }
    }
    let metadata = vfs.stat(path, false).map_err(|error| error.to_string())?;
    Ok((metadata, remote))
}

fn ensure_unchanged(
    vfs: &dyn Vfs,
    path: &VPath,
    expected: &dualpane_core::Metadata,
) -> Result<(), String> {
    let (actual, remote) = current_metadata(vfs, path)?;
    if !same_object(&actual, expected, remote) {
        return Err(tr!(
            "Cannot undo or redo because {path} changed since the operation",
            path
        ));
    }
    Ok(())
}

/// A free hidden name next to `path` for an undone copy awaiting deletion. It
/// follows the engine's backup names, which comparisons treat as Commander's own.
fn set_aside_path(path: &VPath, index: usize) -> Result<VPath, String> {
    let parent = path
        .parent()
        .ok_or_else(|| tr!("Cannot undo at filesystem root {path}", path))?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    Ok(parent.join_name(OsStr::new(&format!(".commander-undo-{nonce:x}-{index:x}"))))
}

/// Undoes a copy on storage without a trash. `records` are the validated
/// outputs. Their roots are first renamed aside, then `restore` puts replaced
/// originals back, and only then are the recorded entries deleted, deepest
/// first and one by one: anything else that appeared meanwhile stays, and so
/// does its folder. If `restore` fails, the outputs return. Returns how many
/// set-aside roots could not be deleted completely.
fn remove_remote_outputs(
    vfs: &dyn Vfs,
    records: &[TransferRecord],
    restore: impl FnOnce() -> Result<(), String>,
) -> Result<usize, String> {
    let aside = transfer_roots(records)
        .into_iter()
        .enumerate()
        .map(|(index, record)| {
            let set_aside = set_aside_path(&record.destination, index)?;
            Ok((record.destination.clone(), set_aside))
        })
        .collect::<Result<Vec<_>, String>>()?;
    for (output, set_aside) in &aside {
        tracing::info!(from = %output, to = %set_aside, "setting an undone copy aside for deletion");
    }
    rename_paths(vfs, &aside, &CancelToken::new())?;
    if let Err(mut error) = restore() {
        let back = aside
            .iter()
            .map(|(output, set_aside)| (set_aside.clone(), output.clone()))
            .collect::<Vec<_>>();
        if let Err(rollback) = rename_paths(vfs, &back, &CancelToken::new()) {
            error.push_str(&tr!("; recovery needed: {rollback}", rollback));
        }
        return Err(error);
    }
    let mut entries = records
        .iter()
        .filter_map(|record| {
            aside.iter().find_map(|(output, set_aside)| {
                let suffix = record
                    .destination
                    .as_path()
                    .strip_prefix(output.as_path())
                    .ok()?;
                let path = if suffix.as_os_str().is_empty() {
                    set_aside.clone()
                } else {
                    VPath::from(set_aside.as_path().join(suffix))
                };
                Some((path, record.metadata.kind))
            })
        })
        .collect::<Vec<_>>();
    entries.sort_by_key(|(path, _)| std::cmp::Reverse(path.as_path().components().count()));
    for (path, kind) in &entries {
        if let Err(error) = vfs.remove(path, *kind) {
            tracing::warn!(%path, %error, "could not delete an undone copy");
        }
    }
    let leftovers = aside
        .iter()
        .filter(|(_, set_aside)| {
            !matches!(
                vfs.stat(set_aside, false),
                Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound)
            )
        })
        .count();
    Ok(leftovers)
}

/// Return the exact, verified set of entries in directory-first order.
/// A missing fingerprint (old history or an incomplete scan) is not evidence
/// that a directory is empty.
fn verified_directory(
    vfs: &dyn Vfs,
    root: &VPath,
    expected: Option<&str>,
) -> Result<Vec<dualpane_engine::PlanEntry>, String> {
    let expected = expected.ok_or_else(|| tr!("No directory snapshot for {root}", root))?;
    let plan = dualpane_engine::scan_sources(
        vfs,
        std::slice::from_ref(root),
        ScanOptions::default(),
        &JobControl::new(),
        |_| {},
    )
    .map_err(|_| tr("Directory verification cancelled").to_owned())?;
    if plan.directory_fingerprint().as_deref() != Some(expected) {
        return Err(tr!(
            "Directory contents changed or could not be verified at {root}",
            root
        ));
    }
    Ok(plan.entries)
}

/// Deletes undo backups that no history entry can restore any more. Only
/// Commander's own `.commander-undo-` objects that still match what was
/// retained are removed, and only while something occupies their original
/// path: a backup whose original is missing (an interrupted undo) may be the
/// only copy left. Returns how many backups were deleted.
pub(super) fn discard_backups(
    vfs: &dyn Vfs,
    backups: &[dualpane_engine::journal::BackupRecord],
) -> usize {
    let mut removed = 0;
    for backup in backups {
        let owned = backup
            .backup
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with(".commander-undo-"));
        if !owned {
            tracing::warn!(path = %backup.backup, "not deleting an unexpected undo backup name");
            continue;
        }
        let result = current_metadata(vfs, &backup.original)
            .map_err(|error| tr!("its original path is not available: {error}", error))
            .and_then(|_| current_metadata(vfs, &backup.backup))
            .and_then(|(actual, remote)| {
                if !same_object(&actual, &backup.metadata, remote) {
                    return Err(tr("it changed since it was retained").to_owned());
                }
                if actual.kind == EntryKind::Directory {
                    let entries = verified_directory(
                        vfs,
                        &backup.backup,
                        backup.directory_fingerprint.as_deref(),
                    )?;
                    // Never recursively delete an unreviewed child that arrived
                    // after the scan. A non-empty directory will be retained.
                    for entry in entries.into_iter().rev() {
                        ensure_unchanged(vfs, &entry.source, &entry.metadata)?;
                        vfs.remove(&entry.source, entry.metadata.kind)
                            .map_err(|error| error.to_string())?;
                    }
                    Ok(())
                } else {
                    vfs.remove(&backup.backup, actual.kind)
                        .map_err(|error| error.to_string())
                }
            });
        match result {
            Ok(()) => removed += 1,
            Err(error) => {
                tracing::info!(path = %backup.backup, %error, "undo backup kept");
            }
        }
    }
    removed
}

/// Deletes overwrite backups that live on remote storage (GVfs, including
/// SFTP) once a transfer succeeds so hidden `.commander-undo-…` files are not
/// left behind on servers. Returns whether any remote backups were present.
pub(crate) fn discard_remote_backups(
    vfs: &dyn Vfs,
    backups: &[dualpane_engine::journal::BackupRecord],
) -> bool {
    let remote: Vec<_> = backups
        .iter()
        .filter(|backup| on_remote_storage(&backup.backup))
        .cloned()
        .collect();
    if remote.is_empty() {
        return false;
    }
    let removed = discard_backups(vfs, &remote);
    tracing::debug!(
        removed,
        retained = remote.len() - removed,
        "remote overwrite backups discarded"
    );
    true
}

fn validate_move_sources(vfs: &dyn Vfs, records: &[TransferRecord]) -> Result<(), String> {
    let mut sources = records.to_vec();
    for record in &mut sources {
        record.destination = record.source.clone();
        record.created = true;
    }
    validate_transfer_history(vfs, &sources, &[])
}

fn validate_transfer_history(
    vfs: &dyn Vfs,
    records: &[TransferRecord],
    trashed: &[TrashRecord],
) -> Result<(), String> {
    if records.is_empty() || records.iter().any(|record| !record.created) {
        return Err(tr("This transfer has no safely reversible output").to_owned());
    }
    let actual_path = |path: &VPath| -> VPath {
        for record in trashed {
            if path == &record.original {
                return record.trashed.clone();
            }
            if let Ok(suffix) = path.as_path().strip_prefix(record.original.as_path()) {
                return VPath::from(record.trashed.as_path().join(suffix));
            }
        }
        path.clone()
    };
    let mut expected = records
        .iter()
        .map(|record| actual_path(&record.destination))
        .collect::<BTreeSet<_>>();
    for record in records {
        ensure_unchanged(vfs, &actual_path(&record.destination), &record.metadata)?;
    }
    let mut roots = Vec::new();
    for record in transfer_roots(records) {
        let root = actual_path(&record.destination);
        if record.metadata.kind == EntryKind::Directory && record.fingerprint.is_some() {
            // A direct directory rename has one record for the entire tree.
            verified_directory(vfs, &root, record.fingerprint.as_deref())?;
            expected.remove(&root);
        } else {
            roots.push(root);
        }
    }
    let plan = dualpane_engine::scan_sources(
        vfs,
        &roots,
        ScanOptions::default(),
        &JobControl::new(),
        |_| {},
    )
    .map_err(|_| tr("History verification cancelled").to_owned())?;
    if !plan.errors.is_empty()
        || plan
            .entries
            .iter()
            .any(|entry| !expected.contains(&entry.source))
        || plan.entries.len() != expected.len()
    {
        return Err(
            tr("Directory contents changed; undo or redo would affect other files").to_owned(),
        );
    }
    Ok(())
}

fn restore_trash(vfs: &dyn Vfs, records: &[TrashRecord]) -> Result<(), String> {
    let paths = records
        .iter()
        .map(|record| (record.trashed.clone(), record.original.clone()))
        .collect::<Vec<_>>();
    rename_paths(vfs, &paths, &CancelToken::new())?;
    for record in records {
        // A leftover info file does not invalidate the completed restoration.
        if let Err(error) = vfs.remove(&record.info, EntryKind::File) {
            tracing::warn!(%error, path = %record.info, "could not remove restored trash metadata");
        }
    }
    Ok(())
}

fn trash_for_history(
    engine: &OperationEngine,
    vfs: &dyn Vfs,
    sources: Vec<VPath>,
) -> Result<Vec<TrashRecord>, String> {
    let summary = engine.spawn_trash(sources).join();
    if summary.state == JobState::Done && summary.outcome.errors.is_empty() {
        return Ok(summary.outcome.trash_records);
    }
    let mut message = summary.outcome.errors.first().map_or_else(
        || tr("The operation did not finish.").to_owned(),
        |error| error.message.clone(),
    );
    if !summary.outcome.trash_records.is_empty()
        && let Err(error) = restore_trash(vfs, &summary.outcome.trash_records)
    {
        message.push_str(&tr!("; rollback failed: {error}", error));
    }
    Err(message)
}

/// What the permissions dialog changes. `None` leaves a value as it is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PermissionChange {
    pub path: VPath,
    pub mode: Option<u32>,
    /// Names or numbers, as typed.
    pub owner: Option<String>,
    pub group: Option<String>,
    pub recursive: bool,
}

pub(super) fn change_permissions(
    vfs: &dyn Vfs,
    change: &PermissionChange,
    cancel: &CancelToken,
) -> Result<usize, String> {
    use crate::features::accounts::Accounts;
    // Look both names up before touching anything.
    let find = |accounts: Accounts, name: &Option<String>| {
        name.as_deref().map(|name| accounts.id(name)).transpose()
    };
    let owner = find(Accounts::Users, &change.owner)?;
    let group = find(Accounts::Groups, &change.group)?;
    let root = &change.path;
    let mut pending = vec![(root.clone(), false)];
    let mut changed = 0_usize;
    while let Some((path, visited)) = pending.pop() {
        cancel
            .check()
            .map_err(|_| tr("Permissions update cancelled").to_owned())?;
        let metadata = vfs.stat(&path, false).map_err(|error| error.to_string())?;
        // GVfs shows a link to a file as that file; changing it could reach a
        // file outside this folder.
        let link = metadata.kind == EntryKind::Symlink
            || (metadata.kind == EntryKind::File
                && crate::gvfs_fs::is_remote_link(&path).map_err(|error| error.to_string())?);
        if link && path == *root {
            return Err(
                tr("Select the target itself to change a symbolic link's permissions").into(),
            );
        }
        if change.recursive && !visited && metadata.kind == EntryKind::Directory {
            // Keep directory search permission until all its children are done.
            pending.push((path.clone(), true));
            let entries = vfs
                .read_dir(&path, cancel)
                .map_err(|error| error.to_string())?;
            for entry in entries {
                let entry = entry.map_err(|error| error.to_string())?;
                pending.push((path.join_name(entry.name()), false));
            }
            continue;
        }
        let failed =
            |error: dualpane_vfs::VfsError| tr!("Could not change {path}: {error}", path, error);
        let mut touched = false;
        if (owner.is_some() || group.is_some())
            && let (Some(old_owner), Some(old_group)) = (metadata.owner, metadata.group)
        {
            // Links change themselves, never the file they lead to.
            vfs.set_owner(
                &path,
                owner.unwrap_or(old_owner),
                group.unwrap_or(old_group),
            )
            .map_err(failed)?;
            touched = true;
        }
        // After the owner, because changing it drops special mode bits.
        if let Some(mode) = change.mode.filter(|_| !link) {
            vfs.set_mode(&path, mode).map_err(failed)?;
            touched = true;
        }
        changed = changed.saturating_add(usize::from(touched));
    }
    Ok(changed)
}

pub(super) fn batch_rename(
    vfs: &dyn Vfs,
    items: &[(VPath, String)],
    cancel: &CancelToken,
) -> Result<Vec<RenameRecord>, String> {
    let paths = items
        .iter()
        .map(|(source, name)| {
            let name = name.trim();
            if name.is_empty()
                || matches!(name, "." | "..")
                || name.contains('/')
                || name.contains('\0')
            {
                return Err(tr!("Invalid name for {source}: “{name}”", source, name));
            }
            let parent = source
                .parent()
                .ok_or_else(|| tr!("Cannot rename filesystem root {source}", source))?;
            Ok((source.clone(), parent.join_name(OsStr::new(name))))
        })
        .collect::<Result<Vec<_>, String>>()?;
    rename_paths(vfs, &paths, cancel)
}

/// Stage all entries before publishing any name. Used by forward edits, undo,
/// redo, and trash restoration so overlapping names follow the same rules.
pub(super) fn rename_paths(
    vfs: &dyn Vfs,
    paths: &[(VPath, VPath)],
    cancel: &CancelToken,
) -> Result<Vec<RenameRecord>, String> {
    let sources = paths
        .iter()
        .map(|(source, _)| source.clone())
        .collect::<BTreeSet<_>>();
    if sources.len() != paths.len() {
        return Err(tr("An item occurs more than once in this rename").to_owned());
    }
    let mut targets = BTreeSet::new();
    let mut moves = Vec::with_capacity(paths.len());
    for (source, target) in paths {
        cancel
            .check()
            .map_err(|_| tr("Rename cancelled").to_owned())?;
        // Reserve unchanged names as well: they still own their directory entries.
        if !targets.insert(target.clone()) {
            return Err(tr!("More than one item would be named {target}", target));
        }
        let metadata = vfs
            .stat(source, false)
            .map_err(|error| tr!("Could not inspect {source}: {error}", source, error))?;
        if source != target {
            moves.push(RenameRecord {
                from: source.clone(),
                to: target.clone(),
                metadata: Some(metadata),
            });
        }
        match vfs.stat(target, false) {
            Ok(existing)
                if !sources.contains(target)
                    && !is_spelling_of_source(vfs, &sources, target, &existing) =>
            {
                return Err(tr!("{target} already exists", target));
            }
            Err(error) if error.io_kind() != Some(std::io::ErrorKind::NotFound) => {
                return Err(error.to_string());
            }
            _ => {}
        }
        if sources
            .iter()
            .any(|other| other != source && source.as_path().starts_with(other.as_path()))
        {
            return Err(
                tr("Cannot rename a directory and one of its descendants together").to_owned(),
            );
        }
    }
    let mut reserved = sources.union(&targets).cloned().collect::<BTreeSet<_>>();
    let mut plans = Vec::new();
    for (index, (source, target)) in paths.iter().enumerate() {
        if source == target {
            continue;
        }
        let parent = source
            .parent()
            .ok_or_else(|| tr!("Cannot rename filesystem root {source}", source))?;
        let mut temporary = None;
        for suffix in 0..1024 {
            let candidate = parent.join_name(OsStr::new(&format!(
                ".omacommander-rename-{}-{index}-{suffix}.tmp",
                std::process::id()
            )));
            if reserved.contains(&candidate) {
                continue;
            }
            match vfs.stat(&candidate, false) {
                Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => {
                    temporary = Some(candidate);
                    break;
                }
                Err(error) => return Err(error.to_string()),
                Ok(_) => {}
            }
        }
        let temporary =
            temporary.ok_or_else(|| tr("Could not reserve a temporary rename path").to_owned())?;
        reserved.insert(temporary.clone());
        plans.push((source.clone(), target.clone(), temporary));
    }
    for (index, (source, _, temporary)) in plans.iter().enumerate() {
        if let Err(error) = cancel
            .check()
            .map_err(|_| tr("Rename cancelled").to_owned())
            .and_then(|()| {
                vfs.rename_noreplace(source, temporary)
                    .map_err(|error| error.to_string())
            })
        {
            let rollback = restore_staged(vfs, &plans[..index]);
            return Err(tr!(
                "Could not stage rename: {error}{rollback}",
                error,
                rollback
            ));
        }
    }
    for (index, (_, target, temporary)) in plans.iter().enumerate() {
        if let Err(error) = cancel
            .check()
            .map_err(|_| tr("Rename cancelled").to_owned())
            .and_then(|()| {
                vfs.rename_noreplace(temporary, target)
                    .map_err(|error| error.to_string())
            })
        {
            let mut recovery = String::new();
            // First return every published name to staging. Restoring directly to
            // original names can overwrite another completed item in a cycle.
            for (_, done_target, done_temporary) in plans[..index].iter().rev() {
                if let Err(error) = vfs.rename_noreplace(done_target, done_temporary) {
                    recovery.push_str(&tr!(
                        "; retained {done_target}: {error}",
                        done_target,
                        error
                    ));
                }
            }
            recovery.push_str(&restore_staged(vfs, &plans));
            return Err(tr!(
                "Could not finish rename: {error}{recovery}",
                error,
                recovery
            ));
        }
    }
    Ok(moves)
}

/// Whether `target`, which exists, is only another spelling of a source's name, as
/// in a folder that ignores upper and lower case. Its own entry would be listed.
fn is_spelling_of_source(
    vfs: &dyn Vfs,
    sources: &BTreeSet<VPath>,
    target: &VPath,
    existing: &dualpane_core::Metadata,
) -> bool {
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        return false;
    };
    let folded = |name: &OsStr| name.to_str().map(str::to_lowercase);
    sources.iter().any(|source| {
        // Network folders number each spelling differently.
        let same_letters =
            folded(name).is_some() && source.file_name().and_then(folded) == folded(name);
        source.parent().as_ref() == Some(&parent)
            && (same_letters
                || existing.identity.is_some()
                    && vfs
                        .stat(source, false)
                        .is_ok_and(|metadata| metadata.identity == existing.identity))
    }) && vfs
        .read_dir(&parent, &CancelToken::new())
        .and_then(|mut entries| {
            entries.try_fold(
                true,
                |unlisted, entry| Ok(unlisted && entry?.name() != name),
            )
        })
        .unwrap_or(false)
}

/// Renames one item. Changing only upper and lower case goes through another name
/// where the folder takes both spellings for the same item.
pub(super) fn rename_item(
    vfs: &dyn Vfs,
    source: &VPath,
    target: &VPath,
) -> Result<RenameRecord, String> {
    let metadata = vfs.stat(source, false).map_err(|error| error.to_string())?;
    if let Err(error) = vfs.rename_noreplace(source, target) {
        let respelled = error.io_kind() == Some(std::io::ErrorKind::AlreadyExists)
            && vfs.stat(target, false).is_ok_and(|existing| {
                is_spelling_of_source(vfs, &[source.clone()].into(), target, &existing)
            });
        if !respelled {
            return Err(error.to_string());
        }
        rename_paths(
            vfs,
            &[(source.clone(), target.clone())],
            &CancelToken::new(),
        )?;
    }
    Ok(RenameRecord {
        from: source.clone(),
        to: target.clone(),
        metadata: Some(metadata),
    })
}

fn restore_staged(vfs: &dyn Vfs, plans: &[(VPath, VPath, VPath)]) -> String {
    let mut failures = String::new();
    for (source, _, temporary) in plans.iter().rev() {
        if let Err(error) = vfs.rename_noreplace(temporary, source) {
            failures.push_str(&tr!(
                "; recovery item {temporary} -> {source}: {error}",
                temporary,
                source,
                error
            ));
        }
    }
    failures
}

pub(super) fn common_parent(paths: &[VPath]) -> Result<VPath, String> {
    let Some(parent) = paths.first().and_then(VPath::parent) else {
        return Err(tr("Cannot replay a move without an original parent").to_owned());
    };
    if paths
        .iter()
        .all(|path| path.parent().as_ref() == Some(&parent))
    {
        Ok(parent)
    } else {
        Err(tr("The moved items came from different parent folders").to_owned())
    }
}

/// An existing merged directory is context, not an output owned by the transfer.
fn owned_records(
    records: &[TransferRecord],
    backups: &[dualpane_engine::journal::BackupRecord],
) -> Vec<TransferRecord> {
    records
        .iter()
        .filter(|record| {
            record.created
                || backups.iter().any(|backup| {
                    record
                        .destination
                        .as_path()
                        .starts_with(backup.original.as_path())
                })
        })
        .cloned()
        .map(|mut record| {
            record.created = true;
            record
        })
        .collect()
}

pub(super) fn transfer_history_with_backups(
    kind: JobKind,
    records: Vec<TransferRecord>,
    backups: Vec<dualpane_engine::journal::BackupRecord>,
) -> Option<HistoryEntry> {
    if records.iter().all(|record| record.created) && backups.is_empty() {
        return transfer_history(kind, records);
    }
    if !matches!(kind, JobKind::Copy | JobKind::Move)
        || records.is_empty()
        || (kind == JobKind::Move && records.iter().any(|record| !record.source_removed))
        // Remote overwrite backups are discarded on completion so hidden
        // `.commander-undo-…` files are not left behind on servers.
        || backups
            .iter()
            .any(|backup| on_remote_storage(&backup.backup))
        || records.iter().any(|record| {
            !record.created
                && record.metadata.kind != EntryKind::Directory
                && !backups.iter().any(|backup| {
                    record
                        .destination
                        .as_path()
                        .starts_with(backup.original.as_path())
                })
        })
        || owned_records(&records, &backups).is_empty()
    {
        return None;
    }
    Some(HistoryEntry::Replaced {
        kind,
        records,
        backups,
        trashed: Vec::new(),
    })
}

fn relocate_all(vfs: &dyn Vfs, paths: &[(VPath, VPath)]) -> Result<(), String> {
    let mut completed: Vec<(VPath, VPath)> = Vec::new();
    for (from, to) in paths {
        if let Err(mut error) = move_history_path(vfs, from, to) {
            for (from, to) in completed.iter().rev() {
                if let Err(rollback) = move_history_path(vfs, to, from) {
                    error.push_str(&tr!("; recovery needed: {rollback}", rollback));
                }
            }
            return Err(error);
        }
        completed.push((from.clone(), to.clone()));
    }
    Ok(())
}

fn apply_replaced_history(
    engine: &OperationEngine,
    vfs: &dyn Vfs,
    kind: JobKind,
    records: &mut [TransferRecord],
    backups: &mut [dualpane_engine::journal::BackupRecord],
    trashed: &mut Vec<TrashRecord>,
    direction: HistoryDirection,
) -> Result<Reversal, String> {
    let owned = owned_records(records, backups);
    let roots = transfer_roots(&owned);
    let undo = matches!(direction, HistoryDirection::Undo);
    let backup_moves = backups
        .iter()
        .map(|backup| {
            if undo {
                (backup.backup.clone(), backup.original.clone())
            } else {
                (backup.original.clone(), backup.backup.clone())
            }
        })
        .collect::<Vec<_>>();
    for (backup, (from, to)) in backups.iter().zip(&backup_moves) {
        ensure_unchanged(vfs, from, &backup.metadata)?;
        if backup.metadata.kind == EntryKind::Directory {
            verified_directory(vfs, from, backup.directory_fingerprint.as_deref())?;
        }
        if !undo {
            require_absent(vfs, to)?;
        }
    }
    if kind == JobKind::Copy {
        validate_transfer_history(vfs, &owned, if undo { &[] } else { trashed })?;
        if undo {
            let outputs: Vec<VPath> = roots
                .iter()
                .map(|record| record.destination.clone())
                .collect();
            if !vfs.keeps_undo_copies() || outputs.iter().any(on_remote_storage) {
                // The entry leaves history afterwards, so its records stay as they are.
                let leftovers = remove_remote_outputs(vfs, &owned, || {
                    rename_paths(vfs, &backup_moves, &CancelToken::new()).map(|_| ())
                })?;
                return Ok(Reversal::Unavailable { leftovers });
            }
            let removed = trash_for_history(engine, vfs, outputs)?;
            if let Err(mut error) = rename_paths(vfs, &backup_moves, &CancelToken::new()) {
                if let Err(rollback) = restore_trash(vfs, &removed) {
                    error.push_str(&tr!("; recovery needed: {rollback}", rollback));
                }
                return Err(error);
            }
            *trashed = removed;
        } else {
            rename_paths(vfs, &backup_moves, &CancelToken::new())?;
            if let Err(mut error) = restore_trash(vfs, trashed) {
                let rollback = backup_moves
                    .iter()
                    .map(|(from, to)| (to.clone(), from.clone()))
                    .collect::<Vec<_>>();
                if let Err(rollback) = rename_paths(vfs, &rollback, &CancelToken::new()) {
                    error.push_str(&tr!("; recovery needed: {rollback}", rollback));
                }
                return Err(error);
            }
            trashed.clear();
        }
    } else {
        if !undo {
            validate_move_sources(vfs, records)?;
        } else {
            validate_transfer_history(vfs, &owned, &[])?;
        }
        let moves = roots
            .iter()
            .map(|record| {
                if undo {
                    (record.destination.clone(), record.source.clone())
                } else {
                    (record.source.clone(), record.destination.clone())
                }
            })
            .collect::<Vec<_>>();
        // Source directory roots merged into existing destination directories are
        // recreated before restoring their children; never reuse an unexpected path.
        let owned_paths = owned
            .iter()
            .map(|record| record.destination.clone())
            .collect::<BTreeSet<_>>();
        let mut merged_dirs = records
            .iter()
            .filter(|record| {
                record.metadata.kind == EntryKind::Directory
                    && !owned_paths.contains(&record.destination)
            })
            .collect::<Vec<_>>();
        merged_dirs.sort_by_key(|record| record.source.as_path().components().count());
        let mut created_dirs = Vec::new();
        if undo {
            for record in records.iter() {
                require_absent(vfs, &record.source)?;
            }
            for record in &merged_dirs {
                if let Err(error) = vfs.create_dir(&record.source) {
                    for path in created_dirs.iter().rev() {
                        let _ = vfs.remove(path, EntryKind::Directory);
                    }
                    return Err(error.to_string());
                }
                created_dirs.push(record.source.clone());
            }
        } else {
            rename_paths(vfs, &backup_moves, &CancelToken::new())?;
        }
        if let Err(mut error) = relocate_all(vfs, &moves) {
            for path in created_dirs.iter().rev() {
                let _ = vfs.remove(path, EntryKind::Directory);
            }
            if !undo {
                let rollback = backup_moves
                    .iter()
                    .map(|(from, to)| (to.clone(), from.clone()))
                    .collect::<Vec<_>>();
                if let Err(rollback) = rename_paths(vfs, &rollback, &CancelToken::new()) {
                    error.push_str(&tr!("; recovery needed: {rollback}", rollback));
                }
            }
            return Err(error);
        }
        if undo {
            if let Err(mut error) = rename_paths(vfs, &backup_moves, &CancelToken::new()) {
                let rollback = moves
                    .iter()
                    .rev()
                    .map(|(from, to)| (to.clone(), from.clone()))
                    .collect::<Vec<_>>();
                if let Err(rollback) = relocate_all(vfs, &rollback) {
                    error.push_str(&tr!("; recovery needed: {rollback}", rollback));
                }
                for path in created_dirs.iter().rev() {
                    let _ = vfs.remove(path, EntryKind::Directory);
                }
                return Err(error);
            }
        } else {
            for record in merged_dirs.iter().rev() {
                vfs.remove(&record.source, EntryKind::Directory)
                    .map_err(|error| {
                        tr!(
                            "Files moved successfully, but {source} could not be removed: {error}",
                            source = record.source,
                            error
                        )
                    })?;
            }
        }
        if undo {
            for record in merged_dirs.iter().rev() {
                // The folder it was merged into kept its own attributes. Older
                // entries copied the source's to it and know no others.
                let (from, metadata) = match &record.source_metadata {
                    Some(metadata) => (&record.source, metadata),
                    None => (&record.destination, &record.metadata),
                };
                vfs.preserve_metadata(from, &record.source, metadata)
                    .map_err(|error| error.to_string())?;
            }
        }
        for record in records.iter_mut() {
            let path = if undo {
                &record.source
            } else {
                &record.destination
            };
            record.metadata = vfs.stat(path, false).map_err(|error| error.to_string())?;
        }
    }
    for backup in backups {
        let path = if undo {
            &backup.original
        } else {
            &backup.backup
        };
        backup.metadata = vfs.stat(path, false).map_err(|error| error.to_string())?;
    }
    Ok(Reversal::Available)
}

#[cfg(test)]
#[path = "fileops_tests.rs"]
mod tests;
