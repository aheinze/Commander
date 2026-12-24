use std::ffi::OsString;
use std::io::Write;

use dualpane_core::{EntryKind, SizeHint, VPath};
use dualpane_vfs::Vfs;

use crate::{
    Conflict, ConflictDecision, JobControl, JobError, JobErrorKind, JobState, ScanOptions,
    TransferOptions, TransferOutcome, TransferProgress, TransferRecord, TrashRecord, copy_plan,
    scan_sources,
};

/// Ending of the file that records where a trashed item came from.
const INFO: &str = ".trashinfo";

/// Moves sources by rename when possible and verified copy-delete otherwise.
///
/// # Errors
///
/// Returns cooperative cancellation; item failures remain in the outcome.
#[allow(clippy::too_many_arguments)]
pub fn move_sources(
    vfs: &dyn Vfs,
    sources: &[VPath],
    destination: &VPath,
    scan_options: ScanOptions,
    transfer_options: TransferOptions,
    control: &JobControl,
    mut progress: impl FnMut(TransferProgress) + Send,
    mut state_changed: impl FnMut(JobState),
    mut ask: impl FnMut(&Conflict) -> Result<ConflictDecision, dualpane_core::Cancelled>,
) -> Result<TransferOutcome, dualpane_core::Cancelled> {
    let mut outcome = TransferOutcome::default();
    let mut paths = Vec::new();
    for source in sources {
        if let Some(name) = source.file_name() {
            let target = destination.join_name(name);
            let target = control
                .retry_record(source)
                .filter(|record| {
                    record.destination.parent() == target.parent()
                        && crate::retry::unchanged_destination(vfs, record)
                })
                .map_or(target, |record| record.destination.clone());
            paths.push((source.clone(), target));
        } else {
            outcome.errors.push(JobError {
                path: source.clone(),
                operation: "move",
                kind: JobErrorKind::Unsupported,
                message: "moving a filesystem root is not supported".to_owned(),
            });
        }
    }
    let moved = move_paths(
        vfs,
        &paths,
        scan_options,
        transfer_options,
        control,
        &mut progress,
        &mut state_changed,
        &mut ask,
    )?;
    crate::transfer::merge_outcome(&mut outcome, moved);
    Ok(outcome)
}

/// Moves to exact paths, including names chosen by Keep Both or history replay.
#[allow(clippy::too_many_arguments)]
pub fn move_paths(
    vfs: &dyn Vfs,
    paths: &[(VPath, VPath)],
    scan_options: ScanOptions,
    transfer_options: TransferOptions,
    control: &JobControl,
    mut progress: impl FnMut(TransferProgress) + Send,
    mut state_changed: impl FnMut(JobState),
    mut ask: impl FnMut(&Conflict) -> Result<ConflictDecision, dualpane_core::Cancelled>,
) -> Result<TransferOutcome, dualpane_core::Cancelled> {
    let mut outcome = TransferOutcome::default();
    // A move job can run a separate copy plan for each root. Keep the user's
    // policy at job scope, and resolve path/metadata-dependent choices anew.
    let mut apply_all = None;
    let mut resolve = |conflict: &Conflict| {
        if let Some(policy) = apply_all {
            let resolution = crate::resolve_conflict(conflict.clone(), policy, || {
                crate::unique_renamed_path(&conflict.destination, |path| {
                    vfs.stat(path, false).is_ok()
                })
            });
            let crate::ConflictResolution::Resolved(action) = resolution else {
                return Err(dualpane_core::Cancelled);
            };
            return Ok(ConflictDecision {
                action,
                apply_to_all: false,
            });
        }
        let decision = ask(conflict)?;
        if decision.apply_to_all {
            apply_all = Some(match decision.action {
                crate::ConflictAction::Create | crate::ConflictAction::Overwrite => {
                    crate::ConflictPolicy::Overwrite
                }
                crate::ConflictAction::Skip => crate::ConflictPolicy::Skip,
                crate::ConflictAction::Rename(_) => crate::ConflictPolicy::Rename,
                crate::ConflictAction::OverwriteIfNewer => crate::ConflictPolicy::OverwriteIfNewer,
            });
        }
        Ok(decision)
    };
    for (source, target) in paths {
        control.checkpoint()?;
        let source_metadata = match vfs.stat(source, false) {
            Ok(metadata) => metadata,
            Err(error) => {
                outcome.errors.push(JobError::from_vfs(
                    source.clone(),
                    "inspect move source",
                    &error,
                ));
                continue;
            }
        };
        let target_metadata = match vfs.stat(target, false) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => None,
            Err(error) => {
                outcome.errors.push(JobError::from_vfs(
                    target.clone(),
                    "inspect move target",
                    &error,
                ));
                continue;
            }
        };
        // Moving onto the same directory entry or inode is a no-op, even through aliases.
        if source == target
            || target_metadata.as_ref().is_some_and(|metadata| {
                source_metadata.identity.is_some() && source_metadata.identity == metadata.identity
            })
        {
            continue;
        }
        let Some(parent) = target.parent() else {
            continue;
        };
        if let Err(error) = crate::transfer::validate_destination(vfs, source, &parent) {
            outcome.errors.push(error);
            continue;
        }
        if scan_options.dereference_symlinks {
            outcome.errors.push(JobError {
                path: source.clone(),
                operation: "move",
                kind: JobErrorKind::Unsupported,
                message: "moves must preserve symbolic links instead of traversing their targets"
                    .to_owned(),
            });
            continue;
        }
        // A directory rename commits one transfer record. Retain a proof of
        // its descendants for undo and reuse the scan for a cross-device copy.
        let mut directory_plan = None;
        if target_metadata.is_none() {
            if source_metadata.kind == EntryKind::Directory {
                directory_plan = Some(scan_sources(
                    vfs,
                    std::slice::from_ref(source),
                    scan_options,
                    control,
                    |_| {},
                )?);
            }
            control.checkpoint()?;
            let intent = match control.intent("move", Some(source), target) {
                Ok(intent) => intent,
                Err(error) => {
                    outcome.errors.push(error);
                    return Ok(outcome);
                }
            };
            match vfs.rename_noreplace(source, target) {
                Ok(()) => {
                    outcome.completed_items += 1;
                    outcome.transfers.push(TransferRecord {
                        source: source.clone(),
                        destination: target.clone(),
                        metadata: source_metadata.clone(),
                        created: true,
                        source_removed: true,
                        fingerprint: directory_plan
                            .as_ref()
                            .and_then(crate::ScanPlan::directory_fingerprint),
                        source_metadata: None,
                    });
                    if let Err(error) = control.applied(intent) {
                        outcome.errors.push(error);
                    }
                    if let Some(journal) = control.journal()
                        && let Some(record) = outcome.transfers.last()
                        && let Err(error) = journal.transfer(record)
                    {
                        outcome.errors.push(error);
                    }
                    progress(TransferProgress {
                        path: source.clone(),
                        bytes: source_metadata.size,
                        items_finished: 1,
                    });
                    let _ = vfs.sync_file(&parent);
                    if let Some(parent) = source.parent() {
                        let _ = vfs.sync_file(&parent);
                    }
                    continue;
                }
                Err(error) if error.raw_os_error() == Some(18) => {}
                Err(error) => {
                    outcome
                        .errors
                        .push(JobError::from_vfs(source.clone(), "rename move", &error));
                    continue;
                }
            }
        }
        let mut plan = match directory_plan {
            Some(plan) => plan,
            None => scan_sources(
                vfs,
                std::slice::from_ref(source),
                scan_options,
                control,
                |_| {},
            )?,
        };
        let Some(name) = target.file_name() else {
            continue;
        };
        let Some(root_relative) = plan
            .entries
            .first()
            .map(|entry| entry.relative_path.clone())
        else {
            outcome.errors.extend(plan.errors);
            continue;
        };
        for entry in &mut plan.entries {
            let suffix = entry
                .relative_path
                .strip_prefix(&root_relative)
                .expect("scanned descendant");
            entry.relative_path = if suffix.as_os_str().is_empty() {
                std::path::PathBuf::from(name)
            } else {
                std::path::PathBuf::from(name).join(suffix)
            };
        }
        let mut copied = copy_plan(
            vfs,
            &plan,
            &parent,
            TransferOptions {
                durable: true,
                verify: true,
                ..transfer_options
            },
            control,
            &mut progress,
            &mut state_changed,
            &mut resolve,
        )?;
        let scanned = plan
            .entries
            .iter()
            .map(|entry| (&entry.source, entry))
            .collect::<std::collections::HashMap<_, _>>();
        // Delete only the entries actually copied. Never recursively delete the source
        // tree: skipped, unreadable, or newly created children must remain intact.
        copied
            .transfers
            .sort_by_key(|record| std::cmp::Reverse(record.source.as_path().components().count()));
        // A copy whose folder entry may not outlive a power loss replaces no source.
        let unflushed = copied
            .errors
            .iter()
            .filter(|error| error.operation == crate::transfer::UNFLUSHED_DIRECTORY)
            .map(|error| error.path.clone())
            .collect::<Vec<_>>();
        let mut folders = FolderCheck::new(vfs);
        for record in &mut copied.transfers {
            control.checkpoint()?;
            let Some(entry) = scanned.get(&record.source) else {
                continue;
            };
            if unflushed
                .iter()
                .any(|folder| record.destination.as_path().starts_with(folder.as_path()))
            {
                continue;
            }
            if !folders.lead_to(entry) {
                copied.errors.push(changed_source(entry));
                continue;
            }
            record.fingerprint = match verify_move_entry(vfs, entry, record, control) {
                Ok(fingerprint) => fingerprint,
                Err(error) => {
                    copied.errors.push(error);
                    continue;
                }
            };
            if let Some(journal) = control.journal()
                && let Err(error) = journal.transfer(record)
            {
                copied.errors.push(error);
                break;
            }
            let intent = match control.intent(
                "remove copied source",
                Some(&record.destination),
                &record.source,
            ) {
                Ok(intent) => intent,
                Err(error) => {
                    copied.errors.push(error);
                    break;
                }
            };
            match vfs.remove(&record.source, entry.metadata.kind) {
                Ok(()) => {
                    record.source_removed = true;
                    if let Err(error) = control.applied(intent) {
                        copied.errors.push(error);
                    }
                    if let Some(journal) = control.journal()
                        && let Err(error) = journal.transfer(record)
                    {
                        copied.errors.push(error);
                    }
                }
                Err(error)
                    if entry.metadata.kind == EntryKind::Directory
                        && error.io_kind() == Some(std::io::ErrorKind::DirectoryNotEmpty) => {}
                Err(error) => copied.errors.push(JobError::from_vfs(
                    record.source.clone(),
                    "remove copied move source",
                    &error,
                )),
            }
        }
        crate::transfer::merge_outcome(&mut outcome, copied);
    }
    Ok(outcome)
}

/// Moves each source to the appropriate same-filesystem XDG trash and writes `.trashinfo`.
///
/// # Errors
///
/// Returns cooperative cancellation; item failures remain in the returned outcome.
pub fn trash_sources(
    vfs: &dyn Vfs,
    sources: &[VPath],
    control: &JobControl,
    mut progress: impl FnMut(TransferProgress),
) -> Result<TransferOutcome, dualpane_core::Cancelled> {
    let mut outcome = TransferOutcome::default();
    for source in sources {
        control.checkpoint()?;
        match trash_one(vfs, source, control) {
            Ok(record) => {
                outcome.completed_items = outcome.completed_items.saturating_add(1);
                if let Some(journal) = control.journal()
                    && let Err(error) = journal.trash(&record)
                {
                    outcome.errors.push(error);
                }
                outcome.trash_records.push(record);
                progress(TransferProgress {
                    path: source.clone(),
                    bytes: 0,
                    items_finished: 1,
                });
            }
            Err(error) => outcome.errors.push(error),
        }
    }
    Ok(outcome)
}

/// Permanently deletes only when the caller confirms the exact top-level item count.
///
/// # Errors
///
/// Returns cooperative cancellation; item failures remain in the returned outcome.
pub fn delete_permanently(
    vfs: &dyn Vfs,
    sources: &[VPath],
    confirmed_item_count: usize,
    control: &JobControl,
    mut progress: impl FnMut(TransferProgress),
) -> Result<TransferOutcome, dualpane_core::Cancelled> {
    let mut outcome = TransferOutcome::default();
    if confirmed_item_count != sources.len() {
        outcome.errors.push(JobError {
            path: sources.first().cloned().unwrap_or_else(|| VPath::from(".")),
            operation: "delete permanently",
            kind: JobErrorKind::PermissionDenied,
            message: format!(
                "confirmation named {confirmed_item_count} items, but {} were requested",
                sources.len()
            ),
        });
        return Ok(outcome);
    }
    let plan = scan_sources(vfs, sources, ScanOptions::default(), control, |_| {})?;
    let mut folders = FolderCheck::new(vfs);
    for entry in plan.entries.iter().rev() {
        control.checkpoint()?;
        if !folders.lead_to(entry) {
            continue;
        }
        let kind = folders.kind_of(entry);
        let intent = match control.intent("delete permanently", None, &entry.source) {
            Ok(intent) => intent,
            Err(error) => {
                outcome.errors.push(error);
                break;
            }
        };
        match vfs.remove(&entry.source, kind) {
            Ok(()) => {
                outcome.completed_items = outcome.completed_items.saturating_add(1);
                if entry.relative_path.components().count() == 1 {
                    outcome.deleted.push(entry.source.clone());
                }
                if let Err(error) = control.applied(intent) {
                    outcome.errors.push(error);
                }
                progress(TransferProgress {
                    path: entry.source.clone(),
                    bytes: entry.metadata.size,
                    items_finished: 1,
                });
            }
            Err(error) => outcome.errors.push(JobError::from_vfs(
                entry.source.clone(),
                "delete permanently",
                &error,
            )),
        }
    }
    // An unreadable folder that was empty is gone all the same.
    outcome.errors.splice(
        0..0,
        plan.errors
            .into_iter()
            .filter(|error| !path_is_missing(vfs, &error.path)),
    );
    Ok(outcome)
}

/// Looks again at every folder a scan went through, just before something inside is
/// removed. One that is a link by now leads to files nobody chose.
struct FolderCheck<'a> {
    vfs: &'a dyn Vfs,
    kinds: std::collections::HashMap<std::path::PathBuf, Option<EntryKind>>,
}

impl<'a> FolderCheck<'a> {
    fn new(vfs: &'a dyn Vfs) -> Self {
        Self {
            vfs,
            kinds: std::collections::HashMap::new(),
        }
    }

    fn kind(&mut self, path: &std::path::Path) -> Option<EntryKind> {
        if let Some(kind) = self.kinds.get(path) {
            return *kind;
        }
        let kind = self
            .vfs
            .stat(&VPath::from(path), false)
            .ok()
            .map(|metadata| metadata.kind);
        self.kinds.insert(path.to_path_buf(), kind);
        kind
    }

    /// Whether every folder between the selected item and `entry` is still one.
    fn lead_to(&mut self, entry: &crate::PlanEntry) -> bool {
        let depth = entry.relative_path.components().count();
        entry
            .source
            .as_path()
            .ancestors()
            .skip(1)
            .take(depth.saturating_sub(1))
            .all(|folder| self.kind(folder) == Some(EntryKind::Directory))
    }

    /// The scanned kind, or a link that took the place of a scanned folder.
    fn kind_of(&mut self, entry: &crate::PlanEntry) -> EntryKind {
        if entry.metadata.kind == EntryKind::Directory
            && self.kind(entry.source.as_path()) == Some(EntryKind::Symlink)
        {
            return EntryKind::Symlink;
        }
        entry.metadata.kind
    }
}

fn changed_source(entry: &crate::PlanEntry) -> JobError {
    JobError {
        path: entry.source.clone(),
        operation: "verify move source",
        kind: JobErrorKind::IoError,
        message: "source changed during the move; it has been retained".to_owned(),
    }
}

fn trash_one(vfs: &dyn Vfs, source: &VPath, control: &JobControl) -> Result<TrashRecord, JobError> {
    let metadata = vfs
        .stat(source, false)
        .map_err(|error| JobError::from_vfs(source.clone(), "inspect trash source", &error))?;
    let location = vfs
        .prepare_trash(source)
        .map_err(|error| JobError::from_vfs(source.clone(), "prepare trash", &error))?;
    let (trashed, info) = unique_trash_paths(vfs, source, &location.files, &location.info)?;
    let info_temp = temporary_info_path(vfs, &location.info)?;
    let original = if source.as_path().is_absolute() {
        source.as_path().to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| io_error(source.clone(), "resolve trash path", error))?
            .join(source.as_path())
    };
    let recorded = location
        .files
        .parent()
        .and_then(|trash| trash_top_directory(trash.as_path()))
        .and_then(|top| path_below(vfs, &original, &top))
        .unwrap_or(original);
    let contents = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode(recorded.as_os_str().as_encoded_bytes()),
        location.deletion_date
    );
    let mut file = vfs
        .create_write(&info_temp, SizeHint::Exact(contents.len() as u64))
        .map_err(|error| JobError::from_vfs(info_temp.clone(), "create trash info", &error))?;
    let written = file
        .write_all(contents.as_bytes())
        .and_then(|()| file.flush());
    drop(file);
    let published = written
        .map_err(|error| io_error(info_temp.clone(), "write trash info", error))
        .and_then(|()| {
            vfs.sync_file(&info_temp)
                .map_err(|error| JobError::from_vfs(info_temp.clone(), "sync trash info", &error))
        })
        .and_then(|()| {
            vfs.rename_noreplace(&info_temp, &info)
                .map_err(|error| JobError::from_vfs(info.clone(), "publish trash info", &error))
        });
    if let Err(error) = published {
        let _ = vfs.remove(&info_temp, EntryKind::File);
        return Err(error);
    }
    let moved = control
        .intent("trash", Some(source), &trashed)
        .and_then(|intent| {
            vfs.rename_noreplace(source, &trashed)
                .map_err(|error| JobError::from_vfs(source.clone(), "move to trash", &error))
                .map(|()| intent)
        });
    let intent = match moved {
        Ok(intent) => intent,
        Err(error) => {
            let _ = vfs.remove(&info, EntryKind::File);
            return Err(error);
        }
    };
    control.applied(intent)?;
    if let Some(parent) = trashed.parent() {
        let _ = vfs.sync_file(&parent);
    }
    Ok(TrashRecord {
        original: source.clone(),
        trashed,
        info,
        info_contents: contents,
        metadata: Some(metadata),
    })
}

/// The top folder of the disk whose own trash is at `trash_root`, for the two names
/// the trash specification gives such a folder. Paths recorded there start at this
/// folder, so they stay right when the disk is mounted elsewhere. `None` for the
/// trash in the home folder.
#[must_use]
pub fn trash_top_directory(trash_root: &std::path::Path) -> Option<std::path::PathBuf> {
    let parent = trash_root.parent()?;
    let own = trash_root
        .file_name()?
        .as_encoded_bytes()
        .strip_prefix(b".Trash-")
        .is_some_and(|user| !user.is_empty() && user.iter().all(u8::is_ascii_digit));
    if own {
        Some(parent.to_path_buf())
    } else if parent.file_name()? == ".Trash" {
        parent.parent().map(std::path::Path::to_path_buf)
    } else {
        None
    }
}

/// `path` relative to `top`, following links on the way to the item.
fn path_below(
    vfs: &dyn Vfs,
    path: &std::path::Path,
    top: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let parent = VPath::from(path.parent()?);
    let parent = vfs.canonicalize(&parent).unwrap_or(parent);
    let below = parent.as_path().strip_prefix(top).ok()?;
    Some(below.join(path.file_name()?))
}

fn unique_trash_paths(
    vfs: &dyn Vfs,
    source: &VPath,
    files: &VPath,
    info: &VPath,
) -> Result<(VPath, VPath), JobError> {
    let name = source.file_name().ok_or_else(|| JobError {
        path: source.clone(),
        operation: "move to trash",
        kind: JobErrorKind::Unsupported,
        message: "trashing a filesystem root is not supported".to_owned(),
    })?;
    // The item's full name is in its info file, whose own name has to fit too.
    let info_name = |suffix: u64, limit: usize| {
        let number = if suffix > 0 {
            format!(".{suffix}")
        } else {
            String::new()
        };
        let mut shortened = crate::names::extended(name, "", limit - INFO.len() - number.len());
        shortened.push(number);
        let trashed = files.join_name(&shortened);
        shortened.push(INFO);
        (trashed, info.join_name(&shortened))
    };
    let too_long = vfs
        .stat(&info_name(0, crate::names::LONGEST_NAME).1, false)
        .is_err_and(|error| error.raw_os_error() == Some(36));
    let limit = if too_long {
        crate::names::LONGEST_ENCRYPTED_NAME
    } else {
        crate::names::LONGEST_NAME
    };
    for suffix in 0_u64..10_000 {
        let (trashed, info_path) = info_name(suffix, limit);
        if path_is_missing(vfs, &trashed) && path_is_missing(vfs, &info_path) {
            return Ok((trashed, info_path));
        }
    }
    Err(JobError {
        path: source.clone(),
        operation: "move to trash",
        kind: JobErrorKind::AlreadyExists,
        message: "trash collision limit reached".to_owned(),
    })
}

fn temporary_info_path(vfs: &dyn Vfs, info: &VPath) -> Result<VPath, JobError> {
    for suffix in 0_u64..10_000 {
        let name = OsString::from(format!(".dualpane-tmp-trashinfo-{suffix:016x}"));
        let candidate = info.join_name(&name);
        if path_is_missing(vfs, &candidate) {
            return Ok(candidate);
        }
    }
    Err(JobError {
        path: info.clone(),
        operation: "create trash info",
        kind: JobErrorKind::AlreadyExists,
        message: "trash info temporary collision limit reached".to_owned(),
    })
}

fn path_is_missing(vfs: &dyn Vfs, path: &VPath) -> bool {
    vfs.stat(path, false)
        .is_err_and(|error| error.io_kind() == Some(std::io::ErrorKind::NotFound))
}

fn verify_move_entry(
    vfs: &dyn Vfs,
    entry: &crate::PlanEntry,
    record: &TransferRecord,
    control: &JobControl,
) -> Result<Option<String>, JobError> {
    let destination = &record.destination;
    let current = vfs
        .stat(&entry.source, false)
        .map_err(|error| JobError::from_vfs(entry.source.clone(), "recheck move source", &error))?;
    if current.kind != entry.metadata.kind
        || current.identity != entry.metadata.identity
        || (current.kind != EntryKind::Directory
            && (current.size != entry.metadata.size || current.modified != entry.metadata.modified))
    {
        return Err(changed_source(entry));
    }
    let metadata = vfs
        .stat(destination, false)
        .map_err(|error| JobError::from_vfs(destination.clone(), "verify move", &error))?;
    let mut fingerprint = None;
    let valid = match entry.metadata.kind {
        EntryKind::File => {
            // The copy already verified the bytes. Check the destination against
            // its recorded metadata, which may have less timestamp precision than
            // the source, and retain the source if that destination has changed.
            metadata.kind == EntryKind::File
                && metadata.size == entry.metadata.size
                && metadata.identity == record.metadata.identity
                && metadata.modified == record.metadata.modified
        }
        EntryKind::Symlink => {
            use sha2::{Digest, Sha256};
            match (vfs.read_link(&entry.source), vfs.read_link(destination)) {
                (Ok(source), Ok(target))
                    if metadata.kind == EntryKind::Symlink && source == target =>
                {
                    fingerprint = Some(format!(
                        "{:x}",
                        Sha256::digest(target.as_os_str().as_encoded_bytes())
                    ));
                    true
                }
                _ => false,
            }
        }
        kind => metadata.kind == kind,
    };
    if valid {
        if metadata.kind == EntryKind::File {
            // Persist proof of the verified bytes before removing the only source.
            // GVfs inode IDs may change on reconnect, so inode equality alone cannot
            // recognize this completed move in a later attempt.
            crate::transfer::verify_copy_fingerprint(vfs, &entry.source, destination, control)
        } else {
            Ok(fingerprint)
        }
    } else {
        Err(JobError {
            path: destination.clone(),
            operation: "verify move",
            kind: JobErrorKind::IoError,
            message: "destination changed after copying or differs from the scanned source"
                .to_owned(),
        })
    }
}

fn percent_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

fn io_error(path: VPath, operation: &'static str, error: std::io::Error) -> JobError {
    JobError {
        path,
        operation,
        kind: match error.kind() {
            std::io::ErrorKind::PermissionDenied => JobErrorKind::PermissionDenied,
            std::io::ErrorKind::StorageFull => JobErrorKind::NoSpace,
            std::io::ErrorKind::NotFound => JobErrorKind::NotFound,
            std::io::ErrorKind::AlreadyExists => JobErrorKind::AlreadyExists,
            _ => JobErrorKind::IoError,
        },
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use dualpane_core::VPath;
    use dualpane_vfs::{LocalFs, Vfs};
    use tempfile::tempdir;

    use super::{delete_permanently, percent_encode, trash_sources, verify_move_entry};
    use crate::{JobControl, PlanEntry, TransferRecord};

    #[test]
    fn move_cleanup_rejects_changes_to_the_recorded_destination() {
        for change in ["timestamp", "replacement", "contents"] {
            let fixture = tempdir().unwrap();
            let source = VPath::from(fixture.path().join("source"));
            let destination = VPath::from(fixture.path().join("destination"));
            fs::write(source.as_path(), b"payload").unwrap();
            fs::write(destination.as_path(), b"payload").unwrap();
            let source_time =
                std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_456_789);
            let copied_time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
            fs::File::open(source.as_path())
                .unwrap()
                .set_modified(source_time)
                .unwrap();
            fs::File::open(destination.as_path())
                .unwrap()
                .set_modified(copied_time)
                .unwrap();
            let entry = PlanEntry {
                source: source.clone(),
                relative_path: "source".into(),
                metadata: LocalFs.stat(&source, false).unwrap(),
                hardlink_to: None,
            };
            let record = TransferRecord {
                source,
                destination: destination.clone(),
                metadata: LocalFs.stat(&destination, false).unwrap(),
                created: true,
                source_removed: false,
                fingerprint: None,
                source_metadata: None,
            };
            verify_move_entry(&LocalFs, &entry, &record, &JobControl::new()).unwrap();
            if change != "timestamp" {
                if change == "replacement" {
                    fs::rename(destination.as_path(), fixture.path().join("original")).unwrap();
                }
                fs::write(destination.as_path(), b"changed").unwrap();
                fs::File::open(destination.as_path())
                    .unwrap()
                    .set_modified(copied_time)
                    .unwrap();
            } else {
                // Even changing the destination to the source's exact timestamp
                // must fail once the verified destination has been recorded.
                fs::File::open(destination.as_path())
                    .unwrap()
                    .set_modified(source_time)
                    .unwrap();
            }
            let error =
                verify_move_entry(&LocalFs, &entry, &record, &JobControl::new()).unwrap_err();
            assert_eq!(
                error.operation,
                if change == "contents" {
                    "verify copy"
                } else {
                    "verify move"
                }
            );
        }
    }

    #[test]
    fn permanent_delete_requires_exact_count_confirmation() {
        let fixture = tempdir().expect("fixture");
        let source = fixture.path().join("source");
        fs::write(&source, b"payload").expect("source");

        let outcome = delete_permanently(
            &LocalFs,
            &[VPath::from(source.as_path())],
            0,
            &JobControl::new(),
            |_| {},
        )
        .expect("delete");

        assert!(!outcome.errors.is_empty());
        assert!(LocalFs.stat(&VPath::from(source), false).is_ok());
    }

    #[test]
    fn trash_path_encoding_is_byte_exact() {
        assert_eq!(percent_encode(b"/tmp/a b\xff"), "/tmp/a%20b%FF");
    }

    #[test]
    fn trash_writes_xdg_info_and_moves_the_file() {
        const CHILD: &str = "DUALPANE_TRASH_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let source = std::env::var_os("DUALPANE_TRASH_TEST_SOURCE").expect("source env");
            let outcome = trash_sources(
                &LocalFs,
                &[VPath::from(std::path::PathBuf::from(source.clone()))],
                &JobControl::new(),
                |_| {},
            )
            .expect("trash");
            assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
            assert_eq!(outcome.trash_records.len(), 1);
            assert_eq!(
                outcome.trash_records[0].original,
                VPath::from(std::path::PathBuf::from(source))
            );
            return;
        }

        let fixture = tempdir().expect("fixture");
        let data = fixture.path().join("data");
        fs::create_dir(&data).expect("data");
        let source = fixture.path().join("name with space.txt");
        fs::write(&source, b"payload").expect("source");
        let status = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "operations::tests::trash_writes_xdg_info_and_moves_the_file",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("DUALPANE_TRASH_TEST_SOURCE", &source)
            .env("XDG_DATA_HOME", &data)
            .status()
            .expect("trash child");

        assert!(status.success());
        assert!(!source.exists());
        assert_eq!(
            fs::read(data.join("Trash/files/name with space.txt")).expect("trashed"),
            b"payload"
        );
        let info = fs::read_to_string(data.join("Trash/info/name with space.txt.trashinfo"))
            .expect("trashinfo");
        assert!(info.contains("[Trash Info]"));
        assert!(info.contains("name%20with%20space.txt"));
    }
}
