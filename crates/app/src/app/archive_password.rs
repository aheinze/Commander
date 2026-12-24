//! Password sheets bridge archive workers to the main thread without blocking GTK.
use super::*;
use crate::archive::Password;
use std::sync::mpsc::{RecvTimeoutError, SyncSender};

#[derive(Clone, Copy, Debug)]
pub(super) enum Context {
    Browse(PaneId, JobId),
    Reload(JobId),
    Operation(JobId),
}

#[derive(Debug)]
pub(crate) struct Request {
    context: Context,
    source: VPath,
    incorrect: bool,
    cancel: CancelToken,
    reply: SyncSender<Option<Password>>,
}

// Only called on an archive worker. Cancellation remains responsive while a
// sheet is open, and the generation check below rejects stale worker requests.
pub(super) fn request(
    input: &relm4::Sender<AppMsg>,
    context: Context,
    source: &VPath,
    incorrect: bool,
    cancel: &CancelToken,
) -> Option<Password> {
    let (reply, receiver) = std::sync::mpsc::sync_channel(1);
    input
        .send(AppMsg::ArchivePasswordRequested(Request {
            context,
            source: source.clone(),
            incorrect,
            cancel: cancel.clone(),
            reply,
        }))
        .ok()?;
    loop {
        if cancel.is_cancelled() {
            return None;
        }
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(password) => return password,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

impl AppModel {
    pub(super) fn on_archive_password_request(&mut self, request: Request) {
        let current = match request.context {
            Context::Browse(pane, id) => self.archive_browse_is_current(pane, id),
            Context::Operation(id) => self
                .operations
                .get(&id)
                .is_some_and(OperationStatus::is_active),
            Context::Reload(id) => self.archive_reload_is_current(&request.source, id),
        };
        if !current || request.cancel.is_cancelled() {
            return;
        }
        let source = self.archive_mounts.display(&request.source);
        show_password_dialog(source, request);
    }
}

fn show_password_dialog(source: VPath, request: Request) {
    let Some(window) = relm4::main_application()
        .active_window()
        .or_else(|| relm4::main_application().windows().first().cloned())
    else {
        return;
    };
    let (dialog, view) =
        dialogs::utility_dialog(tr("Unlock Archive"), 460, 0, "archive-password-dialog");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.add_css_class("dialog-body");

    let archive_card = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    archive_card.add_css_class("dialog-card");
    let icon = gtk::Image::from_icon_name("commander-file-archive-symbolic");
    icon.set_pixel_size(22);
    icon.set_valign(gtk::Align::Center);
    let archive_labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
    archive_labels.set_hexpand(true);
    let archive_name = source
        .file_name()
        .map_or_else(|| source.to_string(), display_name);
    let title = gtk::Label::new(Some(&archive_name));
    title.set_xalign(0.0);
    title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    title.add_css_class("compare-endpoint-path");
    let parent_text = source
        .parent()
        .map_or_else(|| source.to_string(), |p| p.to_string());
    let subtitle = gtk::Label::new(Some(&parent_text));
    subtitle.set_xalign(0.0);
    subtitle.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    subtitle.set_tooltip_text(Some(&source.to_string()));
    subtitle.add_css_class("dialog-hint");
    archive_labels.append(&title);
    archive_labels.append(&subtitle);
    archive_card.append(&icon);
    archive_card.append(&archive_labels);
    body.append(&archive_card);

    if request.incorrect {
        body.append(&dialogs::dialog_banner(
            "commander-triangle-alert-symbolic",
            tr("The password was not accepted, or the archive is damaged. Try again."),
            "dialog-banner-error",
        ));
    }

    let password = gtk::PasswordEntry::new();
    password.set_show_peek_icon(true);
    password.set_activates_default(true);
    password.set_tooltip_text(Some(tr("Archive password")));
    if request.incorrect {
        password.add_css_class("error");
    }
    body.append(&dialogs::form_row(tr("Password"), &password));

    let caps_banner = dialogs::dialog_banner(
        "commander-triangle-alert-symbolic",
        tr("Caps Lock is on."),
        "dialog-banner-warning",
    );
    let caps_locked = || {
        gdk::Display::default()
            .and_then(|d| d.default_seat())
            .and_then(|s| s.keyboard())
            .is_some_and(|kb| kb.is_caps_locked())
    };
    caps_banner.set_visible(caps_locked());
    body.append(&caps_banner);
    {
        let caps_banner = caps_banner.clone();
        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.connect_key_released(move |_, _, _, _| {
            caps_banner.set_visible(caps_locked());
        });
        password.add_controller(key_ctrl);
    }

    let hint = gtk::Label::new(Some(tr(
        "Kept in memory for this session only. Never saved to settings.",
    )));
    hint.add_css_class("dialog-hint");
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    body.append(&hint);
    root.append(&body);
    let actions = dialogs::dialog_actions();
    let cancel = gtk::Button::with_label(tr("Cancel"));
    cancel.add_css_class("dialog-button");
    let unlock = gtk::Button::with_label(tr("Unlock"));
    unlock.add_css_class("dialog-button");
    unlock.add_css_class("suggested-action");
    unlock.set_sensitive(false);
    password.connect_changed(glib::clone!(
        #[weak]
        unlock,
        move |password| {
            password.remove_css_class("error");
            unlock.set_sensitive(!password.text().is_empty());
        }
    ));
    actions.append(&cancel);
    actions.append(&unlock);
    root.append(&actions);
    view.set_content(Some(&root));
    dialog.set_default_widget(Some(&unlock));
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    let reply = request.reply.clone();
    unlock.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        password,
        move |_| {
            if let Some(value) = Password::new(password.text().to_string()) {
                let _ = reply.try_send(Some(value));
                password.set_text("");
                dialog.close();
            }
        }
    ));
    let closed = Rc::new(Cell::new(false));
    dialog.connect_closed(glib::clone!(
        #[strong]
        closed,
        #[weak]
        password,
        move |_| {
            closed.set(true);
            password.set_text("");
            let _ = request.reply.try_send(None);
        }
    ));
    let weak_dialog = dialog.downgrade();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(dialog) = weak_dialog.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if closed.get() || dialog.root().is_none() {
            return glib::ControlFlow::Break;
        }
        if request.cancel.is_cancelled() {
            dialog.close();
            return glib::ControlFlow::Break;
        }
        if !dialog.is_visible() {
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
    dialog.present(Some(&window));
    password.grab_focus();
}
