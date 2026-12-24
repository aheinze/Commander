//! What goes into an archive has to come out again: links, dates, permissions and
//! names, also through edits and other programs.
use super::*;
use dualpane_core::{Capabilities, Entry, Metadata, Timestamp};
use dualpane_engine::ConflictPolicy;
use dualpane_vfs::{LocalFs, ReadSeek, WriteSeek};
use edit::{Action, Changes};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

const FORMATS: [ArchiveFormat; 4] = [
    ArchiveFormat::Zip,
    ArchiveFormat::Tar,
    ArchiveFormat::TarGz,
    ArchiveFormat::SevenZ,
];
/// Odd, so that the two-second dates of ZIP and FAT cannot hold it.
const DATE: u64 = 1_600_000_001;

fn date(path: &Path, seconds: u64) {
    File::open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
        .unwrap();
}

fn pack(sources: &[&Path], archive: &Path, format: ArchiveFormat) -> (usize, Option<String>) {
    let cancel = CancelToken::new();
    let mut task = ArchiveTask::new(&cancel);
    let sources: Vec<_> = sources.iter().map(|path| VPath::from(*path)).collect();
    let count = create_archive(&LocalFs, &sources, &archive.into(), format, &mut task).unwrap();
    (count, task.skipped().notice())
}

fn unpack_into(archive: &Path, output: &Path) -> Result<(usize, Option<String>), String> {
    let cancel = CancelToken::new();
    let mut task = ArchiveTask::new(&cancel);
    extract_archive(&LocalFs, &archive.into(), &output.into(), &mut task)
        .map(|count| (count, task.skipped().notice()))
}

fn unpack(archive: &Path) -> (tempfile::TempDir, Option<String>) {
    let output = tempfile::tempdir().unwrap();
    let (_, left_out) = unpack_into(archive, output.path()).unwrap();
    (output, left_out)
}

fn change(archive: &Path, action: Action, policy: ConflictPolicy) -> bool {
    let cancel = CancelToken::new();
    let snapshot = edit::inspect(&archive.into(), &cancel).unwrap();
    let (root, _) = unpack(archive);
    let mut task = ArchiveTask::new(&cancel);
    edit::apply(&snapshot, root.path(), &action, &mut task, |_| Ok(policy))
        .unwrap()
        .is_some()
}

fn save(archive: &Path, changes: &Changes) {
    let cancel = CancelToken::new();
    let snapshot = edit::inspect(&archive.into(), &cancel).unwrap();
    edit::save(&snapshot, changes, &cancel).unwrap();
}

fn installed(program: &str) -> bool {
    let found = Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .output()
        .is_ok_and(|output| output.status.success());
    if !found {
        eprintln!("{program} is not installed; its part of the test is left out");
    }
    found
}

fn run(program: &str, arguments: &[&std::ffi::OsStr], directory: &Path) {
    let output = Command::new(program)
        .args(arguments)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(output.status.success(), "{program}: {output:?}");
}

/// Everything below a folder: contents or link target, permissions and date.
fn listing(root: &Path) -> BTreeMap<PathBuf, (String, u32, i64)> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let contents = if metadata.is_dir() {
                pending.push(path.clone());
                "folder".to_owned()
            } else if metadata.is_symlink() {
                format!("-> {}", fs::read_link(&path).unwrap().display())
            } else {
                fs::read_to_string(&path).unwrap()
            };
            found.insert(
                path.strip_prefix(root).unwrap().to_owned(),
                (contents, metadata.mode() & 0o777, metadata.mtime()),
            );
        }
    }
    found
}

fn sample(folder: &Path) -> PathBuf {
    let tree = folder.join("tree");
    fs::create_dir_all(tree.join("private/empty")).unwrap();
    for (name, contents, mode) in [
        ("script.sh", "#!/bin/sh\n", 0o755),
        ("private/key", "secret", 0o600),
        ("read-only", "fixed", 0o444),
        (r"dev-disk\x2dby.mount", "unit", 0o644),
        ("c:notes.txt", "colon", 0o644),
        (" * space.txt", "space", 0o644),
    ] {
        fs::write(tree.join(name), contents).unwrap();
        fs::set_permissions(tree.join(name), fs::Permissions::from_mode(mode)).unwrap();
        date(&tree.join(name), DATE);
    }
    symlink("script.sh", tree.join("link")).unwrap();
    symlink("../read-only", tree.join("private/up")).unwrap();
    symlink("private", tree.join("folder link")).unwrap();
    symlink("missing", tree.join("dangling")).unwrap();
    fs::set_permissions(tree.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
    for name in ["private/empty", "private", ""] {
        date(&tree.join(name), DATE + 100);
    }
    tree
}

/// Dates of links are not compared: not every format and program stores them.
fn without_link_dates(root: &Path) -> BTreeMap<PathBuf, (String, u32, i64)> {
    let mut found = listing(root);
    for (contents, _, date) in found.values_mut() {
        if contents.starts_with("-> ") {
            *date = 0;
        }
    }
    found
}

/// Unchanged files in a ZIP archive are copied as they are, with the coarse date.
fn after_edit(
    mut found: BTreeMap<PathBuf, (String, u32, i64)>,
    format: ArchiveFormat,
) -> BTreeMap<PathBuf, (String, u32, i64)> {
    if format == ArchiveFormat::Zip {
        for (_, _, date) in found.values_mut() {
            *date -= *date % 2;
        }
    }
    found
}

#[test]
fn links_dates_permissions_and_names_survive_creation_edits_and_extraction() {
    for format in FORMATS {
        let fixture = tempfile::tempdir().unwrap();
        let tree = sample(fixture.path());
        let input = tempfile::tempdir().unwrap();
        fs::rename(&tree, input.path().join("tree")).unwrap();
        let expected = without_link_dates(input.path());
        let archive = fixture
            .path()
            .join(format!("sample.{}", format.extension()));
        let (count, left_out) = pack(&[&input.path().join("tree")], &archive, format);
        assert_eq!((count, left_out), (expected.len(), None), "{format:?}");

        let (output, left_out) = unpack(&archive);
        assert_eq!(left_out, None);
        assert_eq!(without_link_dates(output.path()), expected, "{format:?}");

        // Rewriting the archive must not change what is not edited.
        for action in [
            Action::Create {
                path: "new".into(),
                directory: false,
            },
            Action::Rename {
                source: "tree".into(),
                destination: "renamed".into(),
            },
            Action::Rename {
                source: "renamed".into(),
                destination: "tree".into(),
            },
            Action::Remove {
                paths: vec!["new".into()],
            },
        ] {
            assert!(change(&archive, action, ConflictPolicy::Ask));
        }
        let (output, left_out) = unpack(&archive);
        assert_eq!(left_out, None);
        assert_eq!(
            after_edit(without_link_dates(output.path()), format),
            after_edit(expected, format),
            "{format:?} after edits"
        );
    }
}

#[test]
fn other_programs_read_our_archives_and_we_read_theirs() {
    // 7-Zip refuses even harmless `..` links without -snld.
    for (format, program, extract, create) in [
        (
            ArchiveFormat::Zip,
            "unzip",
            &["-q"][..],
            &["zip", "-qry"][..],
        ),
        (
            ArchiveFormat::Zip,
            "7z",
            &["x", "-snld"],
            &["7z", "a", "-snl"],
        ),
        (
            ArchiveFormat::SevenZ,
            "7z",
            &["x", "-snld"],
            &["7z", "a", "-snl"],
        ),
        (ArchiveFormat::Tar, "tar", &["-xf"], &["tar", "-cf"]),
        (ArchiveFormat::TarGz, "tar", &["-xf"], &["tar", "-czf"]),
    ] {
        if !installed(program) || !installed(create[0]) {
            continue;
        }
        let input = tempfile::tempdir().unwrap();
        sample(input.path());
        let expected = without_link_dates(input.path());
        let fixture = tempfile::tempdir().unwrap();
        let ours = fixture.path().join(format!("ours.{}", format.extension()));
        pack(&[&input.path().join("tree")], &ours, format);
        // Also after an edit, which rewrites every entry.
        let edited = fixture
            .path()
            .join(format!("edited.{}", format.extension()));
        fs::copy(&ours, &edited).unwrap();
        for (path, directory) in [("note", false), ("empty", true)] {
            assert!(change(
                &edited,
                Action::Create {
                    path: path.into(),
                    directory
                },
                ConflictPolicy::Ask
            ));
        }
        for archive in [&ours, &edited] {
            let output = tempfile::tempdir().unwrap();
            let mut arguments: Vec<&std::ffi::OsStr> =
                extract.iter().map(std::ffi::OsStr::new).collect();
            arguments.push(archive.as_os_str());
            run(program, &arguments, output.path());
            let mut found = without_link_dates(output.path());
            let mut expected = expected.clone();
            if archive == &edited {
                assert_eq!(found.remove(Path::new("note")).unwrap().0, "");
                assert_eq!(found.remove(Path::new("empty")).unwrap().0, "folder");
                if format == ArchiveFormat::Zip {
                    // Coarse dates are local times, which 7-Zip reads with the
                    // summer time of today instead of that date.
                    for (contents, _, date) in found.values_mut().chain(expected.values_mut()) {
                        if contents != "folder" {
                            *date = 0;
                        }
                    }
                }
            }
            assert_eq!(found, expected, "{program} {archive:?}");
        }

        let theirs = fixture
            .path()
            .join(format!("theirs.{}", format.extension()));
        let mut arguments: Vec<&std::ffi::OsStr> =
            create[1..].iter().map(std::ffi::OsStr::new).collect();
        arguments.extend([theirs.as_os_str(), std::ffi::OsStr::new("tree")]);
        run(create[0], &arguments, input.path());
        let (output, left_out) = unpack(&theirs);
        assert_eq!(left_out, None);
        assert_eq!(
            without_link_dates(output.path()),
            expected,
            "{program} {theirs:?}"
        );
    }
}

#[test]
fn seven_zip_folders_are_not_stored_as_deleted() {
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("folder");
    fs::create_dir_all(folder.join("empty")).unwrap();
    let archive = fixture.path().join("folders.7z");
    pack(&[&folder], &archive, ArchiveFormat::SevenZ);
    let reader = SevenZReader::open(&archive, SevenZPassword::empty()).unwrap();
    assert_eq!(reader.archive().files.len(), 2);
    assert!(
        reader
            .archive()
            .files
            .iter()
            .all(|entry| entry.is_directory && !entry.is_anti_item)
    );
}

#[test]
fn what_an_archive_cannot_hold_is_reported_instead_of_counted() {
    use std::os::unix::ffi::OsStrExt as _;
    for format in FORMATS {
        let fixture = tempfile::tempdir().unwrap();
        let tree = fixture.path().join("tree");
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("file"), "contents").unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(tree.join("socket")).unwrap();
        let latin = OsStr::from_bytes(b"caf\xe9");
        fs::write(tree.join(latin), "latin").unwrap();
        let archive = fixture.path().join(format!("a.{}", format.extension()));
        let (count, left_out) = pack(&[&tree], &archive, format);
        let left_out = left_out.unwrap();
        let (output, _) = unpack(&archive);
        let found = output.path().join("tree").join(latin);
        if matches!(format, ArchiveFormat::Tar | ArchiveFormat::TarGz) {
            assert_eq!(count, 3);
            assert!(left_out.starts_with("1 item was left out: "), "{left_out}");
            assert!(left_out.contains("socket"), "{left_out}");
            assert_eq!(fs::read(found).unwrap(), b"latin");
        } else {
            assert_eq!(count, 2);
            assert!(left_out.starts_with("2 items were left out"), "{left_out}");
            assert_eq!(fs::read_dir(output.path().join("tree")).unwrap().count(), 1);
        }
    }
}

#[test]
fn items_with_the_same_name_do_not_hide_each_other() {
    let fixture = tempfile::tempdir().unwrap();
    for folder in ["a", "b"] {
        fs::create_dir(fixture.path().join(folder)).unwrap();
        fs::write(fixture.path().join(folder).join("same.txt"), folder).unwrap();
    }
    for format in FORMATS {
        let archive = fixture.path().join(format!("a.{}", format.extension()));
        let error = create_archive(
            &LocalFs,
            &["a", "b"].map(|name| fixture.path().join(name).join("same.txt").into()),
            &archive.as_path().into(),
            format,
            &mut ArchiveTask::new(&CancelToken::new()),
        )
        .unwrap_err();
        assert!(error.contains("same.txt"), "{error}");
        assert!(!archive.exists());
    }
}

struct Tar(TarBuilder<File>);

impl Tar {
    fn new(path: &Path) -> Self {
        Self(TarBuilder::new(File::create(path).unwrap()))
    }

    fn header(kind: tar::EntryType) -> TarHeader {
        let mut header = TarHeader::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(if kind.is_dir() { 0o755 } else { 0o644 });
        header.set_mtime(DATE);
        header.set_size(0);
        header
    }

    fn file(mut self, name: &str, contents: &str) -> Self {
        let mut header = Self::header(tar::EntryType::Regular);
        header.set_size(contents.len() as u64);
        self.0
            .append_data(&mut header, name, contents.as_bytes())
            .unwrap();
        self
    }

    fn folder(mut self, name: &str) -> Self {
        let mut header = Self::header(tar::EntryType::Directory);
        self.0.append_data(&mut header, name, io::empty()).unwrap();
        self
    }

    fn link(mut self, kind: tar::EntryType, name: &str, target: &str) -> Self {
        self.0
            .append_link(&mut Self::header(kind), name, target)
            .unwrap();
        self
    }

    fn symlink(self, name: &str, target: &str) -> Self {
        self.link(tar::EntryType::Symlink, name, target)
    }

    fn hard_link(self, name: &str, target: &str) -> Self {
        self.link(tar::EntryType::Link, name, target)
    }

    fn finish(mut self) {
        self.0.finish().unwrap();
    }
}

#[test]
fn archive_links_never_lead_outside_the_destination() {
    let fixture = tempfile::tempdir().unwrap();
    let outside = fixture.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("private"), "untouched").unwrap();
    let absolute = outside.to_str().unwrap();
    let file = outside.join("private");
    let archive = fixture.path().join("hostile.tar");
    let output = fixture.path().join("output");
    fs::create_dir(&output).unwrap();
    Tar::new(&archive)
        // A folder that is replaced by a link must not receive the next files.
        .symlink("folder", absolute)
        .file("folder/planted", "planted")
        .symlink("up", "../outside")
        .file("up/planted", "planted")
        // Steps through other links could climb further than they seem to.
        .folder("deep/er")
        .symlink("deep/er/self", ".")
        .symlink("sly", "deep/er/self/../../../outside")
        .hard_link("hard", "../outside/private")
        .hard_link("hard absolute", file.to_str().unwrap())
        .symlink("reader", file.to_str().unwrap())
        .symlink("inside", "folder/planted")
        .finish();
    let (_, left_out) = unpack_into(&archive, &output).unwrap();
    assert!(left_out.unwrap().starts_with("6 items were left out"));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(outside.join("private")).unwrap(),
        "untouched"
    );
    assert_eq!(
        fs::read_to_string(output.join("folder/planted")).unwrap(),
        "planted"
    );
    assert_eq!(
        fs::read_to_string(output.join("inside")).unwrap(),
        "planted"
    );
    for name in ["sly", "hard", "hard absolute", "reader"] {
        assert!(fs::symlink_metadata(output.join(name)).is_err(), "{name}");
    }

    // A link that was there before must not carry entries away either.
    let output = fixture.path().join("second");
    fs::create_dir(&output).unwrap();
    symlink(&outside, output.join("folder")).unwrap();
    let error = unpack_into(&archive, &output).unwrap_err();
    assert!(error.contains("not a folder"), "{error}");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[test]
fn zip_and_7z_links_to_the_outside_are_left_out() {
    for format in [ArchiveFormat::Zip, ArchiveFormat::SevenZ] {
        let fixture = tempfile::tempdir().unwrap();
        let tree = fixture.path().join("tree");
        fs::create_dir(&tree).unwrap();
        symlink("/etc/passwd", tree.join("absolute")).unwrap();
        symlink("../../outside", tree.join("escaping")).unwrap();
        symlink("absolute", tree.join("inside")).unwrap();
        let archive = fixture.path().join(format!("a.{}", format.extension()));
        assert_eq!(pack(&[&tree], &archive, format), (4, None));
        let (output, left_out) = unpack(&archive);
        assert!(left_out.unwrap().starts_with("2 items"), "{format:?}");
        let names: Vec<_> = listing(output.path()).into_keys().collect();
        assert_eq!(names, [Path::new("tree"), Path::new("tree/inside")]);
    }
}

#[test]
fn hard_links_survive_creation_extraction_and_edits() {
    let long = format!("tree/{}", "long name ".repeat(15));
    for format in [ArchiveFormat::Tar, ArchiveFormat::TarGz] {
        let fixture = tempfile::tempdir().unwrap();
        let tree = fixture.path().join("tree");
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("first"), "shared").unwrap();
        for name in ["second", "third"] {
            fs::hard_link(tree.join("first"), tree.join(name)).unwrap();
        }
        let archive = fixture.path().join(format!("a.{}", format.extension()));
        assert_eq!(pack(&[&tree], &archive, format), (4, None));
        let shared = |names: &[&str]| {
            let (output, left_out) = unpack(&archive);
            assert_eq!(left_out, None);
            let inode = |name: &str| fs::metadata(output.path().join(name)).unwrap().ino();
            for name in names {
                assert_eq!(
                    fs::read_to_string(output.path().join(name)).unwrap(),
                    "shared"
                );
                assert_eq!(inode(name), inode(names[0]), "{name}");
            }
            output
        };
        shared(&["tree/first", "tree/second", "tree/third"]);
        // Drives without links get copies.
        let output = tempfile::tempdir().unwrap();
        let count = extract_archive(
            &SizeFs(0),
            &archive.as_path().into(),
            &output.path().into(),
            &mut ArchiveTask::new(&CancelToken::new()),
        );
        assert_eq!(count, Ok(4));
        for name in ["first", "second", "third"] {
            let path = output.path().join("tree").join(name);
            assert_eq!(fs::read_to_string(&path).unwrap(), "shared");
            assert_eq!(fs::metadata(&path).unwrap().nlink(), 1);
        }

        // The archive decides which of the three has the contents. Every one of
        // them is renamed, replaced or removed while the others need them.
        assert!(change(
            &archive,
            Action::Rename {
                source: "tree/first".into(),
                destination: long.clone(),
            },
            ConflictPolicy::Ask
        ));
        shared(&[&long, "tree/second", "tree/third"]);
        let replacement = fixture.path().join("second");
        fs::write(&replacement, "replaced").unwrap();
        for name in [long.as_str(), "tree/second", "tree/third"] {
            let copy = fixture.path().join(format!("copy.{}", format.extension()));
            fs::copy(&archive, &copy).unwrap();
            let kept: Vec<_> = [long.as_str(), "tree/second", "tree/third"]
                .into_iter()
                .filter(|other| *other != name)
                .collect();
            let mut changes = Changes::default();
            changes.removed.insert(name.to_owned());
            save(&archive, &changes);
            let output = shared(&kept);
            assert!(!output.path().join(name).exists());
            fs::copy(&copy, &archive).unwrap();
            let mut changes = Changes::default();
            changes.added.insert(name.to_owned(), replacement.clone());
            save(&archive, &changes);
            let output = shared(&kept);
            assert_eq!(
                fs::read_to_string(output.path().join(name)).unwrap(),
                "replaced"
            );
            fs::copy(&copy, &archive).unwrap();
            fs::remove_file(copy).unwrap();
        }
    }
}

#[test]
fn tar_edits_keep_long_link_targets() {
    let fixture = tempfile::tempdir().unwrap();
    let archive = fixture.path().join("links.tar");
    let target = format!("{}/target", "folder".repeat(30));
    Tar::new(&archive)
        .file(&target, "far away")
        .symlink("soft", &target)
        .hard_link("hard", &target)
        .finish();
    assert!(change(
        &archive,
        Action::Create {
            path: "new".into(),
            directory: true
        },
        ConflictPolicy::Ask
    ));
    let (output, left_out) = unpack(&archive);
    assert_eq!(left_out, None);
    assert_eq!(
        fs::read_link(output.path().join("soft")).unwrap(),
        Path::new(&target)
    );
    assert_eq!(
        fs::read_to_string(output.path().join("hard")).unwrap(),
        "far away"
    );
}

#[test]
fn repeated_tar_entries_open_with_the_last_version() {
    let fixture = tempfile::tempdir().unwrap();
    let archive = fixture.path().join("updated.tar");
    Tar::new(&archive)
        .folder("./")
        .file("./notes", "old")
        .symlink("changed", "notes")
        .folder("folder")
        .file("notes", "new")
        .file("changed", "file")
        .folder("folder")
        .finish();
    let (output, left_out) = unpack(&archive);
    assert_eq!(left_out, None);
    let found = listing(output.path());
    assert_eq!(found[Path::new("notes")].0, "new");
    assert_eq!(found[Path::new("changed")].0, "file");
    assert_eq!(found.len(), 3);

    // Files that were in the folder before are still never replaced.
    let output = tempfile::tempdir().unwrap();
    fs::write(output.path().join("notes"), "mine").unwrap();
    assert!(unpack_into(&archive, output.path()).is_err());
    assert_eq!(
        fs::read_to_string(output.path().join("notes")).unwrap(),
        "mine"
    );
}

#[test]
fn sparse_tar_entries_keep_their_contents_and_holes() {
    if !installed("tar") {
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let sparse = fixture.path().join("sparse");
    let mut file = File::create(&sparse).unwrap();
    let mut expected = vec![0_u8; 9 * 1024 * 1024];
    for offset in [0, 3 * 1024 * 1024, 6 * 1024 * 1024 + 4096] {
        io::Seek::seek(&mut file, io::SeekFrom::Start(offset as u64)).unwrap();
        file.write_all(b"data").unwrap();
        expected[offset..offset + 4].copy_from_slice(b"data");
    }
    file.set_len(expected.len() as u64).unwrap();
    fs::write(fixture.path().join("after"), "after").unwrap();
    for options in [
        &["--format=gnu"][..],
        &["--format=pax", "--sparse-version=0.0"],
        &["--format=pax", "--sparse-version=0.1"],
        &["--format=pax", "--sparse-version=1.0"],
    ] {
        let archive = fixture.path().join("sparse.tar");
        let mut arguments: Vec<_> = options.iter().map(OsStr::new).collect();
        arguments.extend(["--sparse", "-cf"].map(OsStr::new));
        arguments.extend([archive.as_os_str(), "sparse".as_ref(), "after".as_ref()]);
        run("tar", &arguments, fixture.path());
        assert!(
            fs::metadata(&archive).unwrap().len() < 1024 * 1024,
            "the fixture is not stored as sparse"
        );
        let (output, left_out) = unpack(&archive);
        assert_eq!(left_out, None);
        let path = output.path().join("sparse");
        assert!(fs::read(&path).unwrap() == expected, "{options:?}");
        assert!(fs::metadata(&path).unwrap().blocks() * 512 < 1024 * 1024);
        assert_eq!(
            fs::read_to_string(output.path().join("after")).unwrap(),
            "after"
        );
        assert_eq!(fs::read_dir(output.path()).unwrap().count(), 2);
    }
}

#[test]
fn gzip_files_of_several_parts_are_read_and_edited_completely() {
    let fixture = tempfile::tempdir().unwrap();
    let plain = fixture.path().join("plain.tar");
    let contents = "line\n".repeat(20_000);
    Tar::new(&plain)
        .file("first", &contents)
        .file("second", &contents)
        .finish();
    let archive = fixture.path().join("parts.tar.gz");
    let mut parts = File::create(&archive).unwrap();
    for part in fs::read(&plain).unwrap().chunks(30_000) {
        let mut encoder = GzEncoder::new(&mut parts, Compression::default());
        encoder.write_all(part).unwrap();
        encoder.finish().unwrap();
    }
    let complete = |names: usize| {
        let (output, left_out) = unpack(&archive);
        assert_eq!(left_out, None);
        assert_eq!(fs::read_dir(output.path()).unwrap().count(), names);
        for name in ["first", "second"] {
            assert_eq!(
                fs::read_to_string(output.path().join(name)).unwrap(),
                contents
            );
        }
    };
    complete(2);
    assert!(change(
        &archive,
        Action::Create {
            path: "third".into(),
            directory: false
        },
        ConflictPolicy::Ask
    ));
    complete(3);

    // A second archive behind the first is not lost in silence.
    let joined = fixture.path().join("joined.tar.gz");
    fs::write(&joined, fs::read(&archive).unwrap().repeat(2)).unwrap();
    let (output, left_out) = unpack(&joined);
    assert_eq!(fs::read_dir(output.path()).unwrap().count(), 3);
    assert!(left_out.unwrap().contains("more data follows"));
    let error = edit::inspect(&joined.as_path().into(), &CancelToken::new()).unwrap_err();
    assert!(error.contains("would lose it"), "{error}");
}

#[test]
fn unchanged_files_do_not_count_as_newer_than_their_archived_copy() {
    for format in FORMATS {
        let fixture = tempfile::tempdir().unwrap();
        let note = fixture.path().join("note.txt");
        fs::write(&note, "same size").unwrap();
        let dated = |nanoseconds| {
            File::options()
                .write(true)
                .open(&note)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::new(DATE, nanoseconds))
                .unwrap();
        };
        dated(987_654_321);
        let archive = fixture.path().join(format!("a.{}", format.extension()));
        pack(&[&note], &archive, format);
        let copy = |policy| {
            change(
                &archive,
                Action::Copy {
                    sources: vec![note.as_path().into()],
                    directory: String::new(),
                },
                policy,
            )
        };
        assert!(!copy(ConflictPolicy::OverwriteIfNewer), "{format:?}");
        // The date also has to survive being copied into the archive.
        assert!(copy(ConflictPolicy::Overwrite));
        assert!(!copy(ConflictPolicy::OverwriteIfNewer), "{format:?}");
        // Rewriting other entries keeps it as well.
        assert!(change(
            &archive,
            Action::Create {
                path: "other".into(),
                directory: true
            },
            ConflictPolicy::Ask
        ));
        assert!(!copy(ConflictPolicy::OverwriteIfNewer), "{format:?}");
        fs::write(&note, "NEW  size").unwrap();
        assert!(copy(ConflictPolicy::OverwriteIfNewer), "{format:?}");
        let (output, _) = unpack(&archive);
        assert_eq!(
            fs::read_to_string(output.path().join("note.txt")).unwrap(),
            "NEW  size"
        );
        assert!(output.path().join("other").is_dir());
    }
}

/// Reports another size than the file has, as if it had changed since.
struct SizeFs(i64);

impl Vfs for SizeFs {
    fn read_dir(
        &self,
        path: &VPath,
        cancel: &CancelToken,
    ) -> dualpane_vfs::Result<Box<dyn Iterator<Item = dualpane_vfs::Result<Entry>> + Send>> {
        LocalFs.read_dir(path, cancel)
    }
    fn stat(&self, path: &VPath, follow: bool) -> dualpane_vfs::Result<Metadata> {
        let mut metadata = LocalFs.stat(path, follow)?;
        if path.file_name() == Some(OsStr::new("log")) {
            metadata.size = metadata.size.saturating_add_signed(self.0);
        }
        Ok(metadata)
    }
    fn open_read(&self, path: &VPath) -> dualpane_vfs::Result<Box<dyn ReadSeek>> {
        LocalFs.open_read(path)
    }
    fn create_write(
        &self,
        path: &VPath,
        hint: SizeHint,
    ) -> dualpane_vfs::Result<Box<dyn WriteSeek>> {
        LocalFs.create_write(path, hint)
    }
    fn create_dir(&self, path: &VPath) -> dualpane_vfs::Result<()> {
        LocalFs.create_dir(path)
    }
    fn rename(&self, from: &VPath, to: &VPath) -> dualpane_vfs::Result<()> {
        LocalFs.rename(from, to)
    }
    fn rename_noreplace(&self, from: &VPath, to: &VPath) -> dualpane_vfs::Result<()> {
        LocalFs.rename_noreplace(from, to)
    }
    fn sync_file(&self, path: &VPath) -> dualpane_vfs::Result<()> {
        LocalFs.sync_file(path)
    }
    fn remove(&self, path: &VPath, kind: EntryKind) -> dualpane_vfs::Result<()> {
        LocalFs.remove(path, kind)
    }
    fn capabilities(&self) -> Capabilities {
        LocalFs.capabilities()
    }
}

#[test]
fn files_that_change_size_while_being_read_never_damage_the_archive() {
    for format in FORMATS {
        // Growing by more than a TAR block would shift everything behind it.
        for difference in [-700, 700] {
            let fixture = tempfile::tempdir().unwrap();
            let tree = fixture.path().join("tree");
            fs::create_dir(&tree).unwrap();
            fs::write(tree.join("log"), "x".repeat(1_000)).unwrap();
            fs::write(tree.join("next"), "next").unwrap();
            let archive = fixture.path().join(format!("a.{}", format.extension()));
            let result = create_archive(
                &SizeFs(difference),
                &[tree.as_path().into()],
                &archive.as_path().into(),
                format,
                &mut ArchiveTask::new(&CancelToken::new()),
            );
            let tar = matches!(format, ArchiveFormat::Tar | ArchiveFormat::TarGz);
            if tar && difference > 0 {
                let error = result.unwrap_err();
                assert!(error.contains("log changed while"), "{error}");
                assert!(!archive.exists());
                continue;
            }
            assert_eq!(result.unwrap(), 3);
            let (output, _) = unpack(&archive);
            let expected = if tar { 300 } else { 1_000 };
            assert_eq!(
                fs::read_to_string(output.path().join("tree/log")).unwrap(),
                "x".repeat(expected)
            );
            assert_eq!(
                fs::read_to_string(output.path().join("tree/next")).unwrap(),
                "next"
            );
        }
    }
}

#[test]
fn zip_archives_reserve_room_for_the_sizes_of_large_files() {
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("log");
    fs::write(&source, "large").unwrap();
    let archive = fixture.path().join("large.zip");
    create_archive(
        &SizeFs(5 << 30),
        &[source.as_path().into()],
        &archive.as_path().into(),
        ArchiveFormat::Zip,
        &mut ArchiveTask::new(&CancelToken::new()),
    )
    .unwrap();
    // The usual 32-bit sizes refer to the 64-bit ones that follow the name.
    assert_eq!(fs::read(&archive).unwrap()[18..26], [0xff; 8]);
    let (output, _) = unpack(&archive);
    assert_eq!(
        fs::read_to_string(output.path().join("log")).unwrap(),
        "large"
    );
}

#[test]
fn zip_names_from_windows_programs_still_open_as_folders() {
    let fixture = tempfile::tempdir().unwrap();
    let archive = fixture.path().join("windows.zip");
    let mut writer = ZipWriter::new(File::create(&archive).unwrap());
    let options = FileOptions::default().system(zip::System::Dos);
    writer.start_file(r"folder\note.txt", options).unwrap();
    writer.write_all(b"windows").unwrap();
    writer.finish().unwrap();
    let (output, _) = unpack(&archive);
    assert_eq!(
        fs::read(output.path().join("folder/note.txt")).unwrap(),
        b"windows"
    );
}

#[test]
fn entries_without_a_date_are_not_dated_to_their_extraction() {
    let fixture = tempfile::tempdir().unwrap();
    let archive = fixture.path().join("undated.7z");
    let mut writer = SevenZWriter::new(File::create(&archive).unwrap()).unwrap();
    writer
        .push_archive_entry(SevenZEntry::new_file("note"), Some(&b"note"[..]))
        .unwrap();
    writer.finish().unwrap();
    date(&archive, DATE);
    let (output, _) = unpack(&archive);
    assert_eq!(
        fs::metadata(output.path().join("note")).unwrap().mtime(),
        DATE as i64
    );
    let modified = LocalFs
        .stat(&output.path().join("note").into(), false)
        .unwrap()
        .modified;
    assert_eq!(
        modified,
        Some(Timestamp {
            seconds: DATE as i64,
            nanoseconds: 0
        })
    );
}
