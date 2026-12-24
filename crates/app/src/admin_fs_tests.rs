use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::MutexGuard;
use std::sync::atomic::AtomicUsize;

use dualpane_vfs::LocalFs;

use super::*;

/// Stands in for the system's administrator. Protected folders are read-only
/// folders of the test user, which this opens for the length of one step.
#[derive(Default)]
pub struct FakeAdministrator {
    pub refuses: AtomicBool,
    pub locked: AtomicBool,
    pub unlocks: AtomicUsize,
    /// Steps that needed more than the user's own rights.
    pub steps: Arc<AtomicUsize>,
}

impl Administrator for FakeAdministrator {
    fn available(&self) -> bool {
        true
    }

    fn unlock(&self, _cancel: &CancelToken) -> std::result::Result<(), String> {
        self.unlocks.fetch_add(1, Ordering::SeqCst);
        if self.refuses.load(Ordering::SeqCst) {
            return Err("Administrator access was not granted".to_owned());
        }
        self.locked.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn unlocked(&self) -> bool {
        !self.locked.load(Ordering::SeqCst)
    }

    fn files(&self, _attributes: Attributes) -> Arc<dyn Vfs> {
        Arc::new(FakeAdminFs(Arc::clone(&self.steps)))
    }
}

/// Installs an administrator for one test. The setting is shared by the whole
/// test program, so tests that use it take turns.
pub struct Installed(#[allow(dead_code)] MutexGuard<'static, ()>);

pub fn install(administrator: Arc<dyn Administrator>) -> Installed {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    set_test_administrator(Some(administrator));
    Installed(turn)
}

impl Drop for Installed {
    fn drop(&mut self) {
        set_test_administrator(None);
        OPENED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

struct FakeAdminFs(Arc<AtomicUsize>);

impl FakeAdminFs {
    fn step<T>(&self, paths: &[&VPath], run: impl FnOnce(&LocalFs) -> Result<T>) -> Result<T> {
        static STEP: Mutex<()> = Mutex::new(());
        let _one_at_a_time = STEP.lock().unwrap_or_else(PoisonError::into_inner);
        self.0.fetch_add(1, Ordering::SeqCst);
        let mut opened = Vec::new();
        for path in paths {
            for path in [path.parent().as_ref(), Some(*path)].into_iter().flatten() {
                let Ok(metadata) = fs::symlink_metadata(path.as_path()) else {
                    continue;
                };
                let mode = metadata.permissions().mode() & 0o7777;
                if !metadata.is_symlink() && mode & 0o700 != 0o700 {
                    fs::set_permissions(path.as_path(), fs::Permissions::from_mode(mode | 0o700))
                        .unwrap();
                    opened.push((path.clone(), mode));
                }
            }
        }
        let result = run(&LocalFs);
        for (path, mode) in opened.into_iter().rev() {
            if path.as_path().exists() {
                fs::set_permissions(path.as_path(), fs::Permissions::from_mode(mode)).unwrap();
            }
        }
        result
    }
}

impl Vfs for FakeAdminFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> Result<Box<dyn Iterator<Item = Result<Entry>> + Send>> {
        let entries = self.step(&[path], |fs| {
            Ok(fs.read_dir(path, cancel)?.collect::<Vec<_>>())
        })?;
        Ok(Box::new(entries.into_iter()))
    }
    fn stat(&self, path: &VPath, follow: bool) -> Result<Metadata> {
        self.step(&[path], |fs| fs.stat(path, follow))
    }
    fn open_read(&self, path: &VPath) -> Result<Box<dyn ReadSeek>> {
        self.step(&[path], |fs| fs.open_read(path))
    }
    fn create_write(&self, path: &VPath, hint: SizeHint) -> Result<Box<dyn WriteSeek>> {
        self.step(&[path], |fs| fs.create_write(path, hint))
    }
    fn rewrite(&self, path: &VPath) -> Result<Box<dyn WriteSeek>> {
        self.step(&[path], |fs| fs.rewrite(path))
    }
    fn create_dir(&self, path: &VPath) -> Result<()> {
        self.step(&[path], |fs| fs.create_dir(path))
    }
    fn create_symlink(&self, target: &VPath, link: &VPath) -> Result<()> {
        self.step(&[link], |fs| fs.create_symlink(target, link))
    }
    fn set_mode(&self, path: &VPath, mode: u32) -> Result<()> {
        self.step(&[path], |fs| fs.set_mode(path, mode))
    }
    fn sync_file(&self, path: &VPath) -> Result<()> {
        self.step(&[path], |fs| fs.sync_file(path))
    }
    fn rename(&self, from: &VPath, to: &VPath) -> Result<()> {
        self.step(&[from, to], |fs| fs.rename(from, to))
    }
    fn rename_noreplace(&self, from: &VPath, to: &VPath) -> Result<()> {
        self.step(&[from, to], |fs| fs.rename_noreplace(from, to))
    }
    fn remove(&self, path: &VPath, kind: EntryKind) -> Result<()> {
        self.step(&[path], |fs| fs.remove(path, kind))
    }
    fn capabilities(&self) -> Capabilities {
        LocalFs.capabilities()
    }
}

/// A folder the test user may look at but not change, writable again at the end.
pub struct Protected(tempfile::TempDir, u32);

impl Protected {
    /// `None` when running as root, whom no folder keeps out.
    pub fn new(mode: u32) -> Option<Self> {
        if dualpane_platform::current_user() == 0 {
            eprintln!("skipped: root may change every folder");
            return None;
        }
        let folder = tempfile::tempdir().unwrap();
        Some(Self(folder, mode))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn lock(&self) {
        fs::set_permissions(self.path(), fs::Permissions::from_mode(self.1)).unwrap();
    }
}

impl Drop for Protected {
    fn drop(&mut self) {
        let _ = fs::set_permissions(self.path(), fs::Permissions::from_mode(0o700));
    }
}

fn within(folder: &Protected, name: &str) -> VPath {
    VPath::from(folder.path().join(name))
}

#[test]
fn refusals_are_noticed_and_repeated_only_after_approval() {
    let Some(folder) = Protected::new(0o555) else {
        return;
    };
    folder.lock();
    let administrator = Arc::new(FakeAdministrator::default());
    let _installed = install(administrator.clone());
    let path = within(&folder, "new");

    let user = ProtectedFs::probing(Arc::new(LocalFs));
    assert!(user.stat(&path, false).is_err(), "nothing is there yet");
    assert!(!user.denied(), "a missing file is not a refusal");
    assert!(refused(&user.create_dir(&path).unwrap_err()));
    assert!(user.denied() && user.keeps_undo_copies());
    assert_eq!(administrator.steps.load(Ordering::SeqCst), 0);

    let elevated = ProtectedFs::elevated(Arc::new(LocalFs), Attributes::Folder);
    elevated.create_dir(&path).unwrap();
    assert!(path.as_path().is_dir());
    assert!(!elevated.denied() && !elevated.keeps_undo_copies());
    assert_eq!(administrator.steps.load(Ordering::SeqCst), 1);

    // What the user may do anyway does not involve the administrator.
    let own = tempfile::tempdir().unwrap();
    elevated
        .create_dir(&VPath::from(own.path().join("mine")))
        .unwrap();
    assert_eq!(administrator.steps.load(Ordering::SeqCst), 1);
}

#[test]
fn folders_opened_as_administrator_can_be_read_but_not_changed() {
    let Some(folder) = Protected::new(0o000) else {
        return;
    };
    fs::write(folder.path().join("secret"), b"contents").unwrap();
    folder.lock();
    let administrator = Arc::new(FakeAdministrator::default());
    let _installed = install(administrator.clone());
    let root = VPath::from(folder.path());
    let secret = within(&folder, "secret");
    let files = ProtectedFs::browsing(Arc::new(LocalFs));
    let list = || {
        files
            .read_dir(&root, &CancelToken::new())
            .map(|entries| entries.count())
    };
    assert!(refused(&list().unwrap_err()));

    open_folder(root.clone());
    assert_eq!(list().unwrap(), 1);
    let mut text = String::new();
    io::Read::read_to_string(&mut files.open_read(&secret).unwrap(), &mut text).unwrap();
    assert_eq!(text, "contents");
    assert_eq!(files.stat(&secret, false).unwrap().size, 8);
    assert!(refused(
        &files.remove(&secret, EntryKind::File).unwrap_err()
    ));
    assert!(refused(
        &files.create_dir(&within(&folder, "new")).unwrap_err()
    ));

    // Background refreshes must fail rather than ask once access ended.
    administrator.locked.store(true, Ordering::SeqCst);
    assert!(refused(&list().unwrap_err()));
    assert_eq!(administrator.unlocks.load(Ordering::SeqCst), 0);
}

#[test]
fn servers_are_never_worked_on_as_administrator() {
    let administrator = Arc::new(FakeAdministrator::default());
    let _installed = install(administrator);
    let remote =
        VPath::from(glib::user_runtime_dir().join("gvfs/sftp:host=example.test/protected"));
    assert!(!helps_with(&remote));
    assert!(helps_with(&VPath::from("/etc/hosts")));
}
