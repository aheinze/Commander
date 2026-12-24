//! Small formatting and path helpers shared across the application modules.

use super::*;

pub(super) fn overridden_session(
    saved: &PaneSession,
    override_path: Option<&VPath>,
) -> PaneSession {
    override_path.map_or_else(
        || saved.clone(),
        |path| PaneSession {
            tabs: vec![path.to_storage_string()],
            active_tab: 0,
            view_mode: saved.view_mode,
            sort_key: saved.sort_key,
            sort_descending: saved.sort_descending,
            show_hidden: saved.show_hidden,
            ..saved.clone()
        },
    )
}

pub(super) fn home_path() -> VPath {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .map_or_else(|| VPath::from("/"), VPath::from)
}

/// The name of a tag color inside a sentence.
pub(super) fn tag_name(color: &str) -> &str {
    match color {
        "red" => tr_c("Color tag", "red"),
        "orange" => tr_c("Color tag", "orange"),
        "yellow" => tr_c("Color tag", "yellow"),
        "green" => tr_c("Color tag", "green"),
        "blue" => tr_c("Color tag", "blue"),
        "purple" => tr_c("Color tag", "purple"),
        _ => color,
    }
}

pub(super) fn display_name(name: &OsStr) -> String {
    name.to_str().map_or_else(
        || tr!("{name}  [invalid UTF-8]", name = name.to_string_lossy()),
        str::to_owned,
    )
}

pub(super) fn estimated_grid_columns(width: i32) -> u32 {
    const GRID_HORIZONTAL_PADDING: i32 = 36;
    // The card's label can be 18 monospace characters wide, so its allocated
    // footprint is wider than the CSS minimum even for short filenames.
    const CARD_EXTENT: i32 = 152;
    u32::try_from((width - GRID_HORIZONTAL_PADDING).max(0) / CARD_EXTENT)
        .unwrap_or_default()
        .clamp(1, 12)
}

pub(super) fn miller_scroll_target(
    previous: f64,
    lower: f64,
    upper: f64,
    page_size: f64,
    reveal_new_column: bool,
) -> f64 {
    let maximum = (upper - page_size).max(lower);
    if reveal_new_column {
        maximum
    } else {
        previous.clamp(lower, maximum)
    }
}

pub(super) fn format_size(size: u64, kind: EntryKind) -> String {
    if kind == EntryKind::Directory {
        return "—".to_owned();
    }
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1_024.0 && unit + 1 < UNITS.len() {
        value /= 1_024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{} {}", i18n::decimal(value), UNITS[unit])
    }
}

pub(super) fn valid_file_name(name: &str) -> bool {
    let mut components = std::path::Path::new(name).components();
    !name.is_empty()
        && matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none()
}

pub(super) fn is_archive_path(path: &VPath) -> bool {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.ends_with(".zip")
        || name.ends_with(".7z")
        || name.ends_with(".tar")
        || name.ends_with(".tar.gz")
        || name.ends_with(".tgz")
}

pub(super) fn launch_custom_tool(
    tool: &CustomToolSession,
    paths: &[VPath],
) -> Result<String, String> {
    let tokens = shlex::split(&tool.command)
        .ok_or_else(|| tr!("{name} has invalid command quoting", name = tool.name))?;
    if tokens.is_empty() {
        return Err(tr!("{name} has an empty command", name = tool.name));
    }
    let launch = |path: &VPath, include_all: bool| -> Result<(), String> {
        let mut expanded = Vec::new();
        for token in &tokens {
            if token == "%paths%" && include_all {
                expanded.extend(paths.iter().map(|path| path.as_path().into()));
            } else {
                expanded.push(expand_placeholders(token, path));
            }
        }
        let (program, arguments) = expanded
            .split_first()
            .ok_or_else(|| tr!("{name} has an empty command", name = tool.name))?;
        launch_detached(Command::new(program).args(arguments))
            .map_err(|error| tr!("Could not launch {name}: {error}", name = tool.name, error))
    };
    if tokens.iter().any(|token| token == "%paths%") {
        let first = paths
            .first()
            .ok_or_else(|| tr("No selected paths").to_owned())?;
        launch(first, true)?;
    } else {
        for path in paths {
            launch(path, false)?;
        }
    }
    Ok(tr_n!(
        count = paths.len(),
        "Launched {name} for {count} item",
        "Launched {name} for {count} items",
        name = tool.name
    ))
}

/// Fills in the file, as the bytes it is really called. A placeholder that is
/// part of a file name stays as it is.
fn expand_placeholders(token: &str, path: &VPath) -> OsString {
    let parent = path.parent();
    let values = [
        ("%path%", path.as_path().as_os_str()),
        ("%paths%", path.as_path().as_os_str()),
        ("%name%", path.file_name().unwrap_or_default()),
        (
            "%parent%",
            parent
                .as_ref()
                .map_or(OsStr::new(""), |parent| parent.as_path().as_os_str()),
        ),
    ];
    let mut expanded = OsString::new();
    let mut rest = token;
    while let Some(start) = rest.find('%') {
        expanded.push(&rest[..start]);
        rest = &rest[start..];
        if let Some((placeholder, value)) = values.iter().find(|(name, _)| rest.starts_with(name)) {
            expanded.push(value);
            rest = &rest[placeholder.len()..];
        } else {
            expanded.push("%");
            rest = &rest[1..];
        }
    }
    expanded.push(rest);
    expanded
}

/// Starts another program and collects it when it ends, or it would stay in the
/// process list until Commander quits.
pub(super) fn launch_detached(command: &mut Command) -> std::io::Result<()> {
    let mut child = command.spawn()?;
    let _ = thread::Builder::new()
        .name("commander-launched".to_owned())
        .spawn(move || child.wait());
    Ok(())
}

pub(super) fn wildcard_matches(pattern: &str, candidate: &str) -> bool {
    // Characters, not bytes: “?” stands for one of them, also in “ä”.
    let pattern: Vec<char> = pattern.chars().collect();
    let candidate: Vec<char> = candidate.chars().collect();
    let (mut pattern_index, mut candidate_index) = (0, 0);
    let (mut star, mut star_candidate) = (None, 0);
    while candidate_index < candidate.len() {
        if pattern
            .get(pattern_index)
            .is_some_and(|wanted| *wanted == '?' || Some(wanted) == candidate.get(candidate_index))
        {
            pattern_index += 1;
            candidate_index += 1;
        } else if pattern.get(pattern_index) == Some(&'*') {
            star = Some(pattern_index);
            pattern_index += 1;
            star_candidate = candidate_index;
        } else if let Some(star_index) = star {
            pattern_index = star_index + 1;
            star_candidate += 1;
            candidate_index = star_candidate;
        } else {
            return false;
        }
    }
    pattern[pattern_index..].iter().all(|wanted| *wanted == '*')
}

pub(super) fn format_timestamp(seconds: i64) -> String {
    glib::DateTime::from_unix_local(seconds)
        .map_or_else(|_| seconds.to_string(), |value| Moment::of(&value).date())
}

/// The parts of a date, in the language of the interface.
struct Moment {
    day: String,
    month: &'static str,
    year: i32,
    time: String,
}

impl Moment {
    fn of(value: &glib::DateTime) -> Self {
        Self {
            day: format!("{:02}", value.day_of_month()),
            month: match value.month() {
                1 => tr_c("Short month name", "Jan"),
                2 => tr_c("Short month name", "Feb"),
                3 => tr_c("Short month name", "Mar"),
                4 => tr_c("Short month name", "Apr"),
                5 => tr_c("Short month name", "May"),
                6 => tr_c("Short month name", "Jun"),
                7 => tr_c("Short month name", "Jul"),
                8 => tr_c("Short month name", "Aug"),
                9 => tr_c("Short month name", "Sep"),
                10 => tr_c("Short month name", "Oct"),
                11 => tr_c("Short month name", "Nov"),
                _ => tr_c("Short month name", "Dec"),
            },
            year: value.year(),
            time: format!("{:02}:{:02}", value.hour(), value.minute()),
        }
    }

    fn date(self) -> String {
        let Self {
            day, month, year, ..
        } = self;
        tr!("{day} {month} {year}", day, month, year)
    }

    fn date_and_time(self) -> String {
        let Self {
            day,
            month,
            year,
            time,
        } = self;
        tr!("{day} {month} {year}, {time}", day, month, year, time)
    }
}

/// The local calendar day, for noticing when "today" is over.
pub(super) fn local_day() -> i32 {
    glib::DateTime::now_local().map_or(0, |now| now.year() * 1_000 + now.day_of_year())
}

/// A date short enough for a list column. Recent files carry the time, older
/// ones the year.
pub(super) fn format_listed(seconds: i64) -> String {
    glib::DateTime::now_local().map_or_else(
        |_| format_timestamp(seconds),
        |now| format_relative_to(seconds, &now),
    )
}

fn format_relative_to(seconds: i64, now: &glib::DateTime) -> String {
    const HALF_A_YEAR: i64 = 182 * 24 * 60 * 60;
    let Ok(value) = glib::DateTime::from_unix_local(seconds) else {
        return seconds.to_string();
    };
    let moment = Moment::of(&value);
    if value.ymd() == now.ymd() {
        tr!("Today, {time}", time = moment.time)
    } else if (0..HALF_A_YEAR).contains(&(now.to_unix() - seconds)) {
        let Moment {
            day, month, time, ..
        } = moment;
        tr!("{day} {month}, {time}", day, month, time)
    } else {
        moment.date()
    }
}

/// Date and time, for telling two versions of a file apart.
pub(super) fn format_moment(seconds: i64) -> String {
    glib::DateTime::from_unix_local(seconds).map_or_else(
        |_| seconds.to_string(),
        |value| Moment::of(&value).date_and_time(),
    )
}

pub(super) fn format_mode(mode: u32) -> String {
    let mut symbolic = String::with_capacity(9);
    for (bit, character) in [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ] {
        symbolic.push(if mode & bit == bit { character } else { '-' });
    }
    format!("{symbolic} · {:04o}", mode & 0o7777)
}

pub(super) fn item_count(count: usize) -> String {
    tr_n!(count, "{count} item", "{count} items")
}

/// The line that sums up a selection in the pane status and in the inspector.
pub(super) fn selection_summary(marked: bool, count: usize, size: &str) -> String {
    if marked {
        tr!("{count} marked · {size}", count, size)
    } else {
        tr!("{count} selected · {size}", count, size)
    }
}

pub(super) fn permission_triplet(mode: u32, shift: u32) -> String {
    let value = (mode >> shift) & 0o7;
    format!(
        "{}  {}  {}",
        if value & 0o4 != 0 { "R" } else { "·" },
        if value & 0o2 != 0 { "W" } else { "·" },
        if value & 0o1 != 0 { "X" } else { "·" }
    )
}

pub(super) fn preview_type_label(preview: &Preview) -> String {
    match &preview.payload {
        PreviewPayload::Directory => tr("Folder").to_owned(),
        PreviewPayload::Table(document) => tr!("{format} spreadsheet", format = document.format),
        PreviewPayload::Markdown { .. } => tr("Markdown document").to_owned(),
        PreviewPayload::Image { .. } => tr("Image").to_owned(),
        PreviewPayload::Pdf(document) => {
            tr_n!(
                count = document.pages.len(),
                "PDF document · {count} page",
                "PDF document · {count} pages"
            )
        }
        PreviewPayload::Text {
            language: "Text", ..
        } => tr("Plain text").to_owned(),
        PreviewPayload::Text { language, .. } => tr!("{language} source", language),
        PreviewPayload::Media { kind, .. } => tr(kind).to_owned(),
        PreviewPayload::Unsupported => entry_kind_label(preview.metadata.kind).to_owned(),
    }
}

pub(super) fn entry_kind_label(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::Directory => tr("Folder"),
        EntryKind::File => tr("File"),
        EntryKind::Symlink => tr("Symbolic link"),
        EntryKind::Fifo => tr("Named pipe"),
        EntryKind::Socket => tr("Socket"),
        EntryKind::CharacterDevice => tr("Character device"),
        EntryKind::BlockDevice => tr("Block device"),
        EntryKind::Unknown => tr("Item"),
    }
}

pub(super) fn job_kind_label(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Copy => tr("Copy"),
        JobKind::Move => tr("Move"),
        JobKind::Trash => tr("Move to Trash"),
        JobKind::DeletePermanent => tr("Delete"),
    }
}

pub(super) fn relative_log_time(timestamp: SystemTime) -> String {
    let seconds = timestamp
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    i64::try_from(seconds)
        .ok()
        .and_then(|seconds| glib::DateTime::from_unix_local(seconds).ok())
        .and_then(|datetime| datetime.format("%H:%M:%S").ok())
        .map_or_else(|| "—".to_owned(), |value| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_tools_get_the_real_file_names_and_do_not_linger() {
        use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
        let folder = tempfile::tempdir().unwrap();
        let name = OsString::from_vec(b"Caf\xe9 %name%.txt".to_vec());
        let path = VPath::from(folder.path().join(&name));
        assert_eq!(
            expand_placeholders("100% %name%|%parent%|%other%", &path).as_bytes(),
            [
                b"100% ",
                name.as_bytes(),
                b"|",
                folder.path().as_os_str().as_bytes(),
                b"|%other%"
            ]
            .concat()
        );

        let output = folder.path().join("arguments");
        let tool = CustomToolSession {
            name: "Record".to_owned(),
            command: format!(
                "sh -c 'echo $$ > \"$0.pid\"; printf \"%s\\n\" \"$@\" > \"$0.new\"; mv \"$0.new\" \"$0\"' {} %path% %paths%",
                output.display()
            ),
            applies_to: "both".to_owned(),
            extensions: String::new(),
            enabled: true,
        };
        launch_custom_tool(&tool, std::slice::from_ref(&path)).unwrap();
        let ended = |ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !ready() {
                assert!(Instant::now() < deadline, "the tool did not end");
                thread::sleep(Duration::from_millis(5));
            }
        };
        ended(&|| output.exists());
        let line = [path.as_path().as_os_str().as_bytes(), b"\n"].concat();
        assert_eq!(std::fs::read(&output).unwrap(), line.repeat(2));
        let pid = std::fs::read_to_string(folder.path().join("arguments.pid")).unwrap();
        let process = std::path::Path::new("/proc").join(pid.trim());
        ended(&|| !process.exists());
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(format_size(1_536, EntryKind::File), "1.5 KiB");
        assert_eq!(format_size(10, EntryKind::Directory), "—");
    }

    #[test]
    fn list_dates_show_the_time_until_the_year_matters() {
        let at = |year, month, day, hour| {
            glib::DateTime::from_local(year, month, day, hour, 5, 0.0).unwrap()
        };
        let now = at(2026, 1, 10, 9);
        let shown = |date: &glib::DateTime| format_relative_to(date.to_unix(), &now);
        assert_eq!(shown(&at(2026, 1, 10, 0)), "Today, 00:05");
        // Later today, from a clock that runs ahead.
        assert_eq!(shown(&at(2026, 1, 10, 23)), "Today, 23:05");
        assert!(shown(&at(2026, 1, 9, 23)).ends_with(", 23:05"));
        assert!(!shown(&at(2026, 1, 9, 23)).contains("Today"));
        // Last year, but not long ago.
        assert!(shown(&at(2025, 12, 24, 18)).ends_with(", 18:05"));
        assert!(shown(&at(2025, 6, 1, 18)).ends_with(" 2025"));
        assert!(shown(&at(2026, 1, 11, 1)).ends_with(" 2026"));
    }

    #[test]
    fn wildcard_globs_match_stars_and_question_marks() {
        assert!(wildcard_matches("*.rs", "selection.rs"));
        assert!(wildcard_matches("file-??", "file-42"));
        assert!(!wildcard_matches("*.rs", "selection.toml"));
        assert!(wildcard_matches("?.txt", "ä.txt"));
        assert!(!wildcard_matches("??.txt", "ä.txt"));
        assert!(wildcard_matches("*ü?.jpg", "Grüße/Tür.jpg"));
    }

    #[test]
    fn file_names_cannot_escape_the_active_directory() {
        assert!(valid_file_name("report.txt"));
        assert!(!valid_file_name("../report.txt"));
        assert!(!valid_file_name("nested/report.txt"));
        assert!(!valid_file_name("."));
    }

    #[test]
    fn grid_keyboard_stride_tracks_the_visible_columns() {
        assert_eq!(estimated_grid_columns(270), 1);
        assert_eq!(estimated_grid_columns(360), 2);
        assert_eq!(estimated_grid_columns(656), 4);
        assert_eq!(estimated_grid_columns(4_000), 12);
    }

    #[test]
    fn miller_scroll_stays_put_until_a_new_column_opens() {
        assert_eq!(
            miller_scroll_target(280.0, 0.0, 1_000.0, 500.0, false),
            280.0
        );
        assert_eq!(
            miller_scroll_target(280.0, 0.0, 1_000.0, 500.0, true),
            500.0
        );
        assert_eq!(miller_scroll_target(480.0, 0.0, 700.0, 500.0, false), 200.0);
    }

    #[test]
    fn inspector_permissions_are_easy_to_scan() {
        assert_eq!(permission_triplet(0o754, 6), "R  W  X");
        assert_eq!(permission_triplet(0o754, 3), "R  ·  X");
        assert_eq!(permission_triplet(0o754, 0), "R  ·  ·");
    }
}
