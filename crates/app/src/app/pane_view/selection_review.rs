//! Pane-local selection controls. Review never falls back to the cursor.
use super::*;

pub(super) struct SelectionReview {
    menu: gtk::MenuButton,
    pub(super) count_slot: gtk::Box,
    count: gtk::Label,
    pub(super) models: Rc<RefCell<Vec<ListingListModel>>>,
    arrow: gtk::Image,
    clear: gtk::Button,
    steps: gtk::Box,
    pub(super) step_slot: gtk::Box,
    popup_steps: gtk::Box,
    heading: gtk::Label,
    popover: gtk::Popover,
}

fn step_buttons(
    pane: PaneId,
    sender: &ComponentSender<AppModel>,
    popover: Option<&gtk::Popover>,
) -> gtk::Box {
    let steps = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    for (icon, label, next) in [
        (
            "commander-chevron-left-symbolic",
            tr("Previous marked item"),
            false,
        ),
        (
            "commander-chevron-right-symbolic",
            tr("Next marked item"),
            true,
        ),
    ] {
        let button = icon_button(icon, label);
        button.add_css_class("pane-status-action");
        let popup = popover.map(|p| p.downgrade());
        connect_button(&button, sender, move || {
            if let Some(popup) = popup.as_ref().and_then(|p| p.upgrade()) {
                popup.popdown();
            }
            AppMsg::JumpSelection(
                pane,
                if next {
                    SelectionJump::Next
                } else {
                    SelectionJump::Previous
                },
            )
        });
        steps.append(&button);
    }
    steps
}

impl SelectionReview {
    pub(super) fn new(
        pane: PaneId,
        sender: &ComponentSender<AppModel>,
        footer: &gtk::Box,
        status: &gtk::Label,
    ) -> Self {
        let menu = gtk::MenuButton::new();
        menu.add_css_class("pane-summary");
        menu.set_direction(gtk::ArrowType::Up);
        menu.set_hexpand(true);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        let arrow = gtk::Image::from_icon_name("commander-chevron-down-symbolic");
        arrow.set_pixel_size(10);
        let count_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let count = gtk::Label::new(None);
        count.set_ellipsize(gtk::pango::EllipsizeMode::End);
        count.add_css_class("pane-total");
        count_slot.append(&count);
        content.append(&count_slot);
        content.append(status);
        content.append(&arrow);
        menu.set_child(Some(&content));
        footer.append(&menu);

        let steps = step_buttons(pane, sender, None);
        let step_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        step_slot.append(&steps);
        footer.append(&step_slot);
        let clear = icon_button("commander-x-symbolic", tr("Clear selection"));
        clear.add_css_class("pane-status-action");
        connect_button(&clear, sender, move || AppMsg::ClearPaneSelection(pane));
        footer.append(&clear);

        let popover = gtk::Popover::new();
        popover.add_css_class("selection-review");
        let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let heading = gtk::Label::new(None);
        heading.add_css_class("topbar-menu-heading");
        heading.set_xalign(0.0);
        heading.set_hexpand(true);
        header.append(&heading);
        let popup_steps = step_buttons(pane, sender, Some(&popover));
        header.append(&popup_steps);
        body.append(&header);
        let models = Rc::new(RefCell::new(Vec::new()));
        let list = review_list(pane, sender, Rc::clone(&models), &popover);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .width_request(338)
            .max_content_height(280)
            .propagate_natural_height(true)
            .child(&list)
            .build();
        body.append(&scroll);
        popover.set_child(Some(&body));
        menu.set_popover(Some(&popover));
        Self {
            menu,
            models,
            count_slot,
            count,
            arrow,
            steps,
            step_slot,
            popup_steps,
            clear,
            heading,
            popover,
        }
    }

    pub(super) fn render(
        &self,
        state: &PaneState,
        changed: bool,
        count: Option<&str>,
        status: &str,
    ) {
        let available = count.is_some();
        if let Some(count) = count {
            self.count.set_label(&format!("{count} ·"));
        }
        self.count.set_visible(available);
        self.menu.set_halign(if available {
            gtk::Align::Start
        } else {
            gtk::Align::Fill
        });
        if (changed || !available) && self.popover.get_visible() {
            self.popover.popdown();
        }
        self.menu.set_sensitive(available);
        self.arrow.set_visible(available);
        self.clear.set_visible(available);
        self.steps
            .set_visible(available && state.selection.is_marked());
        self.popup_steps.set_visible(state.selection.is_marked());
        if available {
            let count = state.selection.len();
            self.heading.set_label(&if state.selection.is_marked() {
                tr_n!(count, "{count} item marked", "{count} items marked")
            } else {
                tr_n!(count, "{count} item selected", "{count} items selected")
            });
            let label = tr!("Review selection · {status}", status);
            self.menu.set_tooltip_text(Some(&label));
            self.menu
                .update_property(&[gtk::accessible::Property::Label(&label)]);
        } else {
            self.menu.set_tooltip_text(Some(status));
            self.menu
                .update_property(&[gtk::accessible::Property::Label(status)]);
        }
    }
}

fn review_list(
    pane: PaneId,
    sender: &ComponentSender<AppModel>,
    models: Rc<RefCell<Vec<ListingListModel>>>,
    popover: &gtk::Popover,
) -> gtk::ListView {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon = gtk::Image::new();
        icon.set_pixel_size(16);
        content.append(&icon);
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_single_line_mode(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        content.append(&label);
        item.set_child(Some(&content));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let content = item.child().unwrap();
        let icon = content.first_child().and_downcast::<gtk::Image>().unwrap();
        let label = content.last_child().and_downcast::<gtk::Label>().unwrap();
        let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let row = boxed.borrow::<RowReference>();
        let Some((path, kind)) = review_target(&row) else {
            return;
        };
        let name = path.file_name().unwrap_or_default();
        crate::icons::set_file_icon(&icon, kind, name);
        let display = if row.child.is_some() {
            path.as_path()
                .strip_prefix(row.listing.parent().as_path())
                .map_or_else(
                    |_| display_name(name),
                    |relative| display_name(relative.as_os_str()),
                )
        } else {
            display_name(name)
        };
        set_file_name(&label, &display, kind);
        content.set_tooltip_text(Some(&path.to_string()));
    });
    let groups = gio::ListStore::new::<gtk::SelectionFilterModel>();
    let selected = gtk::FlattenListModel::new(Some(groups.clone()));
    let list = gtk::ListView::new(Some(gtk::NoSelection::new(Some(selected))), Some(factory));
    list.set_single_click_activate(true);
    list.add_css_class("selection-items");
    let shown = groups.clone();
    let input = sender.input_sender().clone();
    popover.connect_show(move |_| {
        // Keep GTK's virtual rows and native paths. Even Select All needs only
        // one filter per visible column, and only while the menu is open.
        for model in models.borrow().iter() {
            shown.append(&gtk::SelectionFilterModel::new(Some(model)));
        }
        let _ = input.send(AppMsg::ActivatePane(pane));
    });
    popover.connect_closed(move |_| groups.remove_all());
    let popup = popover.downgrade();
    let input = sender.input_sender().clone();
    list.connect_activate(move |list, index| {
        let Some(item) = list
            .model()
            .and_then(|model| model.item(index))
            .and_downcast::<glib::BoxedAnyObject>()
        else {
            return;
        };
        let Some((path, _)) = review_target(&item.borrow::<RowReference>()) else {
            return;
        };
        if let Some(popup) = popup.upgrade() {
            popup.popdown();
        }
        let _ = input.send(AppMsg::JumpSelection(pane, SelectionJump::File(path)));
    });
    list
}

fn review_target(row: &RowReference) -> Option<(VPath, EntryKind)> {
    if let Some(node) = &row.child {
        return Some((node.path.clone(), node.kind));
    }
    let entry = row.listing.entry(row.source_index)?;
    Some((row.listing.parent().join_name(entry.name()), entry.kind()))
}
