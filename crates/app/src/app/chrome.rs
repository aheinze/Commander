//! Shared window and dialog close controls.

use super::*;

pub(super) fn window_icon(primary: &str, fallback: &str) -> gtk::Image {
    let icon = gio::ThemedIcon::from_names(&[primary, fallback]);
    gtk::Image::from_gicon(&icon)
}

pub(super) fn close_button() -> gtk::Button {
    let button = gtk::Button::new();
    button.set_child(Some(&window_icon(
        "window-close-symbolic",
        "commander-x-symbolic",
    )));
    button.add_css_class("window-action");
    button.add_css_class("window-close");
    button.set_tooltip_text(Some(tr("Close")));
    button.update_property(&[gtk::accessible::Property::Label(tr("Close"))]);
    button.set_size_request(28, 28);
    button.set_valign(gtk::Align::Center);
    button
}

pub(super) fn dialog_close_button(dialog: &adw::Dialog) -> gtk::Button {
    let button = close_button();
    let dialog = dialog.downgrade();
    button.connect_clicked(move |_| {
        if let Some(dialog) = dialog.upgrade() {
            dialog.close();
        }
    });
    button
}

pub(super) fn dialog_header(dialog: &adw::Dialog) -> adw::HeaderBar {
    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_show_end_title_buttons(false);
    header.pack_end(&dialog_close_button(dialog));
    header
}
