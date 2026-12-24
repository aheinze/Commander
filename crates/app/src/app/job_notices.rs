//! Desktop notifications for jobs that end or need an answer while Commander is
//! in the background.
use super::*;

/// Shorter jobs end before anyone has turned to something else.
const LONG_JOB: Duration = Duration::from_secs(5);
pub(super) const SHOW_WINDOW: &str = "show-window";

thread_local! {
    static SENT: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Moment {
    Completed,
    Failed,
    Conflict,
    LowSpace,
}

impl Moment {
    fn of(operation: &OperationStatus) -> Option<Self> {
        if operation.is_active() {
            if !operation.can_control() {
                None
            } else if operation.waiting_for_conflict {
                Some(Self::Conflict)
            } else {
                operation
                    .control
                    .space_issue()
                    .is_some_and(|space| !space.checking)
                    .then_some(Self::LowSpace)
            }
        } else if !operation.is_finished() {
            None
        } else {
            match operation.state {
                JobState::Done => Some(Self::Completed),
                JobState::Failed => Some(Self::Failed),
                _ => None,
            }
        }
    }
}

struct Seen {
    since: Instant,
    moment: Option<Moment>,
}

pub(super) struct Notices {
    seen: BTreeMap<JobId, Seen>,
    pub(super) long_job: Duration,
}

impl Default for Notices {
    fn default() -> Self {
        Self {
            seen: BTreeMap::new(),
            long_job: LONG_JOB,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Notice {
    title: String,
    body: Option<String>,
}

fn name(path: &VPath) -> String {
    let name = path
        .file_name()
        .map(display_name)
        .unwrap_or_else(|| path.to_string());
    tr!("“{name}”", name)
}

fn notice(operation: &OperationStatus, moment: Moment) -> Notice {
    let (sources, destination): (&[VPath], _) = match &operation.retry {
        OperationRetry::Copy {
            sources,
            destination,
            ..
        }
        | OperationRetry::Move {
            sources,
            destination,
            ..
        }
        | OperationRetry::Archive {
            sources,
            destination,
            ..
        } => (sources, Some(destination)),
        OperationRetry::Trash { sources, .. }
        | OperationRetry::Delete { sources, .. }
        | OperationRetry::SecureDelete { sources } => (sources, None),
        OperationRetry::UpdateArchive { request, .. } => {
            (std::slice::from_ref(&request.mount.source), None)
        }
    };
    let what = match sources {
        [only] => name(only),
        _ => item_count(sources.len()),
    };
    let label = operation.kind.label();
    let to = |folder: &VPath| tr!("To {folder}", folder = name(folder));
    let (title, body) = match moment {
        Moment::Completed if operation.recovery.nothing_done => (
            tr!("{label} finished", label),
            Some(tr("The existing items were kept, so nothing changed.").to_owned()),
        ),
        // Only part of the items may have been transferred.
        Moment::Completed if operation.recovery.kept_existing => {
            (tr!("{label} finished", label), destination.map(to))
        }
        Moment::Completed => {
            let title = match operation.kind {
                OperationKind::Files(JobKind::Copy) => tr!("Copied {what}", what),
                OperationKind::Files(JobKind::Move) => tr!("Moved {what}", what),
                OperationKind::Files(JobKind::Trash) => tr!("Moved {what} to Trash", what),
                OperationKind::Files(JobKind::DeletePermanent) => tr!("Deleted {what}", what),
                OperationKind::SecureDelete => tr!("Securely deleted {what}", what),
                OperationKind::CreateArchive => {
                    tr!("Created {name}", name = destination.map_or(what, name))
                }
                OperationKind::ExtractArchive => tr!("Extracted {what}", what),
                OperationKind::UpdateArchive => tr!("Updated {what}", what),
            };
            let folder = destination.filter(|_| operation.kind != OperationKind::CreateArchive);
            (title, folder.map(to))
        }
        Moment::Failed => match operation.error.as_deref().map(problem::explain) {
            Some(problem) => (problem.summary, problem.reason),
            None => (tr!("{label} failed", label), None),
        },
        Moment::Conflict => (
            tr!("{label} needs a decision", label),
            Some(tr("An item with the same name already exists.").to_owned()),
        ),
        Moment::LowSpace => (
            tr!("{label} is waiting for free space", label),
            destination.map(|folder| {
                tr!(
                    "There is not enough room in {folder}.",
                    folder = name(folder)
                )
            }),
        ),
    };
    Notice { title, body }
}

/// Lets a click on a notification bring the window forward.
pub(super) fn install(window: &adw::ApplicationWindow, input: &relm4::Sender<AppMsg>) {
    let show = gio::SimpleAction::new(SHOW_WINDOW, None);
    let input = input.clone();
    show.connect_activate(move |_, _| {
        let _ = input.send(AppMsg::PresentWindow);
    });
    relm4::main_application().add_action(&show);
    window.connect_is_active_notify(|window| {
        if window.is_active() {
            for id in SENT.take() {
                relm4::main_application().withdraw_notification(&id);
            }
        }
    });
}

impl AppModel {
    pub(super) fn notify_jobs(&mut self) {
        let Self {
            operations,
            job_notices,
            ..
        } = self;
        job_notices.seen.retain(|id, _| operations.contains_key(id));
        for (id, operation) in operations {
            let seen = job_notices.seen.entry(*id).or_insert_with(|| Seen {
                since: Instant::now(),
                moment: None,
            });
            let moment = Moment::of(operation);
            if seen.moment == moment {
                continue;
            }
            // Someone who saw it happen needs no reminder after switching away.
            seen.moment = moment;
            let application = relm4::main_application();
            let key = format!("job-{}-{}", std::process::id(), id.get());
            let quick =
                moment == Some(Moment::Completed) && seen.since.elapsed() < job_notices.long_job;
            let moment = moment.filter(|_| {
                !quick
                    && !application
                        .windows()
                        .iter()
                        .any(gtk::prelude::GtkWindowExt::is_active)
            });
            let Some(moment) = moment else {
                if SENT.with_borrow_mut(|sent| sent.remove(&key)) {
                    application.withdraw_notification(&key);
                }
                continue;
            };
            if application.application_id().is_none() {
                continue; // Desktops attribute messages to a named application.
            }
            let Notice { title, body } = notice(operation, moment);
            let notification = gio::Notification::new(&title);
            notification.set_body(body.as_deref());
            notification.set_default_action(&format!("app.{SHOW_WINDOW}"));
            application.send_notification(Some(&key), &notification);
            SENT.with_borrow_mut(|sent| sent.insert(key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(kind: OperationKind, retry: OperationRetry, state: JobState) -> OperationStatus {
        OperationStatus {
            recovery: RetryState {
                ready: true,
                ..RetryState::default()
            },
            phase: JobPhase::Copying,
            kind,
            state,
            progress: JobProgress::default(),
            control: JobControl::new(),
            commands: std::sync::mpsc::channel().0,
            retry,
            waiting_for_conflict: false,
            error: None,
        }
    }

    fn told(operation: &OperationStatus) -> (String, Option<String>) {
        let Notice { title, body } = notice(operation, Moment::of(operation).unwrap());
        (title, body)
    }

    #[test]
    fn messages_name_what_happened_to_which_items() {
        let sources = vec![VPath::from("/photos/a.jpg"), VPath::from("/photos/b.jpg")];
        let trash = OperationRetry::Trash {
            pane: PaneId::Left,
            sources: sources.clone(),
        };
        let kind = OperationKind::Files(JobKind::Trash);
        let done = job(kind, trash.clone(), JobState::Done);
        assert_eq!(told(&done), ("Moved 2 items to Trash".to_owned(), None));
        assert_eq!(Moment::of(&job(kind, trash, JobState::Cancelled)), None);

        let copy = OperationRetry::Copy {
            pane: PaneId::Left,
            sources,
            destination: VPath::from("/media/Backup"),
        };
        let kind = OperationKind::Files(JobKind::Copy);
        let mut copied = job(kind, copy.clone(), JobState::Done);
        assert_eq!(
            told(&copied),
            ("Copied 2 items".to_owned(), Some("To “Backup”".to_owned()))
        );
        copied.recovery.kept_existing = true;
        assert_eq!(told(&copied).0, "Copy finished");
        // The summary that settles errors and undo has not arrived yet.
        copied.recovery.ready = false;
        assert_eq!(Moment::of(&copied), None);

        let mut failed = job(kind, copy.clone(), JobState::Failed);
        failed.error = Some(
            "write failed for /media/Backup/a.jpg: No space left on device (os error 28)".into(),
        );
        let (title, body) = told(&failed);
        assert!(
            title.contains("a.jpg") && !title.contains("/media"),
            "{title}"
        );
        assert!(body.is_some_and(|reason| !reason.contains("os error")));

        let mut waiting = job(kind, copy, JobState::Running);
        assert_eq!(Moment::of(&waiting), None);
        waiting.waiting_for_conflict = true;
        assert_eq!(told(&waiting).0, "Copy needs a decision");
    }
}
