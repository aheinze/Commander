//! Writes archive entries below one folder. Nothing is written through a link:
//! every parent must be a real folder, and links from the archive come last.
use super::{attributes::Attributes, *};
use dualpane_core::Timestamp;
use std::collections::{BTreeMap, HashSet};

pub(super) struct Unpacker<'a> {
    vfs: &'a dyn Vfs,
    root: &'a VPath,
    /// The archive's own date stands in where an entry has none. Its contents
    /// cannot be newer, which the time of extraction would claim.
    archive_date: Option<Timestamp>,
    files: HashSet<PathBuf>,
    folders: HashSet<PathBuf>,
    created_folders: BTreeMap<PathBuf, Option<Attributes>>,
    links: BTreeMap<PathBuf, (PathBuf, Attributes)>,
    count: usize,
}

impl<'a> Unpacker<'a> {
    pub fn new(vfs: &'a dyn Vfs, source: &VPath, root: &'a VPath) -> Self {
        Self {
            vfs,
            root,
            archive_date: vfs.stat(source, true).ok().and_then(|meta| meta.modified),
            files: HashSet::new(),
            folders: HashSet::new(),
            created_folders: BTreeMap::new(),
            links: BTreeMap::new(),
            count: 0,
        }
    }

    pub fn path(&self, relative: &Path) -> VPath {
        VPath::new(self.root.as_path().join(relative))
    }

    fn done(&mut self, task: &mut ArchiveTask<'_>) {
        task.item_done();
        self.count = self.count.saturating_add(1);
    }

    fn folder(&mut self, relative: &Path) -> Result<(), String> {
        if relative.as_os_str().is_empty() || self.folders.contains(relative) {
            return Ok(());
        }
        if let Some(parent) = relative.parent() {
            self.folder(parent)?;
        }
        let path = self.path(relative);
        match self.vfs.stat(&path, false) {
            Ok(metadata) if metadata.kind == EntryKind::Directory => {}
            Ok(_) => {
                return Err(tr!(
                    "Cannot extract into {path} because it is not a folder",
                    path
                ));
            }
            Err(error) if error.io_kind() == Some(io::ErrorKind::NotFound) => {
                self.vfs
                    .create_dir(&path)
                    .map_err(|error| error.to_string())?;
                self.created_folders.insert(relative.to_owned(), None);
            }
            Err(error) => return Err(error.to_string()),
        }
        self.folders.insert(relative.to_owned());
        Ok(())
    }

    /// The last entry of a name counts, as in every TAR reader. Only files from
    /// this archive are replaced, never one that was there before.
    fn replace(&mut self, relative: &Path) -> Result<(), String> {
        let replaced = if self.files.remove(relative) {
            self.vfs
                .remove(&self.path(relative), EntryKind::File)
                .map_err(|error| error.to_string())?;
            true
        } else {
            self.links.remove(relative).is_some()
        };
        if replaced {
            self.count -= 1;
        }
        Ok(())
    }

    pub fn directory(
        &mut self,
        relative: &Path,
        attributes: Attributes,
        task: &mut ArchiveTask<'_>,
    ) -> Result<(), String> {
        self.folder(relative)?;
        if let Some(created) = self.created_folders.get_mut(relative) {
            *created = Some(attributes);
        }
        self.done(task);
        Ok(())
    }

    pub fn file(
        &mut self,
        relative: &Path,
        size: u64,
        sparse: bool,
        mut attributes: Attributes,
        reader: impl Read,
        task: &mut ArchiveTask<'_>,
    ) -> Result<(), String> {
        self.replace(relative)?;
        if let Some(parent) = relative.parent() {
            self.folder(parent)?;
        }
        let path = self.path(relative);
        let mut writer = self
            .vfs
            .create_write(&path, SizeHint::Exact(size))
            .map_err(|error| error.to_string())?;
        self.files.insert(relative.to_owned());
        let local = self.vfs.local_file(&path).is_some();
        // Keep a private file private while it is being written.
        if local
            && let Some(mode) = attributes.mode
            && mode & 0o077 == 0
        {
            let _ = self.vfs.set_mode(&path, mode & 0o700 | 0o600);
        }
        if sparse && local {
            copy_sparse(reader, &mut writer, task)?;
        } else {
            copy_reader(reader, &mut writer, task)?;
        }
        writer.flush().map_err(|error| error.to_string())?;
        drop(writer);
        attributes.modified = attributes.modified.or(self.archive_date);
        attributes.apply(self.vfs, &path, EntryKind::File);
        self.done(task);
        Ok(())
    }

    /// Links wait for [`Self::finish`], so that no entry can be written through one.
    pub fn symlink(
        &mut self,
        relative: &Path,
        target: PathBuf,
        attributes: Attributes,
        task: &mut ArchiveTask<'_>,
    ) -> Result<(), String> {
        self.replace(relative)?;
        if stays_inside(relative, &target) {
            self.links.insert(relative.to_owned(), (target, attributes));
            self.done(task);
        } else {
            task.skip(relative, tr("the link points outside the archive"));
        }
        Ok(())
    }

    pub fn hard_link(
        &mut self,
        relative: &Path,
        target: &Path,
        task: &mut ArchiveTask<'_>,
    ) -> Result<(), String> {
        let target: PathBuf = target
            .components()
            .filter(|part| *part != Component::CurDir)
            .collect();
        if target == relative {
            return Ok(());
        }
        if let Some((link, attributes)) = self.links.get(&target).cloned() {
            self.replace(relative)?;
            self.links.insert(relative.to_owned(), (link, attributes));
        } else if self.files.contains(&target) {
            self.replace(relative)?;
            if let Some(parent) = relative.parent() {
                self.folder(parent)?;
            }
            let (original, path) = (self.path(&target), self.path(relative));
            // Drives without hard links get a copy.
            if self.vfs.hard_link(&original, &path).is_err() {
                let metadata = self
                    .vfs
                    .stat(&original, false)
                    .map_err(|error| error.to_string())?;
                let mut writer = self
                    .vfs
                    .create_write(&path, SizeHint::Exact(metadata.size))
                    .map_err(|error| error.to_string())?;
                let reader = self
                    .vfs
                    .open_read(&original)
                    .map_err(|error| error.to_string())?;
                copy_reader(reader, &mut writer, task)?;
                writer.flush().map_err(|error| error.to_string())?;
                drop(writer);
                Attributes {
                    mode: metadata.mode,
                    modified: metadata.modified,
                }
                .apply(self.vfs, &path, EntryKind::File);
            }
            self.files.insert(relative.to_owned());
        } else {
            task.skip(relative, tr("the file it links to is missing"));
            return Ok(());
        }
        self.done(task);
        Ok(())
    }

    /// Creates the links and gives folders their attributes, which adding
    /// contents would change again.
    pub fn finish(mut self, task: &mut ArchiveTask<'_>) -> Result<usize, String> {
        for (relative, (target, attributes)) in std::mem::take(&mut self.links) {
            task.check()
                .map_err(|_| tr("Extraction cancelled").to_owned())?;
            let path = self.path(&relative);
            let created = relative
                .parent()
                .map_or(Ok(()), |parent| self.folder(parent))
                .and_then(|()| {
                    self.vfs
                        .create_symlink(&VPath::new(target), &path)
                        .map_err(|error| error.to_string())
                });
            match created {
                Ok(()) => attributes.apply(self.vfs, &path, EntryKind::Symlink),
                Err(error) => {
                    self.count -= 1;
                    task.skip(&relative, &error);
                }
            }
        }
        // A folder sorts before what it contains.
        for (relative, attributes) in self.created_folders.iter().rev() {
            if let Some(attributes) = attributes {
                attributes.apply(self.vfs, &self.path(relative), EntryKind::Directory);
            }
        }
        Ok(self.count)
    }
}

/// Whether a link can only lead to something below the folder of the archive.
/// Its parents are real folders, so leading `..` steps go where they say. After
/// that, a `..` could follow another link and is refused.
fn stays_inside(link: &Path, target: &Path) -> bool {
    let mut depth = link.components().count().saturating_sub(1);
    let mut descended = false;
    for part in target.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(_) => descended = true,
            Component::ParentDir if !descended && depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    !target.as_os_str().is_empty()
}

/// Leaves blocks of zeros as holes instead of filling the drive with them.
fn copy_sparse(
    mut reader: impl Read,
    mut writer: impl Write + io::Seek,
    task: &mut ArchiveTask<'_>,
) -> Result<(), String> {
    let mut buffer = vec![0_u8; BUFFER_SIZE];
    let mut hole = 0_u64;
    let mut copy = |reader: &mut dyn Read| -> Result<bool, String> {
        task.check()
            .map_err(|_| tr("Archive operation cancelled").to_owned())?;
        let count = reader
            .read(&mut buffer)
            .map_err(|error| error.to_string())?;
        let data = &buffer[..count];
        if data.iter().all(|byte| *byte == 0) {
            hole += count as u64;
            // A hole at the very end needs a last byte to give the file its size.
            if count == 0 && hole > 0 {
                writer
                    .seek(io::SeekFrom::Current(hole as i64 - 1))
                    .and_then(|_| writer.write_all(&[0]))
                    .map_err(|error| error.to_string())?;
            }
        } else {
            writer
                .seek(io::SeekFrom::Current(hole as i64))
                .and_then(|_| writer.write_all(data))
                .map_err(|error| error.to_string())?;
            hole = 0;
        }
        task.advanced(count as u64);
        Ok(count > 0)
    };
    while copy(&mut reader)? {}
    Ok(())
}

/// PAX archives describe a sparse file in extra records. The entry then holds
/// only the parts with data, partly after a list of where they belong.
pub(super) struct PaxSparse {
    pub name: Option<PathBuf>,
    pub size: u64,
    parts: Option<Vec<(u64, u64)>>,
}

impl PaxSparse {
    pub fn of<R: Read>(entry: &mut tar::Entry<'_, R>) -> Result<Option<Self>, String> {
        let invalid = || tr("The archive describes a sparse file incorrectly").to_owned();
        let Some(records) = entry.pax_extensions().map_err(|error| error.to_string())? else {
            return Ok(None);
        };
        let (mut name, mut size, mut listed, mut sparse) = (None, None, false, false);
        let mut numbers = Vec::new();
        for record in records {
            let record = record.map_err(|error| error.to_string())?;
            let Some(key) = record
                .key()
                .ok()
                .and_then(|key| key.strip_prefix("GNU.sparse."))
            else {
                continue;
            };
            sparse = true;
            if key == "name" {
                name = Some(PathBuf::from(OsStr::from_bytes(record.value_bytes())));
                continue;
            }
            let value = record.value().map_err(|_| invalid())?;
            match key {
                "major" => listed = value == "1",
                "size" | "realsize" => size = Some(value.parse().map_err(|_| invalid())?),
                "map" => {
                    for number in value.split(',') {
                        numbers.push(number.parse().map_err(|_| invalid())?);
                    }
                }
                "offset" | "numbytes" => numbers.push(value.parse().map_err(|_| invalid())?),
                _ => {}
            }
        }
        if !sparse {
            return Ok(None);
        }
        Ok(Some(Self {
            name,
            size: size.ok_or_else(invalid)?,
            parts: (!listed).then(|| pairs(&numbers)),
        }))
    }

    /// The file as it was, with its holes filled by zeros.
    pub fn expand<R: Read>(self, mut stored: R) -> Result<impl Read, String> {
        let parts = match self.parts {
            Some(parts) => parts,
            None => read_parts(&mut stored)?,
        };
        let mut position = 0;
        let mut plan = Vec::with_capacity(parts.len() + 1);
        for (offset, length) in parts {
            let end = offset.checked_add(length).filter(|end| *end <= self.size);
            let (Some(end), true) = (end, offset >= position) else {
                return Err(tr("The archive describes a sparse file incorrectly").into());
            };
            plan.push((offset - position, length));
            position = end;
        }
        plan.push((self.size - position, 0));
        Ok(SparseReader {
            stored,
            plan: plan.into_iter(),
            zeros: 0,
            data: 0,
        })
    }
}

fn pairs(numbers: &[u64]) -> Vec<(u64, u64)> {
    let (pairs, _) = numbers.as_chunks::<2>();
    pairs
        .iter()
        .map(|&[start, length]| (start, length))
        .collect()
}

/// Reads the count and the positions, one number per line, up to the next block.
fn read_parts(stored: &mut impl Read) -> Result<Vec<(u64, u64)>, String> {
    let mut read = 0_usize;
    let mut block = [0_u8; 512];
    let mut number = || -> Result<u64, String> {
        let mut value = 0_u64;
        loop {
            if read.is_multiple_of(block.len()) {
                stored
                    .read_exact(&mut block)
                    .map_err(|error| error.to_string())?;
            }
            let byte = block[read % block.len()];
            read += 1;
            value = match byte {
                b'\n' => return Ok(value),
                b'0'..=b'9' => value
                    .checked_mul(10)
                    .and_then(|value| value.checked_add(u64::from(byte - b'0'))),
                _ => None,
            }
            .ok_or_else(|| tr("The archive describes a sparse file incorrectly").to_owned())?;
        }
    };
    let count = number()?;
    let mut parts = Vec::new();
    for _ in 0..count {
        parts.push((number()?, number()?));
    }
    Ok(parts)
}

struct SparseReader<R> {
    stored: R,
    plan: std::vec::IntoIter<(u64, u64)>,
    zeros: u64,
    data: u64,
}

impl<R: Read> Read for SparseReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.zeros == 0 && self.data == 0 {
            let Some((zeros, data)) = self.plan.next() else {
                return Ok(0);
            };
            (self.zeros, self.data) = (zeros, data);
        }
        let limit = |left: u64| {
            usize::try_from(left)
                .unwrap_or(usize::MAX)
                .min(buffer.len())
        };
        if self.zeros > 0 {
            let count = limit(self.zeros);
            buffer[..count].fill(0);
            self.zeros -= count as u64;
            return Ok(count);
        }
        let count = limit(self.data);
        let count = self.stored.read(&mut buffer[..count])?;
        if count == 0 && !buffer.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.data -= count as u64;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_must_stay_below_the_archive_folder() {
        for (link, target, inside) in [
            ("a", "b", true),
            ("d/a", "../b", true),
            ("d/e/a", "./../../x/y", true),
            ("d/a", ".", true),
            ("a", "../b", false),
            ("d/a", "../../b", false),
            ("a", "/etc/passwd", false),
            // `d` may itself be a link to the folder it is in.
            ("a", "d/d/../..", false),
            ("a", "", false),
        ] {
            assert_eq!(
                stays_inside(Path::new(link), Path::new(target)),
                inside,
                "{link} -> {target}"
            );
        }
    }
}
