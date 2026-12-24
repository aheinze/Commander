//! Shared preview outcomes. Errors stay with the item and clear on navigation.
use super::*;

pub(super) struct Feedback {
    pub root: gtk::Box,
    icon: gtk::Image,
    title: gtk::Label,
    description: gtk::Label,
    pub retry: gtk::Button,
    open: gtk::Button,
}

impl Feedback {
    pub fn new(input: &relm4::Sender<AppMsg>, generation: Option<&Rc<Cell<u64>>>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 7);
        root.set_halign(gtk::Align::Center);
        root.set_valign(gtk::Align::Center);
        root.add_css_class("preview-feedback");
        let icon = gtk::Image::new();
        icon.set_pixel_size(32);
        let title = gtk::Label::new(None);
        title.add_css_class("inspector-empty-title");
        let description = gtk::Label::new(None);
        description.add_css_class("preview-explanation");
        for label in [&title, &description] {
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_justify(gtk::Justification::Center);
        }
        description.set_max_width_chars(44);
        description.set_lines(4);
        description.set_ellipsize(gtk::pango::EllipsizeMode::End);
        description.set_selectable(true);
        description.set_focusable(false);
        let retry = gtk::Button::with_label(tr("Try Again"));
        let open = gtk::Button::with_label(tr("Open With…"));
        if let Some(generation) = generation {
            actions::connect(&retry, input, generation, Action::Retry);
            actions::connect(&open, input, generation, Action::OpenWith);
        }
        root.append(&icon);
        root.append(&title);
        root.append(&description);
        for button in [&retry, &open] {
            button.set_halign(gtk::Align::Center);
            button.add_css_class("pane-empty-action");
            root.append(button);
        }
        Self {
            root,
            icon,
            title,
            description,
            retry,
            open,
        }
    }

    pub fn error(&self, message: &str, can_retry: bool) {
        self.icon
            .set_icon_name(Some("commander-triangle-alert-symbolic"));
        self.title.set_label(tr("Couldn’t load preview"));
        self.description
            .set_label(&problem::explain(message).text());
        self.description.set_tooltip_text(Some(message));
        self.retry.set_visible(can_retry);
        self.open.set_visible(false);
    }

    pub fn unsupported(&self, preview: &Preview, can_open: bool) {
        crate::icons::set_file_icon(
            &self.icon,
            preview.metadata.kind,
            preview.path.file_name().unwrap_or_default(),
        );
        self.title.set_label(tr("No preview available"));
        self.description
            .set_label(tr("This file can’t be displayed here."));
        self.description.set_tooltip_text(None);
        self.retry.set_visible(false);
        self.open.set_visible(can_open);
    }

    pub fn empty(&self) {
        self.icon.set_icon_name(Some("commander-file-symbolic"));
        self.title.set_label(tr("No item is focused"));
        self.description
            .set_label(tr("Choose a file or folder to preview."));
        self.description.set_tooltip_text(None);
        self.retry.set_visible(false);
        self.open.set_visible(false);
    }
}
