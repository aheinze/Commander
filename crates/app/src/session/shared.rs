//! Every window is a process of its own, and all of them keep the same files. A save
//! therefore adds only what this window changed to whatever the file says by now.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;

use super::{
    FavoriteGroupSession, ListColumnSettings, Searches, SessionState, WorkflowPreferences,
};
use crate::app::HistoryEntry;
use crate::commands::KeymapOverrides;
use crate::history_store::{self, HistoryState, write_atomic};

type Result<T> = std::result::Result<T, String>;

/// Tells whether a file is still the one seen before. Each save makes a new file.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Stamp(u64, u64, u64, i64, i64);

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let of = |file: Metadata| {
            Self(
                file.dev(),
                file.ino(),
                file.size(),
                file.mtime(),
                file.mtime_nsec(),
            )
        };
        fs::metadata(path).ok().map(of)
    }
}

/// Settings kept as TOML.
pub(super) struct Shared<T> {
    path: PathBuf,
    /// What this window last read or saved.
    own: T,
    file: Option<(Stamp, T)>,
    merge: fn(&T, &T, &T) -> T,
}

impl<T: Clone + PartialEq + serde::Serialize + DeserializeOwned> Shared<T> {
    pub(super) fn new(path: PathBuf, own: T, merge: fn(&T, &T, &T) -> T) -> Self {
        Self {
            path,
            own,
            file: None,
            merge,
        }
    }

    pub(super) fn save(&mut self, mine: T) -> Result<()> {
        let _lock = lock(&self.path);
        let stamp = Stamp::of(&self.path);
        let theirs = match self.file.take() {
            Some((seen, state)) if Some(seen) == stamp => Some(state),
            _ => match read_toml(&self.path) {
                Ok(state) => state,
                Err(error) => {
                    let kept = set_aside(&self.path).map_err(|error| error.to_string())?;
                    tracing::warn!(%error, kept = %kept.display(), "set unreadable settings aside");
                    None
                }
            },
        };
        let all = theirs.as_ref().map_or_else(
            || mine.clone(),
            |theirs| (self.merge)(&self.own, &mine, theirs),
        );
        if theirs.as_ref() != Some(&all) {
            let text = toml_edit::ser::to_string_pretty(&all).map_err(|error| error.to_string())?;
            write_atomic(&self.path, text.as_bytes()).map_err(|error| error.to_string())?;
        }
        self.file = Stamp::of(&self.path).map(|stamp| (stamp, all));
        self.own = mine;
        Ok(())
    }
}

/// The undo history. Each window undoes its own steps, and the next one gets them all.
pub(super) struct SharedHistory {
    path: PathBuf,
    own: HistoryState,
    /// The file while it holds nothing but this window's steps.
    alone: Option<Stamp>,
}

impl SharedHistory {
    /// Call this before `history_store::load`, which starts anew if an undo was interrupted:
    /// the steps it leaves out are then removed from the file as well.
    pub(super) fn open(path: PathBuf) -> Self {
        let stamp = Stamp::of(&path);
        let (own, alone) = match read_history(&path) {
            Ok(state) => (state, None),
            // Loading reports and archives it.
            Err(_) => (None, stamp),
        };
        Self {
            path,
            own: own.unwrap_or_default(),
            alone,
        }
    }

    pub(super) fn save(&mut self, mine: HistoryState) -> Result<()> {
        let _lock = lock(&self.path);
        let theirs = if self.alone.is_some() && self.alone == Stamp::of(&self.path) {
            None
        } else {
            read_history(&self.path)?
        };
        let steps = |state: &HistoryState| (state.undo.len(), state.redo.len());
        let alone = if let Some(theirs) = theirs {
            let all = merge_history(&self.own, &mine, &theirs).map_err(|e| e.to_string())?;
            history_store::save(&self.path, &all)?;
            steps(&all) == steps(&mine) && all.pending.is_some() == mine.pending.is_some()
        } else {
            history_store::save(&self.path, &mine)?;
            true
        };
        self.alone = Stamp::of(&self.path).filter(|_| alone);
        self.own = mine;
        Ok(())
    }
}

fn read_history(path: &Path) -> Result<Option<HistoryState>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| error.to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// Reads a settings file, or `None` if there is none.
pub(super) fn read_toml<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read_to_string(path) {
        Ok(text) => toml_edit::de::from_str(&text)
            .map(Some)
            .map_err(|error| error.message().to_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// Moves an unreadable file out of the way of the next save.
pub(super) fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let part = |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().display().to_string();
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let kept = path.with_file_name(format!(
        "{}-unreadable-{}.{}",
        part(path.file_stem()),
        time.as_nanos(),
        part(path.extension())
    ));
    fs::rename(path, &kept)?;
    Ok(kept)
}

/// Keeps other windows out between reading and writing. A save must not hang on a
/// stuck one, though, so after a moment it goes on without the lock.
fn lock(path: &Path) -> Option<File> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent()?)
        .ok()?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .ok()?;
    for _ in 0..50 {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            Err(TryLockError::Error(_)) => break,
        }
    }
    None
}

fn newer<T: Clone + PartialEq>(own: &T, mine: &T, theirs: &T) -> T {
    if mine == own { theirs } else { mine }.clone()
}

fn merge_map<K: Clone + Ord, V: Clone + PartialEq>(
    own: &BTreeMap<K, V>,
    mine: &BTreeMap<K, V>,
    theirs: &BTreeMap<K, V>,
) -> BTreeMap<K, V> {
    let mut all = theirs.clone();
    all.retain(|key, _| mine.contains_key(key) || !own.contains_key(key));
    for (key, value) in mine {
        if own.get(key) != Some(value) {
            all.insert(key.clone(), value.clone());
        }
    }
    all
}

fn merge_set(
    own: &BTreeSet<String>,
    mine: &BTreeSet<String>,
    theirs: &BTreeSet<String>,
) -> BTreeSet<String> {
    let kept = theirs.iter().filter(|entry| !own.contains(*entry));
    let changed = mine
        .iter()
        .filter(|entry| theirs.contains(*entry) || !own.contains(*entry));
    kept.chain(changed).cloned().collect()
}

/// Merges lists whose entries go by a name. A list changed here keeps its order from here;
/// what others added goes after the entry it follows there.
fn merge_list<T: Clone + PartialEq, K: Clone + PartialEq>(
    own: &[T],
    mine: &[T],
    theirs: &[T],
    name: impl Fn(&T) -> K,
    merge: impl Fn(Option<&T>, &T, &T) -> T,
) -> Vec<T> {
    if mine == own {
        return theirs.to_vec();
    }
    let names = |list: &[T]| list.iter().map(&name).collect::<Vec<_>>();
    let (own_names, their_names) = (names(own), names(theirs));
    let find = |names: &[K], name: &K| names.iter().position(|other| other == name);
    let mut all: Vec<(K, T)> = Vec::new();
    for entry in mine {
        let name = name(entry);
        let before = find(&own_names, &name).map(|index| &own[index]);
        match find(&their_names, &name) {
            Some(index) => all.push((name, merge(before, entry, &theirs[index]))),
            // Removed by another window, and not changed here since.
            None if before == Some(entry) => {}
            None => all.push((name, entry.clone())),
        }
    }
    let mut next = 0;
    for (entry, name) in theirs.iter().zip(&their_names) {
        if let Some(index) = all.iter().position(|(other, _)| other == name) {
            next = index + 1;
        } else if find(&own_names, name).is_none() {
            all.insert(next, (name.clone(), entry.clone()));
            next += 1;
        }
    }
    all.into_iter().map(|(_, entry)| entry).collect()
}

fn newer_entry<T: Clone + PartialEq>(own: Option<&T>, mine: &T, theirs: &T) -> T {
    own.map_or_else(|| mine.clone(), |own| newer(own, mine, theirs))
}

fn merge_texts(own: &[String], mine: &[String], theirs: &[String]) -> Vec<String> {
    merge_list(own, mine, theirs, String::clone, newer_entry)
}

/// Once the list has been cleared here, nothing old may come back from the file.
fn merge_recent<T: Clone + PartialEq>(own: &[T], mine: &[T], theirs: &[T]) -> Vec<T> {
    if !own.is_empty() && !mine.iter().any(|entry| own.contains(entry)) {
        return mine.to_vec();
    }
    merge_list(own, mine, theirs, T::clone, newer_entry)
}

fn merge_group(
    own: Option<&FavoriteGroupSession>,
    mine: &FavoriteGroupSession,
    theirs: &FavoriteGroupSession,
) -> FavoriteGroupSession {
    let none = FavoriteGroupSession {
        name: String::new(),
        paths: Vec::new(),
        labels: BTreeMap::new(),
    };
    let own = own.unwrap_or(&none);
    FavoriteGroupSession {
        name: mine.name.clone(),
        paths: merge_texts(&own.paths, &mine.paths, &theirs.paths),
        labels: merge_map(&own.labels, &mine.labels, &theirs.labels),
    }
}

/// `$part` of all three states through one of the functions above.
macro_rules! merged {
    ($merge:path, $own:ident, $mine:ident, $theirs:ident, $($part:tt)+) => {
        $merge(&$own.$($part)+, &$mine.$($part)+, &$theirs.$($part)+)
    };
}

pub(super) fn merge_session(
    own: &SessionState,
    mine: &SessionState,
    theirs: &SessionState,
) -> SessionState {
    macro_rules! part {
        ($($part:tt)+) => { merged!(newer, own, mine, theirs, $($part)+) };
    }
    macro_rules! map {
        ($($part:tt)+) => { merged!(merge_map, own, mine, theirs, $($part)+) };
    }
    macro_rules! recent {
        ($($part:tt)+) => { merged!(merge_recent, own, mine, theirs, $($part)+) };
    }
    macro_rules! named {
        ($part:ident, $merge:expr) => {
            merge_list(
                &own.$part,
                &mine.$part,
                &theirs.$part,
                |entry| entry.name.clone(),
                $merge,
            )
        };
    }
    let mut all = SessionState {
        // Tabs and folder views belong to a window: the last one to save is restored.
        left: mine.left.clone(),
        right: mine.right.clone(),
        searches: Searches {
            saved: map!(searches.saved),
            recent: recent!(searches.recent),
        },
        sync_profiles: map!(sync_profiles),
        rename_presets: map!(rename_presets),
        workflow: WorkflowPreferences {
            restore_tabs: part!(workflow.restore_tabs),
            browse_archives: part!(workflow.browse_archives),
            directories_first: part!(workflow.directories_first),
            inspector_folder_sizes: part!(workflow.inspector_folder_sizes),
            inspector_git: part!(workflow.inspector_git),
            remember_recent: part!(workflow.remember_recent),
            recent_limit: part!(workflow.recent_limit),
        },
        vertical_split: part!(vertical_split),
        dual_pane: part!(dual_pane),
        split_position: part!(split_position),
        keymap_profile: part!(keymap_profile),
        sidebar_visible: part!(sidebar_visible),
        sidebar_width: part!(sidebar_width),
        collapsed_sidebar_groups: merged!(merge_set, own, mine, theirs, collapsed_sidebar_groups),
        preview_visible: part!(preview_visible),
        preview_floating: part!(preview_floating),
        preview_width: part!(preview_width),
        bookmarks: merged!(merge_texts, own, mine, theirs, bookmarks),
        bookmark_labels: map!(bookmark_labels),
        favorite_groups: named!(favorite_groups, merge_group),
        recent: recent!(recent),
        folder_visits: map!(folder_visits),
        window_width: part!(window_width),
        window_height: part!(window_height),
        workspaces: named!(workspaces, newer_entry),
        remote_uris: merged!(merge_texts, own, mine, theirs, remote_uris),
        remote_names: map!(remote_names),
        remote_mounts: map!(remote_mounts),
        language: part!(language),
        appearance: part!(appearance),
        color_theme: part!(color_theme),
        text_size: part!(text_size),
        parallel_transfers: part!(parallel_transfers),
        custom_tools: named!(custom_tools, newer_entry),
        tags: map!(tags),
        list_columns: ListColumnSettings {
            size: part!(list_columns.size),
            modified: part!(list_columns.modified),
            kind: part!(list_columns.kind),
            permissions: part!(list_columns.permissions),
            owner: part!(list_columns.owner),
            symlink_target: part!(list_columns.symlink_target),
            inline_folder_sizes: part!(list_columns.inline_folder_sizes),
            order: part!(list_columns.order),
            widths: map!(list_columns.widths),
        },
        compact_rows: part!(compact_rows),
    };
    if !all.workflow.remember_recent {
        all.recent.clear();
        all.searches.recent.clear();
    }
    let limit = all.workflow.recent_limit.clamp(5, 100) as usize;
    all.recent.truncate(limit);
    all.searches.recent.truncate(limit);
    let recent = &all.recent;
    all.folder_visits.retain(|path, _| recent.contains(path));
    all
}

pub(super) fn merge_keymap(
    own: &KeymapOverrides,
    mine: &KeymapOverrides,
    theirs: &KeymapOverrides,
) -> KeymapOverrides {
    KeymapOverrides {
        classic: merged!(merge_map, own, mine, theirs, classic),
        modern: merged!(merge_map, own, mine, theirs, modern),
    }
}

fn merge_history(
    own: &HistoryState,
    mine: &HistoryState,
    theirs: &HistoryState,
) -> serde_json::Result<HistoryState> {
    // Steps have no other name than their content.
    let texts = |steps: &[HistoryEntry]| {
        let texts = steps.iter().map(serde_json::to_string);
        texts.collect::<serde_json::Result<Vec<_>>>()
    };
    let merge = |own: &[_], mine: &[_], theirs: &[_]| {
        merge_texts(&texts(own)?, &texts(mine)?, &texts(theirs)?)
            .iter()
            .map(|text| serde_json::from_str(text))
            .collect::<serde_json::Result<Vec<_>>>()
    };
    let pending = |state: &HistoryState| serde_json::to_string(&state.pending);
    // A step under way in another window stays noted until that window is done with it.
    let theirs_pending = mine.pending.is_none() && pending(theirs)? != pending(own)?;
    Ok(HistoryState {
        undo: merge(&own.undo, &mine.undo, &theirs.undo)?,
        redo: merge(&own.redo, &mine.redo, &theirs.redo)?,
        pending: if theirs_pending { theirs } else { mine }.pending.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::HistoryDirection;
    use crate::session::{AppearanceMode, SessionWorker, WorkspaceSession};

    fn texts(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|&entry| entry.to_owned()).collect()
    }

    fn window(path: &Path, saved: &SessionState) -> Shared<SessionState> {
        Shared::new(path.to_owned(), saved.clone(), merge_session)
    }

    fn on_disk(path: &Path) -> SessionState {
        read_toml(path).unwrap().unwrap()
    }

    #[test]
    fn windows_keep_what_others_saved() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("state/session.toml");
        let group = |paths: &[&str]| FavoriteGroupSession {
            name: "Work".into(),
            paths: texts(paths),
            labels: BTreeMap::new(),
        };
        let workspace = |name: &str, left: &str| WorkspaceSession {
            name: name.into(),
            left: left.into(),
            ..WorkspaceSession::default()
        };
        let mut start = SessionState {
            bookmarks: texts(&["/a", "/b", "/c"]),
            favorite_groups: vec![group(&["/w"])],
            workspaces: vec![workspace("Code", "/code"), workspace("Old", "/old")],
            recent: texts(&["/a", "/b"]),
            ..SessionState::default()
        };
        start.tags.insert("/a".into(), "blue".into());
        window(&path, &start).save(start.clone()).unwrap();
        let (mut one, mut two) = (window(&path, &start), window(&path, &start));

        let mut first = start.clone();
        first.bookmarks = texts(&["/a", "/new one", "/b", "/c"]);
        first.favorite_groups[0].paths.push("/w1".into());
        first.workspaces.remove(1);
        first.recent.insert(0, "/one".into());
        first.tags.insert("/photos".into(), "red".into());
        first.appearance = AppearanceMode::Light;
        first.workflow.recent_limit = 20;
        first.left.tabs = texts(&["/one"]);
        one.save(first.clone()).unwrap();

        let mut second = start.clone();
        second.bookmarks = texts(&["/b", "/a", "/new two"]);
        second.favorite_groups[0].paths.push("/w2".into());
        second.workspaces[0].left = "/moved".into();
        second.recent.insert(0, "/two".into());
        second.tags.remove("/a");
        second.workflow.restore_tabs = false;
        second.left.tabs = texts(&["/two"]);
        two.save(second).unwrap();

        let both = on_disk(&path);
        assert_eq!(both.bookmarks, ["/b", "/a", "/new one", "/new two"]);
        assert_eq!(both.favorite_groups, [group(&["/w", "/w1", "/w2"])]);
        assert_eq!(both.workspaces, [workspace("Code", "/moved")]);
        assert_eq!(both.recent, ["/one", "/two", "/a", "/b"]);
        assert_eq!(
            both.tags,
            BTreeMap::from([("/photos".into(), "red".into())])
        );
        assert_eq!(both.appearance, AppearanceMode::Light);
        assert_eq!(both.workflow.recent_limit, 20);
        assert!(!both.workflow.restore_tabs);
        assert_eq!(both.left.tabs, ["/two"]);

        // The first window goes on with its own state and changes nothing else.
        first.left.tabs = texts(&["/one", "/more"]);
        first.tags.remove("/photos");
        one.save(first).unwrap();
        let last = on_disk(&path);
        assert!(last.tags.is_empty());
        assert_eq!(last.left.tabs, ["/one", "/more"]);
        assert_eq!(
            SessionState {
                tags: both.tags.clone(),
                left: both.left.clone(),
                ..last
            },
            both
        );
    }

    #[test]
    fn cleared_history_stays_cleared() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("session.toml");
        let start = SessionState {
            recent: texts(&["/a"]),
            folder_visits: BTreeMap::from([("/a".into(), 4)]),
            ..SessionState::default()
        };
        let (mut one, mut two) = (window(&path, &start), window(&path, &start));
        let mut other = start.clone();
        other.recent.insert(0, "/secret".into());
        other.folder_visits.insert("/secret".into(), 1);
        two.save(other.clone()).unwrap();
        let mut cleared = start.clone();
        cleared.recent.clear();
        cleared.folder_visits.clear();
        one.save(cleared).unwrap();
        let saved = on_disk(&path);
        assert!(saved.recent.is_empty() && saved.folder_visits.is_empty());
        // The other window still shows the old ones, but only adds what is new.
        other.recent.insert(0, "/later".into());
        other.folder_visits.insert("/later".into(), 1);
        two.save(other).unwrap();
        let saved = on_disk(&path);
        assert_eq!(saved.recent, ["/later"]);
        assert_eq!(saved.folder_visits, BTreeMap::from([("/later".into(), 1)]));
    }

    #[test]
    fn windows_saving_at_once_lose_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let path = &folder.path().join("session.toml");
        let start = &SessionState::default();
        thread::scope(|scope| {
            for name in ["one", "two", "three"] {
                scope.spawn(move || {
                    let mut file = window(path, start);
                    let mut state = start.clone();
                    for index in 0..10 {
                        state.tags.insert(format!("/{name}/{index}"), "red".into());
                        file.save(state.clone()).unwrap();
                    }
                });
            }
        });
        assert_eq!(on_disk(path).tags.len(), 30);
        // Nothing new, nothing written.
        let mut file = window(path, start);
        let before = Stamp::of(path);
        file.save(start.clone()).unwrap();
        assert!(Stamp::of(path) == before);
    }

    #[test]
    fn windows_keep_each_others_undo_steps() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("history.json");
        let step = |name: &str| {
            HistoryEntry::Rename(Box::new(crate::app::RenameRecord {
                metadata: None,
                from: format!("/{name}").as_str().into(),
                to: format!("/{name} new").as_str().into(),
            }))
        };
        let state = |undo: &[&str], pending: Option<&str>| HistoryState {
            undo: undo.iter().map(|name| step(name)).collect(),
            redo: Vec::new(),
            pending: pending.map(|name| (step(name), HistoryDirection::Undo)),
        };
        let same = |expected: HistoryState| {
            let saved = read_history(&path).unwrap().unwrap();
            assert_eq!(
                serde_json::to_string(&saved).unwrap(),
                serde_json::to_string(&expected).unwrap()
            );
        };
        SharedHistory::open(path.clone())
            .save(state(&["old"], None))
            .unwrap();
        let mut one = SharedHistory::open(path.clone());
        let mut two = SharedHistory::open(path.clone());
        one.save(state(&["old", "one"], None)).unwrap();
        two.save(state(&["old", "two"], None)).unwrap();
        same(state(&["old", "one", "two"], None));
        // An undo under way stays noted while the other window goes on.
        one.save(state(&["old"], Some("one"))).unwrap();
        two.save(state(&["old", "two", "three"], None)).unwrap();
        same(state(&["old", "two", "three"], Some("one")));
        // Commander died there: the next start archives the file and begins anew.
        let mut next = SharedHistory::open(path.clone());
        assert!(history_store::load(&path).1.is_some());
        next.save(state(&["next"], None)).unwrap();
        same(state(&["next"], None));

        fs::write(&path, "{ damaged").unwrap();
        let mut next = SharedHistory::open(path.clone());
        assert!(history_store::load(&path).1.is_some());
        next.save(state(&["next"], None)).unwrap();
        same(state(&["next"], None));
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_two_windows_share_one_settings_file() {
        assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
        let save = |worker: &SessionWorker, state: &SessionState| {
            worker.save(state.clone());
            // The history goes through the same queue and answers.
            let history = worker.history_writer();
            history.save_confirmed(HistoryState::default()).unwrap();
        };
        let (one, _) = SessionWorker::start().unwrap();
        let (two, _) = SessionWorker::start().unwrap();
        let mut state = SessionState::default();
        state.tags.insert("/photos".into(), "red".into());
        save(&one, &state);
        let mut state = SessionState::default();
        state.left.tabs = texts(&["/elsewhere"]);
        save(&two, &state);
        let (_worker, startup) = SessionWorker::start().unwrap();
        let session = startup.session.unwrap();
        assert_eq!(session.tags["/photos"], "red");
        assert_eq!(session.left.tabs, ["/elsewhere"]);
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_unreadable_settings_are_kept_and_reported_once() {
        assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
        let state = crate::session::session_path().unwrap();
        let keymap = crate::session::keymap_path().unwrap();
        for path in [&state, &keymap] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        let kept = |path: &Path| {
            let stem = path.file_stem().unwrap().to_str().unwrap();
            let prefix = format!("{stem}-unreadable-");
            fs::read_dir(path.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| {
                    let name = path.file_name().unwrap().to_str().unwrap();
                    name.starts_with(&prefix)
                })
                .collect::<Vec<_>>()
        };
        let broken = "bookmarks = [\"/mine\"]\ncompact_rows = maybe\n";
        fs::write(&state, broken).unwrap();
        let (_worker, startup) = SessionWorker::start().unwrap();
        assert!(startup.session.is_none());
        let backups = kept(&state);
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(&backups[0]).unwrap(), broken);
        let warning = startup.history_warning.unwrap();
        assert!(warning.contains(backups[0].to_str().unwrap()), "{warning}");
        let (worker, startup) = SessionWorker::start().unwrap();
        assert!(startup.history_warning.is_none());

        // Shortcuts are often written by hand: the file stays until new ones are saved.
        fs::write(&keymap, "[classic\n").unwrap();
        let (_worker, startup) = SessionWorker::start().unwrap();
        let warning = startup.history_warning.unwrap();
        assert!(warning.contains(keymap.to_str().unwrap()), "{warning}");
        assert!(kept(&keymap).is_empty());
        let (send, saved) = std::sync::mpsc::channel();
        let mut overrides = KeymapOverrides::default();
        overrides
            .classic
            .insert("refresh".into(), texts(&["<Control>r"]));
        worker.save_keymap(overrides.clone(), move |result| send.send(result).unwrap());
        saved.recv().unwrap().unwrap();
        assert_eq!(kept(&keymap).len(), 1);
        let (_worker, startup) = SessionWorker::start().unwrap();
        assert_eq!(startup.keymap_overrides, overrides);
        assert!(startup.history_warning.is_none());
    }
}
