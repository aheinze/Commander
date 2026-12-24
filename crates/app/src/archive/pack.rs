//! Reads files and folders for a new or changed archive. The formats differ only
//! in how they store what is found.
use super::*;
use dualpane_core::{FileIdentity, Metadata};
use std::collections::HashMap;

pub(super) trait Packer {
    /// Whether names have to be text. TAR stores any name.
    const TEXT_NAMES: bool;

    fn folder(&mut self, name: &Path, metadata: &Metadata) -> Result<(), String>;

    fn file(
        &mut self,
        vfs: &dyn Vfs,
        source: &VPath,
        name: &Path,
        metadata: &Metadata,
        task: &mut ArchiveTask<'_>,
    ) -> Result<(), String>;

    fn symlink(&mut self, name: &Path, metadata: &Metadata, target: &Path) -> Result<(), String>;
}

pub(super) fn add_all(
    vfs: &dyn Vfs,
    packer: &mut impl Packer,
    sources: &[VPath],
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    let mut count = 0_usize;
    for source in sources {
        let Some(name) = source.file_name() else {
            return Err(tr!("Cannot archive filesystem root {source}", source));
        };
        count += add(vfs, packer, source, Path::new(name), task)?;
    }
    Ok(count)
}

pub(super) fn add<P: Packer>(
    vfs: &dyn Vfs,
    packer: &mut P,
    source: &VPath,
    name: &Path,
    task: &mut ArchiveTask<'_>,
) -> Result<usize, String> {
    task.check()
        .map_err(|_| tr("Archive cancelled").to_owned())?;
    let metadata = vfs.stat(source, false).map_err(|error| error.to_string())?;
    task.begin(source);
    if !safe_relative_path(name) {
        return Err(tr!("Unsafe archive path: {path}", path = name.display()));
    }
    if P::TEXT_NAMES && name.to_str().is_none() {
        task.skip(
            source.as_path(),
            tr("this format cannot store its name, but TAR can"),
        );
        return Ok(0);
    }
    let mut count = 1_usize;
    match metadata.kind {
        EntryKind::Directory => {
            packer.folder(name, &metadata)?;
            task.item_done();
            let entries = vfs
                .read_dir(source, &task.cancel)
                .map_err(|error| error.to_string())?;
            for entry in entries {
                let entry = entry.map_err(|error| error.to_string())?;
                count += add(
                    vfs,
                    packer,
                    &source.join_name(entry.name()),
                    &name.join(entry.name()),
                    task,
                )?;
            }
        }
        EntryKind::File => {
            packer.file(vfs, source, name, &metadata, task)?;
            task.item_done();
        }
        EntryKind::Symlink => match vfs.read_link(source) {
            Ok(target) if P::TEXT_NAMES && target.to_str().is_none() => {
                task.skip(
                    source.as_path(),
                    tr("this format cannot store where the link points, but TAR can"),
                );
                return Ok(0);
            }
            Ok(target) => {
                packer.symlink(name, &metadata, &target)?;
                task.item_done();
            }
            Err(error) => {
                task.skip(source.as_path(), &error.to_string());
                return Ok(0);
            }
        },
        _ => {
            task.skip(
                source.as_path(),
                tr("archives cannot hold pipes, sockets and devices"),
            );
            return Ok(0);
        }
    }
    Ok(count)
}

pub(super) struct ZipPacker<'a, 'o, W: Write + io::Seek> {
    pub archive: &'a mut ZipWriter<W>,
    pub options: FileOptions<'o>,
}

impl<W: Write + io::Seek> Packer for ZipPacker<'_, '_, W> {
    const TEXT_NAMES: bool = true;

    fn folder(&mut self, name: &Path, metadata: &Metadata) -> Result<(), String> {
        self.archive
            .add_directory(
                format!("{}/", name.display()),
                attributes::zip_options(self.options, metadata)?,
            )
            .map_err(|error| error.to_string())
    }

    fn file(
        &mut self,
        vfs: &dyn Vfs,
        source: &VPath,
        name: &Path,
        metadata: &Metadata,
        task: &mut ArchiveTask<'_>,
    ) -> Result<(), String> {
        self.archive
            .start_file(
                name.display(),
                attributes::zip_options(self.options, metadata)?,
            )
            .map_err(|error| error.to_string())?;
        copy_reader(
            vfs.open_read(source).map_err(|error| error.to_string())?,
            &mut *self.archive,
            task,
        )?;
        Ok(())
    }

    fn symlink(&mut self, name: &Path, metadata: &Metadata, target: &Path) -> Result<(), String> {
        self.archive
            .add_symlink(
                name.display(),
                target.display(),
                attributes::zip_options(self.options, metadata)?,
            )
            .map_err(|error| error.to_string())
    }
}

pub(super) struct SevenZPacker<'a, W: Write + io::Seek>(pub &'a mut SevenZWriter<W>);

impl<W: Write + io::Seek> Packer for SevenZPacker<'_, W> {
    const TEXT_NAMES: bool = true;

    fn folder(&mut self, name: &Path, metadata: &Metadata) -> Result<(), String> {
        self.0
            .push_archive_entry(
                attributes::sevenz_entry(&name.to_string_lossy(), metadata),
                None::<io::Empty>,
            )
            .map(drop)
            .map_err(|error| error.to_string())
    }

    fn file(
        &mut self,
        vfs: &dyn Vfs,
        source: &VPath,
        name: &Path,
        metadata: &Metadata,
        task: &mut ArchiveTask<'_>,
    ) -> Result<(), String> {
        let inner = vfs.open_read(source).map_err(|error| error.to_string())?;
        self.0
            .push_archive_entry(
                attributes::sevenz_entry(&name.to_string_lossy(), metadata),
                Some(ProgressReader { inner, task }),
            )
            .map(drop)
            .map_err(|error| error.to_string())
    }

    fn symlink(&mut self, name: &Path, metadata: &Metadata, target: &Path) -> Result<(), String> {
        self.0
            .push_archive_entry(
                attributes::sevenz_entry(&name.to_string_lossy(), metadata),
                Some(target.as_os_str().as_bytes()),
            )
            .map(drop)
            .map_err(|error| error.to_string())
    }
}

pub(super) struct TarPacker<'a, W: Write> {
    archive: &'a mut TarBuilder<W>,
    /// Where the contents of files with several names are.
    shared: HashMap<FileIdentity, PathBuf>,
}

impl<'a, W: Write> TarPacker<'a, W> {
    pub fn new(archive: &'a mut TarBuilder<W>) -> Self {
        Self {
            archive,
            shared: HashMap::new(),
        }
    }
}

impl<W: Write> Packer for TarPacker<'_, W> {
    const TEXT_NAMES: bool = false;

    fn folder(&mut self, name: &Path, metadata: &Metadata) -> Result<(), String> {
        self.archive
            .append_data(
                &mut attributes::tar_header(tar::EntryType::Directory, metadata),
                name,
                io::empty(),
            )
            .map_err(|error| error.to_string())
    }

    fn file(
        &mut self,
        vfs: &dyn Vfs,
        source: &VPath,
        name: &Path,
        metadata: &Metadata,
        task: &mut ArchiveTask<'_>,
    ) -> Result<(), String> {
        if metadata.hard_links.is_some_and(|links| links > 1)
            && let Some(identity) = metadata.identity
        {
            if let Some(first) = self.shared.get(&identity) {
                let mut header = attributes::tar_header(tar::EntryType::Link, metadata);
                return append_tar_link(self.archive, &mut header, name, first);
            }
            self.shared.insert(identity, name.to_owned());
        }
        let mut header = attributes::tar_header(tar::EntryType::Regular, metadata);
        header.set_size(metadata.size);
        let reader = Exactly {
            inner: vfs.open_read(source).map_err(|error| error.to_string())?,
            left: metadata.size,
            source,
        };
        self.archive
            .append_data(
                &mut header,
                name,
                ProgressReader {
                    inner: reader,
                    task,
                },
            )
            .map_err(|error| error.to_string())
    }

    fn symlink(&mut self, name: &Path, metadata: &Metadata, target: &Path) -> Result<(), String> {
        let mut header = attributes::tar_header(tar::EntryType::Symlink, metadata);
        append_tar_link(self.archive, &mut header, name, target)
    }
}

/// The header has room for 100 bytes. Longer targets need a record of their own.
pub(super) fn append_tar_link<W: Write>(
    archive: &mut TarBuilder<W>,
    header: &mut TarHeader,
    name: &Path,
    target: &Path,
) -> Result<(), String> {
    header.set_size(0);
    if header
        .set_link_name_literal(target.as_os_str().as_bytes())
        .is_ok()
    {
        archive.append_data(header, name, io::empty())
    } else {
        archive.append_link(header, name, target)
    }
    .map_err(|error| error.to_string())
}

/// TAR states the size of a file before its contents, so they have to match. A
/// file that grows meanwhile is stored as it was found, one that shrinks cannot be.
struct Exactly<'a, R> {
    inner: R,
    left: u64,
    source: &'a VPath,
}

impl<R: Read> Read for Exactly<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let length = usize::try_from(self.left)
            .unwrap_or(usize::MAX)
            .min(buffer.len());
        let count = self.inner.read(&mut buffer[..length])?;
        if count == 0 && length > 0 {
            return Err(io::Error::other(tr!(
                "{source} changed while it was being archived",
                source = self.source
            )));
        }
        self.left -= count as u64;
        Ok(count)
    }
}
