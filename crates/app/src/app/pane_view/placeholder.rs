//! Shared empty, filtered, loading and recovery states for a folder.
use super::*;

#[derive(PartialEq)]
pub(super) enum Placeholder {
    Empty,
    Filtered(String),
    Loading,
    Failed(VPath, String),
}

impl Placeholder {
    pub(super) fn for_folder(path: &VPath, error: Option<&str>, filter: &str) -> Self {
        if let Some(error) = error {
            Self::Failed(path.clone(), error.to_owned())
        } else if !filter.is_empty() {
            Self::Filtered(filter.to_owned())
        } else {
            Self::Empty
        }
    }

    pub(super) fn render(
        &self,
        container: &gtk::Box,
        pane: PaneId,
        sender: &ComponentSender<AppModel>,
    ) {
        while let Some(child) = container.first_child() {
            container.remove(&child);
        }
        let (icon, title) = match self {
            Self::Empty => (
                "commander-folder-open-symbolic",
                "This folder is empty".into(),
            ),
            Self::Loading => ("", "Loading…".into()),
            Self::Failed(..) => (
                "commander-triangle-alert-symbolic",
                "Couldn’t open this folder".into(),
            ),
            Self::Filtered(query) => (
                "commander-search-symbolic",
                format!("No items match “{query}”"),
            ),
        };
        container.set_can_target(matches!(self, Self::Filtered(_) | Self::Failed(..)));
        if matches!(self, Self::Loading) {
            let spinner = gtk::Spinner::new();
            spinner.set_spinning(true);
            container.append(&spinner);
        } else {
            let image = gtk::Image::from_icon_name(icon);
            image.set_pixel_size(28);
            image.add_css_class("pane-empty-icon");
            container.append(&image);
        }
        let message = gtk::Label::new(Some(&title));
        message.add_css_class("pane-empty-title");
        message.set_wrap(true);
        message.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        message.set_max_width_chars(36);
        if matches!(self, Self::Filtered(_)) {
            message.set_lines(3);
            message.set_ellipsize(gtk::pango::EllipsizeMode::End);
        }
        message.set_justify(gtk::Justification::Center);
        container.append(&message);
        match self {
            Self::Filtered(_) => {
                let clear = action("Clear filter");
                connect_button(&clear, sender, move || {
                    AppMsg::SetPaneFilter(pane, String::new())
                });
                container.append(&clear);
            }
            Self::Failed(path, error) => {
                let retry = action("Try Again");
                let path = path.clone();
                connect_button(&retry, sender, move || {
                    AppMsg::RetryListing(pane, path.clone())
                });
                container.append(&retry);
                let details = gtk::Button::with_label("Details");
                details.add_css_class("flat");
                details.add_css_class("pane-error-details");
                details.set_halign(gtk::Align::Center);
                let error = error.clone();
                details.connect_clicked(move |button| {
                    let Some(parent) = button.root().and_downcast::<gtk::Window>() else {
                        return;
                    };
                    let dialog = AlertSheet::new(Some("Couldn’t open this folder"), Some(&error));
                    dialog.add_response("copy", "Copy Details");
                    dialog.add_response("close", "Close");
                    dialog.set_default_response(Some("close"));
                    dialog.set_close_response("close");
                    let error = error.clone();
                    dialog.connect_response(Some("copy"), move |_, _| {
                        if let Some(display) = gdk::Display::default() {
                            display.clipboard().set_text(&error);
                        }
                    });
                    dialog.present(Some(&parent));
                });
                container.append(&details);
            }
            Self::Empty | Self::Loading => {}
        }
    }
}

fn action(label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("pane-empty-action");
    button.set_halign(gtk::Align::Center);
    button
}
