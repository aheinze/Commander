//! Turns technical failures into a plain sentence, and keeps the original text
//! one step away behind “Details”.
//!
//! The file crates report `"{operation} failed for {path}: {cause} (os error N)"`.
//! That is what a bug report needs, but not what a person needs first. Everything
//! that shows a failure asks [`explain`] for the two lines to show.

use super::*;
use std::io::ErrorKind;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Problem {
    /// What did not work, or the whole message when there is nothing to split.
    pub summary: String,
    /// Why, and what to do about it.
    pub reason: Option<String>,
    /// The original text, when the lines above leave something out.
    pub details: Option<String>,
}

/// What a failed step needed, which decides how a refusal is worded.
#[derive(Clone, Copy, PartialEq)]
enum Need {
    Read,
    Write,
    Own,
    Unknown,
}

pub(super) fn explain(message: &str) -> Problem {
    let message = message.trim();
    let mut lines = message.lines().filter(|line| !line.trim().is_empty());
    let first = lines.next().unwrap_or_default().trim();
    let more = lines.next().is_some();
    // Older helpers start with a lowercase fragment.
    let first = ["failed to ", "Failed to ", "could not "]
        .iter()
        .find_map(|start| first.strip_prefix(start))
        .map_or_else(|| first.to_owned(), |rest| format!("Could not {rest}"));
    if let Some((summary, mut reason)) = technical(&first) {
        if more {
            reason.push_str(tr(" Details lists more problems."));
        }
        return Problem {
            summary,
            reason: Some(reason),
            details: Some(message.to_owned()),
        };
    }
    if !more && let Some((summary, reason)) = two_parts(&first) {
        return Problem {
            summary,
            reason: Some(reason),
            details: None,
        };
    }
    Problem {
        summary: if more { message.to_owned() } else { first },
        reason: None,
        details: None,
    }
}

impl Problem {
    /// Both parts on one line, for status text and accessible names.
    pub(super) fn text(&self) -> String {
        match &self.reason {
            Some(reason) => format!("{}. {reason}", self.summary),
            None => self.summary.clone(),
        }
    }

    /// Everything there is to know, for copying and bug reports.
    pub(super) fn full(&self) -> String {
        self.details.clone().unwrap_or_else(|| self.text())
    }

    /// Puts the summary above its reason in one label, which keeps wrapping,
    /// selection and screen readers simple.
    pub(super) fn show_in(&self, label: &gtk::Label) {
        let Some(reason) = &self.reason else {
            label.set_attributes(None);
            label.set_label(&self.summary);
            return;
        };
        let split = u32::try_from(self.summary.len()).unwrap_or(u32::MAX);
        let attributes = gtk::pango::AttrList::new();
        let mut weight = gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Semibold);
        weight.set_end_index(split);
        attributes.insert(weight);
        let mut quiet = gtk::pango::AttrInt::new_foreground_alpha(u16::MAX / 100 * 78);
        quiet.set_start_index(split);
        attributes.insert(quiet);
        label.set_label(&format!("{}\n{reason}", self.summary));
        label.set_attributes(Some(&attributes));
    }

    /// Opens the original text, ready to be copied.
    pub(super) fn show_details(&self, heading: Option<&str>, parent: &impl IsA<gtk::Widget>) {
        let heading = heading.unwrap_or(match self.reason {
            Some(_) => &self.summary,
            None => tr("Details"),
        });
        let dialog = AlertSheet::new(Some(heading), self.reason.as_deref());
        dialog.set_extra_child(Some(&details_view(
            if self.details.is_some() {
                tr("Technical details")
            } else {
                tr("Full message")
            },
            &self.full(),
        )));
        dialog.add_response("close", tr("Close"));
        dialog.set_default_response(Some("close"));
        dialog.set_close_response("close");
        dialog.present(Some(parent));
    }
}

/// The original text in a quiet block that can be selected or copied.
pub(super) fn details_view(title: &str, text: &str) -> gtk::Box {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    root.add_css_class("problem-details");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::new(Some(title));
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.add_css_class("dialog-eyebrow");
    title.set_margin_top(0);
    header.append(&title);
    header.append(&copy_button(text));
    root.append(&header);
    root.append(&details_text(text));
    root
}

/// The same text folded away, for dialogs that ask a question of their own.
pub(super) fn folded_details(title: &str, text: &str) -> gtk::Expander {
    let expander = gtk::Expander::new(Some(title));
    expander.add_css_class("problem-expander");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    content.append(&details_text(text));
    let copy = copy_button(text);
    copy.set_halign(gtk::Align::Start);
    content.append(&copy);
    expander.set_child(Some(&content));
    expander
}

fn details_text(text: &str) -> gtk::ScrolledWindow {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_yalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(62);
    label.set_selectable(true);
    label.set_can_focus(false);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(220)
        .child(&label)
        .build();
    scroll.add_css_class("problem-details-text");
    scroll
}

fn copy_button(text: &str) -> gtk::Button {
    let button = gtk::Button::with_label(tr("Copy Details"));
    button.add_css_class("flat");
    button.add_css_class("problem-copy");
    let text = text.to_owned();
    button.connect_clicked(move |button| {
        button.clipboard().set_text(&text);
        button.set_label(tr("Copied"));
        let button = button.downgrade();
        glib::timeout_add_local_once(Duration::from_secs(2), move || {
            if let Some(button) = button.upgrade() {
                button.set_label(tr("Copy Details"));
            }
        });
    });
    button
}

/// Reads a failure reported by the file crates or by the system.
fn technical(line: &str) -> Option<(String, String)> {
    let system = system_error(line);
    let body = system.as_ref().map_or(line, |error| error.before);
    let (head, cause) = if system.is_some() {
        body.rsplit_once(": ").unwrap_or(("", body))
    } else {
        // Without a system error only the crates' own format is recognized.
        let marker = [" failed for ", " is unsupported for "]
            .iter()
            .find_map(|marker| line.find(marker))?;
        line[marker..]
            .split_once(": ")
            .map_or((line, ""), |(path, cause)| {
                (&line[..marker + path.len()], cause)
            })
    };
    let (mut summary, need, path) = if let Some((step, path)) = head
        .split_once(" failed for ")
        .or_else(|| head.split_once(" is unsupported for "))
    {
        // "Could not open archive: read source failed for …"
        let (lead, operation) = step.rsplit_once(": ").unwrap_or(("", step));
        let known = describe(operation, path);
        if known.is_none() && system.is_none() {
            return None;
        }
        let (plain, need) = known.unwrap_or_else(|| {
            (
                tr!("Could not finish with {item}", item = name(path)),
                Need::Unknown,
            )
        });
        let summary = if lead.is_empty() {
            plain
        } else {
            shorten_paths(lead)
        };
        (summary, need, Some(path))
    } else {
        (shorten_paths(head), Need::Unknown, None)
    };
    let mut reason = match &system {
        Some(error) => why(error.number, need, path).unwrap_or_else(|| sentence(cause)),
        None if cause.is_empty() => tr("This location doesn’t support it.").to_owned(),
        None => sentence(cause),
    };
    if let Some(error) = &system {
        let after = error.after.trim_start_matches(['.', ',', ';', ':', ' ']);
        if !after.is_empty() {
            reason.push(' ');
            reason.push_str(&sentence(after));
        }
    }
    if summary.is_empty() {
        summary = tr("Something went wrong").to_owned();
    }
    Some((summary, reason))
}

struct SystemError<'a> {
    before: &'a str,
    number: i32,
    after: &'a str,
}

/// Finds the “(os error 13)” that Rust adds to system errors.
fn system_error(line: &str) -> Option<SystemError<'_>> {
    const START: &str = "(os error ";
    let start = line.find(START)?;
    let (number, after) = line[start + START.len()..].split_once(')')?;
    Some(SystemError {
        before: line[..start].trim_end(),
        number: number.parse().ok()?,
        after,
    })
}

/// The English words at the start of a message that something did not work.
const FAILURES: [&str; 3] = ["Could not ", "Couldn’t ", "Cannot "];

fn says_failure(text: &str) -> bool {
    FAILURES.iter().any(|start| text.starts_with(start))
        || !i18n::is_english()
            && tr_c(
                "Words that every message about a failure contains, separated by |",
                "Could not|Couldn’t|Cannot",
            )
            .split('|')
            .any(|words| text.contains(words))
}

/// Splits “Could not save the file: the disk was removed” at its colon.
fn two_parts(line: &str) -> Option<(String, String)> {
    let (summary, reason) = line.split_once(": ")?;
    says_failure(summary).then_some(())?;
    (!summary.contains(". ") && !reason.trim().is_empty())
        .then(|| (shorten_paths(summary), sentence(reason)))
}

/// Says what a failed step was for in plain words, and what it needed.
fn describe(operation: &str, path: &str) -> Option<(String, Need)> {
    let item = name(path);
    Some(match operation {
        "open"
        | "open for reading"
        | "read source"
        | "read symbolic link"
        | "dereference symlink"
        | "resolve canonical path" => (tr!("Could not open {item}", item), Need::Read),
        "read directory"
        | "scan directory"
        | "read directory entry"
        | "scan directory entry"
        | "read folder details"
        | "read folder metadata"
        | "listing" => (tr!("Could not open the folder {item}", item), Need::Read),
        "stat"
        | "read metadata"
        | "read attributes"
        | "refresh attributes"
        | "read metadata as administrator"
        | "inspect source"
        | "inspect destination"
        | "inspect copy target"
        | "inspect directory target"
        | "inspect move source"
        | "inspect move target" => (
            tr!("Could not read the details of {item}", item),
            Need::Read,
        ),
        "query available space" => (
            tr!("Could not check the free space for {item}", item),
            Need::Read,
        ),
        "test access" => (
            tr!("Could not check the access to {item}", item),
            Need::Read,
        ),
        "watch directory" | "create watcher" => {
            (tr!("Could not watch {item} for changes", item), Need::Read)
        }
        "copy"
        | "copy file range"
        | "copy file range as administrator"
        | "test range copy"
        | "reflink"
        | "create reflink"
        | "copy special file"
        | "create sparse file"
        | "query sparse extents"
        | "allocate file range"
        | "set file length"
        | "synchronize file"
        | "synchronize published directory"
        | "verify copy"
        | "create atomic temporary file"
        | "choose atomic temporary path"
        | "inspect atomic temporary path"
        | "publish"
        | "publish replacement"
        | "transfer directory"
        | "record copied destination"
        | "keep both"
        | "recreate hard link" => (tr!("Could not copy {item}", item), Need::Write),
        "open for writing" | "open for rewriting" | "create for writing" | "create staged file" => {
            (tr!("Could not write to {item}", item), Need::Write)
        }
        "create" => (tr!("Could not create {item}", item), Need::Write),
        "create directory" => (tr!("Could not create the folder {item}", item), Need::Write),
        "create symbolic link" | "create hard link" => {
            (tr!("Could not create the link {item}", item), Need::Write)
        }
        "rename" | "rename without replacement" if in_trash(path) => {
            (tr!("Could not move {item} to Trash", item), Need::Write)
        }
        "move" | "rename" | "rename without replacement" | "verify move" | "verify move source" => {
            (tr!("Could not move {item}", item), Need::Write)
        }
        "remove" | "delete permanently" | "remove copied source" | "remove copied move source" => {
            (tr!("Could not delete {item}", item), Need::Write)
        }
        "move to trash" | "prepare trash" | "create trash info" => {
            (tr!("Could not move {item} to Trash", item), Need::Write)
        }
        "preserve metadata"
        | "preserve file metadata"
        | "preserve directory metadata"
        | "change attributes" => (
            tr!("Could not keep the permissions and dates of {item}", item),
            Need::Own,
        ),
        "change permissions" => (
            tr!("Could not change the permissions of {item}", item),
            Need::Own,
        ),
        "change owner" => (tr!("Could not change the owner of {item}", item), Need::Own),
        "persist operation journal" | "record recovery retry" => (
            tr("Could not save the recovery record").to_owned(),
            Need::Write,
        ),
        _ => return None,
    })
}

/// Why the system refused, with the next thing to try where there is one.
fn why(number: i32, need: Need, path: Option<&str>) -> Option<String> {
    use ErrorKind as Kind;
    // These two have no portable name yet.
    #[cfg(unix)]
    match number {
        5 => {
            return Some(
                tr("The drive reported an error. Check its connection and health.").into(),
            );
        }
        23 | 24 => {
            return Some(
                tr("Too many files are open. Close some tabs or other apps, then try again.")
                    .into(),
            );
        }
        _ => {}
    }
    Some(
        match std::io::Error::from_raw_os_error(number).kind() {
            Kind::PermissionDenied => match (need, path) {
                (Need::Read, Some(path)) => {
                    return Some(tr!(
                        "You don’t have permission to open {item}.",
                        item = name(path)
                    ));
                }
                (Need::Write, Some(_)) => tr("Your account isn’t allowed to change this location."),
                (Need::Own, _) => tr("Only the owner or an administrator can change this."),
                _ => tr("You don’t have permission to do this."),
            },
            Kind::NotFound => {
                tr("The file or folder was not found. It may have been moved, renamed or deleted.")
            }
            Kind::AlreadyExists => tr("An item with this name already exists here."),
            Kind::StorageFull => {
                tr("There isn’t enough free space. Free some space, then try again.")
            }
            Kind::QuotaExceeded => {
                tr("Your storage quota is used up. Free some space, then try again.")
            }
            Kind::ReadOnlyFilesystem => tr("This location is read-only."),
            Kind::ResourceBusy => tr("It is in use. Close the app that uses it, then try again."),
            Kind::ExecutableFileBusy => tr("This program is running. Close it, then try again."),
            Kind::DirectoryNotEmpty => tr("The folder is not empty."),
            Kind::FileTooLarge => tr("The file is too large for this drive."),
            Kind::InvalidFilename => tr("The name is too long or not allowed here."),
            Kind::NotADirectory => tr("Part of the path is a file, not a folder."),
            Kind::IsADirectory => tr("This is a folder, not a file."),
            Kind::Unsupported => tr("This location doesn’t support it."),
            Kind::TimedOut
            | Kind::ConnectionAborted
            | Kind::ConnectionRefused
            | Kind::ConnectionReset
            | Kind::HostUnreachable
            | Kind::NetworkDown
            | Kind::NetworkUnreachable
            | Kind::NotConnected
            | Kind::StaleNetworkFileHandle => {
                tr("The connection to this location was lost. Check the network, then try again.")
            }
            _ => return None,
        }
        .to_owned(),
    )
}

fn in_trash(path: &str) -> bool {
    path.contains("/Trash/files/") || path.contains("/.Trash")
}

/// The quoted name of the item a path points at. Copies are written under a
/// temporary name first, which would only confuse here.
fn name(path: &str) -> String {
    let last = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    let last = last.split(".dualpane-tmp-").next().unwrap_or(last);
    let last = last.strip_suffix(".trashinfo").unwrap_or(last);
    if !last.is_empty() {
        tr!("“{name}”", name = last)
    } else if path == "/" {
        tr!("“{name}”", name = path)
    } else {
        tr("the item").to_owned()
    }
}

/// Replaces the full paths in a sentence with quoted names. English messages end
/// with them, translations put them in quotation marks.
fn shorten_paths(text: &str) -> String {
    let text = text.trim();
    if !i18n::is_english() && !FAILURES.iter().any(|start| text.starts_with(start)) {
        return shorten_quoted_paths(text);
    }
    let Some(start) = text.find(" /") else {
        return text.to_owned();
    };
    let (lead, paths) = text.split_at(start + 1);
    match paths.split_once(" to /") {
        Some((from, to)) => format!("{lead}{} to {}", name(from), name(&format!("/{to}"))),
        None => format!("{lead}{}", name(paths)),
    }
}

fn shorten_quoted_paths(text: &str) -> String {
    let mut short = String::new();
    let mut rest = text;
    while let Some((start, open)) = rest
        .match_indices(['“', '„', '«', '"'])
        .find(|(start, open)| rest[start + open.len()..].starts_with('/'))
    {
        let path = &rest[start + open.len()..];
        // “…” in English closes with the mark that opens or closes elsewhere.
        let Some((end, close)) = path.match_indices(['”', '“', '»', '"']).next() else {
            break;
        };
        short.push_str(&rest[..start]);
        short.push_str(&name(&path[..end]));
        rest = &path[end + close.len()..];
    }
    short + rest
}

/// Gives a fragment the capital and full stop of a sentence, but leaves names alone.
fn sentence(text: &str) -> String {
    let mut text = text.trim().to_owned();
    let first = text.split(' ').next().unwrap_or_default();
    if !first.is_empty() && first.chars().all(|letter| letter.is_ascii_lowercase()) {
        text[..1].make_ascii_uppercase();
    }
    if text
        .chars()
        .next_back()
        .is_some_and(|last| last.is_alphanumeric() || matches!(last, '”' | '"' | ')' | '\''))
    {
        text.push('.');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(message: &str) -> (String, String, bool) {
        let problem = explain(message);
        (
            problem.summary,
            problem.reason.unwrap_or_default(),
            problem.details.is_some(),
        )
    }

    #[test]
    fn refused_copies_name_the_file_and_not_the_temporary_copy() {
        let raw = "create reflink failed for /etc/app/report.txt.dualpane-tmp-0000000000000001: Permission denied (os error 13)";
        let problem = explain(raw);
        assert_eq!(problem.summary, "Could not copy “report.txt”");
        assert_eq!(
            problem.reason.as_deref(),
            Some("Your account isn’t allowed to change this location.")
        );
        assert_eq!(problem.details.as_deref(), Some(raw));
        assert_eq!(problem.full(), raw);
        assert_eq!(
            problem.text(),
            "Could not copy “report.txt”. Your account isn’t allowed to change this location."
        );
    }

    #[test]
    fn every_reported_step_has_a_plain_description() {
        // Steps the file crates report. A new one belongs in `describe`.
        for operation in [
            "allocate file range",
            "change attributes",
            "change owner",
            "change permissions",
            "choose atomic temporary path",
            "copy",
            "copy file range",
            "copy file range as administrator",
            "copy special file",
            "create",
            "create atomic temporary file",
            "create directory",
            "create for writing",
            "create hard link",
            "create reflink",
            "create sparse file",
            "create staged file",
            "create symbolic link",
            "create trash info",
            "create watcher",
            "delete permanently",
            "dereference symlink",
            "inspect atomic temporary path",
            "inspect copy target",
            "inspect destination",
            "inspect directory target",
            "inspect move source",
            "inspect move target",
            "keep both",
            "listing",
            "move",
            "move to trash",
            "open",
            "open for reading",
            "open for rewriting",
            "open for writing",
            "persist operation journal",
            "prepare trash",
            "preserve directory metadata",
            "preserve file metadata",
            "preserve metadata",
            "publish",
            "publish replacement",
            "query available space",
            "query sparse extents",
            "read attributes",
            "read directory",
            "read directory entry",
            "read folder details",
            "read folder metadata",
            "read metadata",
            "read metadata as administrator",
            "read source",
            "read symbolic link",
            "record copied destination",
            "record recovery retry",
            "recreate hard link",
            "reflink",
            "refresh attributes",
            "remove",
            "remove copied move source",
            "remove copied source",
            "rename",
            "rename without replacement",
            "resolve canonical path",
            "scan directory",
            "scan directory entry",
            "set file length",
            "stat",
            "synchronize file",
            "synchronize published directory",
            "test access",
            "test range copy",
            "transfer directory",
            "verify copy",
            "verify move",
            "verify move source",
            "watch directory",
        ] {
            assert!(describe(operation, "/a/b").is_some(), "{operation}");
        }
    }

    #[test]
    fn moving_to_trash_is_not_called_a_rename() {
        assert_eq!(
            lines(
                "rename without replacement failed for /home/me/.local/share/Trash/files/report: Permission denied (os error 13)"
            )
            .0,
            "Could not move “report” to Trash"
        );
        assert_eq!(
            lines("rename failed for /srv/new name.txt: Read-only file system (os error 30)"),
            (
                "Could not move “new name.txt”".into(),
                "This location is read-only.".into(),
                true
            )
        );
    }

    #[test]
    fn a_leading_sentence_wins_over_the_technical_step() {
        assert_eq!(
            lines(
                "Could not open archive: read source failed for /a/b/photos.zip: Permission denied (os error 13)"
            ),
            (
                "Could not open archive".into(),
                "You don’t have permission to open “photos.zip”.".into(),
                true
            )
        );
        assert_eq!(
            lines("Could not read /home/me/my notes.txt: No such file or directory (os error 2)").0,
            "Could not read “my notes.txt”"
        );
        assert_eq!(
            lines("Could not rename /a/one to /b/two: No space left on device (os error 28)"),
            (
                "Could not rename “one” to “two”".into(),
                "There isn’t enough free space. Free some space, then try again.".into(),
                true
            )
        );
    }

    #[test]
    fn text_after_the_system_error_is_kept() {
        assert_eq!(
            lines(
                "change permissions failed for /etc/hosts: Operation not permitted (os error 1). Nothing was changed."
            ),
            (
                "Could not change the permissions of “hosts”".into(),
                "Only the owner or an administrator can change this. Nothing was changed.".into(),
                true
            )
        );
    }

    #[test]
    fn unknown_system_errors_keep_their_own_words() {
        assert_eq!(
            lines("Could not start preview: Invalid argument (os error 22)"),
            (
                "Could not start preview".into(),
                "Invalid argument.".into(),
                true
            )
        );
        assert_eq!(
            lines("Permission denied (os error 13)"),
            (
                "Something went wrong".into(),
                "You don’t have permission to do this.".into(),
                true
            )
        );
    }

    #[test]
    fn unsupported_steps_say_so() {
        assert_eq!(
            lines("create hard link is unsupported for /mnt/usb/copy"),
            (
                "Could not create the link “copy”".into(),
                "This location doesn’t support it.".into(),
                true
            )
        );
    }

    #[test]
    fn plain_messages_stay_as_written() {
        for message in [
            "Enter a valid port between 1 and 65535.",
            "Checksum failed: Unreadable file",
            "The scan failed for an unknown reason",
            "Select one or more PDF files",
            "First line\nSecond line",
            "",
        ] {
            assert_eq!(lines(message), (message.to_owned(), String::new(), false));
        }
        assert_eq!(
            lines("Could not connect: host key changed"),
            (
                "Could not connect".into(),
                "Host key changed.".into(),
                false
            )
        );
        assert_eq!(
            lines("failed to match glob: report.txt is not a pattern"),
            (
                "Could not match glob".into(),
                "report.txt is not a pattern.".into(),
                false
            )
        );
    }

    #[test]
    fn several_failures_point_to_the_details() {
        let raw = "stat failed for /a/b: Permission denied (os error 13)\nstat failed for /a/c: Permission denied (os error 13)";
        let problem = explain(raw);
        assert!(
            problem
                .reason
                .unwrap()
                .ends_with("Details lists more problems.")
        );
        assert_eq!(problem.details.as_deref(), Some(raw));
    }

    #[test]
    fn wide_and_multibyte_text_does_not_break_the_parser() {
        assert_eq!(
            lines(
                "open for reading failed for /資料/設計: 図.txt: Permission denied (os error 13)"
            ),
            (
                "Could not open “設計: 図.txt”".into(),
                "You don’t have permission to open “設計: 図.txt”.".into(),
                true
            )
        );
        for broken in [
            "(os error ",
            "(os error x)",
            "é: (os error 2)",
            " failed for ",
            ": ",
        ] {
            explain(broken);
        }
    }
}
