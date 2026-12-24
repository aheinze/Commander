//! Repeating a refused action as administrator, after the user approved it.
//!
//! Every action first runs with the user's own rights. If the system refuses it,
//! the action is offered again here, and approving it covers that action only.

use super::*;
use crate::admin_fs::{self, Attributes, ProtectedFs};

/// Whose rights an action runs with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Access {
    User,
    Administrator,
}

/// An action the system refused, with everything needed to repeat it.
#[derive(Clone, Debug)]
pub(crate) enum AdminAction {
    /// Continues a failed copy, move or deletion with its unfinished items.
    Job(JobId),
    /// Deletes for good what could not be moved to the trash.
    Delete {
        pane: PaneId,
        sources: Vec<VPath>,
    },
    CreateDirectory {
        pane: PaneId,
        path: VPath,
    },
    CreateFile {
        pane: PaneId,
        path: VPath,
    },
    Template {
        pane: PaneId,
        template: VPath,
        folder: VPath,
        name: String,
    },
    Link {
        pane: PaneId,
        target: VPath,
        folder: VPath,
        name: String,
    },
    Retarget {
        pane: PaneId,
        link: VPath,
        new_target: VPath,
    },
    Rename {
        pane: PaneId,
        source: VPath,
        destination: VPath,
    },
    BatchRename(Vec<(VPath, String)>),
    Permissions(fileops::PermissionChange),
    History {
        direction: HistoryDirection,
        /// The entry that was refused, as saved in the history file.
        entry: String,
    },
    OpenFolder {
        pane: PaneId,
        path: VPath,
    },
}

/// How the dialog describes an action before the user approves it.
struct Description {
    what: &'static str,
    paths: Vec<VPath>,
    /// Where the items end up, if that is somewhere else.
    to: Option<VPath>,
    note: Option<&'static str>,
    approve: &'static str,
    destructive: bool,
}

const REPLACED: &str = mark("Undo can’t bring back files that are replaced as administrator.");
const DELETED: &str = mark("Deleted items can’t be restored.");

impl AppModel {
    /// The files an action works on: watched for refusals, or elevated.
    pub(super) fn files_for(&self, access: Access, attributes: Attributes) -> Arc<ProtectedFs> {
        let files = Arc::clone(&self.vfs);
        Arc::new(match access {
            Access::User => ProtectedFs::probing(files),
            Access::Administrator => ProtectedFs::elevated(files, attributes),
        })
    }

    /// Runs `work` on its own thread and reports it through `done`, or offers
    /// `action` if the system refused it and an administrator could repeat it.
    pub(super) fn run_protected<T: 'static>(
        &mut self,
        name: &str,
        (access, action): (Access, AdminAction),
        sender: &ComponentSender<Self>,
        work: impl FnOnce(&dyn Vfs) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(Result<T, String>) -> AppMsg + Send + 'static,
    ) {
        let attributes = match action {
            // Renamed items stay what they were.
            AdminAction::Rename { .. } | AdminAction::BatchRename(_) => Attributes::Original,
            _ => Attributes::Folder,
        };
        let files = self.files_for(access, attributes);
        let input = sender.input_sender().clone();
        match thread::Builder::new().name(name.to_owned()).spawn(move || {
            let message = match work(files.as_ref()) {
                Err(error) if files.denied() && admin_fs::administrator().available() => {
                    AppMsg::OfferAdministrator {
                        action: Box::new(action),
                        error,
                    }
                }
                result => done(result),
            };
            let _ = input.send(message);
        }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.pane_mut(self.active_pane).error =
                    Some(tr!("Could not start: {error}", error));
            }
        }
    }

    pub(super) fn on_offer_administrator(
        &mut self,
        action: AdminAction,
        error: String,
        sender: &ComponentSender<Self>,
    ) {
        if matches!(
            action,
            AdminAction::BatchRename(_) | AdminAction::Permissions(_)
        ) {
            self.tool_cancel = None;
        }
        // The refused step may follow others that already changed something.
        self.refresh_search(sender);
        let Some(description) = self.describe(&action) else {
            return;
        };
        show_administrator_dialog(description, action, &error, sender);
    }

    /// Offers to finish a job that failed for lack of permission.
    pub(super) fn offer_job_administrator(&mut self, id: JobId, sender: &ComponentSender<Self>) {
        let Some(operation) = self.operations.get(&id) else {
            return;
        };
        if !operation.recovery.denied || operation.recovery.retried {
            return;
        }
        let error = operation.error.clone().unwrap_or_default();
        let action = match &operation.retry {
            OperationRetry::Trash { pane, sources } => AdminAction::Delete {
                pane: *pane,
                sources: sources
                    .iter()
                    .filter(|source| !operation.recovery.trashed.contains(source))
                    .cloned()
                    .collect(),
            },
            _ => AdminAction::Job(id),
        };
        self.on_offer_administrator(action, error, sender);
    }

    /// Asks for authorization on a worker, so the window stays usable.
    pub(super) fn on_run_as_administrator(
        &mut self,
        action: Box<AdminAction>,
        sender: &ComponentSender<Self>,
    ) {
        if self.administrator_request.is_some() {
            self.pane_mut(self.active_pane).error =
                Some(tr("Answer the open administrator prompt first").to_owned());
            return;
        }
        let cancel = CancelToken::new();
        self.administrator_request = Some(cancel.clone());
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-administrator".to_owned())
            .spawn(move || {
                let result = admin_fs::administrator().unlock(&cancel);
                let _ = input.send(AppMsg::AdministratorReady { action, result });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.administrator_request = None;
                self.pane_mut(self.active_pane).error = Some(tr!(
                    "Could not ask for administrator access: {error}",
                    error
                ));
            }
        }
    }

    pub(super) fn on_administrator_ready(
        &mut self,
        action: AdminAction,
        result: Result<(), String>,
        sender: &ComponentSender<Self>,
    ) {
        self.administrator_request = None;
        if let Err(error) = result {
            self.pane_mut(self.active_pane).error =
                Some(tr!("{error}. Nothing was changed.", error));
            return;
        }
        if let Some(description) = self.describe(&action) {
            self.push_operation_log(
                OperationLogTopic::Activity,
                OperationLogStatus::Info,
                tr!(
                    "{action} as administrator: {paths}",
                    action = description.what,
                    paths = description
                        .paths
                        .first()
                        .map_or_else(String::new, ToString::to_string)
                ),
            );
        }
        let access = Access::Administrator;
        match action {
            AdminAction::Job(id) => self.retry_operation(id, access, sender),
            AdminAction::Delete { pane, sources } => {
                self.delete_as_administrator(pane, sources, sender);
            }
            AdminAction::CreateDirectory { pane, path } => {
                self.create_directory_at(pane, path, access, sender);
            }
            AdminAction::CreateFile { pane, path } => {
                self.create_file_at(pane, path, access, sender);
            }
            AdminAction::Template {
                pane,
                template,
                folder,
                name,
            } => self.create_from_template(pane, template, folder, name, access, sender),
            AdminAction::Link {
                pane,
                target,
                folder,
                name,
            } => self.create_symlink(pane, target, folder, name, access, sender),
            AdminAction::Retarget {
                pane,
                link,
                new_target,
            } => self.on_retarget_symlink(pane, link, new_target, access, sender),
            AdminAction::Rename {
                pane,
                source,
                destination,
            } => self.rename_to(pane, source, destination, access, sender),
            AdminAction::BatchRename(items) => self.start_batch_rename(items, access, sender),
            AdminAction::Permissions(change) => self.start_permissions(change, access, sender),
            AdminAction::History { direction, entry } => {
                let next = match direction {
                    HistoryDirection::Undo => self.undo_stack.last(),
                    HistoryDirection::Redo => self.redo_stack.last(),
                };
                // Approval covers the change that was shown, not a newer one.
                if next.is_some_and(|next| history_key(next) == entry) {
                    self.start_history(direction, access, sender);
                } else {
                    self.pane_mut(self.active_pane).error =
                        Some(tr("Other changes were made meanwhile. Try again.").to_owned());
                }
            }
            AdminAction::OpenFolder { pane, path } => {
                admin_fs::open_folder(path.clone());
                sender.input(AppMsg::RetryListing(pane, path));
            }
        }
    }

    fn describe(&self, action: &AdminAction) -> Option<Description> {
        let plain = |what, paths| Description {
            what,
            paths,
            to: None,
            note: None,
            approve: tr("Continue as Administrator"),
            destructive: false,
        };
        let deletion = |paths| Description {
            what: tr("Delete permanently"),
            paths,
            to: None,
            note: Some(tr(DELETED)),
            approve: tr("Delete as Administrator"),
            destructive: true,
        };
        Some(match action {
            AdminAction::Job(id) => match &self.operations.get(id)?.retry {
                OperationRetry::Copy {
                    sources,
                    destination,
                    ..
                } => Description {
                    note: Some(REPLACED),
                    to: Some(destination.clone()),
                    ..plain(tr("Copy"), sources.clone())
                },
                OperationRetry::Move {
                    sources,
                    destination,
                    ..
                } => Description {
                    note: Some(REPLACED),
                    to: Some(destination.clone()),
                    ..plain(tr("Move"), sources.clone())
                },
                OperationRetry::Delete { sources, .. } => deletion(sources.clone()),
                _ => return None,
            },
            AdminAction::Delete { sources, .. } => Description {
                note: Some(tr(
                    "Protected items can’t go to your trash. Deleted items can’t be restored.",
                )),
                ..deletion(sources.clone())
            },
            AdminAction::CreateDirectory { path, .. } => {
                plain(tr("Create folder"), vec![path.clone()])
            }
            AdminAction::CreateFile { path, .. } => plain(tr("Create file"), vec![path.clone()]),
            AdminAction::Template { folder, name, .. } | AdminAction::Link { folder, name, .. } => {
                plain(
                    tr("Create"),
                    vec![folder.join_name(OsStr::new(name.trim()))],
                )
            }
            AdminAction::Retarget { link, .. } => plain(tr("Change link"), vec![link.clone()]),
            AdminAction::Rename {
                source,
                destination,
                ..
            } => Description {
                to: Some(destination.clone()),
                ..plain(tr("Rename"), vec![source.clone()])
            },
            AdminAction::BatchRename(items) => plain(
                tr("Rename"),
                items.iter().map(|(source, _)| source.clone()).collect(),
            ),
            AdminAction::Permissions(change) => Description {
                note: change
                    .recursive
                    .then_some(tr("This includes everything inside the folder.")),
                ..plain(tr("Change permissions"), vec![change.path.clone()])
            },
            AdminAction::History {
                direction: HistoryDirection::Undo,
                ..
            } => {
                let entry = self.undo_stack.last()?;
                Description {
                    note: matches!(
                        entry,
                        HistoryEntry::Copy { .. } | HistoryEntry::Replaced { .. }
                    )
                    .then_some(tr(
                        "This deletes the copies. They can’t be restored from your trash.",
                    )),
                    ..plain(tr("Undo"), history_paths(entry))
                }
            }
            AdminAction::History {
                direction: HistoryDirection::Redo,
                ..
            } => plain(tr("Redo"), history_paths(self.redo_stack.last()?)),
            AdminAction::OpenFolder { path, .. } => Description {
                note: Some(tr("You can look at the files. Changing them asks again.")),
                approve: tr("Open as Administrator"),
                ..plain(tr("Open folder"), vec![path.clone()])
            },
        })
    }
}

/// Identifies a history entry across the time the user needs to authorize.
pub(super) fn history_key(entry: &HistoryEntry) -> String {
    serde_json::to_string(entry).unwrap_or_default()
}

/// The items an entry is about, without the contents of folders among them.
fn history_paths(entry: &HistoryEntry) -> Vec<VPath> {
    let paths: Vec<&VPath> = match entry {
        HistoryEntry::Archive { change } => vec![&change.source],
        HistoryEntry::Replaced { records, .. }
        | HistoryEntry::Copy { records, .. }
        | HistoryEntry::Move { records } => {
            records.iter().map(|record| &record.destination).collect()
        }
        HistoryEntry::Rename(record) => vec![&record.to],
        HistoryEntry::BatchRename { moves } => moves.iter().map(|record| &record.to).collect(),
        HistoryEntry::Trash { records } => records.iter().map(|record| &record.original).collect(),
    };
    let known: std::collections::HashSet<&VPath> = paths.iter().copied().collect();
    paths
        .iter()
        .filter(|path| path.parent().is_none_or(|parent| !known.contains(&parent)))
        .map(|path| (*path).clone())
        .collect()
}

fn show_administrator_dialog(
    description: Description,
    action: AdminAction,
    error: &str,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application().active_window() else {
        return;
    };
    let dialog = administrator_sheet(&description, error);
    let input = sender.input_sender().clone();
    // A double click approves the action once.
    let action = RefCell::new(Some(action));
    dialog.connect_response(Some("administrator"), move |_, _| {
        if let Some(action) = action.take() {
            let _ = input.send(AppMsg::RunAsAdministrator(Box::new(action)));
        }
    });
    dialog.present(Some(&window));
}

/// The same question for a file that is open in Quick Edit.
pub(super) fn editor_sheet(path: &VPath, saving: bool) -> AlertSheet {
    administrator_sheet(
        &Description {
            what: if saving {
                tr("Save file")
            } else {
                tr("Open file")
            },
            paths: vec![path.clone()],
            to: None,
            note: Some(tr(
                "It stays open as administrator until you close the editor.",
            )),
            approve: if saving {
                tr("Save as Administrator")
            } else {
                tr("Open as Administrator")
            },
            destructive: false,
        },
        "",
    )
}

fn administrator_sheet(description: &Description, error: &str) -> AlertSheet {
    let dialog = AlertSheet::new(
        Some(tr("Administrator Permission Required")),
        Some(tr(
            "Your account isn’t allowed to do this. Commander can do it as administrator after you confirm in the system’s prompt.",
        )),
    );
    let extra = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.add_css_class("dialog-card");
    let what = gtk::Label::new(Some(description.what));
    what.set_xalign(0.0);
    what.add_css_class("dialog-hint");
    card.append(&what);
    const SHOWN: usize = 4;
    let show_path = |path: &VPath| {
        let label = gtk::Label::new(Some(&path.to_string()));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_tooltip_text(Some(&path.to_string()));
        label.add_css_class("compare-endpoint-path");
        card.append(&label);
    };
    for path in description.paths.iter().take(SHOWN) {
        show_path(path);
    }
    if description.paths.len() > SHOWN {
        let more = gtk::Label::new(Some(&tr!(
            "and {paths} more",
            paths = description.paths.len() - SHOWN
        )));
        more.set_xalign(0.0);
        more.add_css_class("dialog-hint");
        card.append(&more);
    }
    if let Some(to) = &description.to {
        let label = gtk::Label::new(Some(tr("To")));
        label.set_xalign(0.0);
        label.add_css_class("dialog-hint");
        card.append(&label);
        show_path(to);
    }
    extra.append(&card);
    if let Some(note) = description.note {
        extra.append(&dialogs::dialog_banner(
            "commander-triangle-alert-symbolic",
            note,
            "dialog-banner-warning",
        ));
    }
    // The request itself says why it is needed; the original refusal only
    // matters for a closer look.
    if !error.trim().is_empty() {
        extra.append(&problem::folded_details(
            tr("Technical details"),
            error.trim(),
        ));
    }
    dialog.set_extra_child(Some(&extra));
    dialog.add_response("cancel", tr("Cancel"));
    dialog.add_response("administrator", description.approve);
    dialog.set_close_response("cancel");
    if description.destructive {
        dialog.set_default_response(Some("cancel"));
        dialog.set_response_appearance("administrator", adw::ResponseAppearance::Destructive);
    } else {
        dialog.set_default_response(Some("administrator"));
        dialog.set_response_appearance("administrator", adw::ResponseAppearance::Suggested);
    }
    dialog
}

#[cfg(test)]
#[path = "administrator_tests.rs"]
mod tests;
