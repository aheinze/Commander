//! Owned mount attempts: cancellation, deadline, stale results and their destination tab.
use super::*;

const CONNECTION_TIMEOUT: Duration = Duration::from_secs(60);

/// The connection deadline counts only time spent waiting for the server. It
/// stops while a sign-in or host-key prompt waits for the user, and the server
/// gets a full timeout again once the user answers.
#[derive(Clone)]
pub(in crate::app) struct Deadline(Rc<DeadlineState>);

struct DeadlineState {
    timeout: Duration,
    timer: RefCell<Option<glib::SourceId>>,
    prompts: Cell<u32>,
    finished: Cell<bool>,
    expired: Box<dyn Fn()>,
}

impl Deadline {
    fn start(timeout: Duration, expired: impl Fn() + 'static) -> Self {
        let deadline = Self(Rc::new(DeadlineState {
            timeout,
            timer: RefCell::new(None),
            prompts: Cell::new(0),
            finished: Cell::new(false),
            expired: Box::new(expired),
        }));
        deadline.arm();
        deadline
    }

    fn arm(&self) {
        self.disarm();
        let state = Rc::downgrade(&self.0);
        let timer = glib::timeout_add_local_once(self.0.timeout, move || {
            if let Some(state) = state.upgrade() {
                state.timer.borrow_mut().take();
                (state.expired)();
            }
        });
        *self.0.timer.borrow_mut() = Some(timer);
    }

    fn disarm(&self) {
        if let Some(timer) = self.0.timer.borrow_mut().take() {
            timer.remove();
        }
    }

    /// A prompt is now waiting for the user.
    pub(in crate::app) fn pause(&self) {
        self.0.prompts.set(self.0.prompts.get() + 1);
        self.disarm();
    }

    /// The user answered a prompt. Replies GVfs receives without a prompt
    /// (supplied credentials) do not restart the clock.
    pub(in crate::app) fn resume(&self) {
        let open = self.0.prompts.get();
        if open == 0 {
            return;
        }
        self.0.prompts.set(open - 1);
        if open == 1 && !self.0.finished.get() {
            self.arm();
        }
    }

    fn finish(&self) {
        self.0.finished.set(true);
        self.disarm();
    }
}

/// A folder, in either pane, waiting for a dropped remote to be mounted again.
pub(in crate::app) struct Reopen {
    pane: PaneId,
    tab: u64,
    path: VPath,
    relative: std::path::PathBuf,
}

pub(in crate::app) struct Request {
    pub id: u64,
    pub uri: String,
    pub tab: u64,
    reopen: Vec<Reopen>,
    task: glib::JoinHandle<()>,
    deadline: Deadline,
}

impl Drop for Request {
    fn drop(&mut self) {
        // Dropping GIO's future cancels its in-flight operation.
        self.task.abort();
        self.deadline.finish();
    }
}

impl AppModel {
    pub(in crate::app) fn begin_remote_request(
        &mut self,
        pane: PaneId,
        connection: RemoteConnection,
        input: &relm4::Sender<AppMsg>,
    ) {
        let uri = connection.uri.clone();
        self.begin_mount(pane, uri, CONNECTION_TIMEOUT, input, move |deadline| {
            mount_connection(connection, Some(deadline))
        });
    }

    pub(in crate::app) fn begin_mount<F>(
        &mut self,
        pane: PaneId,
        uri: String,
        timeout: Duration,
        input: &relm4::Sender<AppMsg>,
        mount: impl FnOnce(Deadline) -> F,
    ) where
        F: std::future::Future<Output = Result<VPath, String>> + 'static,
    {
        if let Some(previous) = self.remote_requests[pane.index()].take() {
            self.leave_reopen(&previous, tr("Connection cancelled"));
        }
        self.remote_serial = self.remote_serial.wrapping_add(1);
        let id = self.remote_serial;
        let tab = self.pane(pane).active().id;
        let expired = input.clone();
        let deadline = Deadline::start(timeout, move || {
            let _ = expired.send(AppMsg::CancelRemote {
                pane,
                id,
                timed_out: true,
            });
        });
        let mount = mount(deadline.clone());
        let complete = input.clone();
        let task = glib::spawn_future_local(async move {
            let result = mount.await;
            let _ = complete.send(AppMsg::RemoteConnected { pane, id, result });
        });
        self.remote_requests[pane.index()] = Some(Request {
            id,
            uri,
            tab,
            reopen: Vec::new(),
            task,
            deadline,
        });
    }

    pub(in crate::app) fn connect_remote_in_pane(
        &mut self,
        pane: PaneId,
        tab: u64,
        uri: String,
        sender: &ComponentSender<Self>,
    ) {
        if !self
            .pane(pane)
            .tabs
            .iter()
            .any(|candidate| candidate.id == tab)
        {
            return;
        }
        match RemoteConnection::parse(&uri) {
            Ok(connection) => {
                self.begin_remote_request(pane, connection, sender.input_sender());
                self.remote_requests[pane.index()].as_mut().unwrap().tab = tab;
            }
            Err(error) => self.pane_mut(pane).error = Some(error.into()),
        }
    }

    /// Mounts a saved remote again when a folder below its last mount point
    /// fails to list because the mount is gone, typically a folder restored
    /// after a restart or reopened from history. Mounts that disappear while
    /// Commander runs move their panes away instead (`leave_device_paths`):
    /// GVfs reports an unmount elsewhere exactly like a dropped connection.
    /// Each pane retries a remote once until one of its listings succeeds, so a
    /// failing server cannot loop.
    pub(in crate::app) fn reconnect_remote(
        &mut self,
        pane: PaneId,
        path: &VPath,
        sender: &ComponentSender<Self>,
    ) -> bool {
        let Some((uri, relative)) = self
            .remote_mounts
            .iter()
            .filter_map(|(uri, root)| {
                let relative = path.as_path().strip_prefix(root.as_path()).ok()?;
                Some((uri.clone(), relative.to_path_buf()))
            })
            .min_by_key(|(_, relative)| relative.components().count())
        else {
            return false;
        };
        // Never replace a connection already in flight in this pane, such as
        // one the user started.
        if self.devices.mounted_remote(&uri).is_some()
            || self.remote_reconnected[pane.index()].as_deref() == Some(uri.as_str())
            || self.remote_requests[pane.index()].is_some()
        {
            return false;
        }
        let reopen = Reopen {
            pane,
            tab: self.pane(pane).active().id,
            path: path.clone(),
            relative,
        };
        // Both panes often show the same server: wait for the other pane's
        // attempt rather than mounting twice with a deadline of its own.
        if let Some(shared) = self.remote_requests[pane.other().index()]
            .as_mut()
            .filter(|request| request.uri == uri)
        {
            shared.reopen.push(reopen);
        } else {
            let Ok(connection) = RemoteConnection::parse(&uri) else {
                return false;
            };
            self.begin_remote_request(pane, connection, sender.input_sender());
            self.remote_requests[pane.index()]
                .as_mut()
                .unwrap()
                .reopen
                .push(reopen);
        }
        self.remote_reconnected[pane.index()] = Some(uri);
        // Show the folder loading instead of the error its vanished mount produced.
        let state = self.pane_mut(pane);
        if let Some(column) = state
            .miller_columns
            .iter_mut()
            .find(|column| &column.path == path)
        {
            column.error = None;
            column.loading = true;
            state.miller_revision = state.miller_revision.wrapping_add(1);
        }
        if &state.active().path == path || state.current_directory() == path {
            state.listing_error = None;
            state.error = None;
            state.loading = true;
        }
        true
    }

    pub(in crate::app) fn cancel_remote(
        &mut self,
        pane: PaneId,
        id: u64,
        timed_out: bool,
        sender: &ComponentSender<Self>,
    ) {
        if !self.remote_requests[pane.index()]
            .as_ref()
            .is_some_and(|request| request.id == id)
        {
            return;
        }
        let request = self.remote_requests[pane.index()].take().unwrap();
        let uri = request.uri.clone();
        let tab = request.tab;
        if timed_out {
            let error = tr(
                "The server did not finish connecting within 60 seconds. Check the connection and try again.",
            );
            self.leave_reopen(&request, &connection_failure(error));
            drop(request);
            show_remote_error(pane, tab, uri, error.into(), sender);
        } else if !self.leave_reopen(&request, tr("Connection cancelled")) {
            notifications::show(notifications::Kind::Info, tr("Connection cancelled"));
        }
    }

    /// Whether the tab at `tab` still shows `path`, as its folder or, in Column
    /// view, as one of its columns.
    fn tab_shows(&self, pane: PaneId, tab: usize, path: &VPath) -> bool {
        let state = self.pane(pane);
        state.tabs[tab].path == *path
            || (tab == state.active_tab
                && (state.current_directory() == path
                    || state
                        .miller_columns
                        .iter()
                        .any(|column| &column.path == path)))
    }

    /// Ends the loading state of folders that waited for this request and
    /// reports `message` there. Returns whether any of them was still showing.
    pub(in crate::app) fn leave_reopen(&mut self, request: &Request, message: &str) -> bool {
        let mut shown = false;
        for reopen in &request.reopen {
            let state = self.pane_mut(reopen.pane);
            if state.active().id != reopen.tab {
                continue;
            }
            if let Some(column) = state
                .miller_columns
                .iter_mut()
                .find(|column| column.path == reopen.path)
            {
                column.loading = false;
                column.error = Some(message.to_owned());
                state.miller_revision = state.miller_revision.wrapping_add(1);
                shown = true;
            }
            if state.active().path == reopen.path || state.current_directory() == &reopen.path {
                state.loading = false;
                // The connection dialog can close while the folder is still
                // unavailable. Keep its recovery actions beside the affected path.
                if state.active().path == reopen.path {
                    state.listing_error = Some(message.to_owned());
                }
                shown = true;
            }
        }
        shown
    }

    pub(in crate::app) fn on_remote_connected(
        &mut self,
        pane: PaneId,
        id: u64,
        result: Result<VPath, String>,
        sender: &ComponentSender<Self>,
    ) {
        if !self.remote_requests[pane.index()]
            .as_ref()
            .is_some_and(|request| request.id == id)
        {
            return;
        }
        let request = self.remote_requests[pane.index()].take().unwrap();
        match result {
            Ok(path) => {
                if self.remote_uris.contains(&request.uri)
                    && self.remote_mounts.get(&request.uri) != Some(&path)
                {
                    self.remote_mounts.insert(request.uri.clone(), path.clone());
                    self.persist_session();
                }
                // A connection the user asked for opens in its tab; reconnections
                // reopen the folders that waited for them.
                if !request.reopen.iter().any(|reopen| reopen.pane == pane) {
                    self.open_connected(pane, request.tab, path.clone(), sender);
                }
                for reopen in &request.reopen {
                    self.reopen_folder(reopen, &path, sender);
                }
            }
            Err(error) => {
                self.push_operation_log(
                    OperationLogTopic::Remote,
                    OperationLogStatus::Error,
                    tr!(
                        "Could not connect to {uri}: {error}",
                        uri = request.uri,
                        error
                    ),
                );
                self.leave_reopen(&request, &connection_failure(&error));
                show_remote_error(pane, request.tab, request.uri.clone(), error, sender);
            }
        }
    }

    /// Shows `path` in the tab `tab` without moving keyboard focus between panes.
    fn open_connected(
        &mut self,
        pane: PaneId,
        tab: u64,
        path: VPath,
        sender: &ComponentSender<Self>,
    ) {
        let Some(tab) = self.pane(pane).tabs.iter().position(|item| item.id == tab) else {
            return;
        };
        if tab == self.pane(pane).active_tab {
            let active = self.active_pane;
            let focus = self.pane(pane).focus_files_epoch;
            self.navigate(pane, path, sender);
            self.active_pane = active;
            if active != pane {
                self.pane_mut(pane).focus_files_epoch = focus;
            }
        } else {
            self.pane_mut(pane).tabs[tab].navigate(path.clone());
            self.pane_mut(pane).tabs_revision = self.pane(pane).tabs_revision.wrapping_add(1);
            self.record_recent(path);
            self.persist_session();
        }
    }

    /// Reopens a folder once its remote is mounted at `root` again, if its tab
    /// still shows it.
    fn reopen_folder(&mut self, reopen: &Reopen, root: &VPath, sender: &ComponentSender<Self>) {
        let state = self.pane(reopen.pane);
        let Some(tab) = state.tabs.iter().position(|item| item.id == reopen.tab) else {
            return;
        };
        if !self.tab_shows(reopen.pane, tab, &reopen.path) {
            return;
        }
        // Joining an empty relative path would append a separator.
        let target = if reopen.relative.as_os_str().is_empty() {
            root.clone()
        } else {
            VPath::from(root.as_path().join(&reopen.relative))
        };
        if target != reopen.path {
            self.open_connected(reopen.pane, reopen.tab, target, sender);
        } else if tab == self.pane(reopen.pane).active_tab {
            // Same mount point: list again without adding a history entry.
            self.start_listing(reopen.pane, sender);
        } else {
            let tab = &mut self.pane_mut(reopen.pane).tabs[tab];
            tab.base_listing = None;
            tab.listing = None;
        }
    }
}

pub(in crate::app) struct StatusWidgets {
    pane: PaneId,
    pub root: gtk::Box,
    label: gtk::Label,
    id: Rc<Cell<u64>>,
}

impl StatusWidgets {
    pub fn new(pane: PaneId, input: &relm4::Sender<AppMsg>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.set_visible(false);
        root.set_margin_start(12);
        root.set_margin_end(12);
        root.set_margin_top(4);
        root.set_margin_bottom(4);
        let spinner = gtk::Spinner::new();
        spinner.start();
        root.append(&spinner);
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_width_chars(1);
        root.append(&label);
        let cancel = gtk::Button::with_label(tr("Cancel"));
        let id = Rc::new(Cell::new(0));
        let request_id = id.clone();
        let input = input.clone();
        cancel.connect_clicked(move |_| {
            let _ = input.send(AppMsg::CancelRemote {
                pane,
                id: request_id.get(),
                timed_out: false,
            });
        });
        root.append(&cancel);
        Self {
            pane,
            root,
            label,
            id,
        }
    }
    pub fn render(&self, request: Option<&Request>, names: &BTreeMap<String, String>) {
        self.root.set_visible(request.is_some());
        if let Some(request) = request {
            self.id.set(request.id);
            let name = names
                .get(&request.uri)
                .map_or(request.uri.as_str(), String::as_str);
            self.label.set_text(&tr!(
                "{pane}: Connecting to {name}…",
                pane = self.pane.label(),
                name
            ));
            self.label.set_tooltip_text(Some(&request.uri));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ux_tests::{button, launch, wait};
    use relm4::ComponentController;

    #[test]
    fn deadline_stops_while_a_prompt_waits_for_the_user() {
        // Deadlines use GLib's default context, like the application's main loop.
        let context = glib::MainContext::default();
        let run = |milliseconds| {
            let until = Instant::now() + Duration::from_millis(milliseconds);
            while Instant::now() < until {
                context.iteration(false);
                thread::sleep(Duration::from_millis(2));
            }
        };
        let expired = Rc::new(Cell::new(0));
        let count = expired.clone();
        let deadline = Deadline::start(Duration::from_millis(40), move || {
            count.set(count.get() + 1);
        });
        deadline.pause();
        run(100);
        assert_eq!(expired.get(), 0, "a prompt stops the clock");
        // A reply without a prompt (supplied credentials) changes nothing.
        deadline.resume();
        deadline.resume();
        run(100);
        assert_eq!(expired.get(), 1, "answering restarts a full timeout");
        deadline.pause();
        deadline.finish();
        deadline.resume();
        run(100);
        assert_eq!(expired.get(), 1, "a finished request never restarts");
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_prompts_pause_the_connection_deadline() {
        let fixture = tempfile::tempdir().unwrap();
        let app = launch(fixture.path());
        let idle = |milliseconds| {
            let until = Instant::now() + Duration::from_millis(milliseconds);
            wait(|| Instant::now() >= until);
        };
        let answer = |label: &str| {
            wait(|| app.widget().visible_dialog().is_some());
            idle(400);
            button(&app.widget().visible_dialog().unwrap(), label)
                .unwrap()
                .emit_clicked();
        };
        let watched = || {
            let expired = Rc::new(Cell::new(0));
            let count = expired.clone();
            let deadline = Deadline::start(Duration::from_millis(150), move || {
                count.set(count.get() + 1);
            });
            (
                mount_operation_with_credentials(None, Some(deadline)),
                expired,
            )
        };

        let (operation, expired) = watched();
        let flags = gio::AskPasswordFlags::NEED_USERNAME | gio::AskPasswordFlags::NEED_PASSWORD;
        operation.emit_by_name::<()>(
            "ask-password",
            &[
                &"Authentication Required\nEnter password for alex",
                &"alex",
                &"",
                &flags,
            ],
        );
        answer("Cancel");
        assert_eq!(expired.get(), 0, "an open sign-in sheet stops the clock");
        wait(|| expired.get() == 1);

        let (operation, expired) = watched();
        operation.emit_by_name::<()>(
            "ask-question",
            &[
                &"Identity Verification Failed\nThe host key changed.",
                &vec!["Log In Anyway".to_owned(), "Cancel".to_owned()],
            ],
        );
        answer("Cancel");
        assert_eq!(
            expired.get(),
            0,
            "an open host-key question stops the clock"
        );
        wait(|| expired.get() == 1);
        wait(|| app.widget().visible_dialog().is_none());

        // Dismissing the question without a choice aborts the mount.
        let (operation, expired) = watched();
        let replies = Rc::new(RefCell::new(Vec::new()));
        let seen = replies.clone();
        operation.connect_reply(move |_, result| seen.borrow_mut().push(result));
        operation.emit_by_name::<()>(
            "ask-question",
            &[
                &"Identity Verification Failed\nThe host key changed.",
                &vec!["Log In Anyway".to_owned(), "Cancel".to_owned()],
            ],
        );
        wait(|| app.widget().visible_dialog().is_some());
        app.widget().visible_dialog().unwrap().close();
        wait(|| expired.get() == 1);
        assert_eq!(*replies.borrow(), [gio::MountOperationResult::Aborted]);
        wait(|| app.widget().visible_dialog().is_none());
        app.widget().close();
        wait(|| !app.widget().is_visible());
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_dropped_remotes_reconnect_once_and_reopen_their_folder() {
        let fixture = tempfile::tempdir().unwrap();
        let app = launch(fixture.path());
        wait(|| !app.model().pane(PaneId::Left).loading);
        let loading = |app: &relm4::Controller<AppModel>| app.model().pane(PaneId::Left).loading;
        let shown = |app: &relm4::Controller<AppModel>| {
            app.model().pane(PaneId::Left).active().path.clone()
        };
        let error = |app: &relm4::Controller<AppModel>| {
            app.model().pane(PaneId::Left).listing_error.clone()
        };
        let uri = "sftp://files.example/projects".to_owned();
        let old_root = fixture.path().join("old-mount");
        let gone = VPath::from(old_root.join("reports"));
        {
            let model = &mut app.state().get_mut().model;
            model.remote_uris.push(uri.clone());
            model
                .remote_mounts
                .insert(uri.clone(), VPath::from(old_root.as_path()));
        }
        let settle = |app: &relm4::Controller<AppModel>, path: &VPath| {
            wait(|| {
                app.model().remote_requests[0].is_none() && !loading(app) && shown(app) == *path
            });
        };

        // A folder below the vanished mount reconnects instead of failing. GIO's
        // local VFS has no SFTP backend, so the attempt fails fast and the folder
        // reports it, rather than staying in its loading state.
        app.emit(AppMsg::Navigate(PaneId::Left, gone.clone()));
        settle(&app, &gone);
        assert!(
            error(&app)
                .as_deref()
                .is_some_and(|error| error.starts_with("Could not connect: SFTP needs")),
            "{:?}",
            error(&app)
        );
        assert_eq!(
            app.model().remote_reconnected[0].as_deref(),
            Some(uri.as_str())
        );

        assert!(app.model().pane(PaneId::Left).error.is_none());
        assert!(button(&app.widgets().panes[0].root, "Try Again").is_some());

        // Retrying the folder does not reconnect again until a listing succeeds.
        let serial = app.model().remote_serial;
        app.emit(AppMsg::ExecuteCommand(CommandId::Refresh));
        wait(|| {
            !loading(&app)
                && error(&app).is_some_and(|error| !error.starts_with("Could not connect"))
        });
        assert_eq!(app.model().remote_serial, serial);
        let home = VPath::from(fixture.path());
        app.emit(AppMsg::Navigate(PaneId::Left, home.clone()));
        settle(&app, &home);
        assert!(app.model().remote_reconnected[0].is_none());

        // Local folders never reconnect, and neither does a pane already connecting.
        let missing = VPath::from(fixture.path().join("missing-local"));
        app.emit(AppMsg::Navigate(PaneId::Left, missing.clone()));
        settle(&app, &missing);
        assert_eq!(app.model().remote_serial, serial);
        let start = |app: &relm4::Controller<AppModel>, uri: &str| {
            app.state().get_mut().model.begin_mount(
                PaneId::Left,
                uri.to_owned(),
                CONNECTION_TIMEOUT,
                app.sender(),
                |_| std::future::pending(),
            );
            app.model().remote_requests[0].as_ref().unwrap().id
        };
        let user = start(&app, "smb://nas.example/share");
        app.emit(AppMsg::Navigate(PaneId::Left, gone.clone()));
        wait(|| !loading(&app) && shown(&app) == gone);
        assert_eq!(app.model().remote_requests[0].as_ref().unwrap().id, user);
        app.emit(AppMsg::CancelRemote {
            pane: PaneId::Left,
            id: user,
            timed_out: false,
        });
        wait(|| app.model().remote_requests[0].is_none());

        // A remount reopens the same subfolder below the new mount point.
        let new_root = fixture.path().join("new-mount");
        std::fs::create_dir_all(new_root.join("reports")).unwrap();
        let reconnect = |app: &relm4::Controller<AppModel>| {
            let id = start(app, &uri);
            let model = &mut app.state().get_mut().model;
            let tab = model.pane(PaneId::Left).active().id;
            model.remote_requests[0]
                .as_mut()
                .unwrap()
                .reopen
                .push(Reopen {
                    pane: PaneId::Left,
                    tab,
                    path: gone.clone(),
                    relative: "reports".into(),
                });
            model.pane_mut(PaneId::Left).loading = true;
            id
        };
        let id = reconnect(&app);
        app.emit(AppMsg::RemoteConnected {
            pane: PaneId::Left,
            id,
            result: Ok(VPath::from(new_root.as_path())),
        });
        let reopened = VPath::from(new_root.join("reports"));
        settle(&app, &reopened);
        assert!(error(&app).is_none());
        assert_eq!(
            app.model().remote_mounts.get(&uri),
            Some(&VPath::from(new_root.as_path()))
        );

        // A user who moved on is not pulled back when the server returns.
        app.emit(AppMsg::Navigate(PaneId::Left, gone.clone()));
        wait(|| !loading(&app) && shown(&app) == gone);
        let id = reconnect(&app);
        app.emit(AppMsg::Navigate(PaneId::Left, home.clone()));
        wait(|| !loading(&app) && shown(&app) == home);
        app.emit(AppMsg::RemoteConnected {
            pane: PaneId::Left,
            id,
            result: Ok(VPath::from(new_root.as_path())),
        });
        wait(|| app.model().remote_requests[0].is_none());
        settle(&app, &home);

        // Starting another connection ends the folder's wait for its remount.
        app.emit(AppMsg::Navigate(PaneId::Left, gone.clone()));
        wait(|| !loading(&app) && shown(&app) == gone);
        reconnect(&app);
        let pending = start(&app, "smb://nas.example/share");
        assert!(!loading(&app));
        assert_eq!(error(&app).as_deref(), Some("Connection cancelled"));
        app.emit(AppMsg::CancelRemote {
            pane: PaneId::Left,
            id: pending,
            timed_out: false,
        });
        wait(|| app.model().remote_requests[0].is_none());

        // Two panes on one server share a connection, and a server back at the
        // same mount point lists both folders again without adding history.
        app.state()
            .get_mut()
            .model
            .remote_mounts
            .insert(uri.clone(), VPath::from(old_root.as_path()));
        let id = reconnect(&app);
        app.emit(AppMsg::Navigate(PaneId::Right, gone.clone()));
        wait(|| {
            app.model().remote_requests[0]
                .as_ref()
                .is_some_and(|request| request.reopen.len() == 2)
        });
        assert!(app.model().remote_requests[1].is_none(), "no second mount");
        assert!(app.model().pane(PaneId::Right).loading);
        let history = app.model().pane(PaneId::Left).active().history.len();
        std::fs::create_dir_all(old_root.join("reports")).unwrap();
        app.emit(AppMsg::RemoteConnected {
            pane: PaneId::Left,
            id,
            result: Ok(VPath::from(old_root.as_path())),
        });
        settle(&app, &gone);
        wait(|| {
            let model = app.model();
            let right = model.pane(PaneId::Right);
            !right.loading
                && right.error.is_none()
                && right.listing_error.is_none()
                && right.active().listing.is_some()
        });
        assert!(error(&app).is_none());
        assert_eq!(
            app.model().pane(PaneId::Left).active().history.len(),
            history
        );
        assert_eq!(app.model().remote_reconnected, [None, None]);
        app.widget().close();
        wait(|| !app.widget().is_visible());
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_remote_attempts_cancel_timeout_and_keep_the_originating_tab() {
        let fixture = tempfile::tempdir().unwrap();
        let destination = fixture.path().join("remote");
        std::fs::create_dir(&destination).unwrap();
        let app = launch(fixture.path());
        let start = |timeout| {
            app.state().get_mut().model.begin_mount(
                PaneId::Left,
                "sftp://test.example/".into(),
                timeout,
                app.sender(),
                |_| std::future::pending(),
            );
            app.model().remote_requests[0].as_ref().unwrap().id
        };
        let first = start(CONNECTION_TIMEOUT);
        // Superseding attempts ignore an old success instead of changing the pane.
        let second = start(CONNECTION_TIMEOUT);
        app.emit(AppMsg::RemoteConnected {
            pane: PaneId::Left,
            id: first,
            result: Ok(destination.clone().into()),
        });
        app.emit(AppMsg::NewTab(PaneId::Left));
        wait(|| app.model().panes[0].tabs.len() == 2);
        assert_eq!(app.model().remote_requests[0].as_ref().unwrap().id, second);
        assert_eq!(app.model().panes[0].tabs[0].path, fixture.path().into());
        app.state().get_mut().model.active_pane = PaneId::Right;
        app.emit(AppMsg::RemoteConnected {
            pane: PaneId::Left,
            id: second,
            result: Ok(destination.clone().into()),
        });
        wait(|| app.model().remote_requests[0].is_none());
        assert_eq!(
            app.model().panes[0].tabs[0].path,
            destination.clone().into()
        );
        assert_eq!(app.model().panes[0].active_tab, 1);
        assert_eq!(app.model().panes[0].active().path, fixture.path().into());
        assert_eq!(app.model().active_pane, PaneId::Right);

        struct Dropped(Rc<Cell<bool>>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let dropped = Rc::new(Cell::new(false));
        let guard = Dropped(dropped.clone());
        app.state().get_mut().model.begin_mount(
            PaneId::Left,
            "sftp://test.example/".into(),
            CONNECTION_TIMEOUT,
            app.sender(),
            |_| async move {
                let _guard = guard;
                std::future::pending().await
            },
        );
        let cancel = app.model().remote_requests[0].as_ref().unwrap().id;
        // Trigger a normal update to render the owned request's status bar.
        app.emit(AppMsg::RemoteConnected {
            pane: PaneId::Left,
            id: first,
            result: Ok(destination.clone().into()),
        });
        wait(|| app.widgets().remote_connecting[0].root.is_visible());
        button(&app.widgets().remote_connecting[0].root, "Cancel")
            .unwrap()
            .emit_clicked();
        wait(|| app.model().remote_requests[0].is_none());
        wait(|| dropped.get());
        app.emit(AppMsg::RemoteConnected {
            pane: PaneId::Left,
            id: cancel,
            result: Ok(destination.clone().into()),
        });
        app.emit(AppMsg::SelectTab(PaneId::Left, 0));
        wait(|| app.model().panes[0].active_tab == 0);
        assert_eq!(app.model().panes[0].tabs[1].path, fixture.path().into());

        let closing = start(CONNECTION_TIMEOUT);
        app.emit(AppMsg::CloseTabAt(PaneId::Left, 0));
        wait(|| app.model().remote_requests[0].is_none());
        assert_eq!(app.model().panes[0].tabs.len(), 1);
        app.emit(AppMsg::RemoteConnected {
            pane: PaneId::Left,
            id: closing,
            result: Ok(destination.clone().into()),
        });
        app.emit(AppMsg::SelectTab(PaneId::Left, 0));

        start(Duration::from_millis(20));
        wait(|| app.model().remote_requests[0].is_none());
        wait(|| {
            notifications::test_messages()
                .iter()
                .any(|message| message.contains("did not finish connecting"))
        });
        assert!(app.widget().visible_dialog().is_none());
        app.widget().close();
        wait(|| !app.widget().is_visible());
    }
}
