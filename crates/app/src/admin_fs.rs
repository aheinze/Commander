//! Work on files the user has no permission for.
//!
//! Commander itself never runs with administrator rights and ships no helper
//! that does. When the system refuses a step, the user can approve repeating
//! that one action as administrator. Only the refused steps then go to GVfs's
//! `admin://` service, which authorizes them through the system's own prompt.
//!
//! [`ProtectedFs`] decides which steps those are, and [`AdminFs`] performs them.
//! Paths stay ordinary paths everywhere; `admin://` never leaves this module.

use dualpane_core::tr;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded};
use dualpane_core::{
    CancelToken, Capabilities, Entry, EntryKind, FileIdentity, Metadata, SizeHint, Timestamp, VPath,
};
use dualpane_vfs::{ReadSeek, Result, TrashLocation, Vfs, VfsError, WriteSeek};
use relm4::gtk::gio::{self, prelude::*};
use relm4::gtk::glib::{self, variant::ToVariant};

use crate::gvfs_fs::{RangedReader, Watched, under_gvfs, vfs_error};

const ROOT: &str = "admin:///";
/// The PolicyKit action GVfs checks before every step.
const ACTION: &str = "org.gtk.vfs.file-operations";
const NOFOLLOW: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
const DETAILS: &str = "standard::name,standard::type,standard::size,standard::allocated-size,\
    unix::device,unix::inode,unix::mode,unix::nlink,unix::uid,unix::gid,\
    time::modified,time::modified-usec,time::modified-nsec,\
    time::access,time::access-usec,time::access-nsec,\
    time::created,time::created-usec,time::created-nsec";
/// How long an answer about the current authorization is reused.
const AUTHORIZATION_AGE: Duration = Duration::from_secs(2);

/// What happens to the owner, group and system attributes of written files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Attributes {
    /// They belong to whoever owns the folder they are created in, like files
    /// an administrator copies, and never gain set-user-ID rights.
    Folder,
    /// They keep the attributes of the original, like files that are moved.
    Original,
}

/// Grants access to files the user has no permission for.
pub trait Administrator: Send + Sync {
    /// Whether asking for administrator access can succeed at all.
    fn available(&self) -> bool;
    /// Asks the user to authorize, and waits for the answer.
    fn unlock(&self, cancel: &CancelToken) -> std::result::Result<(), String>;
    /// Whether steps would run now without asking the user.
    fn unlocked(&self) -> bool;
    fn files(&self, attributes: Attributes) -> Arc<dyn Vfs>;
}

#[cfg(test)]
static TEST_ADMINISTRATOR: Mutex<Option<Arc<dyn Administrator>>> = Mutex::new(None);

#[cfg(test)]
pub fn set_test_administrator(administrator: Option<Arc<dyn Administrator>>) {
    *TEST_ADMINISTRATOR
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = administrator;
}

pub fn administrator() -> Arc<dyn Administrator> {
    #[cfg(test)]
    if let Some(administrator) = TEST_ADMINISTRATOR
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
    {
        return administrator;
    }
    Arc::new(GvfsAdministrator)
}

/// Whether the system refused a step for lack of permission.
pub fn refused(error: &VfsError) -> bool {
    error.io_kind() == Some(io::ErrorKind::PermissionDenied)
}

/// Whether an administrator of this computer could help with `path`. Servers
/// decide about their own files.
pub fn helps_with(path: &VPath) -> bool {
    !under_gvfs(path) && administrator().available()
}

/// Folders the user opened as administrator, to look at only.
static OPENED: Mutex<Vec<VPath>> = Mutex::new(Vec::new());

/// Lets [`ProtectedFs::browsing`] read `folder` and everything below it.
pub fn open_folder(folder: VPath) {
    let mut opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
    if !opened.contains(&folder) {
        opened.push(folder);
    }
}

fn opened_as_administrator(path: &VPath) -> bool {
    OPENED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|folder| path.as_path().starts_with(folder.as_path()))
}

enum Scope {
    /// Changes nothing, and remembers whether the system refused a step.
    Probe,
    /// Reads folders opened as administrator, without ever prompting.
    Browse,
    /// Repeats every refused step as administrator.
    Elevated(Arc<dyn Vfs>),
}

/// Files as the user sees them, with administrator access where it was granted.
pub struct ProtectedFs {
    inner: Arc<dyn Vfs>,
    scope: Scope,
    denied: AtomicBool,
}

impl ProtectedFs {
    /// Tells whether an action failed for lack of permission.
    pub fn probing(inner: Arc<dyn Vfs>) -> Self {
        Self::new(inner, Scope::Probe)
    }

    /// The everyday view, including folders opened as administrator.
    pub fn browsing(inner: Arc<dyn Vfs>) -> Self {
        Self::new(inner, Scope::Browse)
    }

    /// The view for one action the user approved.
    pub fn elevated(inner: Arc<dyn Vfs>, attributes: Attributes) -> Self {
        Self::new(inner, Scope::Elevated(administrator().files(attributes)))
    }

    fn new(inner: Arc<dyn Vfs>, scope: Scope) -> Self {
        Self {
            inner,
            scope,
            denied: AtomicBool::new(false),
        }
    }

    /// Whether the system refused a step that an administrator could repeat.
    pub fn denied(&self) -> bool {
        self.denied.load(Ordering::Acquire)
    }

    fn is_elevated(&self) -> bool {
        matches!(self.scope, Scope::Elevated(_))
    }

    /// Runs a step with the user's own rights first.
    fn step<T>(
        &self,
        paths: &[&VPath],
        reads: bool,
        mut run: impl FnMut(&dyn Vfs) -> Result<T>,
    ) -> Result<T> {
        let error = match run(self.inner.as_ref()) {
            Err(error) if refused(&error) => error,
            result => return result,
        };
        if paths.iter().any(|path| under_gvfs(path)) {
            return Err(error);
        }
        match &self.scope {
            Scope::Elevated(admin) => run(admin.as_ref()),
            Scope::Browse if reads && paths.iter().all(|path| opened_as_administrator(path)) => {
                let administrator = administrator();
                if administrator.unlocked() {
                    run(administrator.files(Attributes::Folder).as_ref())
                } else {
                    Err(error)
                }
            }
            Scope::Probe | Scope::Browse => {
                self.denied.store(true, Ordering::Release);
                Err(error)
            }
        }
    }
}

impl Vfs for ProtectedFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> Result<Box<dyn Iterator<Item = Result<Entry>> + Send>> {
        self.step(&[path], true, |vfs| vfs.read_dir(path, cancel))
    }

    fn stat(&self, path: &VPath, follow: bool) -> Result<Metadata> {
        self.step(&[path], true, |vfs| vfs.stat(path, follow))
    }

    fn read_dir_metadata(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<(OsString, Metadata)>>> {
        self.step(&[path], true, |vfs| vfs.read_dir_metadata(path, cancel))
    }

    fn open_read(&self, path: &VPath) -> Result<Box<dyn ReadSeek>> {
        self.step(&[path], true, |vfs| vfs.open_read(path))
    }

    fn local_file(&self, path: &VPath) -> Option<PathBuf> {
        // Programs that open the path themselves have only the user's rights.
        if self.is_elevated() || opened_as_administrator(path) {
            return None;
        }
        self.inner.local_file(path)
    }

    fn create_write(&self, path: &VPath, hint: SizeHint) -> Result<Box<dyn WriteSeek>> {
        self.step(&[path], false, |vfs| vfs.create_write(path, hint))
    }

    fn create_reflink(&self, source: &VPath, destination: &VPath, hint: SizeHint) -> Result<bool> {
        let error = match self.inner.create_reflink(source, destination, hint) {
            Err(error) if refused(&error) => error,
            result => return result,
        };
        let Scope::Elevated(admin) = &self.scope else {
            if !under_gvfs(source) && !under_gvfs(destination) {
                self.denied.store(true, Ordering::Release);
            }
            return Err(error);
        };
        // Perhaps only the source is protected. A copy the user may create
        // stays the user's own.
        match self.inner.create_write(destination, hint) {
            Ok(created) => {
                drop(created);
                Ok(false)
            }
            Err(error) if refused(&error) && !under_gvfs(destination) => {
                admin.create_reflink(source, destination, hint)
            }
            Err(error) => Err(error),
        }
    }

    fn open_write(&self, path: &VPath) -> Result<Box<dyn WriteSeek>> {
        self.step(&[path], false, |vfs| vfs.open_write(path))
    }

    fn rewrite(&self, path: &VPath) -> Result<Box<dyn WriteSeek>> {
        self.step(&[path], false, |vfs| vfs.rewrite(path))
    }

    fn create_dir(&self, path: &VPath) -> Result<()> {
        self.step(&[path], false, |vfs| vfs.create_dir(path))
    }

    fn read_link(&self, path: &VPath) -> Result<PathBuf> {
        self.step(&[path], true, |vfs| vfs.read_link(path))
    }

    fn create_symlink(&self, target: &VPath, link: &VPath) -> Result<()> {
        self.step(&[link], false, |vfs| vfs.create_symlink(target, link))
    }

    fn hard_link(&self, source: &VPath, link: &VPath) -> Result<()> {
        self.step(&[source, link], false, |vfs| vfs.hard_link(source, link))
    }

    fn reflink(&self, source: &VPath, destination: &VPath) -> Result<bool> {
        self.step(&[source, destination], false, |vfs| {
            vfs.reflink(source, destination)
        })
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
        match self
            .inner
            .copy_file_range(source, destination, offset, length, cancel, progress)
        {
            // Both sides are readable and writable as streams, one of them
            // through GVfs; the engine copies them like that instead.
            Err(error) if self.is_elevated() && refused(&error) => Err(VfsError::Unsupported {
                operation: "copy file range as administrator",
                path: destination.clone(),
            }),
            result => result,
        }
    }

    fn sparse_ranges(&self, path: &VPath, length: u64) -> Result<Option<Vec<(u64, u64)>>> {
        self.step(&[path], true, |vfs| vfs.sparse_ranges(path, length))
    }

    fn set_len(&self, path: &VPath, length: u64) -> Result<()> {
        self.step(&[path], false, |vfs| vfs.set_len(path, length))
    }

    fn set_mode(&self, path: &VPath, mode: u32) -> Result<()> {
        self.step(&[path], false, |vfs| vfs.set_mode(path, mode))
    }

    fn set_owner(&self, path: &VPath, owner: u32, group: u32) -> Result<()> {
        self.step(&[path], false, |vfs| vfs.set_owner(path, owner, group))
    }

    fn keeps_undo_copies(&self) -> bool {
        // Hidden originals and trashed copies in protected folders would need
        // an administrator again to ever disappear.
        !self.is_elevated() && self.inner.keeps_undo_copies()
    }

    fn allocate_range(&self, path: &VPath, offset: u64, length: u64) -> Result<()> {
        self.step(&[path], false, |vfs| {
            vfs.allocate_range(path, offset, length)
        })
    }

    fn preserve_metadata(
        &self,
        source: &VPath,
        destination: &VPath,
        metadata: &Metadata,
    ) -> Result<Vec<String>> {
        // The native call reports refusals as warnings rather than errors, so
        // ask up front whose file it is.
        if let Scope::Elevated(admin) = &self.scope
            && !under_gvfs(destination)
            && self.stat(destination, false)?.owner != Some(dualpane_platform::current_user())
        {
            return admin.preserve_metadata(source, destination, metadata);
        }
        self.inner.preserve_metadata(source, destination, metadata)
    }

    fn sync_file(&self, path: &VPath) -> Result<()> {
        self.step(&[path], false, |vfs| vfs.sync_file(path))
    }

    fn available_space(&self, path: &VPath) -> Result<Option<u64>> {
        self.step(&[path], true, |vfs| vfs.available_space(path))
    }

    fn prepare_trash(&self, source: &VPath) -> Result<TrashLocation> {
        self.step(&[source], false, |vfs| vfs.prepare_trash(source))
    }

    fn recommended_copy_concurrency(&self, path: &VPath) -> usize {
        let recommended = self.inner.recommended_copy_concurrency(path);
        if self.is_elevated() {
            recommended.min(4)
        } else {
            recommended
        }
    }

    fn canonicalize(&self, path: &VPath) -> Result<VPath> {
        self.step(&[path], true, |vfs| vfs.canonicalize(path))
    }

    fn rename(&self, from: &VPath, to: &VPath) -> Result<()> {
        self.step(&[from, to], false, |vfs| vfs.rename(from, to))
    }

    fn rename_noreplace(&self, from: &VPath, to: &VPath) -> Result<()> {
        self.step(&[from, to], false, |vfs| vfs.rename_noreplace(from, to))
    }

    fn remove(&self, path: &VPath, kind: EntryKind) -> Result<()> {
        self.step(&[path], false, |vfs| vfs.remove(path, kind))
    }

    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
}

/// The service's root folder, which stays open for the life of the program.
///
/// All `admin://` files share one description that GVfs counts. When the last
/// file went away on one thread while another thread opened one, GVfs 1.60
/// handed out the freed description and crashed the program. Holding one file
/// keeps that count above zero.
fn root() -> &'static gio::File {
    static HELD: OnceLock<gio::File> = OnceLock::new();
    HELD.get_or_init(|| gio::File::for_uri(ROOT))
}

/// Administrator access through GVfs and PolicyKit.
struct GvfsAdministrator;

impl Administrator for GvfsAdministrator {
    fn available(&self) -> bool {
        // GVfs runs outside a Flatpak sandbox, where the same path names a
        // different file for system folders.
        !Path::new("/.flatpak-info").exists()
            && dualpane_platform::current_user() != 0
            && gio::Vfs::default()
                .supported_uri_schemes()
                .iter()
                .any(|scheme| scheme == "admin")
    }

    fn unlock(&self, cancel: &CancelToken) -> std::result::Result<(), String> {
        let watched = Watched::new(cancel).map_err(|error| error.to_string())?;
        let root = root();
        let explain = |error: glib::Error| {
            if error.matches(gio::IOErrorEnum::Cancelled) {
                tr("Administrator access was cancelled").to_owned()
            } else if error.matches(gio::IOErrorEnum::PermissionDenied) {
                tr("Administrator access was not granted").to_owned()
            } else {
                tr!(
                    "Administrator access is unavailable: {error}",
                    error = error.message()
                )
            }
        };
        // The service answers through a main loop, and this runs on a worker.
        let context = glib::MainContext::new();
        let mounted = context
            .with_thread_default(|| {
                let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
                root.mount_enclosing_volume(
                    gio::MountMountFlags::NONE,
                    gio::MountOperation::NONE,
                    Some(&watched.cancellable),
                    {
                        let answer = answer.clone();
                        move |result| *answer.borrow_mut() = Some(result)
                    },
                );
                loop {
                    if let Some(result) = answer.borrow_mut().take() {
                        break result;
                    }
                    context.iteration(true);
                }
            })
            .map_err(|error| error.to_string())?;
        match mounted {
            Err(error) if !error.matches(gio::IOErrorEnum::AlreadyMounted) => {
                return Err(explain(error));
            }
            _ => {}
        }
        // Mounting only starts the service. This first harmless step makes it
        // ask for the authorization that the action itself needs.
        root.query_info("standard::type", NOFOLLOW, Some(&watched.cancellable))
            .map(drop)
            .map_err(explain)
    }

    fn unlocked(&self) -> bool {
        static ANSWER: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
        let mut answer = ANSWER.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, unlocked)) = *answer
            && at.elapsed() < AUTHORIZATION_AGE
        {
            return unlocked;
        }
        let unlocked = authorized_without_prompt().unwrap_or_else(|error| {
            tracing::debug!(%error, "could not check administrator access");
            false
        });
        *answer = Some((Instant::now(), unlocked));
        unlocked
    }

    fn files(&self, attributes: Attributes) -> Arc<dyn Vfs> {
        Arc::new(AdminFs::new(attributes))
    }
}

/// Asks PolicyKit whether GVfs would act for this process without a prompt.
fn authorized_without_prompt() -> std::result::Result<bool, String> {
    let started = std::fs::read_to_string("/proc/self/stat")
        .ok()
        // The program name may contain spaces; the start time is the 20th
        // field after it.
        .and_then(|stat| stat.rsplit_once(')').map(|(_, rest)| rest.to_owned()))
        .and_then(|rest| rest.split_whitespace().nth(19)?.parse::<u64>().ok())
        .ok_or("the start time of this process is unknown")?;
    let subject = glib::VariantDict::new(None);
    subject.insert("pid", std::process::id());
    subject.insert("start-time", started);
    subject.insert(
        "uid",
        i32::try_from(dualpane_platform::current_user()).unwrap_or(-1),
    );
    let details = glib::VariantDict::new(None).end();
    let details =
        glib::Variant::parse(Some(glib::VariantTy::new("a{ss}").unwrap()), "{}").unwrap_or(details);
    let parameters = glib::Variant::tuple_from_iter([
        glib::Variant::tuple_from_iter(["unix-process".to_variant(), subject.end()]),
        ACTION.to_variant(),
        details,
        0_u32.to_variant(),
        "".to_variant(),
    ]);
    let reply = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
        .and_then(|bus| {
            bus.call_sync(
                Some("org.freedesktop.PolicyKit1"),
                "/org/freedesktop/PolicyKit1/Authority",
                "org.freedesktop.PolicyKit1.Authority",
                "CheckAuthorization",
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                5_000,
                gio::Cancellable::NONE,
            )
        })
        .map_err(|error| error.message().to_owned())?;
    reply
        .try_child_value(0)
        .and_then(|result| result.try_child_value(0))
        .and_then(|authorized| authorized.get::<bool>())
        .ok_or_else(|| "PolicyKit gave an unexpected answer".to_owned())
}

/// Files as an administrator, through GVfs's `admin://` service. Everything it
/// cannot do reports [`VfsError::Unsupported`], and callers fall back.
struct AdminFs {
    attributes: Attributes,
    /// Set once the user dismissed a later prompt, so that a job with a
    /// thousand files left does not ask a thousand times.
    dismissed: AtomicBool,
}

impl AdminFs {
    fn new(attributes: Attributes) -> Self {
        Self {
            attributes,
            dismissed: AtomicBool::new(false),
        }
    }

    fn file(&self, operation: &'static str, path: &VPath) -> Result<gio::File> {
        if self.dismissed.load(Ordering::Acquire) {
            return Err(failure(
                operation,
                path,
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr("Administrator access was not granted"),
                ),
            ));
        }
        let uri = glib::filename_to_uri(path.as_path(), None).map_err(|error| {
            failure(
                operation,
                path,
                io::Error::new(io::ErrorKind::InvalidInput, error.message().to_owned()),
            )
        })?;
        let path_part = uri.strip_prefix("file://").unwrap_or(&uri);
        root();
        Ok(gio::File::for_uri(&format!("admin://{path_part}")))
    }

    fn error(&self, operation: &'static str, path: &VPath, error: &glib::Error) -> VfsError {
        // The service answers a refused authorization with the bare words
        // "Permission denied". Refusals by the system itself name the step
        // first, as in "Error removing file: Operation not permitted".
        if error.matches(gio::IOErrorEnum::PermissionDenied) && !error.message().contains(':') {
            self.dismissed.store(true, Ordering::Release);
        }
        vfs_error(operation, path, error)
    }

    fn set(&self, path: &VPath, attribute: &str, value: impl ToVariant) -> Result<()> {
        let file = self.file("change attributes", path)?;
        let value = value.to_variant();
        let none = gio::Cancellable::NONE;
        if let Some(value) = value.get::<u32>() {
            file.set_attribute_uint32(attribute, value, NOFOLLOW, none)
        } else if let Some(value) = value.get::<u64>() {
            file.set_attribute_uint64(attribute, value, NOFOLLOW, none)
        } else {
            file.set_attribute_string(attribute, value.str().unwrap_or_default(), NOFOLLOW, none)
        }
        .map_err(|error| self.error("change attributes", path, &error))
    }

    /// Gives a new object to whoever owns the folder it is in.
    fn adopt(&self, path: &VPath) -> Result<()> {
        let Some(parent) = path.parent() else {
            return Ok(());
        };
        let folder = self.stat(&parent, true)?;
        let created = self.stat(path, false)?;
        match (folder.owner, folder.group) {
            (Some(owner), Some(group))
                if (Some(owner), Some(group)) != (created.owner, created.group) =>
            {
                self.set_owner(path, owner, group)
            }
            _ => Ok(()),
        }
    }

    /// Copies extended attributes. `system` includes the ones that affect how
    /// the system treats the file: access lists, security labels, capabilities.
    fn copy_extended(&self, from: &VPath, to: &VPath, system: bool) {
        let namespaces: &[&str] = if system {
            &["xattr", "xattr-sys", "selinux"]
        } else {
            &["xattr"]
        };
        for namespace in namespaces {
            let Ok(info) = self.file("read attributes", from).and_then(|file| {
                file.query_info(&format!("{namespace}::*"), NOFOLLOW, gio::Cancellable::NONE)
                    .map_err(|error| self.error("read attributes", from, &error))
            }) else {
                continue;
            };
            for name in info.list_attributes(Some(namespace)) {
                // Capabilities let a program act as root, like set-user-ID.
                if self.attributes == Attributes::Folder && name.ends_with("security.capability") {
                    continue;
                }
                let Some(value) = info.attribute_string(&name) else {
                    continue;
                };
                if let Err(error) = self.set(to, &name, value.as_str()) {
                    tracing::debug!(%to, %name, %error, "extended attribute not kept");
                }
            }
        }
    }
}

fn failure(operation: &'static str, path: &VPath, source: io::Error) -> VfsError {
    VfsError::Io {
        operation,
        path: path.clone(),
        source,
    }
}

/// The same details, to the same precision, that the native call reports, so
/// that both describe an unchanged file identically.
fn metadata(info: &gio::FileInfo) -> Option<Metadata> {
    let u32_of = |name: &str| {
        info.has_attribute(name)
            .then(|| info.attribute_uint32(name))
    };
    let u64_of = |name: &str| {
        info.has_attribute(name)
            .then(|| info.attribute_uint64(name))
    };
    let time = |name: &str| {
        let seconds = u64_of(&format!("time::{name}"))?;
        let nanoseconds = u32_of(&format!("time::{name}-nsec")).unwrap_or_else(|| {
            u32_of(&format!("time::{name}-usec"))
                .unwrap_or(0)
                .saturating_mul(1_000)
        });
        Some(Timestamp {
            // GIO passes times before 1970 through as wrapped values.
            seconds: seconds.cast_signed(),
            nanoseconds,
        })
    };
    let mode = u32_of("unix::mode")?;
    Some(Metadata {
        kind: match mode & 0o170_000 {
            0o100_000 => EntryKind::File,
            0o040_000 => EntryKind::Directory,
            0o120_000 => EntryKind::Symlink,
            0o010_000 => EntryKind::Fifo,
            0o140_000 => EntryKind::Socket,
            0o020_000 => EntryKind::CharacterDevice,
            0o060_000 => EntryKind::BlockDevice,
            _ => EntryKind::Unknown,
        },
        identity: match (u32_of("unix::device"), u64_of("unix::inode")) {
            (Some(device), Some(inode)) => Some(FileIdentity {
                device: device.into(),
                inode,
            }),
            _ => None,
        },
        size: u64_of("standard::size").unwrap_or(0),
        allocated_size: u64_of("standard::allocated-size").unwrap_or(0),
        modified: time("modified"),
        created: time("created"),
        accessed: time("access"),
        mode: Some(mode),
        owner: u32_of("unix::uid"),
        group: u32_of("unix::gid"),
        hard_links: u32_of("unix::nlink").map(u64::from),
    })
}

impl Vfs for AdminFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> Result<Box<dyn Iterator<Item = Result<Entry>> + Send>> {
        let entries = self.read_dir_metadata(path, cancel)?.unwrap_or_default();
        Ok(Box::new(entries.into_iter().map(|(name, metadata)| {
            Ok(Entry::new(name, metadata.kind, metadata.identity))
        })))
    }

    fn stat(&self, path: &VPath, follow: bool) -> Result<Metadata> {
        let flags = if follow {
            gio::FileQueryInfoFlags::NONE
        } else {
            NOFOLLOW
        };
        let info = self
            .file("read metadata", path)?
            .query_info(DETAILS, flags, gio::Cancellable::NONE)
            .map_err(|error| self.error("read metadata", path, &error))?;
        metadata(&info).ok_or_else(|| VfsError::Unsupported {
            operation: "read metadata as administrator",
            path: path.clone(),
        })
    }

    fn read_dir_metadata(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<(OsString, Metadata)>>> {
        let fail = |error: glib::Error| self.error("read directory", path, &error);
        let children = self
            .file("read directory", path)?
            .enumerate_children(DETAILS, NOFOLLOW, gio::Cancellable::NONE)
            .map_err(fail)?;
        let mut entries = Vec::new();
        while let Some(info) = children.next_file(gio::Cancellable::NONE).map_err(fail)? {
            cancel.check().map_err(|_| VfsError::Cancelled)?;
            if let Some(metadata) = metadata(&info) {
                entries.push((info.name().into_os_string(), metadata));
            }
        }
        Ok(Some(entries))
    }

    fn open_read(&self, path: &VPath) -> Result<Box<dyn ReadSeek>> {
        RangedReader::open(&self.file("open", path)?)
            .map(|reader| Box::new(reader) as Box<dyn ReadSeek>)
            .map_err(|error| self.error("open", path, &error))
    }

    fn create_write(&self, path: &VPath, _hint: SizeHint) -> Result<Box<dyn WriteSeek>> {
        let writer = AdminWriter::open(self, path, gio::FileCreateFlags::NONE, false)?;
        self.adopt(path)?;
        Ok(Box::new(writer))
    }

    /// Creates the empty destination. Nobody else can read it until its
    /// contents are complete and [`Vfs::preserve_metadata`] sets its mode.
    fn create_reflink(
        &self,
        _source: &VPath,
        destination: &VPath,
        _hint: SizeHint,
    ) -> Result<bool> {
        drop(AdminWriter::open(
            self,
            destination,
            gio::FileCreateFlags::PRIVATE,
            false,
        )?);
        Ok(false)
    }

    fn rewrite(&self, path: &VPath) -> Result<Box<dyn WriteSeek>> {
        // A new file takes the place of the old one, so a link that someone
        // put there meanwhile is replaced rather than followed.
        let writer = AdminWriter::open(
            self,
            path,
            gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
            true,
        )?;
        Ok(Box::new(writer))
    }

    fn create_dir(&self, path: &VPath) -> Result<()> {
        self.file("create directory", path)?
            .make_directory(gio::Cancellable::NONE)
            .map_err(|error| self.error("create directory", path, &error))?;
        self.adopt(path)
    }

    fn read_link(&self, path: &VPath) -> Result<PathBuf> {
        self.file("read symbolic link", path)?
            .query_info("standard::symlink-target", NOFOLLOW, gio::Cancellable::NONE)
            .map_err(|error| self.error("read symbolic link", path, &error))?
            .symlink_target()
            .ok_or_else(|| {
                failure(
                    "read symbolic link",
                    path,
                    io::Error::new(io::ErrorKind::InvalidInput, "not a symbolic link"),
                )
            })
    }

    fn create_symlink(&self, target: &VPath, link: &VPath) -> Result<()> {
        self.file("create symbolic link", link)?
            .make_symbolic_link(target.as_path(), gio::Cancellable::NONE)
            .map_err(|error| self.error("create symbolic link", link, &error))?;
        self.adopt(link)
    }

    fn set_mode(&self, path: &VPath, mode: u32) -> Result<()> {
        self.set(path, "unix::mode", mode & 0o7777)
    }

    fn set_owner(&self, path: &VPath, owner: u32, group: u32) -> Result<()> {
        self.set(path, "unix::uid", owner)?;
        self.set(path, "unix::gid", group)
    }

    fn preserve_metadata(
        &self,
        source: &VPath,
        destination: &VPath,
        metadata: &Metadata,
    ) -> Result<Vec<String>> {
        let mut warnings = Vec::new();
        let link = metadata.kind == EntryKind::Symlink;
        let original = self.attributes == Attributes::Original;
        let owned = if original {
            match (metadata.owner, metadata.group) {
                (Some(owner), Some(group)) => self.set_owner(destination, owner, group),
                _ => Ok(()),
            }
        } else {
            self.adopt(destination)
        };
        if let Err(error) = owned {
            warnings.push(format!("ownership: {error}"));
        }
        if !link {
            self.copy_extended(source, destination, original);
        }
        // Last of the two, because changing the owner drops special mode bits.
        if let Some(mode) = metadata.mode.filter(|_| !link) {
            let mut mode = mode & 0o7777;
            if !original && metadata.kind != EntryKind::Directory && mode & 0o6000 != 0 {
                mode &= !0o6000;
                warnings.push("the set-user-ID and set-group-ID rights were not copied".into());
            }
            if let Err(error) = self.set_mode(destination, mode) {
                warnings.push(format!("mode: {error}"));
            }
        }
        for (name, time) in [
            ("access", metadata.accessed),
            ("modified", metadata.modified),
        ] {
            // The service would date the file a link leads to instead.
            let Some(time) = time.filter(|_| !link) else {
                continue;
            };
            let set = self
                .set(
                    destination,
                    &format!("time::{name}"),
                    time.seconds.cast_unsigned(),
                )
                .and_then(|()| {
                    self.set(destination, &format!("time::{name}-nsec"), time.nanoseconds)
                        .or_else(|_| {
                            self.set(
                                destination,
                                &format!("time::{name}-usec"),
                                time.nanoseconds / 1_000,
                            )
                        })
                });
            if let Err(error) = set {
                warnings.push(format!("timestamps: {error}"));
            }
        }
        Ok(warnings)
    }

    fn sync_file(&self, path: &VPath) -> Result<()> {
        let device = self.stat(path, false)?.identity.map(|id| id.device);
        dualpane_platform::sync_filesystem_of(path.as_path(), device)
            .map_err(|error| failure("synchronize file", path, error))
    }

    fn available_space(&self, path: &VPath) -> Result<Option<u64>> {
        let info = self
            .file("query available space", path)?
            .query_filesystem_info("filesystem::free", gio::Cancellable::NONE)
            .map_err(|error| self.error("query available space", path, &error))?;
        Ok(info
            .has_attribute("filesystem::free")
            .then(|| info.attribute_uint64("filesystem::free")))
    }

    fn canonicalize(&self, path: &VPath) -> Result<VPath> {
        let mut resolved = PathBuf::from("/");
        let parts = |path: &Path| {
            path.components()
                .map(|part| part.as_os_str().to_owned())
                .collect::<VecDeque<_>>()
        };
        let mut pending = parts(path.as_path());
        let mut links = 0;
        while let Some(part) = pending.pop_front() {
            match Path::new(&part).components().next() {
                Some(Component::RootDir) => resolved = PathBuf::from("/"),
                Some(Component::ParentDir) => {
                    resolved.pop();
                }
                Some(Component::Normal(name)) => {
                    let candidate = VPath::from(resolved.join(name));
                    if self.stat(&candidate, false)?.kind != EntryKind::Symlink {
                        resolved.push(name);
                        continue;
                    }
                    links += 1;
                    if links > 40 {
                        return Err(failure(
                            "resolve canonical path",
                            path,
                            io::Error::other("too many levels of symbolic links"),
                        ));
                    }
                    let mut target = parts(&self.read_link(&candidate)?);
                    target.append(&mut pending);
                    pending = target;
                }
                _ => {}
            }
        }
        Ok(VPath::from(resolved))
    }

    fn rename(&self, from: &VPath, to: &VPath) -> Result<()> {
        // A copy that replaces a system file must not change who may read or
        // write it. Moves bring their own attributes.
        if self.attributes == Attributes::Folder
            && let Ok(replaced) = self.stat(to, false)
            && replaced.kind == EntryKind::File
            && self.stat(from, false)?.kind == EntryKind::File
        {
            if let (Some(owner), Some(group)) = (replaced.owner, replaced.group) {
                self.set_owner(from, owner, group)?;
            }
            self.copy_extended(to, from, true);
            if let Some(mode) = replaced.mode {
                // As with any write, new contents lose the special rights that
                // were given to the old ones.
                self.set_mode(from, mode & 0o1777)?;
            }
        }
        self.relocate(from, to, gio::FileCopyFlags::OVERWRITE)
    }

    /// GVfs looks for an existing destination and then renames, so unlike the
    /// native call this leaves a moment in which another administrator could
    /// create the same name.
    fn rename_noreplace(&self, from: &VPath, to: &VPath) -> Result<()> {
        self.relocate(from, to, gio::FileCopyFlags::NONE)
    }

    fn remove(&self, path: &VPath, _kind: EntryKind) -> Result<()> {
        self.file("remove", path)?
            .delete(gio::Cancellable::NONE)
            .map_err(|error| self.error("remove", path, &error))
    }

    fn capabilities(&self) -> Capabilities {
        dualpane_vfs::LocalFs.capabilities()
    }
}

impl AdminFs {
    fn relocate(&self, from: &VPath, to: &VPath, flags: gio::FileCopyFlags) -> Result<()> {
        self.file("rename", from)?
            .move_(
                &self.file("rename", to)?,
                flags
                    | gio::FileCopyFlags::NOFOLLOW_SYMLINKS
                    | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                gio::Cancellable::NONE,
                None,
            )
            .map_err(|error| {
                if error.matches(gio::IOErrorEnum::NotSupported)
                    || error.matches(gio::IOErrorEnum::WouldRecurse)
                {
                    // Another filesystem. The engine copies and deletes instead
                    // once it sees the error the native call would report.
                    const EXDEV: i32 = 18;
                    return failure("rename", to, io::Error::from_raw_os_error(EXDEV));
                }
                self.error("rename", to, &error)
            })
    }
}

enum Request {
    Data(Vec<u8>),
    Finish,
}

/// Writes a file through GVfs. GIO streams stay on the thread that opened them,
/// while the engine may hand its writer to another one.
struct AdminWriter {
    requests: Option<Sender<Request>>,
    replies: Receiver<io::Result<()>>,
    worker: Option<JoinHandle<()>>,
    position: u64,
    finished: bool,
}

impl AdminWriter {
    /// Creates `path`, or replaces it once the contents are complete.
    fn open(
        admin: &AdminFs,
        path: &VPath,
        flags: gio::FileCreateFlags,
        replace: bool,
    ) -> Result<Self> {
        let operation = if replace { "rewrite" } else { "create" };
        let uri = admin.file(operation, path)?.uri().to_string();
        let (requests, queue) = bounded::<Request>(1);
        let (answers, replies) = bounded(1);
        let (opened, open_result) = bounded(1);
        let worker = thread::Builder::new()
            .name("commander-admin-write".to_owned())
            .spawn(move || {
                let none = gio::Cancellable::NONE;
                let file = gio::File::for_uri(&uri);
                let stream = if replace {
                    file.replace(None, false, flags, none)
                } else {
                    file.create(flags, none)
                };
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(error) => {
                        let _ = opened.send(Err(error));
                        return;
                    }
                };
                let _ = opened.send(Ok(()));
                let to_io = |error: glib::Error| match vfs_error(
                    "write",
                    &VPath::from(PathBuf::new()),
                    &error,
                ) {
                    VfsError::Io { source, .. } => source,
                    other => io::Error::other(other.to_string()),
                };
                while let Ok(request) = queue.recv() {
                    let (result, last) = match request {
                        Request::Data(data) => (
                            match stream.write_all(&data, none) {
                                Ok((_, None)) => Ok(()),
                                Ok((_, Some(error))) | Err(error) => Err(to_io(error)),
                            },
                            false,
                        ),
                        Request::Finish => (stream.close(none).map_err(to_io), true),
                    };
                    if answers.send(result).is_err() || last {
                        return;
                    }
                }
                // Abandoned. A cancelled close leaves the replaced file alone.
                let cancelled = gio::Cancellable::new();
                if replace {
                    cancelled.cancel();
                }
                let _ = stream.close(Some(&cancelled));
            })
            .map_err(|error| failure(operation, path, error))?;
        let writer = Self {
            requests: Some(requests),
            replies,
            worker: Some(worker),
            position: 0,
            finished: false,
        };
        match open_result.recv() {
            Ok(Ok(())) => Ok(writer),
            Ok(Err(error)) => Err(admin.error(operation, path, &error)),
            Err(_) => Err(failure(
                operation,
                path,
                io::Error::other("the writer stopped"),
            )),
        }
    }

    fn request(&self, request: Request) -> io::Result<()> {
        let stopped = || io::Error::other("the administrator writer stopped");
        self.requests
            .as_ref()
            .ok_or_else(stopped)?
            .send(request)
            .map_err(|_| stopped())?;
        self.replies.recv().map_err(|_| stopped())?
    }
}

impl Write for AdminWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.finished {
            return Err(io::Error::other("the file was already completed"));
        }
        self.request(Request::Data(data.to_vec()))?;
        self.position += data.len() as u64;
        Ok(data.len())
    }

    /// Completes the file. GVfs reports late errors only when a file is closed,
    /// which dropping could not pass on.
    fn flush(&mut self) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        self.request(Request::Finish)
    }
}

impl Seek for AdminWriter {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        match target {
            SeekFrom::Current(0) => Ok(self.position),
            SeekFrom::Start(position) if position == self.position => Ok(position),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "files are written in order as administrator",
            )),
        }
    }
}

impl Drop for AdminWriter {
    fn drop(&mut self) {
        drop(self.requests.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
#[path = "admin_fs_tests.rs"]
pub mod tests;
