use dualpane_core::tr;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};

use dualpane_core::{CancelToken, EntryKind, SizeHint, VPath};
use dualpane_vfs::Vfs;
use flate2::Compression;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use sevenz_rust2::{
    ArchiveEntry as SevenZEntry, ArchiveReader as SevenZReader, ArchiveWriter as SevenZWriter,
    Password as SevenZPassword,
};
use tar::{Archive as TarArchive, Builder as TarBuilder, Header as TarHeader};
type FileOptions<'a> = zip::write::FileOptions<'a, ()>;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

mod attributes;
pub mod edit;
mod pack;
mod password;
mod progress;
mod unpack;
use attributes::Attributes;
use pack::{SevenZPacker, TarPacker, ZipPacker};
pub use password::Password;
pub use progress::{ArchiveProgress, ArchiveTask};
use unpack::{PaxSparse, Unpacker};

const BUFFER_SIZE: usize = 128 * 1_024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    SevenZ,
}

impl ArchiveFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
            Self::SevenZ => "7z",
        }
    }
}

pub fn create_archive(
    vfs: &dyn Vfs,
    sources: &[VPath],
    destination: &VPath,
    format: ArchiveFormat,
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    if task.password.is_some() && !matches!(format, ArchiveFormat::Zip | ArchiveFormat::SevenZ) {
        return Err(tr("Password protection is available for ZIP and 7Z archives").into());
    }
    task.check()
        .map_err(|_| tr("Archive operation cancelled").to_owned())?;
    match vfs.stat(destination, false) {
        Ok(_) => {
            return Err(tr!(
                "{destination} already exists; choose another archive name",
                destination
            ));
        }
        Err(error) if error.io_kind() == Some(io::ErrorKind::NotFound) => {}
        Err(error) => return Err(error.to_string()),
    }
    let parent = destination
        .parent()
        .ok_or_else(|| tr("Choose an archive destination").to_owned())?;
    // The temporary output lives beside the final archive. Never let recursive
    // traversal include that growing output, including through a directory alias.
    let resolved_parent = vfs.canonicalize(&parent).unwrap_or_else(|_| parent.clone());
    let mut names = HashSet::new();
    for source in sources {
        if let Some(name) = source.file_name()
            && !names.insert(name)
        {
            return Err(tr!(
                "Several selected items are named “{name}”. An archive can hold only one of them.",
                name = name.to_string_lossy()
            ));
        }
        task.check()
            .map_err(|_| tr("Archive operation cancelled").to_owned())?;
        let metadata = vfs.stat(source, false).map_err(|error| error.to_string())?;
        if metadata.kind == EntryKind::Directory {
            let resolved_source = vfs.canonicalize(source).unwrap_or_else(|_| source.clone());
            if resolved_parent
                .as_path()
                .starts_with(resolved_source.as_path())
            {
                return Err(tr!(
                    "Choose an archive destination outside {source}",
                    source
                ));
            }
        }
    }
    let temporary = parent.join_name(OsStr::new(&format!(
        ".commander-archive-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        dualpane_engine::JobId::next().get(),
    )));
    let writer = vfs
        .create_write(&temporary, SizeHint::Unknown)
        .map_err(|error| error.to_string())?;
    let identity = vfs
        .stat(&temporary, false)
        .map_err(|error| error.to_string())?
        .identity;
    let result = (|| {
        let count = match format {
            ArchiveFormat::Zip => create_zip(vfs, sources, writer, task)?,
            ArchiveFormat::Tar => {
                let (count, mut writer) = create_tar(vfs, sources, TarBuilder::new(writer), task)?;
                writer.flush().map_err(|error| error.to_string())?;
                count
            }
            ArchiveFormat::TarGz => {
                let encoder = GzEncoder::new(writer, Compression::default());
                let (count, encoder) = create_tar(vfs, sources, TarBuilder::new(encoder), task)?;
                let mut writer = encoder.finish().map_err(|error| error.to_string())?;
                writer.flush().map_err(|error| error.to_string())?;
                count
            }
            ArchiveFormat::SevenZ => create_sevenz(vfs, sources, writer, task)?,
        };
        task.finishing()?;
        vfs.sync_file(&temporary)
            .map_err(|error| error.to_string())?;
        task.check()
            .map_err(|_| tr("Archive operation cancelled").to_owned())?;
        vfs.rename_noreplace(&temporary, destination)
            .map_err(|error| error.to_string())?;
        vfs.sync_file(&parent).map_err(|error| error.to_string())?;
        Ok(count)
    })();
    if let Err(error) = result {
        if vfs
            .stat(&temporary, false)
            .is_ok_and(|metadata| metadata.identity == identity)
            && let Err(cleanup) = vfs.remove(&temporary, EntryKind::File)
        {
            return Err(tr!(
                "{error}. Could not remove incomplete archive {temporary}: {cleanup}",
                error,
                temporary,
                cleanup
            ));
        }
        return Err(error);
    }
    result
}

fn create_sevenz(
    vfs: &dyn Vfs,
    sources: &[VPath],
    writer: Box<dyn dualpane_vfs::WriteSeek>,
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    let mut archive = SevenZWriter::new(writer).map_err(|error| error.to_string())?;
    password::configure_sevenz(&mut archive, task.password.as_ref());
    let count = pack::add_all(vfs, &mut SevenZPacker(&mut archive), sources, task)?;
    task.finishing()?;
    archive
        .finish()
        .map_err(|error| error.to_string())?
        .flush()
        .map_err(|error| error.to_string())?;
    Ok(count)
}

fn create_zip(
    vfs: &dyn Vfs,
    sources: &[VPath],
    writer: Box<dyn dualpane_vfs::WriteSeek>,
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    let mut archive = ZipWriter::new(writer);
    let password = task.password.clone();
    let mut packer = ZipPacker {
        archive: &mut archive,
        options: password::zip_options(password.as_ref()),
    };
    let count = pack::add_all(vfs, &mut packer, sources, task)?;
    task.finishing()?;
    archive
        .finish()
        .map_err(|error| error.to_string())?
        .flush()
        .map_err(|error| error.to_string())?;
    Ok(count)
}

fn create_tar<W: Write>(
    vfs: &dyn Vfs,
    sources: &[VPath],
    mut archive: TarBuilder<W>,
    task: &mut ArchiveTask<'_>,
) -> Result<(usize, W), String> {
    let count = pack::add_all(vfs, &mut TarPacker::new(&mut archive), sources, task)?;
    task.finishing()?;
    archive.finish().map_err(|error| error.to_string())?;
    Ok((
        count,
        archive.into_inner().map_err(|error| error.to_string())?,
    ))
}

pub fn extract_archive(
    vfs: &dyn Vfs,
    source: &VPath,
    destination: &VPath,
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    password::unlock(vfs, source, task)?;
    let name = source
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".zip") {
        extract_zip(vfs, source, destination, task)
    } else if name.ends_with(".7z") {
        extract_sevenz(vfs, source, destination, task)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let reader = vfs.open_read(source).map_err(|error| error.to_string())?;
        extract_tar(vfs, source, MultiGzDecoder::new(reader), destination, task)
    } else if name.ends_with(".tar") {
        let reader = vfs.open_read(source).map_err(|error| error.to_string())?;
        extract_tar(vfs, source, reader, destination, task)
    } else {
        Err(tr("Supported archive formats are ZIP, 7Z, TAR, and TAR.GZ").to_owned())
    }
}

fn extract_sevenz(
    vfs: &dyn Vfs,
    source: &VPath,
    destination: &VPath,
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    let reader = vfs.open_read(source).map_err(|error| error.to_string())?;
    let mut archive = SevenZReader::new(reader, password::sevenz_password(task.password.as_ref()))
        .map_err(|error| error.to_string())?;
    let mut unpacker = Unpacker::new(vfs, source, destination);
    archive
        .for_each_entries(|entry, reader| {
            let failure = |error: String| sevenz_rust2::Error::from(io::Error::other(error));
            task.check()
                .map_err(|_| failure(tr("Extraction cancelled").into()))?;
            let relative = plain_path(Path::new(&entry.name))
                .ok_or_else(|| failure(unsafe_path(&entry.name)))?;
            task.begin(&unpacker.path(&relative));
            let attributes = Attributes::of_sevenz(entry);
            if entry.is_directory {
                unpacker.directory(&relative, attributes, task)
            } else if attributes.is_link() {
                let target = link_target(reader).map_err(failure)?;
                unpacker.symlink(&relative, target, attributes, task)
            } else {
                unpacker.file(&relative, entry.size, false, attributes, reader, task)
            }
            .map_err(failure)?;
            Ok(true)
        })
        .map_err(|error| error.to_string())?;
    unpacker.finish(task)
}

fn extract_zip(
    vfs: &dyn Vfs,
    source: &VPath,
    destination: &VPath,
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    let reader = vfs.open_read(source).map_err(|error| error.to_string())?;
    let mut archive = ZipArchive::new(reader).map_err(|error| error.to_string())?;
    let mut unpacker = Unpacker::new(vfs, source, destination);
    for index in 0..archive.len() {
        task.check()
            .map_err(|_| tr("Extraction cancelled").to_owned())?;
        let mut entry = if let Some(password) = &task.password {
            archive.by_index_decrypt(index, password.expose().as_bytes())
        } else {
            archive.by_index(index)
        }
        .map_err(|error| error.to_string())?;
        let (relative, folder) = zip_path(&entry).ok_or_else(|| unsafe_path(entry.name()))?;
        task.begin(&unpacker.path(&relative));
        let attributes = Attributes::of_zip(&entry);
        if folder {
            unpacker.directory(&relative, attributes, task)?;
        } else if attributes.is_link() {
            let target = link_target(&mut entry)?;
            unpacker.symlink(&relative, target, attributes, task)?;
        } else {
            let size = entry.size();
            unpacker.file(&relative, size, false, attributes, &mut entry, task)?;
        }
    }
    unpacker.finish(task)
}

fn extract_tar<R: Read>(
    vfs: &dyn Vfs,
    source: &VPath,
    reader: R,
    destination: &VPath,
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    let mut archive = TarArchive::new(reader);
    let mut unpacker = Unpacker::new(vfs, source, destination);
    for entry in archive.entries().map_err(|error| error.to_string())? {
        task.check()
            .map_err(|_| tr("Extraction cancelled").to_owned())?;
        let mut entry = entry.map_err(|error| error.to_string())?;
        let kind = entry.header().entry_type();
        // Notes about the archive as a whole.
        if kind.is_pax_global_extensions() || kind.as_byte() == b'V' {
            continue;
        }
        let sparse = PaxSparse::of(&mut entry)?;
        let path = match sparse.as_ref().and_then(|sparse| sparse.name.clone()) {
            Some(name) => name,
            None => entry
                .path()
                .map_err(|error| error.to_string())?
                .into_owned(),
        };
        let relative = plain_path(&path).ok_or_else(|| unsafe_path(path.display()))?;
        task.begin(&unpacker.path(&relative));
        let attributes = Attributes::of_tar(entry.header());
        let target = entry
            .link_name()
            .map_err(|error| error.to_string())?
            .map(std::borrow::Cow::into_owned)
            .unwrap_or_default();
        // The oldest archives mark a folder only by the slash after its name.
        if kind.is_dir() || kind.is_file() && path.as_os_str().as_bytes().ends_with(b"/") {
            unpacker.directory(&relative, attributes, task)?;
        } else if let Some(sparse) = sparse {
            let size = sparse.size;
            let contents = sparse.expand(entry)?;
            unpacker.file(&relative, size, true, attributes, contents, task)?;
        } else if kind.is_file() || kind.is_contiguous() || kind.is_gnu_sparse() {
            let (size, sparse) = (entry.size(), kind.is_gnu_sparse());
            unpacker.file(&relative, size, sparse, attributes, entry, task)?;
        } else if kind.is_symlink() {
            unpacker.symlink(&relative, target, attributes, task)?;
        } else if kind.is_hard_link() {
            unpacker.hard_link(&relative, &target, task)?;
        } else {
            task.skip(
                &relative,
                tr("Commander extracts only files, folders and links"),
            );
        }
    }
    match tar_remainder(archive, task) {
        Ok(false) => {}
        Ok(true) => task.skip(
            source.as_path(),
            tr("more data follows the end of this archive"),
        ),
        Err(error) => task.skip(source.as_path(), &error.to_string()),
    }
    unpacker.finish(task)
}

/// Whether anything but padding follows the end marker, such as another archive.
fn tar_remainder<R: Read>(archive: TarArchive<R>, task: &ArchiveTask<'_>) -> io::Result<bool> {
    let mut reader = archive.into_inner();
    let mut buffer = vec![0_u8; BUFFER_SIZE];
    loop {
        task.check()
            .map_err(|_| io::Error::other(tr("Archive operation cancelled")))?;
        match reader.read(&mut buffer)? {
            0 => return Ok(false),
            count if buffer[..count].iter().any(|byte| *byte != 0) => return Ok(true),
            _ => {}
        }
    }
}

/// ZIP and 7Z keep the target of a symbolic link as its contents.
fn link_target(reader: impl Read) -> Result<PathBuf, String> {
    let mut target = Vec::new();
    reader
        .take(4_096)
        .read_to_end(&mut target)
        .map_err(|error| error.to_string())?;
    Ok(PathBuf::from(OsStr::from_bytes(&target)))
}

fn unsafe_path(name: impl std::fmt::Display) -> String {
    tr!("Archive entry {name} has an unsafe path", name)
}

fn copy_reader(
    mut reader: impl Read,
    mut writer: impl Write,
    task: &mut ArchiveTask<'_>,
) -> Result<u64, String> {
    let mut total = 0_u64;
    let mut buffer = vec![0_u8; BUFFER_SIZE];
    loop {
        task.check()
            .map_err(|_| tr("Archive operation cancelled").to_owned())?;
        let count = reader
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        writer
            .write_all(&buffer[..count])
            .map_err(|error| error.to_string())?;
        total = total.saturating_add(count as u64);
        task.advanced(count as u64);
    }
    Ok(total)
}

struct ProgressReader<'a, 'b, R> {
    inner: R,
    task: &'a mut ArchiveTask<'b>,
}

impl<R: Read> Read for ProgressReader<'_, '_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.task
            .check()
            .map_err(|_| io::Error::other(tr("Archive operation cancelled")))?;
        let length = buffer.len().min(BUFFER_SIZE);
        let count = self.inner.read(&mut buffer[..length])?;
        self.task.advanced(count as u64);
        Ok(count)
    }
}

fn safe_relative_path(path: &Path) -> bool {
    !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

/// The path without `.` steps, or nothing if it could lead outside.
fn plain_path(path: &Path) -> Option<PathBuf> {
    safe_relative_path(path).then(|| {
        path.components()
            .filter(|component| *component != Component::CurDir)
            .collect()
    })
}

/// Where a ZIP entry belongs and whether it is a folder. `\` and `C:` are parts of
/// ordinary names, except in archives from Windows programs that used no `/` at all.
fn zip_path<R: Read>(entry: &zip::read::ZipFile<'_, R>) -> Option<(PathBuf, bool)> {
    use zip::HasZipMetadata as _;
    let name = entry.name();
    if !name.contains('/') && entry.get_metadata().system == zip::System::Dos {
        return Some((entry.enclosed_name()?, entry.is_dir()));
    }
    if name.contains('\0') {
        return None;
    }
    let mut path = PathBuf::new();
    for component in Path::new(name).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::ParentDir if !path.pop() => return None,
            _ => {}
        }
    }
    Some((path, name.ends_with('/')))
}

#[cfg(test)]
mod content_tests;

#[cfg(test)]
mod tests {
    use std::fs;

    use dualpane_core::{CancelToken, VPath};
    use dualpane_vfs::LocalFs;

    use super::{ArchiveFormat, ArchiveTask, create_archive, extract_archive};

    #[test]
    fn every_format_reports_progress_and_round_trips() {
        for format in [
            ArchiveFormat::Zip,
            ArchiveFormat::Tar,
            ArchiveFormat::TarGz,
            ArchiveFormat::SevenZ,
        ] {
            let fixture = tempfile::tempdir().unwrap();
            let source = fixture.path().join("source");
            let output = fixture.path().join("out");
            fs::create_dir(&source).unwrap();
            fs::create_dir(&output).unwrap();
            let payload = vec![42_u8; super::BUFFER_SIZE * 3 + 17];
            fs::write(source.join("payload.bin"), &payload).unwrap();
            fs::write(source.join("empty"), []).unwrap();
            let destination = VPath::from(
                fixture
                    .path()
                    .join(format!("test.{}", format.extension()))
                    .as_path(),
            );
            let control = dualpane_engine::JobControl::new();
            let mut events = Vec::new();
            let count = {
                let mut task =
                    ArchiveTask::with_progress(&control, |progress| events.push(progress));
                let count = create_archive(
                    &LocalFs,
                    &[VPath::from(source.as_path())],
                    &destination,
                    format,
                    &mut task,
                )
                .unwrap();
                task.flush();
                count
            };
            assert_eq!(count, 3, "{format:?}");
            assert!(events.first().unwrap().current_path.is_some());
            assert_eq!(
                events.last().unwrap().bytes_done,
                payload.len() as u64,
                "{format:?}"
            );
            assert_eq!(events.last().unwrap().items_done, 3);
            assert!(events.last().unwrap().finishing);
            let mut extracted = Vec::new();
            {
                let mut task =
                    ArchiveTask::with_progress(&control, |progress| extracted.push(progress));
                extract_archive(
                    &LocalFs,
                    &destination,
                    &VPath::from(output.as_path()),
                    &mut task,
                )
                .unwrap();
                task.flush();
            }
            assert_eq!(
                extracted.last().unwrap().bytes_done,
                payload.len() as u64,
                "{format:?}"
            );
            assert_eq!(extracted.last().unwrap().items_done, 3);
            assert_eq!(
                fs::read(output.join("source/payload.bin")).unwrap(),
                payload
            );
        }
    }

    #[test]
    fn archive_destination_cannot_be_inside_a_source_folder() {
        for format in [
            ArchiveFormat::Zip,
            ArchiveFormat::Tar,
            ArchiveFormat::TarGz,
            ArchiveFormat::SevenZ,
        ] {
            let fixture = tempfile::tempdir().unwrap();
            let source = fixture.path().join("source");
            let nested = source.join("nested");
            fs::create_dir_all(&nested).unwrap();
            fs::write(source.join("payload"), b"keep me").unwrap();
            let mut parents = vec![source.clone(), nested.clone()];
            #[cfg(unix)]
            {
                let alias = fixture.path().join("alias");
                std::os::unix::fs::symlink(&nested, &alias).unwrap();
                parents.push(alias);
            }
            for parent in parents {
                let destination = parent.join(format!("backup.{}", format.extension()));
                let error = create_archive(
                    &LocalFs,
                    &[VPath::from(source.as_path())],
                    &VPath::from(destination.as_path()),
                    format,
                    &mut ArchiveTask::new(&CancelToken::new()),
                )
                .unwrap_err();
                assert!(error.contains("outside"), "{format:?}: {error}");
                assert!(!destination.exists());
                assert_eq!(fs::read_dir(&nested).unwrap().count(), 0);
                assert_eq!(fs::read_dir(&source).unwrap().count(), 2);
                assert_eq!(fs::read(source.join("payload")).unwrap(), b"keep me");
            }
        }
    }

    #[test]
    fn cancellation_removes_partial_archives_and_keeps_existing_destinations() {
        for format in [
            ArchiveFormat::Zip,
            ArchiveFormat::Tar,
            ArchiveFormat::TarGz,
            ArchiveFormat::SevenZ,
        ] {
            let fixture = tempfile::tempdir().unwrap();
            let source = fixture.path().join("payload");
            fs::write(&source, vec![1; super::BUFFER_SIZE * 2]).unwrap();
            let destination = fixture.path().join(format!("test.{}", format.extension()));
            let control = dualpane_engine::JobControl::new();
            let mut task = ArchiveTask::with_progress(&control, |_| control.cancel());
            assert!(
                create_archive(
                    &LocalFs,
                    &[VPath::from(source.as_path())],
                    &VPath::from(destination.as_path()),
                    format,
                    &mut task
                )
                .is_err()
            );
            assert!(!destination.exists(), "{format:?}");
            assert_eq!(
                fs::read_dir(fixture.path()).unwrap().count(),
                1,
                "cancelled temporary output left behind: {format:?}"
            );
            fs::write(&destination, b"original archive").unwrap();
            let mut task = ArchiveTask::new(&CancelToken::new());
            assert!(
                create_archive(
                    &LocalFs,
                    &[VPath::from(source.as_path())],
                    &VPath::from(destination.as_path()),
                    format,
                    &mut task
                )
                .is_err()
            );
            assert_eq!(fs::read(&destination).unwrap(), b"original archive");
            assert_eq!(fs::read_dir(fixture.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn archive_readers_pause_and_cancel_between_chunks() {
        use std::io::Read;
        use std::time::Duration;
        let control = dualpane_engine::JobControl::new();
        control.pause();
        let worker_control = control.clone();
        let (ready, entered) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut task = ArchiveTask::with_progress(&worker_control, |_| {});
            let mut reader = super::ProgressReader {
                inner: &b"payload"[..],
                task: &mut task,
            };
            ready.send(()).unwrap();
            done.send(reader.read(&mut [0; 7])).unwrap();
        });
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(
            finished.recv_timeout(Duration::from_millis(80)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        control.cancel();
        assert!(
            finished
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .is_err()
        );
        worker.join().unwrap();
    }

    #[test]
    fn zip_round_trip_stays_inside_the_vfs() {
        let fixture = tempfile::tempdir().expect("fixture");
        let source = fixture.path().join("source");
        let destination = fixture.path().join("destination");
        fs::create_dir_all(source.join("nested")).expect("source tree");
        fs::create_dir_all(&destination).expect("destination");
        fs::write(source.join("nested/file.txt"), "archive payload").expect("payload");
        let archive = fixture.path().join("sample.zip");
        let cancel = CancelToken::new();

        create_archive(
            &LocalFs,
            &[VPath::from(source.as_path())],
            &VPath::from(archive.as_path()),
            ArchiveFormat::Zip,
            &mut ArchiveTask::new(&cancel),
        )
        .expect("create archive");
        extract_archive(
            &LocalFs,
            &VPath::from(archive.as_path()),
            &VPath::from(destination.as_path()),
            &mut ArchiveTask::new(&cancel),
        )
        .expect("extract archive");

        assert_eq!(
            fs::read_to_string(destination.join("source/nested/file.txt")).expect("read result"),
            "archive payload"
        );
    }

    #[test]
    fn sevenz_round_trip_stays_inside_the_vfs() {
        let fixture = tempfile::tempdir().expect("fixture");
        let source = fixture.path().join("source");
        let destination = fixture.path().join("destination");
        fs::create_dir_all(source.join("nested")).expect("source tree");
        fs::create_dir_all(&destination).expect("destination");
        fs::write(source.join("nested/file.txt"), "7z payload").expect("payload");
        let archive = fixture.path().join("sample.7z");
        let cancel = CancelToken::new();

        create_archive(
            &LocalFs,
            &[VPath::from(source.as_path())],
            &VPath::from(archive.as_path()),
            ArchiveFormat::SevenZ,
            &mut ArchiveTask::new(&cancel),
        )
        .expect("create archive");
        extract_archive(
            &LocalFs,
            &VPath::from(archive.as_path()),
            &VPath::from(destination.as_path()),
            &mut ArchiveTask::new(&cancel),
        )
        .expect("extract archive");

        assert_eq!(
            fs::read_to_string(destination.join("source/nested/file.txt")).expect("read result"),
            "7z payload"
        );
    }
}
