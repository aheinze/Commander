use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use dualpane_core::{
    Capabilities, CapabilitySupport, Entry, EntryKind, FileIdentity, Metadata, Timestamp,
};
use rustix::fs::{
    self, Advice, AtFlags, CWD, Dir, FileType, Gid, Mode, OFlags, SeekFrom, Stat, Uid, XattrFlags,
};

use crate::NativeTrashLocation;

/// The inode libfuse reports for directory entries it has not looked up. Every
/// such entry shares it, so it identifies none of them.
const FUSE_UNKNOWN_INODE: u64 = 0xffff_ffff;

fn entry_identity(device: u64, inode: u64) -> Option<FileIdentity> {
    (inode != 0 && inode != FUSE_UNKNOWN_INODE).then_some(FileIdentity { device, inode })
}

/// A `getdents64`-backed native directory stream.
pub struct NativeDirectory {
    directory: Dir,
    device: u64,
}

impl Iterator for NativeDirectory {
    type Item = io::Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let native = self.directory.next()?.map_err(io::Error::from);
            let native = match native {
                Ok(entry) => entry,
                Err(error) => return Some(Err(error)),
            };
            let bytes = native.file_name().to_bytes();
            if matches!(bytes, b"." | b"..") {
                continue;
            }

            let name = OsStr::from_bytes(bytes).to_owned();
            let kind = entry_kind(native.file_type());
            let identity = entry_identity(self.device, native.ino());
            return Some(Ok(Entry::new(name, kind, identity)));
        }
    }
}

/// Opens a directory using `rustix::fs::Dir`, which uses `getdents64` on Linux.
#[allow(clippy::unnecessary_cast)] // rustix's Dev alias width varies across Unix targets.
pub fn read_directory(path: &Path) -> io::Result<NativeDirectory> {
    let file = fs::openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let stat = fs::fstat(&file).map_err(io::Error::from)?;
    let directory = Dir::new(file).map_err(io::Error::from)?;

    Ok(NativeDirectory {
        directory,
        device: stat.st_dev as u64,
    })
}

/// Fetches full metadata, using `statx` on Linux and `fstatat` elsewhere.
pub fn metadata(path: &Path, follow: bool) -> io::Result<Metadata> {
    metadata_impl(path, follow)
}

/// Makes the kernel fetch a path's attributes from its filesystem again. FUSE
/// caches them, so changes made around a FUSE mount (for example through the
/// filesystem's own client library) stay invisible until this or a timeout.
pub fn refresh_metadata(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        fs::statx(
            CWD,
            path,
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_FORCE_SYNC,
            fs::StatxFlags::BASIC_STATS,
        )
        .map(|_| ())
        .map_err(io::Error::from)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Ok(())
    }
}

/// Changes the owner and group of `path` itself, never of a link's target.
pub fn set_owner(path: &Path, owner: u32, group: u32) -> io::Result<()> {
    fs::chownat(
        CWD,
        path,
        Some(Uid::from_raw(owner)),
        Some(Gid::from_raw(group)),
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .map_err(io::Error::from)
}

/// The user id this process acts as.
#[must_use]
pub fn current_user() -> u32 {
    current_process_owner().0
}

/// Changes Unix permission and special mode bits without following UI-side paths.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // O_PATH does not require read access, so owners can repair mode-000
        // files. Pin the inode before chmod and reject links, including a link
        // substituted after the caller's metadata check.
        let file = fs::openat(
            CWD,
            path,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        if FileType::from_raw_mode(fs::fstat(&file)?.st_mode) == FileType::Symlink {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Cannot change symbolic link permissions",
            ));
        }
        fs::chmodat(
            CWD,
            format!("/proc/self/fd/{}", file.as_raw_fd()),
            Mode::from_bits_truncate(mode & 0o7777),
            AtFlags::empty(),
        )
        .map_err(io::Error::from)
    }
    #[cfg(not(target_os = "linux"))]
    fs::chmodat(
        CWD,
        path,
        Mode::from_bits_truncate(mode & 0o7777),
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .map_err(io::Error::from)
}

#[cfg(target_os = "linux")]
fn metadata_impl(path: &Path, follow: bool) -> io::Result<Metadata> {
    let flags = if follow {
        AtFlags::empty()
    } else {
        AtFlags::SYMLINK_NOFOLLOW
    };
    match fs::statx(
        CWD,
        path,
        flags,
        fs::StatxFlags::BASIC_STATS | fs::StatxFlags::BTIME,
    ) {
        Ok(stat) => Ok(Metadata {
            kind: entry_kind(FileType::from_raw_mode(u32::from(stat.stx_mode))),
            identity: Some(FileIdentity {
                device: fs::makedev(stat.stx_dev_major, stat.stx_dev_minor) as u64,
                inode: stat.stx_ino,
            }),
            size: stat.stx_size,
            allocated_size: stat.stx_blocks.saturating_mul(512),
            modified: Some(Timestamp {
                seconds: stat.stx_mtime.tv_sec,
                nanoseconds: stat.stx_mtime.tv_nsec,
            }),
            created: (stat.stx_mask & fs::StatxFlags::BTIME.bits() != 0
                && (stat.stx_btime.tv_sec != 0 || stat.stx_btime.tv_nsec != 0))
                .then_some(Timestamp {
                    seconds: stat.stx_btime.tv_sec,
                    nanoseconds: stat.stx_btime.tv_nsec,
                }),
            accessed: Some(Timestamp {
                seconds: stat.stx_atime.tv_sec,
                nanoseconds: stat.stx_atime.tv_nsec,
            }),
            mode: Some(u32::from(stat.stx_mode)),
            owner: Some(stat.stx_uid),
            group: Some(stat.stx_gid),
            hard_links: Some(u64::from(stat.stx_nlink)),
        }),
        Err(rustix::io::Errno::NOSYS) => metadata_with_fstatat(path, follow),
        Err(error) => Err(io::Error::from(error)),
    }
}

#[cfg(not(target_os = "linux"))]
fn metadata_impl(path: &Path, follow: bool) -> io::Result<Metadata> {
    metadata_with_fstatat(path, follow)
}

fn metadata_with_fstatat(path: &Path, follow: bool) -> io::Result<Metadata> {
    let flags = if follow {
        AtFlags::empty()
    } else {
        AtFlags::SYMLINK_NOFOLLOW
    };
    let stat = fs::statat(CWD, path, flags).map_err(io::Error::from)?;
    Ok(metadata_from_stat(&stat))
}

#[allow(clippy::unnecessary_cast)] // rustix's native stat field widths vary by target.
fn metadata_from_stat(stat: &Stat) -> Metadata {
    Metadata {
        kind: entry_kind(FileType::from_raw_mode(stat.st_mode)),
        identity: Some(FileIdentity {
            device: stat.st_dev as u64,
            inode: stat.st_ino as u64,
        }),
        size: u64::try_from(stat.st_size).unwrap_or(0),
        allocated_size: u64::try_from(stat.st_blocks)
            .unwrap_or(0)
            .saturating_mul(512),
        modified: Some(Timestamp {
            seconds: stat.st_mtime,
            nanoseconds: u32::try_from(stat.st_mtime_nsec).unwrap_or(0),
        }),
        created: None,
        accessed: Some(Timestamp {
            seconds: stat.st_atime,
            nanoseconds: u32::try_from(stat.st_atime_nsec).unwrap_or(0),
        }),
        mode: Some(stat.st_mode),
        owner: Some(stat.st_uid),
        group: Some(stat.st_gid),
        hard_links: Some(stat.st_nlink as u64),
    }
}

/// Opens a file for reading.
pub fn open_read(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Creates a new file for writing without overwriting an existing path.
pub fn create_write(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Creates a new destination and attempts `FICLONE` without reopening that destination.
#[cfg(target_os = "linux")]
pub fn create_reflink(source: &Path, destination: &Path) -> io::Result<bool> {
    let source = File::open(source)?;
    let output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let result = try_ficlone(&source, &output);
    if result.is_err() {
        drop(output);
        let _ = std::fs::remove_file(destination);
    }
    result
}

#[cfg(not(target_os = "linux"))]
pub fn create_reflink(_source: &Path, destination: &Path) -> io::Result<bool> {
    drop(create_write(destination)?);
    Ok(false)
}

/// Reopens a file this process created, discarding its contents. Filesystems
/// that only replace whole files, such as GVfs WebDAV over FUSE, refuse to
/// reopen an existing file for writing in place. GVfs also creates the file
/// on the server only when FUSE's asynchronous release of the creating
/// descriptor runs, so a reopen can briefly miss a file that does exist.
pub fn open_rewrite(path: &Path) -> io::Result<File> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match OpenOptions::new().write(true).truncate(true).open(path) {
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            result => return result,
        }
    }
}

/// Opens an existing file without truncation for sparse or resumed copies.
pub fn open_write(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).open(path)
}

/// Creates exactly one directory; the engine owns recursive ordering.
pub fn create_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir(path)
}

/// Reads a symbolic link without interpreting its target.
pub fn read_link(path: &Path) -> io::Result<PathBuf> {
    std::fs::read_link(path)
}

/// Creates a symbolic link while preserving a relative target verbatim.
pub fn create_symlink(target: &Path, link: &Path) -> io::Result<()> {
    symlink(target, link)
}

/// Creates a hard link.
pub fn hard_link(source: &Path, link: &Path) -> io::Result<()> {
    std::fs::hard_link(source, link)
}

/// Attempts Linux's copy-on-write clone ioctl.
#[cfg(target_os = "linux")]
pub fn reflink(source: &Path, destination: &Path) -> io::Result<bool> {
    let source = File::open(source)?;
    let destination = OpenOptions::new().write(true).open(destination)?;
    try_ficlone(&source, &destination)
}

#[cfg(target_os = "linux")]
fn try_ficlone(source: &File, destination: &File) -> io::Result<bool> {
    match fs::ioctl_ficlone(destination, source) {
        Ok(()) => Ok(true),
        Err(
            rustix::io::Errno::XDEV
            | rustix::io::Errno::OPNOTSUPP
            | rustix::io::Errno::INVAL
            | rustix::io::Errno::NOTTY,
        ) => Ok(false),
        Err(error) => Err(io::Error::from(error)),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn reflink(_source: &Path, _destination: &Path) -> io::Result<bool> {
    Ok(false)
}

/// Copies ranges in bounded chunks so cancellation and progress stay responsive.
#[cfg(target_os = "linux")]
pub fn copy_file_range(
    source: &Path,
    destination: &Path,
    offset: u64,
    length: u64,
    cancel: &dualpane_core::CancelToken,
    progress: &mut dyn FnMut(u64),
) -> io::Result<u64> {
    const CHUNK: usize = 8 * 1024 * 1024;

    let source = File::open(source)?;
    // A copy from the start fills a fresh file, which whole-file filesystems
    // (GVfs WebDAV) can only rewrite.
    let destination = if offset == 0 {
        open_rewrite(destination)?
    } else {
        OpenOptions::new().write(true).open(destination)?
    };
    let _ = fs::fadvise(&source, offset, None, Advice::Sequential);
    let mut source_offset = offset;
    let mut destination_offset = offset;
    let mut copied = 0_u64;
    while copied < length {
        cancel
            .check()
            .map_err(|_| io::Error::from(io::ErrorKind::Interrupted))?;
        let remaining = length.saturating_sub(copied);
        let chunk = usize::try_from(remaining.min(CHUNK as u64)).unwrap_or(CHUNK);
        match fs::copy_file_range(
            &source,
            Some(&mut source_offset),
            &destination,
            Some(&mut destination_offset),
            chunk,
        ) {
            Ok(0) => break,
            Ok(bytes) => {
                let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
                copied = copied.saturating_add(bytes);
                progress(bytes);
            }
            Err(
                rustix::io::Errno::XDEV
                | rustix::io::Errno::NOSYS
                | rustix::io::Errno::OPNOTSUPP
                | rustix::io::Errno::INVAL,
            ) => break,
            Err(error) => return Err(io::Error::from(error)),
        }
    }
    let _ = fs::fadvise(&source, offset, None, Advice::DontNeed);
    Ok(copied)
}

#[cfg(not(target_os = "linux"))]
pub fn copy_file_range(
    _source: &Path,
    _destination: &Path,
    _offset: u64,
    _length: u64,
    cancel: &dualpane_core::CancelToken,
    _progress: &mut dyn FnMut(u64),
) -> io::Result<u64> {
    cancel
        .check()
        .map_err(|_| io::Error::from(io::ErrorKind::Interrupted))?;
    Ok(0)
}

/// Discovers allocated data ranges with `SEEK_DATA`/`SEEK_HOLE`.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "macos",
    target_os = "illumos",
    target_os = "solaris"
))]
pub fn sparse_ranges(path: &Path, length: u64) -> io::Result<Option<Vec<(u64, u64)>>> {
    let file = File::open(path)?;
    let mut ranges = Vec::new();
    let mut cursor = 0_u64;
    while cursor < length {
        let data = match fs::seek(&file, SeekFrom::Data(cursor)) {
            Ok(data) => data,
            Err(rustix::io::Errno::NXIO) => break,
            Err(rustix::io::Errno::INVAL | rustix::io::Errno::OPNOTSUPP) => return Ok(None),
            Err(error) => return Err(io::Error::from(error)),
        };
        let hole = match fs::seek(&file, SeekFrom::Hole(data)) {
            Ok(hole) => hole.min(length),
            Err(rustix::io::Errno::NXIO) => length,
            Err(rustix::io::Errno::INVAL | rustix::io::Errno::OPNOTSUPP) => return Ok(None),
            Err(error) => return Err(io::Error::from(error)),
        };
        if hole <= data {
            return Ok(None);
        }
        ranges.push((data, hole));
        cursor = hole;
    }
    Ok(Some(ranges))
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "macos",
    target_os = "illumos",
    target_os = "solaris"
)))]
pub fn sparse_ranges(_path: &Path, _length: u64) -> io::Result<Option<Vec<(u64, u64)>>> {
    Ok(None)
}

/// Whether a folder shows the state of the system, like `/proc` and `/sys`, and not
/// files on a drive.
#[cfg(target_os = "linux")]
#[must_use]
pub fn is_pseudo_filesystem(path: &Path) -> bool {
    fs::statfs(path).is_ok_and(|info| {
        matches!(
            info.f_type as u64 & 0xffff_ffff,
            0x9fa0 // proc
                | 0x6265_6572 // sysfs
                | 0x1cd1 // devpts
                | 0x0187 // autofs
                | 0x0027_e0eb // cgroup
                | 0x6367_7270 // cgroup2
                | 0x6462_6720 // debugfs
                | 0x7472_6163 // tracefs
                | 0x7363_6673 // securityfs
                | 0x6265_6570 // configfs
                | 0x6165_676c // pstore
                | 0xcafe_4a11 // bpf
                | 0xde5e_81e4 // efivarfs
                | 0x4249_4e4d // binfmt_misc
                | 0x1980_0202 // mqueue
                | 0x9584_58f6 // hugetlbfs
                | 0xf97c_ff8c // selinuxfs
                | 0x6573_5543 // fusectl
                | 0x6e73_6673 // nsfs
        )
    })
}

#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn is_pseudo_filesystem(_path: &Path) -> bool {
    false
}

/// Sets logical length without allocating holes.
pub fn set_len(path: &Path, length: u64) -> io::Result<()> {
    OpenOptions::new().write(true).open(path)?.set_len(length)
}

#[cfg(target_os = "linux")]
pub fn allocate_range(path: &Path, offset: u64, length: u64) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    fs::fallocate(&file, fs::FallocateFlags::KEEP_SIZE, offset, length).map_err(io::Error::from)
}

#[cfg(not(target_os = "linux"))]
pub fn allocate_range(_path: &Path, _offset: u64, _length: u64) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "range allocation is unsupported on this platform",
    ))
}

/// Preserves mode, ownership, timestamps, xattrs and POSIX ACL xattrs best-effort.
pub fn preserve_metadata(
    source: &Path,
    destination: &Path,
    metadata: &Metadata,
) -> io::Result<Vec<String>> {
    let mut warnings = Vec::new();
    if metadata.kind == EntryKind::Symlink {
        if let (Some(owner), Some(group)) = (metadata.owner, metadata.group)
            && let Err(error) = fs::chownat(
                CWD,
                destination,
                Some(Uid::from_raw(owner)),
                Some(Gid::from_raw(group)),
                AtFlags::SYMLINK_NOFOLLOW,
            )
        {
            warnings.push(format!("ownership: {error}"));
        }
        preserve_xattrs(source, destination, true, None, &mut warnings);
        if let (Some(accessed), Some(modified)) = (metadata.accessed, metadata.modified) {
            let times = fs::Timestamps {
                last_access: fs::Timespec {
                    tv_sec: accessed.seconds,
                    tv_nsec: i64::from(accessed.nanoseconds),
                },
                last_modification: fs::Timespec {
                    tv_sec: modified.seconds,
                    tv_nsec: i64::from(modified.nanoseconds),
                },
            };
            if let Err(error) = fs::utimensat(CWD, destination, &times, AtFlags::SYMLINK_NOFOLLOW) {
                warnings.push(format!("timestamps: {error}"));
            }
        }
    } else {
        let (current_owner, current_group) = current_process_owner();
        if let (Some(owner), Some(group)) = (metadata.owner, metadata.group)
            && (current_owner != owner || current_group != group)
            && let Err(error) = fs::chownat(
                CWD,
                destination,
                Some(Uid::from_raw(owner)),
                Some(Gid::from_raw(group)),
                AtFlags::empty(),
            )
        {
            warnings.push(format!("ownership: {error}"));
        }
        // Before the mode, which can take away the right to write attributes.
        preserve_xattrs(source, destination, false, None, &mut warnings);
        if let Some(mode) = metadata.mode {
            let requested_mode = without_foreign_set_id(destination, mode & 0o7777, metadata);
            let creation_mode = current_process_umask().map(|mask| {
                let base = if metadata.kind == EntryKind::Directory {
                    0o777
                } else {
                    0o666
                };
                base & !mask
            });
            if creation_mode != Some(requested_mode)
                && let Err(error) = fs::chmodat(
                    CWD,
                    destination,
                    Mode::from_bits_truncate(requested_mode),
                    AtFlags::empty(),
                )
            {
                warnings.push(format!("mode: {error}"));
            }
        }
        if let (Some(accessed), Some(modified)) = (metadata.accessed, metadata.modified) {
            let times = fs::Timestamps {
                last_access: fs::Timespec {
                    tv_sec: accessed.seconds,
                    tv_nsec: i64::from(accessed.nanoseconds),
                },
                last_modification: fs::Timespec {
                    tv_sec: modified.seconds,
                    tv_nsec: i64::from(modified.nanoseconds),
                },
            };
            if let Err(error) = fs::utimensat(CWD, destination, &times, AtFlags::empty()) {
                warnings.push(format!("timestamps: {error}"));
            }
        }
    }
    Ok(warnings)
}

/// `mode` without the set-user-ID or set-group-ID bit where `destination` did not
/// get the source's user or group: the program would run as somebody else.
fn without_foreign_set_id(destination: &Path, mode: u32, metadata: &Metadata) -> u32 {
    if mode & 0o6000 == 0 {
        return mode;
    }
    let actual = std::fs::symlink_metadata(destination).ok();
    let same_owner = actual
        .as_ref()
        .is_some_and(|actual| metadata.owner == Some(actual.uid()));
    let same_group = actual
        .as_ref()
        .is_some_and(|actual| metadata.group == Some(actual.gid()));
    mode & !(if same_owner { 0 } else { 0o4000 } | if same_group { 0 } else { 0o2000 })
}

/// Flushes file contents and metadata to stable storage.
pub fn sync_file(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Flushes the whole filesystem holding `path`, for a file on `device` that the
/// caller may not open and therefore cannot flush alone.
pub fn sync_filesystem_of(path: &Path, device: Option<u64>) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    for ancestor in path.ancestors().skip(1) {
        use std::os::unix::fs::MetadataExt as _;
        if let Ok(folder) = File::open(ancestor)
            && Some(folder.metadata()?.dev()) == device
        {
            return fs::syncfs(&folder).map_err(io::Error::from);
        }
    }
    let _ = (path, device);
    fs::sync();
    Ok(())
}

/// Reports bytes available to an unprivileged caller.
pub fn available_space(path: &Path) -> io::Result<Option<u64>> {
    let stat = fs::statvfs(path).map_err(io::Error::from)?;
    Ok(Some(stat.f_bavail.saturating_mul(stat.f_frsize)))
}

/// Selects and securely prepares the correct XDG trash on the source filesystem.
pub fn prepare_trash(source: &Path) -> io::Result<NativeTrashLocation> {
    let source = if source.is_absolute() {
        source.to_path_buf()
    } else {
        std::env::current_dir()?.join(source)
    };
    // Links in the path to the item may lead to another disk, whose trash is the
    // one that can take the item with a rename.
    let source = resolve_parent(&source)?;
    let source_device = std::fs::symlink_metadata(&source)?.dev();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory is unavailable"))?;
    let home_device = std::fs::metadata(existing_ancestor(&data_home)?)?.dev();
    let trash_root = if home_device == source_device {
        data_home.join("Trash")
    } else {
        let mount_root = mount_root(&source, source_device)?;
        let shared = mount_root.join(".Trash");
        let uid = rustix::process::geteuid().as_raw();
        if shared_trash_is_safe(&shared) {
            shared.join(uid.to_string())
        } else {
            mount_root.join(format!(".Trash-{uid}"))
        }
    };
    let files = trash_root.join("files");
    let info = trash_root.join("info");
    create_private_dir_all(&trash_root)?;
    create_private_dir_all(&files)?;
    create_private_dir_all(&info)?;
    Ok(NativeTrashLocation {
        files,
        info,
        deletion_date: local_deletion_date(),
    })
}

/// Chooses one worker for rotational media and up to eight for solid-state storage.
#[must_use]
pub fn recommended_copy_concurrency(path: &Path) -> usize {
    let fallback = std::thread::available_parallelism().map_or(1, |count| count.get().min(8));
    #[cfg(target_os = "linux")]
    {
        let Ok(stat) = fs::stat(path) else {
            return fallback;
        };
        let major = fs::major(stat.st_dev);
        let minor = fs::minor(stat.st_dev);
        let device = PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
        if let Ok(device) = std::fs::canonicalize(device) {
            let direct = device.join("queue/rotational");
            let parent = device
                .parent()
                .map(|parent| parent.join("queue/rotational"));
            let rotational = std::fs::read_to_string(&direct)
                .or_else(|_| {
                    parent.map_or_else(
                        || Err(io::Error::from(io::ErrorKind::NotFound)),
                        std::fs::read_to_string,
                    )
                })
                .ok();
            if rotational
                .as_deref()
                .is_some_and(|value| value.trim() == "1")
            {
                return 1;
            }
        }
    }
    fallback
}

/// Renames a native path atomically when the filesystem permits it.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// Refuses to replace an existing destination, including dangling links. This is
/// atomic wherever the filesystem offers it.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::io::Errno;
    match rustix::fs::renameat_with(
        rustix::fs::CWD,
        from,
        rustix::fs::CWD,
        to,
        rustix::fs::RenameFlags::NOREPLACE,
    ) {
        // NFS and many FUSE filesystems, such as ntfs-3g, reject the flag itself.
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => rename_if_absent(from, to),
        result => result.map_err(io::Error::from),
    }
}

/// [`rename_noreplace`] for filesystems without that rename flag. A hard link
/// refuses an existing name on its own; folders, and files where links are
/// unavailable, are checked right before an ordinary rename.
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn rename_if_absent(from: &Path, to: &Path) -> io::Result<()> {
    if !std::fs::symlink_metadata(from)?.is_dir() {
        match fs::linkat(CWD, from, CWD, to, AtFlags::empty()) {
            Ok(()) => {
                return std::fs::remove_file(from).inspect_err(|_| {
                    let _ = std::fs::remove_file(to);
                });
            }
            Err(error @ (rustix::io::Errno::EXIST | rustix::io::Errno::XDEV)) => {
                return Err(error.into());
            }
            Err(_) => {}
        }
    }
    match std::fs::symlink_metadata(to) {
        Ok(_) => Err(rustix::io::Errno::EXIST.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => std::fs::rename(from, to),
        Err(error) => Err(error),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
pub fn rename_noreplace(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace rename is unavailable",
    ))
}

/// Removes one native filesystem object without following symlinks.
pub fn remove(path: &Path, kind: EntryKind) -> io::Result<()> {
    if kind.is_directory() {
        std::fs::remove_dir(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Reports syscall-level support while marking filesystem-specific features as such.
#[must_use]
pub const fn capabilities() -> Capabilities {
    Capabilities {
        stable_identity: CapabilitySupport::Supported,
        atomic_rename: CapabilitySupport::FilesystemDependent,
        hard_links: CapabilitySupport::FilesystemDependent,
        reflink: CapabilitySupport::FilesystemDependent,
        copy_file_range: CapabilitySupport::FilesystemDependent,
        sparse_files: CapabilitySupport::FilesystemDependent,
        extended_attributes: CapabilitySupport::FilesystemDependent,
        file_watching: CapabilitySupport::Supported,
    }
}

/// Reads this process's resident set size on Linux.
#[must_use]
pub fn process_rss_kib() -> Option<u64> {
    process_rss_kib_impl()
}

#[cfg(target_os = "linux")]
fn process_rss_kib_impl() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_ascii_whitespace().nth(1)?.parse().ok()
}

#[cfg(not(target_os = "linux"))]
const fn process_rss_kib_impl() -> Option<u64> {
    None
}

fn entry_kind(file_type: FileType) -> EntryKind {
    if file_type.is_file() {
        EntryKind::File
    } else if file_type.is_dir() {
        EntryKind::Directory
    } else if file_type.is_symlink() {
        EntryKind::Symlink
    } else if file_type.is_fifo() {
        EntryKind::Fifo
    } else if file_type.is_socket() {
        EntryKind::Socket
    } else if file_type.is_char_device() {
        EntryKind::CharacterDevice
    } else if file_type.is_block_device() {
        EntryKind::BlockDevice
    } else {
        EntryKind::Unknown
    }
}

fn preserve_xattrs(
    source: &Path,
    destination: &Path,
    symlink: bool,
    destination_file: Option<&File>,
    warnings: &mut Vec<String>,
) {
    let names_length = match xattr_list_length(source, symlink) {
        Ok(length) => length,
        // The source cannot hold any, so none are lost.
        Err(rustix::io::Errno::OPNOTSUPP | rustix::io::Errno::NOSYS) => return,
        Err(error) => {
            warnings.push(format!("list xattrs: {error}"));
            return;
        }
    };
    if names_length == 0 {
        return;
    }
    let mut names_buffer = vec![0_u8; names_length];
    let listed = if symlink {
        fs::llistxattr(source, &mut names_buffer)
    } else {
        fs::listxattr(source, &mut names_buffer)
    };
    let Ok(listed) = listed else {
        warnings.push("list xattrs changed while copying".to_owned());
        return;
    };
    names_buffer.truncate(listed);
    for bytes in names_buffer
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let name = OsStr::from_bytes(bytes);
        // Security labels belong to the place a file is in, and most programs may
        // not set them. Only a person's own attributes and access lists are a loss.
        let owned = bytes.starts_with(b"user.") || bytes.starts_with(b"system.posix_acl_");
        let mut lost = |step: &str, error: rustix::io::Errno| {
            if owned {
                warnings.push(format!("{step} xattr {}: {error}", name.to_string_lossy()));
            }
        };
        let value_length = match xattr_value_length(source, name, symlink) {
            Ok(length) => length,
            Err(error) => {
                lost("size", error);
                continue;
            }
        };
        let mut value_buffer = vec![0_u8; value_length];
        let value = if symlink {
            fs::lgetxattr(source, name, &mut value_buffer)
        } else {
            fs::getxattr(source, name, &mut value_buffer)
        };
        let value_length = match value {
            Ok(length) => length,
            Err(error) => {
                lost("read", error);
                continue;
            }
        };
        value_buffer.truncate(value_length);
        let result = if symlink {
            fs::lsetxattr(destination, name, &value_buffer, XattrFlags::empty())
        } else if let Some(destination_file) = destination_file {
            fs::fsetxattr(destination_file, name, &value_buffer, XattrFlags::empty())
        } else {
            fs::setxattr(destination, name, &value_buffer, XattrFlags::empty())
        };
        if let Err(error) = result {
            lost("write", error);
        }
    }
}

fn xattr_list_length(path: &Path, symlink: bool) -> rustix::io::Result<usize> {
    let mut empty: [u8; 0] = [];
    if symlink {
        fs::llistxattr(path, &mut empty)
    } else {
        fs::listxattr(path, &mut empty)
    }
}

fn xattr_value_length(path: &Path, name: &OsStr, symlink: bool) -> rustix::io::Result<usize> {
    let mut empty: [u8; 0] = [];
    if symlink {
        fs::lgetxattr(path, name, &mut empty)
    } else {
        fs::getxattr(path, name, &mut empty)
    }
}

fn current_process_owner() -> (u32, u32) {
    use std::sync::OnceLock;

    static OWNER: OnceLock<(u32, u32)> = OnceLock::new();
    *OWNER.get_or_init(|| {
        (
            rustix::process::geteuid().as_raw(),
            rustix::process::getegid().as_raw(),
        )
    })
}

/// Permissions a newly created file or folder receives under the process umask.
#[must_use]
pub fn default_creation_mode(directory: bool) -> Option<u32> {
    current_process_umask().map(|mask| if directory { 0o777 } else { 0o666 } & !mask)
}

fn current_process_umask() -> Option<u32> {
    use std::sync::OnceLock;

    static UMASK: OnceLock<Option<u32>> = OnceLock::new();
    *UMASK.get_or_init(|| {
        #[cfg(target_os = "linux")]
        {
            let status = std::fs::read_to_string("/proc/self/status").ok()?;
            let value = status
                .lines()
                .find_map(|line| line.strip_prefix("Umask:"))?
                .trim();
            u32::from_str_radix(value, 8).ok()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    })
}

fn existing_ancestor(path: &Path) -> io::Result<PathBuf> {
    let mut current = path;
    loop {
        if current.exists() {
            return Ok(current.to_path_buf());
        }
        current = current
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no existing path ancestor"))?;
    }
}

/// `path` with all links on the way to it resolved, but not the item itself.
fn resolve_parent(path: &Path) -> io::Result<PathBuf> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok(std::fs::canonicalize(parent)?.join(name)),
        _ => Ok(path.to_path_buf()),
    }
}

fn mount_root(source: &Path, device: u64) -> io::Result<PathBuf> {
    let mut current = source
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "source has no parent"))?;
    loop {
        let Some(parent) = current.parent() else {
            return Ok(current.to_path_buf());
        };
        if std::fs::metadata(parent)?.dev() != device {
            return Ok(current.to_path_buf());
        }
        if parent == current {
            return Ok(current.to_path_buf());
        }
        current = parent;
    }
}

fn shared_trash_is_safe(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    metadata.is_dir() && metadata.mode() & 0o1002 == 0o1002
}

fn create_private_dir_all(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            if metadata.uid() != rustix::process::geteuid().as_raw() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "trash directory is owned by another user",
                ));
            }
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "trash path is not a directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700).create(path)?;
        }
        Err(error) => return Err(error),
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

fn local_deletion_date() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let raw = libc::time_t::try_from(seconds).unwrap_or(libc::time_t::MAX);
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: `local` points to writable storage for one `tm`, and `raw` lives for the call.
    let result = unsafe { libc::localtime_r(&raw, local.as_mut_ptr()) };
    if result.is_null() {
        return "1970-01-01T00:00:00".to_owned();
    }
    // SAFETY: a non-null `localtime_r` result initialized the supplied `tm`.
    let local = unsafe { local.assume_init() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        local.tm_year + 1900,
        local.tm_mon + 1,
        local.tm_mday,
        local.tm_hour,
        local.tm_min,
        local.tm_sec
    )
}

/// Resolves aliases for transfer ancestry checks.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::ffi::OsStringExt;

    use tempfile::tempdir;

    use super::{open_rewrite, read_directory};

    #[test]
    fn rewriting_a_created_file_discards_its_contents() {
        use std::io::Write;
        let fixture = tempdir().expect("fixture");
        let path = fixture.path().join("temporary");
        fs::write(&path, b"stale contents").expect("created file");
        let mut file = open_rewrite(&path).expect("rewrite");
        file.write_all(b"new").expect("write");
        drop(file);
        assert_eq!(fs::read(&path).expect("read back"), b"new");
    }

    /// Whether `set` could store a tag on `path`; some test folders cannot.
    fn tagged(path: &std::path::Path) -> bool {
        rustix::fs::setxattr(
            path,
            "user.commander.test",
            b"tag",
            rustix::fs::XattrFlags::empty(),
        )
        .is_ok()
    }

    fn tag(path: &std::path::Path) -> Vec<u8> {
        let mut value = [0_u8; 16];
        let length = rustix::fs::getxattr(path, "user.commander.test", &mut value).unwrap_or(0);
        value[..length].to_vec()
    }

    #[test]
    fn read_only_items_keep_their_attributes() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempdir().unwrap();
        let source = fixture.path().join("source");
        let folder = fixture.path().join("folder");
        fs::write(&source, b"payload").unwrap();
        fs::create_dir(&folder).unwrap();
        if !tagged(&source) || !tagged(&folder) {
            return;
        }
        fs::set_permissions(&source, fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let copy = fixture.path().join("copy");
        let folder_copy = fixture.path().join("folder-copy");
        fs::write(&copy, b"payload").unwrap();
        fs::create_dir(&folder_copy).unwrap();
        for (from, to, mode) in [(&source, &copy, 0o444), (&folder, &folder_copy, 0o555)] {
            let metadata = super::metadata(from, false).unwrap();
            let warnings = super::preserve_metadata(from, to, &metadata).unwrap();
            assert!(warnings.is_empty(), "{warnings:?}");
            assert_eq!(tag(to), b"tag");
            assert_eq!(
                fs::metadata(to).unwrap().permissions().mode() & 0o7777,
                mode
            );
        }
    }

    #[test]
    fn programs_of_other_users_lose_their_set_id_bits() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            return;
        }
        let fixture = tempdir().unwrap();
        let source = fixture.path().join("source");
        let copy = fixture.path().join("copy");
        fs::write(&source, b"program").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o6755)).unwrap();
        let mode_of_copy = |owner: Option<u32>, group: Option<u32>| {
            let mut metadata = super::metadata(&source, false).unwrap();
            metadata.owner = owner.or(metadata.owner);
            metadata.group = group.or(metadata.group);
            fs::write(&copy, b"program").unwrap();
            super::preserve_metadata(&source, &copy, &metadata).unwrap();
            let mode = fs::metadata(&copy).unwrap().permissions().mode() & 0o7777;
            fs::remove_file(&copy).unwrap();
            mode
        };
        assert_eq!(mode_of_copy(None, None), 0o6755);
        assert_eq!(mode_of_copy(Some(0), None), 0o2755);
        assert_eq!(mode_of_copy(None, Some(0)), 0o4755);
        assert_eq!(mode_of_copy(Some(0), Some(0)), 0o755);
    }

    #[test]
    fn renaming_without_the_kernel_flag_never_replaces_anything() {
        use std::os::unix::fs::{MetadataExt, symlink};
        let fixture = tempdir().unwrap();
        let path = |name: &str| fixture.path().join(name);
        fs::write(path("file"), b"new").unwrap();
        fs::create_dir(path("folder")).unwrap();
        fs::write(path("folder/child"), b"child").unwrap();
        symlink("missing", path("link")).unwrap();
        fs::write(path("taken"), b"old").unwrap();
        fs::create_dir(path("taken-folder")).unwrap();
        symlink("nowhere", path("dangling")).unwrap();
        for source in ["file", "folder", "link"] {
            for target in ["taken", "taken-folder", "dangling"] {
                let error = super::rename_if_absent(&path(source), &path(target)).unwrap_err();
                assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
            }
            let inode = fs::symlink_metadata(path(source)).unwrap().ino();
            let moved = path(&format!("moved-{source}"));
            super::rename_if_absent(&path(source), &moved).unwrap();
            assert!(fs::symlink_metadata(path(source)).is_err());
            assert_eq!(fs::symlink_metadata(&moved).unwrap().ino(), inode);
        }
        assert_eq!(fs::read(path("taken")).unwrap(), b"old");
        assert_eq!(fs::read(path("moved-file")).unwrap(), b"new");
        assert_eq!(fs::read(path("moved-folder/child")).unwrap(), b"child");
        assert_eq!(
            fs::read_link(path("dangling")).unwrap(),
            std::path::Path::new("nowhere")
        );
        let missing = super::rename_if_absent(&path("absent"), &path("other")).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn trash_of_an_item_behind_a_link_is_chosen_by_its_real_place() {
        let fixture = tempdir().unwrap();
        let real = fixture.path().join("real");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, fixture.path().join("alias")).unwrap();
        let device = |path: &std::path::Path| {
            use std::os::unix::fs::MetadataExt;
            fs::symlink_metadata(path).unwrap().dev()
        };
        let resolved = super::resolve_parent(&fixture.path().join("alias/item")).unwrap();
        assert_eq!(resolved, fs::canonicalize(&real).unwrap().join("item"));
        let top = super::mount_root(&resolved, device(&real)).unwrap();
        assert!(resolved.starts_with(&top));
        assert_eq!(device(&top), device(&real));
    }

    #[test]
    fn placeholder_inodes_identify_nothing() {
        assert!(super::entry_identity(7, 0).is_none());
        assert!(super::entry_identity(7, 0xffff_ffff).is_none());
        let identity = super::entry_identity(7, 42).expect("a real inode");
        assert_eq!((identity.device, identity.inode), (7, 42));
    }

    #[test]
    fn directory_stream_preserves_invalid_utf8_names() {
        let fixture = tempdir().expect("fixture");
        let native_name = OsString::from_vec(b"invalid-\xff-name".to_vec());
        fs::write(fixture.path().join(&native_name), b"payload").expect("native filename");

        let entries: Vec<_> = read_directory(fixture.path())
            .expect("directory")
            .collect::<std::io::Result<_>>()
            .expect("entries");

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name(), native_name);
    }
    #[test]
    fn chmod_rejects_links_and_can_repair_unreadable_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let fixture = tempdir().unwrap();
        let target = fixture.path().join("target");
        let link = fixture.path().join("link");
        fs::write(&target, b"payload").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o000)).unwrap();
        symlink(&target, &link).unwrap();
        assert!(super::set_mode(&link, 0o777).is_err());
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0
        );
        super::set_mode(&target, 0o600).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"payload");
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
