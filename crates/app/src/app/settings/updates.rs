//! Update controls live with the About dialog. Closing it cancels its worker,
//! except for an installation that has begun, whose result the window shows.

use super::*;
use crate::updates::{self as updater, Available, Cache, Outcome, Step};
use std::path::PathBuf;

#[cfg(test)]
mod tests;

enum Event {
    Loaded(Cache),
    Checked(Cache, Box<updater::Result<Outcome>>),
    Progress(u64),
    Downloaded(updater::Result<PathBuf>),
    Installing,
    Installed {
        result: updater::Result<semver::Version>,
        /// Whether it got past the download, which closing the dialog cancels.
        began: bool,
    },
    SaveFailed,
}

pub(super) struct Panel {
    pub root: gtk::Box,
    status: notifications::Feedback,
    checked: gtk::Label,
    check: gtk::Button,
    details: gtk::Box,
    description: gtk::Label,
    formats: gtk::DropDown,
    notes: gtk::Label,
    release: gtk::LinkButton,
    install: gtk::Button,
    download: gtk::Button,
    skip: gtk::Button,
    stop: gtk::Button,
    reveal: gtk::Button,
    restart: gtk::Button,
    progress: gtk::ProgressBar,
    cache: RefCell<Cache>,
    available: RefCell<Option<Available>>,
    destination: RefCell<Option<PathBuf>>,
    cancel: RefCell<CancelToken>,
    busy: Cell<bool>,
    closed: Cell<bool>,
    send: relm4::Sender<Event>,
}

impl Panel {
    pub fn new(app: relm4::Sender<AppMsg>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("settings-card");
        root.add_css_class("settings-updates");
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        let labels = gtk::Box::new(gtk::Orientation::Vertical, 4);
        labels.set_hexpand(true);
        let status = notifications::Feedback::default();
        let title = label(tr("Updates"));
        title.add_css_class("settings-row-title");
        let checked = label(tr("Checks run only when you request them."));
        checked.add_css_class("settings-description");
        labels.append(&title);
        labels.append(&checked);
        let check = gtk::Button::with_label(tr("Check for updates"));
        check.add_css_class("settings-row-action");
        check.set_valign(gtk::Align::Center);
        check.set_sensitive(false);
        top.append(&labels);
        top.append(&check);
        root.append(&top);
        let details = gtk::Box::new(gtk::Orientation::Vertical, 10);
        details.set_visible(false);
        let description = label("");
        description.add_css_class("settings-description");
        details.append(&description);
        let formats = gtk::DropDown::from_strings(&[]);
        formats.update_property(&[gtk::accessible::Property::Label(tr(
            "Update package format",
        ))]);
        details.append(&formats);
        let notes = label("");
        notes.set_selectable(true);
        let expander = gtk::Expander::new(Some(tr("Release notes")));
        let notes_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(140)
            .max_content_height(220)
            .propagate_natural_height(true)
            .child(&notes)
            .build();
        expander.set_child(Some(&notes_scroll));
        details.append(&expander);
        let packages = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let install = gtk::Button::with_label(tr("Install update"));
        install.add_css_class("suggested-action");
        install.add_css_class("settings-row-action");
        let download = gtk::Button::with_label(tr("Download…"));
        download.add_css_class("settings-row-action");
        packages.append(&install);
        packages.append(&download);
        details.append(&packages);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let release = gtk::LinkButton::with_label(updater::RELEASES_URL, tr("View release"));
        release.add_css_class("settings-link-pill");
        let skip = gtk::Button::with_label(tr("Skip this version"));
        skip.add_css_class("settings-row-action");
        actions.append(&release);
        actions.append(&skip);
        details.append(&actions);
        root.append(&details);
        let progress = gtk::ProgressBar::new();
        progress.set_show_text(true);
        progress.set_visible(false);
        progress.update_property(&[gtk::accessible::Property::Label(tr(
            "Update download progress",
        ))]);
        root.append(&progress);
        let stop = gtk::Button::with_label(tr("Cancel download"));
        stop.set_halign(gtk::Align::Start);
        stop.set_visible(false);
        root.append(&stop);
        let reveal = gtk::Button::with_label(tr("Show download in folder"));
        reveal.set_halign(gtk::Align::Start);
        reveal.set_visible(false);
        root.append(&reveal);
        let restart = gtk::Button::with_label(tr("Restart Commander"));
        restart.add_css_class("suggested-action");
        restart.add_css_class("settings-row-action");
        restart.set_halign(gtk::Align::Start);
        restart.set_visible(false);
        restart.connect_clicked({
            let app = app.clone();
            move |_| {
                let _ = app.send(AppMsg::Restart);
            }
        });
        root.append(&restart);
        let (send, receive) = relm4::channel();
        let panel = Rc::new(Self {
            root,
            status,
            checked,
            check,
            details,
            description,
            formats,
            notes,
            release,
            install,
            download,
            skip,
            stop,
            reveal,
            restart,
            progress,
            cache: RefCell::default(),
            available: RefCell::default(),
            destination: RefCell::default(),
            cancel: RefCell::new(CancelToken::new()),
            busy: Cell::new(false),
            closed: Cell::new(false),
            send,
        });
        panel.check.connect_clicked({
            let weak = Rc::downgrade(&panel);
            move |_| {
                if let Some(panel) = weak.upgrade() {
                    panel.start_check();
                }
            }
        });
        panel.install.connect_clicked({
            let weak = Rc::downgrade(&panel);
            move |_| {
                if let Some(panel) = weak.upgrade() {
                    panel.start_install();
                }
            }
        });
        panel.download.connect_clicked({
            let weak = Rc::downgrade(&panel);
            move |_| {
                if let Some(panel) = weak.upgrade() {
                    panel.choose_download();
                }
            }
        });
        panel.stop.connect_clicked({
            let weak = Rc::downgrade(&panel);
            move |button| {
                if let Some(panel) = weak.upgrade() {
                    panel.cancel.borrow().cancel();
                    button.set_sensitive(false);
                    panel.status.info(tr("Cancelling download…"));
                }
            }
        });
        panel.skip.connect_clicked({
            let weak = Rc::downgrade(&panel);
            move |_| {
                if let Some(panel) = weak.upgrade() {
                    let version = panel
                        .available
                        .borrow()
                        .as_ref()
                        .map(|update| update.version.to_string());
                    panel.cache.borrow_mut().skipped = version;
                    panel.show_cached_status();
                    panel.status.info(tr("This version will be skipped"));
                    panel.details.set_visible(false);
                    let cache = panel.cache.borrow().clone();
                    let send = panel.send.clone();
                    panel.spawn(move || save_cache(&cache, &send));
                }
            }
        });
        panel.reveal.connect_clicked({
            let weak = Rc::downgrade(&panel);
            move |_| {
                if let Some(panel) = weak.upgrade()
                    && let Some(path) = panel.destination.borrow().as_ref()
                {
                    reveal_in_file_manager(VPath::from(path.as_path()));
                }
            }
        });
        glib::spawn_future_local({
            let weak = Rc::downgrade(&panel);
            async move {
                while let Some(event) = receive.recv().await {
                    match weak.upgrade().filter(|panel| !panel.closed.get()) {
                        Some(panel) => panel.handle(event),
                        None => announce(event, &app),
                    }
                }
            }
        });
        let send = panel.send.clone();
        panel.spawn(move || {
            let cache = Cache::path()
                .map(|path| Cache::load(&path))
                .unwrap_or_default();
            let _ = send.send(Event::Loaded(cache));
        });
        panel
    }

    pub fn close(&self) {
        self.closed.set(true);
        self.cancel.borrow().cancel();
    }

    fn spawn(&self, work: impl FnOnce() + Send + 'static) {
        if let Err(error) = thread::Builder::new()
            .name("commander-updates".into())
            .spawn(work)
        {
            self.set_busy(false);
            self.status
                .error(&tr!("Could not start the update worker: {error}", error));
        }
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.check.set_sensitive(!busy);
        self.formats.set_sensitive(!busy);
        self.install.set_sensitive(!busy);
        self.download.set_sensitive(!busy);
        self.skip.set_sensitive(!busy);
    }

    fn show_cached_status(&self) {
        let cache = self.cache.borrow();
        let checked = cache.checked_at.map(|time| format_moment(time as i64));
        self.checked.set_text(&checked.map_or_else(
            || tr("Checks run only when you request them.").into(),
            |date| tr!("Last checked {date} · Stable releases", date),
        ));
    }

    fn start_check(&self) {
        if self.busy.get() {
            return;
        }
        self.set_busy(true);
        self.details.set_visible(false);
        self.reveal.set_visible(false);
        self.progress.set_visible(false);
        self.status.info(tr("Checking GitHub Releases…"));
        let cancel = CancelToken::new();
        *self.cancel.borrow_mut() = cancel.clone();
        let mut cache = self.cache.borrow().clone();
        let send = self.send.clone();
        self.spawn(move || {
            let result = updater::check(&mut cache, &cancel);
            if cancel.is_cancelled() {
                return;
            }
            let saved = Cache::path().is_none_or(|path| cache.save(&path).is_ok());
            let _ = send.send(Event::Checked(cache, Box::new(result)));
            if !saved {
                let _ = send.send(Event::SaveFailed);
            }
        });
    }

    fn show_available(&self, update: Available) {
        self.status.info(&tr!(
            "Commander {version} is available",
            version = update.version
        ));
        let text = if update.notice.is_empty() {
            update.installation.description.clone()
        } else {
            format!("{}\n{}", update.notice, update.installation.description)
        };
        self.description.set_text(&text);
        self.notes.set_text(if update.notes.is_empty() {
            tr("No release notes were provided. See the release page for details.")
        } else {
            &update.notes
        });
        self.release.set_uri(&update.url());
        let labels: Vec<_> = update
            .assets
            .iter()
            .map(|asset| {
                format!(
                    "{} · {}",
                    asset.format.label(),
                    format_size(asset.size, EntryKind::File)
                )
            })
            .collect();
        self.formats.set_model(Some(&gtk::StringList::new(
            &labels.iter().map(String::as_str).collect::<Vec<_>>(),
        )));
        let preferred = update
            .assets
            .iter()
            .position(|asset| Some(asset.format) == update.installation.preferred)
            .unwrap_or(0);
        self.formats.set_selected(preferred as u32);
        // An installation that updates itself has only one suitable format.
        let installable = update.installable().is_some();
        self.formats
            .set_visible(!installable && !update.assets.is_empty());
        self.install.set_visible(installable);
        self.download.set_visible(!update.assets.is_empty());
        if installable {
            self.download.remove_css_class("suggested-action");
        } else {
            self.download.add_css_class("suggested-action");
        }
        self.details.set_visible(true);
        *self.available.borrow_mut() = Some(update);
    }

    fn show_download(&self) -> CancelToken {
        self.status.info(tr("Downloading update…"));
        self.progress.set_fraction(0.0);
        self.progress.set_text(Some(tr("Starting download…")));
        self.progress.set_visible(true);
        self.stop.set_sensitive(true);
        self.stop.set_visible(true);
        let cancel = CancelToken::new();
        *self.cancel.borrow_mut() = cancel.clone();
        cancel
    }

    fn start_install(&self) {
        if self.busy.get() {
            return;
        }
        let Some(update) = self.available.borrow().clone() else {
            return;
        };
        self.set_busy(true);
        self.reveal.set_visible(false);
        let cancel = self.show_download();
        let send = self.send.clone();
        self.spawn(move || {
            let mut last = Instant::now();
            let mut began = false;
            let result = updater::install(&update, &cancel, |step| match step {
                Step::Downloading(received) => {
                    if last.elapsed() >= Duration::from_millis(100) {
                        let _ = send.send(Event::Progress(received));
                        last = Instant::now();
                    }
                }
                Step::Installing => {
                    began = true;
                    let _ = send.send(Event::Installing);
                }
            });
            let _ = send.send(Event::Installed { result, began });
        });
    }

    fn show_installed(&self, version: &semver::Version) {
        self.checked.set_text(&installed_text(version));
        self.check.set_sensitive(false);
        self.details.set_visible(false);
        self.reveal.set_visible(false);
        self.restart.set_visible(true);
    }

    fn choose_download(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let Some(update) = self.available.borrow().clone() else {
            return;
        };
        let Some(asset) = update.assets.get(self.formats.selected() as usize).cloned() else {
            return;
        };
        let Some(parent) = self.root.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let chooser = gtk::FileDialog::builder()
            .title(tr("Save Commander update"))
            .initial_name(&asset.name)
            .accept_label(tr("Download"))
            .build();
        self.set_busy(true);
        glib::spawn_future_local({
            let weak = Rc::downgrade(self);
            async move {
                let result = chooser.save_future(Some(&parent)).await;
                let Some(panel) = weak.upgrade() else {
                    return;
                };
                if panel.closed.get() {
                    return;
                }
                let file = match result {
                    Ok(file) => file,
                    Err(error) => {
                        panel.set_busy(false);
                        if !error.matches(gtk::DialogError::Dismissed)
                            && !error.matches(gtk::DialogError::Cancelled)
                        {
                            panel.status.error(&tr!(
                                "Could not choose a download location: {error}",
                                error
                            ));
                        }
                        return;
                    }
                };
                let Some(path) = file.path() else {
                    panel.set_busy(false);
                    panel
                        .status
                        .error(tr("Choose a local folder for the download."));
                    return;
                };
                let cancel = panel.show_download();
                let send = panel.send.clone();
                panel.spawn(move || {
                    let mut last = Instant::now();
                    let result = updater::download(&update, &asset, &path, &cancel, |received| {
                        if last.elapsed() >= Duration::from_millis(100) || received == asset.size {
                            let _ = send.send(Event::Progress(received));
                            last = Instant::now();
                        }
                    });
                    let _ = send.send(Event::Downloaded(result));
                });
            }
        });
    }

    fn handle(&self, event: Event) {
        if self.closed.get() {
            return;
        }
        match event {
            Event::Loaded(cache) => {
                *self.cache.borrow_mut() = cache;
                self.set_busy(false);
                self.show_cached_status();
                if let Some(version) = updater::installed() {
                    self.show_installed(&version);
                }
            }
            Event::Checked(cache, result) => {
                *self.cache.borrow_mut() = cache;
                self.set_busy(false);
                self.show_cached_status();
                match *result {
                    Ok(Outcome::Current) => self.status.info(tr("Commander is up to date")),
                    Ok(Outcome::NoRelease) => self.status.info(tr("No stable release is published yet")),
                    Ok(Outcome::Available(update)) => self.show_available(*update),
                    Err(error) => {
                        let retry = error.retry_at.and_then(|time| glib::DateTime::from_unix_local(time as i64).ok())
                            .and_then(|date| date.format("%H:%M:%S").ok());
                        self.status.error(&retry.map_or(error.message.clone(), |time| tr!("{error} Retry after {time}.", error = error.message, time)));
                    }
                }
            }
            Event::Progress(received) => {
                if let Some(update) = self.available.borrow().as_ref()
                    && let Some(asset) = update.assets.get(self.formats.selected() as usize) {
                    self.progress.set_fraction((received as f64 / asset.size as f64).clamp(0.0, 1.0));
                    self.progress.set_text(Some(&tr!("{size} of {size2}", size = format_size(received, EntryKind::File), size2 = format_size(asset.size, EntryKind::File))));
                }
            }
            Event::Downloaded(result) => {
                self.set_busy(false);
                self.stop.set_visible(false);
                self.progress.set_visible(false);
                match result {
                    Ok(path) => {
                        self.status.success(tr("Download verified and saved. Install the downloaded package manually."));
                        *self.destination.borrow_mut() = Some(path);
                        self.reveal.set_visible(true);
                    }
                    Err(error) => self.status.error(&error.message),
                }
            }
            Event::Installing => {
                self.stop.set_visible(false);
                self.progress.set_fraction(1.0);
                self.progress.set_text(Some(tr("Installing…")));
                self.status.info(tr("Installing update…"));
            }
            Event::Installed { result, .. } => {
                self.set_busy(false);
                self.stop.set_visible(false);
                self.progress.set_visible(false);
                match result {
                    Ok(version) => {
                        self.show_installed(&version);
                        self.status.success(&installed_text(&version));
                    }
                    Err(error) => self.status.error(&error.message),
                }
            }
            Event::SaveFailed => self.status.error(tr("Could not save update preferences. This check still applies to the current session.")),
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.cancel.get_mut().cancel();
    }
}

fn installed_text(version: &semver::Version) -> String {
    tr!(
        "Commander {version} is installed. Restart to use it.",
        version
    )
}

/// Shows how an installation ended after the dialog it was started from was closed.
fn announce(event: Event, app: &relm4::Sender<AppMsg>) {
    match event {
        Event::Installed {
            result: Ok(version),
            ..
        } => {
            let app = app.clone();
            notifications::action(
                notifications::Kind::Success,
                &installed_text(&version),
                tr("Restart"),
                move || {
                    let _ = app.send(AppMsg::Restart);
                },
            );
        }
        Event::Installed {
            result: Err(error),
            began: true,
        } => notifications::error(&error.message),
        _ => {}
    }
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label
}

fn save_cache(cache: &Cache, send: &relm4::Sender<Event>) {
    if let Some(path) = Cache::path()
        && cache.save(&path).is_err()
    {
        let _ = send.send(Event::SaveFailed);
    }
}
