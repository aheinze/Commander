//! GVfs-aware filesystem access.
//!
//! Commander works on the local folders GVfs exposes through FUSE. There, each
//! block of a file waits for its own server round trip, which makes transfers
//! over links with latency slow. For SFTP, which GVfs copies with pipelined
//! requests, this layer moves file contents through GIO instead: copies between
//! a local folder and SFTP use GVfs push/pull, and reads (verification included)
//! use several ranged GIO streams at once. Every other file operation, and every
//! location GIO does not map to SFTP, uses [`LocalFs`] unchanged.
//!
//! Folders of every GVfs protocol are listed through GIO, which also reads the
//! details of many children in one request. FUSE shows a link as the item it
//! leads to. A link to a file is used like that file, but a link to a folder has
//! to stay a link, or deleting it would empty the folder behind it.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use dualpane_core::{
    CancelToken, Capabilities, Entry, EntryKind, Metadata, SizeHint, Timestamp, VPath,
};
use dualpane_vfs::{LocalFs, ReadSeek, Result, TrashLocation, Vfs, VfsError, WriteSeek};
use relm4::gtk::gio::{self, prelude::*};
use relm4::gtk::glib;

/// Bytes requested from the server per ranged read.
const CHUNK: u64 = 1024 * 1024;
/// Ranged reads in flight once a reader streams sequentially. Measured over
/// 20 ms of round-trip time: 8 streams read 57 MB/s, 16 read 65 MB/s.
const MAX_STREAMS: usize = 16;
/// The read-ahead before a reader proves sequential: headers stay cheap.
const FIRST_WINDOW: usize = 2;
/// Below these sizes GVfs's FUSE bridge finishes first, because a push or pull
/// costs about ten round trips before its first byte while FUSE moves 32 KiB
/// (writes) or 128 KiB (reads) per round trip.
const PUSH_MIN: u64 = 256 * 1024;
const PULL_MIN: u64 = 1024 * 1024;

/// What [`metadata_from_info`] reads for each child of a folder.
const CHILD_ATTRIBUTES: &str = "standard::name,standard::type,standard::size,\
    standard::allocated-size,standard::is-symlink,standard::symlink-target,\
    unix::mode,unix::uid,unix::gid,\
    time::modified,time::modified-usec,time::access,time::access-usec";
/// Asks about a link itself instead of the item it leads to.
const NOFOLLOW: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
/// `EIO`: the kernel's answer when FUSE describes another kind of item than
/// before, as for a link that was moved away from its target. It forgets the
/// item with that, so the next attempt works.
const CHANGED_KIND: i32 = 5;

/// Counts transfers that took the GIO paths, so tests can tell them apart.
#[derive(Debug, Default)]
pub struct RemoteActivity {
    pub copies: AtomicU64,
    pub ranged_readers: AtomicU64,
    pub folder_details: AtomicU64,
}

#[derive(Debug, Default)]
pub struct GvfsFs {
    local: LocalFs,
    activity: Arc<RemoteActivity>,
}

impl GvfsFs {
    #[cfg(test)]
    pub fn activity(&self) -> Arc<RemoteActivity> {
        Arc::clone(&self.activity)
    }

    fn transfer(
        &self,
        from: &gio::File,
        to: &gio::File,
        destination: &VPath,
        length: u64,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        let watched = Watched::new(cancel).map_err(|source| VfsError::Io {
            operation: "watch a GVfs copy",
            path: destination.clone(),
            source,
        })?;
        let mut reported = 0_u64;
        let mut flags = gio::FileCopyFlags::OVERWRITE;
        if from.is_native() {
            flags |= gio::FileCopyFlags::NOFOLLOW_SYMLINKS;
        }
        // On the server a link to a file counts as that file (see `stat`), and
        // without following it GVfs would create a link here instead.
        let result = from.copy(
            to,
            flags,
            Some(&watched.cancellable),
            Some(&mut |current: i64, _total: i64| {
                let current = u64::try_from(current).unwrap_or(0).min(length);
                if current > reported {
                    progress(current - reported);
                    reported = current;
                }
            }),
        );
        drop(watched);
        match result {
            Ok(()) => {
                if length > reported {
                    progress(length - reported);
                }
                // The content changed around FUSE, whose cached attributes
                // still describe the empty file the engine created.
                refresh(destination)?;
                self.activity.copies.fetch_add(1, Ordering::Relaxed);
                // GIO copied the whole source. If it changed since the plan was
                // made, verification reports the size or timestamp difference.
                Ok(length)
            }
            Err(error) => Err(vfs_error("copy through GVfs", destination, &error)),
        }
    }
}

impl Vfs for GvfsFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> Result<Box<dyn Iterator<Item = Result<Entry>> + Send>> {
        if !under_gvfs(path) {
            return self.local.read_dir(path, cancel);
        }
        let folder = gio::File::for_path(path.as_path());
        // The FUSE bridge numbers files as it looks them up: the number of the
        // same file changes, and files it has not looked up share one. Only
        // names tell the children of a GVfs folder apart.
        if folder.is_native() {
            let entries = self.local.read_dir(path, cancel)?;
            return Ok(Box::new(
                entries.map(|entry| entry.map(Entry::without_identity)),
            ));
        }
        let mut entries = Vec::new();
        each_child(
            &folder,
            path,
            "standard::name,standard::type,standard::is-symlink,standard::symlink-target",
            cancel,
            |info| {
                let kind = child_kind(info).unwrap_or(EntryKind::Unknown);
                entries.push(Ok(Entry::new(info.name().into_os_string(), kind, None)));
            },
        )?;
        Ok(Box::new(entries.into_iter()))
    }

    fn stat(&self, path: &VPath, follow: bool) -> Result<Metadata> {
        let mut metadata = self.local.stat(path, follow);
        if under_gvfs(path)
            && matches!(&metadata, Err(error) if error.raw_os_error() == Some(CHANGED_KIND))
        {
            metadata = self.local.stat(path, follow);
        }
        let metadata = metadata?;
        if follow || metadata.kind != EntryKind::Directory {
            return Ok(metadata);
        }
        Ok(own_details(path)?
            .filter(is_link)
            .map_or(metadata, |info| metadata_of(&info, EntryKind::Symlink)))
    }

    /// The FUSE bridge asks the server about each child on its own, while GIO
    /// reads a folder's children and their details in the same replies.
    fn read_dir_metadata(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<(OsString, Metadata)>>> {
        if !under_gvfs(path) {
            return Ok(None);
        }
        let folder = gio::File::for_path(path.as_path());
        if folder.is_native() {
            return Ok(None);
        }
        let mut details = Vec::new();
        each_child(&folder, path, CHILD_ATTRIBUTES, cancel, |info| {
            if let Some(metadata) = metadata_from_info(info) {
                details.push((info.name().into_os_string(), metadata));
            }
        })?;
        self.activity.folder_details.fetch_add(1, Ordering::Relaxed);
        Ok(Some(details))
    }

    fn open_read(&self, path: &VPath) -> Result<Box<dyn ReadSeek>> {
        if let Some(file) = sftp_location(path) {
            match RangedReader::open(&file) {
                Ok(reader) => {
                    self.activity.ranged_readers.fetch_add(1, Ordering::Relaxed);
                    return Ok(Box::new(reader));
                }
                // Not a regular file, or not readable as a stream: let the
                // native path report or handle it.
                Err(error) if !error.matches(gio::IOErrorEnum::Cancelled) => {
                    tracing::debug!(%path, %error, "ranged GVfs read unavailable");
                }
                Err(error) => return Err(vfs_error("open through GVfs", path, &error)),
            }
        }
        self.local.open_read(path)
    }

    /// GVfs folders are network locations; streaming them through FUSE would
    /// wait on a server round trip per block.
    fn local_file(&self, path: &VPath) -> Option<PathBuf> {
        if under_gvfs(path) {
            None
        } else {
            self.local.local_file(path)
        }
    }

    fn create_write(&self, path: &VPath, hint: SizeHint) -> Result<Box<dyn WriteSeek>> {
        self.local.create_write(path, hint)
    }

    /// Creates SFTP destinations through GIO. The kernel serializes FUSE
    /// creations within a folder, so parallel workers would otherwise queue
    /// behind each other's server round trips. A small source is written in
    /// the same stream and reported as already copied; larger ones follow
    /// through [`Vfs::copy_file_range`] (GVfs push).
    fn create_reflink(&self, source: &VPath, destination: &VPath, hint: SizeHint) -> Result<bool> {
        if !under_gvfs(source)
            && let Some(file) = sftp_location(destination)
        {
            let small = matches!(hint, SizeHint::Exact(size) if size < PUSH_MIN);
            return create_remote(&file, small.then_some(source), destination);
        }
        self.local.create_reflink(source, destination, hint)
    }

    fn open_write(&self, path: &VPath) -> Result<Box<dyn WriteSeek>> {
        self.local.open_write(path)
    }

    fn rewrite(&self, path: &VPath) -> Result<Box<dyn WriteSeek>> {
        self.local.rewrite(path)
    }

    fn create_dir(&self, path: &VPath) -> Result<()> {
        self.local.create_dir(path)
    }

    fn read_link(&self, path: &VPath) -> Result<PathBuf> {
        if let Some(file) = gvfs_location(path) {
            // Unlike the kernel, GIO sees links to existing items as links.
            let info = file
                .query_info("standard::symlink-target", NOFOLLOW, gio::Cancellable::NONE)
                .map_err(|error| vfs_error("read symbolic link", path, &error))?;
            if let Some(target) = link_target(&info) {
                return Ok(target);
            }
        }
        self.local.read_link(path)
    }

    fn create_symlink(&self, target: &VPath, link: &VPath) -> Result<()> {
        // The kernel reports a new link as failed when FUSE then describes the
        // item it leads to, although the link exists.
        if let Some(file) = gvfs_location(link) {
            return file
                .make_symbolic_link(target.as_path(), gio::Cancellable::NONE)
                .map_err(|error| vfs_error("create symbolic link", link, &error));
        }
        self.local.create_symlink(target, link)
    }

    fn hard_link(&self, source: &VPath, link: &VPath) -> Result<()> {
        self.local.hard_link(source, link)
    }

    fn reflink(&self, source: &VPath, destination: &VPath) -> Result<bool> {
        self.local.reflink(source, destination)
    }

    fn copy_file_range(
        &self,
        source: &VPath,
        destination: &VPath,
        offset: u64,
        length: u64,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        // Whole-file copies between a local folder and SFTP go through GVfs's
        // pipelined push/pull. Remote-to-remote copies keep the native path.
        if offset == 0 {
            let pair = match (sftp_location(source), sftp_location(destination)) {
                (Some(remote), None) if !under_gvfs(destination) && length >= PULL_MIN => {
                    Some((remote, gio::File::for_path(destination.as_path())))
                }
                (None, Some(remote)) if !under_gvfs(source) && length >= PUSH_MIN => {
                    Some((gio::File::for_path(source.as_path()), remote))
                }
                _ => None,
            };
            if let Some((from, to)) = pair {
                return self.transfer(&from, &to, destination, length, cancel, progress);
            }
        }
        // The kernel refuses range copies across filesystems only after the
        // destination was opened remotely; let the engine stream directly.
        if under_gvfs(source) != under_gvfs(destination) {
            return Err(VfsError::Unsupported {
                operation: "copy file range",
                path: destination.clone(),
            });
        }
        self.local
            .copy_file_range(source, destination, offset, length, cancel, progress)
    }

    fn sparse_ranges(&self, path: &VPath, length: u64) -> Result<Option<Vec<(u64, u64)>>> {
        self.local.sparse_ranges(path, length)
    }

    fn set_len(&self, path: &VPath, length: u64) -> Result<()> {
        self.local.set_len(path, length)
    }

    fn set_mode(&self, path: &VPath, mode: u32) -> Result<()> {
        self.local.set_mode(path, mode)
    }

    fn set_owner(&self, path: &VPath, owner: u32, group: u32) -> Result<()> {
        self.local.set_owner(path, owner, group)
    }

    fn allocate_range(&self, path: &VPath, offset: u64, length: u64) -> Result<()> {
        self.local.allocate_range(path, offset, length)
    }

    fn preserve_metadata(
        &self,
        source: &VPath,
        destination: &VPath,
        metadata: &Metadata,
    ) -> Result<Vec<String>> {
        // Through GVfs, the times and rights of a link are those of its target.
        if metadata.kind == EntryKind::Symlink && under_gvfs(destination) {
            return Ok(Vec::new());
        }
        if let Some(file) = sftp_location(destination) {
            let warnings = sftp_metadata(&file, metadata);
            refresh(destination)?;
            return Ok(warnings);
        }
        self.local.preserve_metadata(source, destination, metadata)
    }

    fn sync_file(&self, path: &VPath) -> Result<()> {
        // GVfs's FUSE bridge has no fsync: the kernel reports success without
        // asking GVfs, so on SFTP opening the file only costs round trips.
        // Other backends keep the call they were tested with; its open and
        // close also follow any close FUSE still owes the server.
        if sftp_location(path).is_some() {
            return Ok(());
        }
        self.local.sync_file(path)
    }

    fn available_space(&self, path: &VPath) -> Result<Option<u64>> {
        self.local.available_space(path)
    }

    fn prepare_trash(&self, source: &VPath) -> Result<TrashLocation> {
        self.local.prepare_trash(source)
    }

    fn recommended_copy_concurrency(&self, path: &VPath) -> usize {
        self.local.recommended_copy_concurrency(path)
    }

    fn canonicalize(&self, path: &VPath) -> Result<VPath> {
        self.local.canonicalize(path)
    }

    fn rename(&self, from: &VPath, to: &VPath) -> Result<()> {
        self.local.rename(from, to)
    }

    fn rename_noreplace(&self, from: &VPath, to: &VPath) -> Result<()> {
        self.local.rename_noreplace(from, to)
    }

    fn remove(&self, path: &VPath, kind: EntryKind) -> Result<()> {
        let removed = self.local.remove(path, kind);
        // The kernel takes a link to a folder for a folder. `rmdir` removes the
        // link then, and would refuse a real folder that is not empty.
        if kind == EntryKind::Symlink
            && under_gvfs(path)
            && matches!(&removed, Err(error) if error.io_kind() == Some(io::ErrorKind::IsADirectory))
        {
            return self.local.remove(path, EntryKind::Directory);
        }
        removed
    }

    fn capabilities(&self) -> Capabilities {
        self.local.capabilities()
    }
}

/// The folder where GVfs's FUSE bridge exposes its mounts.
fn gvfs_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| glib::user_runtime_dir().join("gvfs"))
}

pub(crate) fn under_gvfs(path: &VPath) -> bool {
    path.as_path().starts_with(gvfs_root())
}

/// The GIO location behind a GVfs FUSE path, while GIO's GVfs client knows its
/// mount. Without that client (`GIO_USE_VFS=local`, a missing module) GIO
/// returns a plain local file.
fn gvfs_location(path: &VPath) -> Option<gio::File> {
    if !under_gvfs(path) {
        return None;
    }
    let file = gio::File::for_path(path.as_path());
    (!file.is_native()).then_some(file)
}

/// Asks the server about a GVfs path itself, not the item it may lead to.
/// Fails where that cannot be told: what follows could then reach files that
/// belong to another folder. `None` is a path that no server has.
fn own_details(path: &VPath) -> Result<Option<gio::FileInfo>> {
    if !under_gvfs(path) || path.as_path() == gvfs_root() {
        return Ok(None);
    }
    const OPERATION: &str = "read attributes";
    gvfs_location(path)
        .ok_or_else(|| VfsError::Unsupported {
            operation: OPERATION,
            path: path.clone(),
        })?
        .query_info(CHILD_ATTRIBUTES, NOFOLLOW, gio::Cancellable::NONE)
        .map(Some)
        .map_err(|error| vfs_error(OPERATION, path, &error))
}

/// Whether a path on a server is a link, also one to a file.
pub(crate) fn is_remote_link(path: &VPath) -> Result<bool> {
    Ok(own_details(path)?.is_some_and(|info| is_link(&info)))
}

/// GVfs lists a followed link of an SFTP folder without `is-symlink`; only its
/// target gives it away then.
fn is_link(info: &gio::FileInfo) -> bool {
    info.file_type() == gio::FileType::SymbolicLink
        || info.boolean("standard::is-symlink")
        || link_target(info).is_some()
}

fn link_target(info: &gio::FileInfo) -> Option<PathBuf> {
    // GIO complains about asking for an attribute that is not there.
    info.has_attribute("standard::symlink-target")
        .then(|| info.symlink_target())
        .flatten()
}

/// Reads the children of a GVfs folder. Links carry the details of the item
/// they lead to, as in FUSE; [`is_link`] tells them apart.
fn each_child(
    folder: &gio::File,
    path: &VPath,
    attributes: &str,
    cancel: &CancelToken,
    mut child: impl FnMut(&gio::FileInfo),
) -> Result<()> {
    let watched = Watched::new(cancel).map_err(|source| VfsError::Io {
        operation: "watch a GVfs folder",
        path: path.clone(),
        source,
    })?;
    let cancellable = Some(&watched.cancellable);
    let mut read = || {
        let children =
            folder.enumerate_children(attributes, gio::FileQueryInfoFlags::NONE, cancellable)?;
        while let Some(info) = children.next_file(cancellable)? {
            child(&info);
        }
        Ok(())
    };
    read().map_err(|error| vfs_error("read directory", path, &error))
}

/// A GIO cancellable that follows a [`CancelToken`], which GIO cannot observe.
/// Unlike a blocked FUSE call, this also aborts a stalled request.
pub(crate) struct Watched {
    pub(crate) cancellable: gio::Cancellable,
    finished: Arc<AtomicBool>,
}

impl Watched {
    pub(crate) fn new(cancel: &CancelToken) -> io::Result<Self> {
        let watched = Self {
            cancellable: gio::Cancellable::new(),
            finished: Arc::new(AtomicBool::new(false)),
        };
        let cancellable = watched.cancellable.clone();
        let finished = Arc::clone(&watched.finished);
        let cancel = cancel.clone();
        thread::Builder::new()
            .name("dualpane-gvfs-cancel".to_owned())
            .spawn(move || {
                while !finished.load(Ordering::Acquire) {
                    if cancel.is_cancelled() {
                        cancellable.cancel();
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            })?;
        Ok(watched)
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
    }
}

/// The kind of a child as [`GvfsFs::stat`] reports it.
fn child_kind(info: &gio::FileInfo) -> Option<EntryKind> {
    match info.file_type() {
        gio::FileType::Regular => Some(EntryKind::File),
        gio::FileType::Directory if is_link(info) => Some(EntryKind::Symlink),
        gio::FileType::Directory => Some(EntryKind::Directory),
        gio::FileType::SymbolicLink => Some(EntryKind::Symlink),
        _ => None,
    }
}

/// The details [`GvfsFs::stat`] would report for a child. `None` leaves it to
/// that: incomplete ones, and links to folders, whose own details are not here.
fn metadata_from_info(info: &gio::FileInfo) -> Option<Metadata> {
    let kind = child_kind(info)?;
    let own = kind != EntryKind::Symlink || info.file_type() == gio::FileType::SymbolicLink;
    let complete = ["standard::size", "time::modified", "unix::mode"]
        .iter()
        .all(|name| info.has_attribute(name));
    (own && complete).then(|| metadata_of(info, kind))
}

fn metadata_of(info: &gio::FileInfo, kind: EntryKind) -> Metadata {
    let number = |name: &str| {
        info.has_attribute(name)
            .then(|| info.attribute_uint32(name))
    };
    let time = |seconds: &str, micros: &str| {
        info.has_attribute(seconds).then(|| Timestamp {
            seconds: i64::try_from(info.attribute_uint64(seconds)).unwrap_or(i64::MAX),
            nanoseconds: info.attribute_uint32(micros).saturating_mul(1_000),
        })
    };
    Metadata {
        kind,
        identity: None,
        size: info.attribute_uint64("standard::size"),
        allocated_size: info.attribute_uint64("standard::allocated-size"),
        modified: time("time::modified", "time::modified-usec"),
        created: None,
        accessed: time("time::access", "time::access-usec"),
        mode: number("unix::mode"),
        owner: number("unix::uid"),
        group: number("unix::gid"),
        hard_links: None,
    }
}

/// The SFTP location behind a GVfs FUSE path. Elsewhere callers keep the
/// native path.
fn sftp_location(path: &VPath) -> Option<gio::File> {
    gvfs_location(path).filter(|file| file.uri_scheme().is_some_and(|scheme| scheme == "sftp"))
}

/// Creates `file` exclusively, optionally filling it with `contents`, and
/// removes it again if writing fails. Returns whether the contents were written.
fn create_remote(file: &gio::File, contents: Option<&VPath>, path: &VPath) -> Result<bool> {
    let stream = file
        .create(gio::FileCreateFlags::NONE, gio::Cancellable::NONE)
        .map_err(|error| vfs_error("create through GVfs", path, &error))?;
    let written = (|| -> Result<()> {
        if let Some(source) = contents {
            // The source was small when scanned; if it grew since, verification
            // reports the difference instead of this reading it all into memory.
            let mut data = Vec::new();
            std::fs::File::open(source.as_path())
                .and_then(|file| file.take(PUSH_MIN).read_to_end(&mut data))
                .map_err(|error| VfsError::Io {
                    operation: "read source",
                    path: source.clone(),
                    source: error,
                })?;
            // A partial write reports its error alongside the bytes written.
            match stream.write_all(&data, gio::Cancellable::NONE) {
                Ok((_, None)) => {}
                Ok((_, Some(error))) | Err(error) => {
                    return Err(vfs_error("write through GVfs", path, &error));
                }
            }
        }
        stream
            .close(gio::Cancellable::NONE)
            .map_err(|error| vfs_error("close through GVfs", path, &error))
    })();
    if let Err(error) = written {
        let _ = file.delete(gio::Cancellable::NONE);
        return Err(error);
    }
    Ok(contents.is_some())
}

/// SFTP keeps a modification time (in seconds) and permissions, but neither an
/// owner the client may set nor extended attributes, so those are not tried.
/// GIO sets each value in two round trips; GVfs's FUSE bridge needs five for
/// the timestamps alone.
fn sftp_metadata(file: &gio::File, metadata: &Metadata) -> Vec<String> {
    let mut warnings = Vec::new();
    let directory = metadata.kind == EntryKind::Directory;
    if let Some(mode) = metadata.mode.map(|mode| mode & 0o7777)
        && dualpane_platform::default_creation_mode(directory) != Some(mode)
        && let Err(error) =
            file.set_attribute_uint32("unix::mode", mode, NOFOLLOW, gio::Cancellable::NONE)
    {
        warnings.push(format!("mode: {}", error.message()));
    }
    if let Some(seconds) = metadata
        .modified
        .and_then(|modified| u64::try_from(modified.seconds).ok())
        && let Err(error) =
            file.set_attribute_uint64("time::modified", seconds, NOFOLLOW, gio::Cancellable::NONE)
    {
        warnings.push(format!("timestamps: {}", error.message()));
    }
    warnings
}

/// Updates the kernel's cached attributes of a GVfs path.
pub(crate) fn refresh_metadata(path: &Path) -> io::Result<()> {
    match dualpane_platform::refresh_metadata(path) {
        Err(error) if error.raw_os_error() == Some(CHANGED_KIND) => {
            dualpane_platform::refresh_metadata(path)
        }
        refreshed => refreshed,
    }
}

/// Updates the kernel's cached attributes after GIO changed a file behind
/// GVfs's FUSE bridge, so later checks through FUSE see the new state.
pub(crate) fn refresh(path: &VPath) -> Result<()> {
    if !under_gvfs(path) {
        return Ok(());
    }
    refresh_metadata(path.as_path()).map_err(|source| VfsError::Io {
        operation: "refresh attributes",
        path: path.clone(),
        source,
    })
}

pub(crate) fn vfs_error(operation: &'static str, path: &VPath, error: &glib::Error) -> VfsError {
    if error.matches(gio::IOErrorEnum::Cancelled) {
        return VfsError::Cancelled;
    }
    if error.matches(gio::IOErrorEnum::NotSupported) {
        return VfsError::Unsupported {
            operation,
            path: path.clone(),
        };
    }
    VfsError::Io {
        operation,
        path: path.clone(),
        source: io_error(error),
    }
}

fn io_error(error: &glib::Error) -> io::Error {
    let kind = match error.kind::<gio::IOErrorEnum>() {
        Some(gio::IOErrorEnum::NotFound) => io::ErrorKind::NotFound,
        Some(gio::IOErrorEnum::Exists) => io::ErrorKind::AlreadyExists,
        Some(gio::IOErrorEnum::PermissionDenied) => io::ErrorKind::PermissionDenied,
        Some(gio::IOErrorEnum::NoSpace) => io::ErrorKind::StorageFull,
        Some(gio::IOErrorEnum::TimedOut) => io::ErrorKind::TimedOut,
        Some(gio::IOErrorEnum::NotEmpty) => io::ErrorKind::DirectoryNotEmpty,
        Some(gio::IOErrorEnum::Busy) => io::ErrorKind::ResourceBusy,
        Some(gio::IOErrorEnum::IsDirectory) => io::ErrorKind::IsADirectory,
        Some(gio::IOErrorEnum::NotDirectory) => io::ErrorKind::NotADirectory,
        Some(gio::IOErrorEnum::Cancelled) => io::ErrorKind::Interrupted,
        Some(gio::IOErrorEnum::NotSupported) => io::ErrorKind::Unsupported,
        Some(
            gio::IOErrorEnum::Closed
            | gio::IOErrorEnum::NotMounted
            | gio::IOErrorEnum::BrokenPipe
            | gio::IOErrorEnum::ConnectionRefused
            | gio::IOErrorEnum::HostUnreachable
            | gio::IOErrorEnum::NetworkUnreachable,
        ) => io::ErrorKind::ConnectionAborted,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, error.message().to_owned())
}

struct Job {
    generation: u64,
    offset: u64,
}

struct Done {
    generation: u64,
    offset: u64,
    data: std::result::Result<Vec<u8>, io::Error>,
}

/// Reads a GVfs file with several ranged requests in flight. The read-ahead
/// window starts at one block and doubles while reads stay sequential, so
/// small files and random access cost no more than a single stream.
pub struct RangedReader {
    uri: String,
    size: u64,
    position: u64,
    generation: u64,
    /// Offset of the next block to request.
    next: u64,
    in_flight: usize,
    window: usize,
    ready: BTreeMap<u64, Vec<u8>>,
    /// The first read error, reported until a seek starts over.
    failed: Option<(io::ErrorKind, String)>,
    workers: usize,
    jobs: Sender<Job>,
    job_queue: Receiver<Job>,
    results: Receiver<Done>,
    result_sender: Sender<Done>,
    cancellable: gio::Cancellable,
}

impl RangedReader {
    pub(crate) fn open(file: &gio::File) -> std::result::Result<Self, glib::Error> {
        let info = file.query_info(
            "standard::size,standard::type",
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )?;
        if info.file_type() != gio::FileType::Regular {
            return Err(glib::Error::new(
                gio::IOErrorEnum::NotRegularFile,
                "not a regular file",
            ));
        }
        let (jobs, job_queue) = unbounded();
        let (result_sender, results) = unbounded();
        Ok(Self {
            uri: file.uri().to_string(),
            size: u64::try_from(info.size()).unwrap_or(0),
            position: 0,
            generation: 0,
            next: 0,
            in_flight: 0,
            window: FIRST_WINDOW,
            ready: BTreeMap::new(),
            failed: None,
            workers: 0,
            jobs,
            job_queue,
            results,
            result_sender,
            cancellable: gio::Cancellable::new(),
        })
    }

    /// Requests blocks ahead of the read position; buffered and pending blocks
    /// together never exceed the window.
    fn request(&mut self) -> io::Result<()> {
        while self.in_flight + self.ready.len() < self.window && self.next < self.size {
            if self.workers < self.window.min(MAX_STREAMS) {
                self.spawn_worker()?;
            }
            let job = Job {
                generation: self.generation,
                offset: self.next,
            };
            if self.jobs.send(job).is_err() {
                return Err(io::Error::other("ranged GVfs reader stopped"));
            }
            self.next += CHUNK;
            self.in_flight += 1;
        }
        Ok(())
    }

    fn spawn_worker(&mut self) -> io::Result<()> {
        let uri = self.uri.clone();
        let jobs = self.job_queue.clone();
        let results = self.result_sender.clone();
        let cancellable = self.cancellable.clone();
        thread::Builder::new()
            .name("dualpane-gvfs-read".to_owned())
            .spawn(move || read_blocks(&uri, &jobs, &results, &cancellable))?;
        self.workers += 1;
        Ok(())
    }
}

/// One GIO stream serving block requests until the reader is dropped.
fn read_blocks(
    uri: &str,
    jobs: &Receiver<Job>,
    results: &Sender<Done>,
    cancellable: &gio::Cancellable,
) {
    let file = gio::File::for_uri(uri);
    let mut stream: Option<gio::FileInputStream> = None;
    let mut position = 0_u64;
    while let Ok(job) = jobs.recv() {
        let data = (|| -> std::result::Result<Vec<u8>, glib::Error> {
            if stream.is_none() {
                stream = Some(file.read(Some(cancellable))?);
                position = 0;
            }
            let input = stream.as_ref().expect("stream opened above");
            if position != job.offset {
                input.seek(
                    i64::try_from(job.offset).unwrap_or(i64::MAX),
                    glib::SeekType::Set,
                    Some(cancellable),
                )?;
            }
            let mut buffer = vec![0_u8; usize::try_from(CHUNK).unwrap_or(1 << 20)];
            let mut filled = 0;
            while filled < buffer.len() {
                let read = input.read(&mut buffer[filled..], Some(cancellable))?;
                if read == 0 {
                    break;
                }
                filled += read;
            }
            buffer.truncate(filled);
            position = job.offset + filled as u64;
            Ok(buffer)
        })();
        let data = data.map_err(|error| io_error(&error));
        if data.is_err() {
            // Reopen on the next request; a failed stream position is unknown.
            stream = None;
        }
        let done = Done {
            generation: job.generation,
            offset: job.offset,
            data,
        };
        if results.send(done).is_err() {
            return;
        }
    }
}

impl Read for RangedReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if let Some((kind, message)) = &self.failed {
            return Err(io::Error::new(*kind, message.clone()));
        }
        if out.is_empty() || self.position >= self.size {
            return Ok(0);
        }
        let block = self.position - self.position % CHUNK;
        if block >= self.next {
            // A seek moved past the requested range.
            self.next = block;
        }
        loop {
            if let Some(data) = self.ready.get(&block) {
                let start = usize::try_from(self.position - block).unwrap_or(usize::MAX);
                if start >= data.len() {
                    // The file ended before the size it reported when opened.
                    return Ok(0);
                }
                let count = out.len().min(data.len() - start);
                out[..count].copy_from_slice(&data[start..start + count]);
                self.position += count as u64;
                if self.position >= block + data.len() as u64 {
                    self.ready.remove(&block);
                    // A sequential reader gets the full read-ahead at once.
                    self.window = MAX_STREAMS;
                }
                self.request()?;
                return Ok(count);
            }
            self.request()?;
            if self.in_flight == 0 {
                // Nothing outstanding covers this block: the file ended early.
                return Ok(0);
            }
            let done = self
                .results
                .recv()
                .map_err(|_| io::Error::other("ranged GVfs reader stopped"))?;
            if done.generation != self.generation {
                continue;
            }
            self.in_flight -= 1;
            let data = match done.data {
                Ok(data) => data,
                Err(error) => {
                    self.failed = Some((error.kind(), error.to_string()));
                    return Err(error);
                }
            };
            if (data.len() as u64) < CHUNK {
                // A short block marks the end, even if the file shrank since it opened.
                self.size = self.size.min(done.offset + data.len() as u64);
            }
            self.ready.insert(done.offset, data);
        }
    }
}

impl Seek for RangedReader {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let position = match target {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.size.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        let block = position - position % CHUNK;
        let pending = block >= self.position - self.position % CHUNK && block < self.next;
        if !pending || self.failed.is_some() {
            // Drop blocks that no longer lead the read position.
            self.failed = None;
            self.generation += 1;
            self.ready.clear();
            self.in_flight = 0;
            self.window = FIRST_WINDOW;
            self.next = block;
        }
        self.position = position;
        Ok(position)
    }
}

impl Drop for RangedReader {
    fn drop(&mut self) {
        // Abort reads still waiting on the server; workers exit once the job
        // channel closes with this reader.
        self.cancellable.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranged(path: &Path) -> RangedReader {
        RangedReader::open(&gio::File::for_path(path)).unwrap()
    }

    #[test]
    fn ranged_reads_match_the_file_across_blocks_and_seeks() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("data.bin");
        let data: Vec<u8> = (0..(3 * CHUNK + 12_345))
            .map(|index| (index % 251) as u8)
            .collect();
        std::fs::write(&path, &data).unwrap();

        let mut reader = ranged(&path);
        let mut read = Vec::new();
        reader.read_to_end(&mut read).unwrap();
        assert_eq!(read, data);
        assert!(reader.workers <= MAX_STREAMS);

        // Odd-sized reads straddle block boundaries.
        let mut reader = ranged(&path);
        let mut read = Vec::new();
        let mut buffer = vec![0; 333_333];
        loop {
            let count = reader.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            read.extend_from_slice(&buffer[..count]);
        }
        assert_eq!(read, data);

        // Seeking forward, backward and from the end restarts in the right place.
        for target in [
            SeekFrom::Start(2 * CHUNK - 10),
            SeekFrom::Start(5),
            SeekFrom::End(-100),
            SeekFrom::Current(-1000),
        ] {
            let position = usize::try_from(reader.seek(target).unwrap()).unwrap();
            let mut chunk = vec![0; 64];
            let count = reader.read(&mut chunk).unwrap();
            assert_eq!(&chunk[..count], &data[position..position + count]);
        }
        assert!(reader.seek(SeekFrom::Current(-(i64::MAX))).is_err());
    }

    #[test]
    fn small_and_empty_files_use_one_stream() {
        let fixture = tempfile::tempdir().unwrap();
        let small = fixture.path().join("small.txt");
        std::fs::write(&small, b"hello").unwrap();
        let mut reader = ranged(&small);
        let mut read = String::new();
        reader.read_to_string(&mut read).unwrap();
        assert_eq!(read, "hello");
        assert_eq!(reader.workers, 1);

        let empty = fixture.path().join("empty.txt");
        std::fs::write(&empty, b"").unwrap();
        let mut reader = ranged(&empty);
        assert_eq!(reader.read(&mut [0; 8]).unwrap(), 0);
        assert_eq!(reader.workers, 0);
    }

    #[test]
    fn missing_files_and_folders_are_not_streamed() {
        let fixture = tempfile::tempdir().unwrap();
        let folder = gio::File::for_path(fixture.path());
        assert!(RangedReader::open(&folder).is_err());
        let missing = gio::File::for_path(fixture.path().join("missing"));
        assert!(
            RangedReader::open(&missing)
                .err()
                .is_some_and(|error| error.matches(gio::IOErrorEnum::NotFound))
        );
    }

    #[test]
    fn local_copies_through_the_engine_are_unchanged() {
        use dualpane_engine::{
            ConflictPolicy, JobState, OperationEngine, ScanOptions, TransferOptions,
        };
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("tree");
        std::fs::create_dir_all(source.join("nested")).unwrap();
        let large: Vec<u8> = (0..2 * CHUNK + 3)
            .map(|index| (index % 253) as u8)
            .collect();
        std::fs::write(source.join("large.bin"), &large).unwrap();
        std::fs::write(source.join("nested/small.txt"), b"small").unwrap();
        std::os::unix::fs::symlink("nested/small.txt", source.join("link")).unwrap();
        let destination = fixture.path().join("copy");
        std::fs::create_dir(&destination).unwrap();
        let fs = GvfsFs::default();
        let activity = fs.activity();
        let summary = OperationEngine::new(Arc::new(fs))
            .with_journal_directory(fixture.path().join("jobs"))
            .spawn_copy(
                vec![VPath::from(source.as_path())],
                VPath::from(destination.as_path()),
                ScanOptions::default(),
                TransferOptions {
                    conflict_policy: ConflictPolicy::Overwrite,
                    verify: true,
                    durable: true,
                    parallel: true,
                },
            )
            .join();
        assert_eq!(summary.state, JobState::Done, "{summary:?}");
        let copy = destination.join("tree");
        assert_eq!(std::fs::read(copy.join("large.bin")).unwrap(), large);
        assert_eq!(
            std::fs::read(copy.join("nested/small.txt")).unwrap(),
            b"small"
        );
        assert_eq!(
            std::fs::read_link(copy.join("link")).unwrap(),
            Path::new("nested/small.txt")
        );
        assert_eq!(activity.copies.load(Ordering::Relaxed), 0);
        assert_eq!(activity.ranged_readers.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn local_paths_never_take_the_gvfs_paths() {
        let fixture = tempfile::tempdir().unwrap();
        let path = VPath::from(fixture.path().join("file"));
        std::fs::write(path.as_path(), b"local").unwrap();
        assert!(!under_gvfs(&path));
        assert!(sftp_location(&path).is_none());
        let fs = GvfsFs::default();
        let mut text = String::new();
        fs.open_read(&path)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "local");
        assert_eq!(fs.activity.ranged_readers.load(Ordering::Relaxed), 0);
    }
}
