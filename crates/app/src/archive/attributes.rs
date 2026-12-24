//! Dates and permissions in the forms the archive formats store them.
use super::*;
use dualpane_core::{Metadata, Timestamp};
use relm4::gtk::glib;
use zip::{ExtraField, read::ZipFile, write::FullFileOptions};

const TYPE_MASK: u32 = 0o170_000;
const LINK_TYPE: u32 = 0o120_000;
/// Marks a Unix mode in the upper half of a 7Z entry's Windows attributes.
const SEVENZ_UNIX: u32 = 0x8000;
/// Seconds from 1601, where Windows file times start, to 1970.
const WINDOWS_EPOCH: i64 = 11_644_473_600;
const EXTENDED_TIMESTAMP: u16 = 0x5455;
/// Below the 4 GiB limit of a plain ZIP entry, which also counts what a growing
/// file, incompressible data and encryption add.
const LARGE_ZIP_ENTRY: u64 = 4_000_000_000;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Attributes {
    pub mode: Option<u32>,
    pub modified: Option<Timestamp>,
}

const fn whole(seconds: i64) -> Timestamp {
    Timestamp {
        seconds,
        nanoseconds: 0,
    }
}

const fn from_windows(ticks: u64) -> Timestamp {
    Timestamp {
        seconds: (ticks / 10_000_000) as i64 - WINDOWS_EPOCH,
        nanoseconds: (ticks % 10_000_000) as u32 * 100,
    }
}

fn to_windows(time: Timestamp) -> Option<u64> {
    u64::try_from(time.seconds.checked_add(WINDOWS_EPOCH)?)
        .ok()?
        .checked_mul(10_000_000)?
        .checked_add(u64::from(time.nanoseconds / 100))
}

/// ZIP dates are local times without a zone.
fn from_dos(time: zip::DateTime) -> Option<Timestamp> {
    glib::DateTime::from_local(
        time.year().into(),
        time.month().into(),
        time.day().into(),
        time.hour().into(),
        time.minute().into(),
        time.second().into(),
    )
    .ok()
    .map(|time| whole(time.to_unix()))
}

fn to_dos(seconds: i64) -> Option<zip::DateTime> {
    let time = glib::DateTime::from_unix_local(seconds).ok()?;
    zip::DateTime::from_date_and_time(
        time.year().try_into().ok()?,
        time.month().try_into().ok()?,
        time.day_of_month().try_into().ok()?,
        time.hour().try_into().ok()?,
        time.minute().try_into().ok()?,
        time.second().try_into().ok()?,
    )
    .ok()
}

impl Attributes {
    pub fn of_zip<R: Read>(entry: &ZipFile<'_, R>) -> Self {
        let modified = entry
            .extra_data_fields()
            .find_map(|field| match field {
                ExtraField::ExtendedTimestamp(time) => time.mod_time().map(|t| whole(t.into())),
                ExtraField::Ntfs(time) => Some(from_windows(time.mtime())),
            })
            .or_else(|| entry.last_modified().and_then(from_dos));
        Self {
            mode: entry.unix_mode(),
            modified,
        }
    }

    pub fn of_tar(header: &TarHeader) -> Self {
        Self {
            mode: header.mode().ok(),
            modified: header
                .mtime()
                .ok()
                .and_then(|seconds| seconds.try_into().ok())
                .map(whole),
        }
    }

    pub fn of_sevenz(entry: &SevenZEntry) -> Self {
        Self {
            mode: (entry.has_windows_attributes && entry.windows_attributes & SEVENZ_UNIX != 0)
                .then_some(entry.windows_attributes >> 16),
            modified: entry
                .has_last_modified_date
                .then(|| from_windows(entry.last_modified_date.into())),
        }
    }

    pub fn is_link(self) -> bool {
        self.mode.is_some_and(|mode| mode & TYPE_MASK == LINK_TYPE)
    }

    pub fn dos_date(self) -> Option<zip::DateTime> {
        to_dos(self.modified?.seconds)
    }

    /// Gives an extracted item its permissions and date. Like tar and unzip, this
    /// leaves out special bits and what the umask denies. The owner keeps enough
    /// access to read, fill and remove what was extracted.
    pub fn apply(self, vfs: &dyn Vfs, path: &VPath, kind: EntryKind) {
        let mode = self.mode.map(|mode| {
            let allowed = dualpane_platform::default_creation_mode(true).unwrap_or(0o755);
            mode & allowed
                | if kind == EntryKind::Directory {
                    0o700
                } else {
                    0o400
                }
        });
        let metadata = Metadata {
            kind,
            identity: None,
            size: 0,
            allocated_size: 0,
            modified: self.modified,
            created: None,
            accessed: self.modified,
            mode,
            owner: None,
            group: None,
            hard_links: None,
        };
        // The item stands in for its own source: there are no other attributes to copy.
        match vfs.preserve_metadata(path, path, &metadata) {
            Ok(warnings) => {
                for warning in warnings {
                    tracing::debug!(%path, %warning, "archive attributes not restored");
                }
            }
            Err(error) => tracing::debug!(%path, %error, "archive attributes not restored"),
        }
    }
}

/// A folder that is made inside an archive has no original to take these from.
pub(super) fn new_folder() -> Metadata {
    Metadata {
        kind: EntryKind::Directory,
        identity: None,
        size: 0,
        allocated_size: 0,
        modified: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|now| whole(now.as_secs() as i64)),
        created: None,
        accessed: None,
        mode: dualpane_platform::default_creation_mode(true).or(Some(0o755)),
        owner: None,
        group: None,
        hard_links: None,
    }
}

pub(super) fn zip_options<'a>(
    options: FileOptions<'a>,
    metadata: &Metadata,
) -> Result<FullFileOptions<'a>, String> {
    let mut options = options.large_file(metadata.size >= LARGE_ZIP_ENTRY);
    if let Some(mode) = metadata.mode {
        options = options.unix_permissions(mode);
    }
    if let Some(time) = metadata.modified.and_then(|time| to_dos(time.seconds)) {
        options = options.last_modified_time(time);
    }
    dated(options.into_full_options(), metadata.modified)
}

/// Adds the exact date, which readers prefer over the coarse local one.
pub(super) fn dated(
    mut options: FullFileOptions<'_>,
    modified: Option<Timestamp>,
) -> Result<FullFileOptions<'_>, String> {
    if let Some(Ok(seconds)) = modified.map(|time| u32::try_from(time.seconds)) {
        let mut field = vec![1];
        field.extend(seconds.to_le_bytes());
        options
            .add_extra_data(EXTENDED_TIMESTAMP, field, false)
            .map_err(|error| error.to_string())?;
    }
    Ok(options)
}

pub(super) fn tar_header(kind: tar::EntryType, metadata: &Metadata) -> TarHeader {
    let mut header = TarHeader::new_gnu();
    header.set_entry_type(kind);
    header.set_size(0);
    let usual = if kind.is_dir() { 0o755 } else { 0o644 };
    header.set_mode(metadata.mode.unwrap_or(usual) & 0o7777);
    header.set_mtime(
        metadata
            .modified
            .map_or(0, |time| time.seconds.max(0) as u64),
    );
    header
}

pub(super) fn sevenz_entry(name: &str, metadata: &Metadata) -> SevenZEntry {
    let (mut entry, kind) = match metadata.kind {
        EntryKind::Directory => (SevenZEntry::new_directory(name), 0o040_000),
        EntryKind::Symlink => (SevenZEntry::new_file(name), LINK_TYPE),
        _ => (SevenZEntry::new_file(name), 0o100_000),
    };
    // sevenz-rust2 0.20.2 writes the opposite of this bit, which tells 7-Zip to
    // delete the folder instead of creating it.
    entry.is_anti_item = entry.is_directory;
    if let Some(mode) = metadata.mode {
        let windows = if entry.is_directory { 0x10 } else { 0x20 };
        entry.has_windows_attributes = true;
        entry.windows_attributes = (kind | mode & 0o7777) << 16 | SEVENZ_UNIX | windows;
    }
    if let Some(ticks) = metadata.modified.and_then(to_windows) {
        entry.has_last_modified_date = true;
        entry.last_modified_date = ticks.into();
    }
    entry
}
