//! Metadata-dependent ordering, and refreshes that must recognize an idle folder.
use std::ffi::OsString;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as Atomic};

use dualpane_core::{Capabilities, EntryKind, SizeHint};
use dualpane_vfs::{LocalFs, ReadSeek, Result as VfsResult, WriteSeek};
use tempfile::{TempDir, tempdir};

use super::*;
use crate::hydrate_metadata_rows;

/// A local folder that counts requests and can answer for all children at once,
/// like an SFTP server does.
#[derive(Default)]
struct CountingFs {
    bulk: bool,
    bulk_fails: AtomicBool,
    stats: AtomicUsize,
    folders: AtomicUsize,
}

impl Vfs for CountingFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> VfsResult<Box<dyn Iterator<Item = VfsResult<Entry>> + Send>> {
        LocalFs.read_dir(path, cancel)
    }

    fn stat(&self, path: &VPath, follow: bool) -> VfsResult<Metadata> {
        self.stats.fetch_add(1, Atomic::Relaxed);
        LocalFs.stat(path, follow)
    }

    fn read_dir_metadata(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> VfsResult<Option<Vec<(OsString, Metadata)>>> {
        if !self.bulk {
            return Ok(None);
        }
        self.folders.fetch_add(1, Atomic::Relaxed);
        if self.bulk_fails.load(Atomic::Relaxed) {
            return Err(VfsError::Unsupported {
                operation: "read folder metadata",
                path: path.clone(),
            });
        }
        LocalFs
            .read_dir(path, cancel)?
            .map(|entry| {
                let entry = entry?;
                let metadata = LocalFs.stat(&path.join_name(entry.name()), false)?;
                Ok((entry.name().to_owned(), metadata))
            })
            .collect::<VfsResult<_>>()
            .map(Some)
    }

    fn open_read(&self, path: &VPath) -> VfsResult<Box<dyn ReadSeek>> {
        LocalFs.open_read(path)
    }

    fn create_write(&self, path: &VPath, hint: SizeHint) -> VfsResult<Box<dyn WriteSeek>> {
        LocalFs.create_write(path, hint)
    }

    fn rename(&self, from: &VPath, to: &VPath) -> VfsResult<()> {
        LocalFs.rename(from, to)
    }

    fn remove(&self, path: &VPath, kind: EntryKind) -> VfsResult<()> {
        LocalFs.remove(path, kind)
    }

    fn capabilities(&self) -> Capabilities {
        LocalFs.capabilities()
    }
}

/// `count` files whose sizes grow with their names, and one folder.
fn fixture(count: usize) -> TempDir {
    let fixture = tempdir().unwrap();
    fs::create_dir(fixture.path().join("folder")).unwrap();
    for index in 0..count {
        fs::write(
            fixture.path().join(format!("file{index:04}")),
            vec![0_u8; index + 1],
        )
        .unwrap();
    }
    fixture
}

fn list(vfs: &Arc<CountingFs>, folder: &TempDir, key: SortKey) -> Arc<Listing> {
    ListingTask::spawn(
        vfs.clone(),
        ListingRequest {
            path: VPath::from(folder.path()),
            sort: SortSpec {
                key,
                direction: SortDirection::Descending,
                ..SortSpec::default()
            },
        },
    )
    .unwrap()
    .wait_complete()
    .unwrap()
    .0
}

fn refresh(vfs: &Arc<CountingFs>, previous: &Arc<Listing>, details: bool) -> Arc<Listing> {
    ListingTask::spawn_refresh(vfs.clone(), Arc::clone(previous), details)
        .unwrap()
        .wait_complete()
        .unwrap()
        .0
}

fn names(listing: &Listing) -> Vec<String> {
    listing
        .rows()
        .map(|entry| entry.name().to_string_lossy().into_owned())
        .collect()
}

fn vfs(bulk: bool) -> Arc<CountingFs> {
    Arc::new(CountingFs {
        bulk,
        ..CountingFs::default()
    })
}

#[test]
fn size_order_covers_every_entry_of_a_large_folder() {
    let folder = fixture(900);
    for bulk in [false, true] {
        let vfs = vfs(bulk);
        let listing = list(&vfs, &folder, SortKey::Size);
        let names = names(&listing);
        assert_eq!(names[0], "folder");
        assert_eq!(
            names[1], "file0899",
            "the largest file leads (bulk: {bulk})"
        );
        assert_eq!(names[900], "file0000");
        assert!(names[1..].is_sorted_by(|left, right| left > right));
        // One request for the folder replaces one per entry.
        assert_eq!(vfs.stats.load(Atomic::Relaxed), if bulk { 0 } else { 901 });
        assert_eq!(vfs.folders.load(Atomic::Relaxed), usize::from(bulk));
    }
}

#[test]
fn date_order_covers_every_entry_of_a_large_folder() {
    let folder = fixture(600);
    let newest = fs::File::options()
        .write(true)
        .open(folder.path().join("file0555"))
        .unwrap();
    newest
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(3600))
        .unwrap();
    let listing = list(&vfs(false), &folder, SortKey::Modified);
    assert_eq!(names(&listing)[1], "file0555");
}

#[test]
fn name_order_reads_no_metadata() {
    let folder = fixture(40);
    for bulk in [false, true] {
        let vfs = vfs(bulk);
        let listing = list(&vfs, &folder, SortKey::Name);
        assert_eq!(listing.len(), 41);
        assert_eq!(vfs.stats.load(Atomic::Relaxed), 0);
        assert_eq!(vfs.folders.load(Atomic::Relaxed), 0);
    }
}

#[test]
fn folders_without_a_working_bulk_request_fall_back_to_single_ones() {
    let folder = fixture(30);
    let vfs = vfs(true);
    vfs.bulk_fails.store(true, Atomic::Relaxed);
    let listing = list(&vfs, &folder, SortKey::Size);
    assert_eq!(names(&listing)[1], "file0029");
    assert_eq!(vfs.stats.load(Atomic::Relaxed), 31);
}

#[test]
fn refreshing_an_idle_folder_returns_the_same_snapshot() {
    let folder = fixture(60);
    for bulk in [false, true] {
        for key in [
            SortKey::Name,
            SortKey::Size,
            SortKey::Modified,
            SortKey::Kind,
        ] {
            let vfs = vfs(bulk);
            let listing = list(&vfs, &folder, key);
            let listing = hydrate_metadata_rows(vfs.as_ref(), &listing, &CancelToken::new(), 0..61)
                .unwrap()
                .listing;
            let refreshed = refresh(&vfs, &listing, true);
            assert!(
                Arc::ptr_eq(&refreshed, &listing),
                "nothing changed ({key:?}, bulk: {bulk})"
            );
        }
    }
}

#[test]
fn refreshing_reads_only_metadata_the_previous_snapshot_had() {
    let folder = fixture(60);
    let vfs = vfs(false);
    let listing = list(&vfs, &folder, SortKey::Name);
    let listing = hydrate_metadata_rows(vfs.as_ref(), &listing, &CancelToken::new(), 0..10)
        .unwrap()
        .listing;
    vfs.stats.store(0, Atomic::Relaxed);
    assert!(Arc::ptr_eq(&refresh(&vfs, &listing, true), &listing));
    assert_eq!(vfs.stats.load(Atomic::Relaxed), 10);
    // Views without details, like columns, need none of it.
    vfs.stats.store(0, Atomic::Relaxed);
    assert!(Arc::ptr_eq(&refresh(&vfs, &listing, false), &listing));
    assert_eq!(vfs.stats.load(Atomic::Relaxed), 0);
}

#[test]
fn a_grown_file_updates_its_metadata_and_keeps_the_rows() {
    let folder = fixture(20);
    for bulk in [false, true] {
        let vfs = vfs(bulk);
        for key in [SortKey::Name, SortKey::Size] {
            let listing = list(&vfs, &folder, key);
            let listing = hydrate_metadata_rows(vfs.as_ref(), &listing, &CancelToken::new(), 0..21)
                .unwrap()
                .listing;
            // The largest file stays the largest, so no order changes.
            let path = folder.path().join("file0019");
            let size = fs::metadata(&path).unwrap().len() + 5;
            fs::write(&path, vec![0_u8; size as usize]).unwrap();
            let refreshed = refresh(&vfs, &listing, true);
            assert!(!Arc::ptr_eq(&refreshed, &listing));
            assert!(
                refreshed.shares_rows_with(&listing),
                "{key:?}, bulk: {bulk}"
            );
            let changed: Vec<_> = refreshed
                .changed_since(&listing)
                .map(|entry| entry.name().to_owned())
                .collect();
            assert_eq!(changed, ["file0019"]);
            let index = refreshed.source_positions()[OsStr::new("file0019")];
            assert_eq!(refreshed.metadata(index).unwrap().size, size);
        }
    }
}

#[test]
fn a_changed_size_moves_its_row_and_new_entries_replace_the_rows() {
    let folder = fixture(20);
    let vfs = vfs(true);
    let listing = list(&vfs, &folder, SortKey::Size);
    fs::write(folder.path().join("file0000"), vec![0_u8; 500]).unwrap();
    let moved = refresh(&vfs, &listing, true);
    assert!(!moved.shares_rows_with(&listing));
    assert_eq!(names(&moved)[1], "file0000");

    fs::write(folder.path().join("added"), vec![0_u8; 900]).unwrap();
    let added = refresh(&vfs, &moved, true);
    assert_eq!(added.len(), 22);
    assert_eq!(names(&added)[1], "added");
    fs::remove_file(folder.path().join("added")).unwrap();
    assert_eq!(refresh(&vfs, &added, true).len(), 21);

    // A folder that takes a file's name is a different entry.
    let before = refresh(&vfs, &moved, true);
    fs::remove_file(folder.path().join("file0003")).unwrap();
    fs::create_dir(folder.path().join("file0003")).unwrap();
    assert!(!refresh(&vfs, &before, true).shares_rows_with(&before));
}

#[test]
fn views_exchange_missing_metadata_without_losing_their_own() {
    let folder = fixture(20);
    let vfs = vfs(false);
    let empty = list(&vfs, &folder, SortKey::Name);
    let cancel = CancelToken::new();
    let first = hydrate_metadata_rows(vfs.as_ref(), &empty, &cancel, 0..5)
        .unwrap()
        .listing;
    let second = hydrate_metadata_rows(vfs.as_ref(), &empty, &cancel, 10..15)
        .unwrap()
        .listing;
    let count = |listing: &Listing| {
        (0..21)
            .filter(|&index| listing.metadata(index).is_some())
            .count()
    };
    let both = first.with_missing_metadata_from(&second);
    assert_eq!(count(&both), 10);
    assert!(both.shares_rows_with(&empty));
    assert_eq!(count(&empty.with_missing_metadata_from(&first)), 5);
    assert!(Arc::ptr_eq(
        &first.with_missing_metadata_from(&empty),
        &first
    ));
    // Rows of another snapshot never mix in.
    let other = list(&vfs, &folder, SortKey::Name);
    assert!(Arc::ptr_eq(
        &other.with_missing_metadata_from(&first),
        &other
    ));
}

#[test]
fn slow_metadata_reports_progress_instead_of_timing_out() {
    struct SlowStat(CountingFs);
    impl Vfs for SlowStat {
        fn read_dir(
            &self,
            path: &VPath,
            cancel: &CancelToken,
        ) -> VfsResult<Box<dyn Iterator<Item = VfsResult<Entry>> + Send>> {
            self.0.read_dir(path, cancel)
        }
        fn stat(&self, path: &VPath, follow: bool) -> VfsResult<Metadata> {
            thread::sleep(Duration::from_micros(1_200));
            self.0.stat(path, follow)
        }
        fn open_read(&self, path: &VPath) -> VfsResult<Box<dyn ReadSeek>> {
            self.0.open_read(path)
        }
        fn create_write(&self, path: &VPath, hint: SizeHint) -> VfsResult<Box<dyn WriteSeek>> {
            self.0.create_write(path, hint)
        }
        fn rename(&self, from: &VPath, to: &VPath) -> VfsResult<()> {
            self.0.rename(from, to)
        }
        fn remove(&self, path: &VPath, kind: EntryKind) -> VfsResult<()> {
            self.0.remove(path, kind)
        }
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
    }
    // Reading everything takes longer than the timeout; each batch does not.
    let folder = fixture(2_048);
    let task = ListingTask::spawn_with_timeout(
        Arc::new(SlowStat(CountingFs::default())),
        ListingRequest {
            path: VPath::from(folder.path()),
            sort: SortSpec {
                key: SortKey::Size,
                direction: SortDirection::Descending,
                ..SortSpec::default()
            },
        },
        Scope::default(),
        Duration::from_secs(1),
    )
    .unwrap();
    let mut progress = 0;
    let listing = loop {
        match task.next_event().unwrap() {
            ListingEvent::Snapshot { listing, .. } => {
                assert!(!listing.is_complete());
                progress += 1;
            }
            ListingEvent::Complete { listing, .. } => break listing,
            event => panic!("{event:?}"),
        }
    };
    assert!(progress >= 2, "{progress} progress reports");
    assert_eq!(names(&listing)[1], "file2047");
}
