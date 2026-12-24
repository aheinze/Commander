//! One sort menu across views. List headers already show the primary field.
use super::*;

const FIELDS: [(SortKey, &str); 4] = [
    (SortKey::Name, mark("Name")),
    (SortKey::Size, mark("Size")),
    (SortKey::Modified, mark("Modified")),
    (SortKey::Kind, mark("Type")),
];

pub(super) struct SortMenu {
    pub button: gtk::MenuButton,
    field: gtk::Label,
    icon: gtk::Image,
    fields: Vec<gtk::ToggleButton>,
    descending: gtk::ToggleButton,
}

impl SortMenu {
    pub fn new(pane: PaneId, sender: &ComponentSender<AppModel>) -> Self {
        let button = gtk::MenuButton::new();
        button.add_css_class("sort-menu");
        button.set_valign(gtk::Align::Center);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let field = gtk::Label::new(None);
        let icon = gtk::Image::new();
        content.append(&field);
        content.append(&icon);
        button.set_child(Some(&content));
        let popover = gtk::Popover::new();
        popover.add_css_class("topbar-popover");
        let choices = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let title = gtk::Label::new(Some(tr("Sort by")));
        title.add_css_class("topbar-menu-heading");
        title.set_xalign(0.0);
        choices.append(&title);
        let mut fields = Vec::new();
        for (key, name) in FIELDS {
            let name = tr(name);
            let item = topbar::toggle_row(gtk::ToggleButton::new(), name);
            if let Some(first) = fields.first() {
                item.set_group(Some(first));
            }
            let input = sender.input_sender().clone();
            let popup = popover.downgrade();
            // A model-driven set_active() must never dispatch another sort.
            item.connect_clicked(move |_| {
                let _ = input.send(AppMsg::SetSort(pane, key));
                if let Some(popup) = popup.upgrade() {
                    popup.popdown();
                }
            });
            choices.append(&item);
            fields.push(item);
        }
        choices.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let descending = topbar::toggle_row(gtk::ToggleButton::new(), tr("Descending"));
        let input = sender.input_sender().clone();
        let popup = popover.downgrade();
        descending.connect_clicked(move |_| {
            let _ = input.send(AppMsg::ToggleSortDirection(pane));
            if let Some(popup) = popup.upgrade() {
                popup.popdown();
            }
        });
        choices.append(&descending);
        popover.set_child(Some(&choices));
        button.set_popover(Some(&popover));
        Self {
            button,
            field,
            icon,
            fields,
            descending,
        }
    }

    pub fn render(&self, sort: SortSpec, mode: PaneViewMode) {
        let index = FIELDS.iter().position(|(key, _)| *key == sort.key).unwrap();
        let name = tr(FIELDS[index].1);
        let descending = sort.direction == SortDirection::Descending;
        self.fields[index].set_active(true);
        self.descending.set_active(descending);
        self.field.set_label(name);
        self.field
            .set_visible(mode != PaneViewMode::List || sort.key == SortKey::Kind);
        self.icon.set_icon_name(Some(if descending {
            "commander-arrow-down-z-a-symbolic"
        } else {
            "commander-arrow-down-a-z-symbolic"
        }));
        let order = if descending {
            tr("descending")
        } else {
            tr("ascending")
        };
        let label = tr!("Sort by {name} · {order}", name, order);
        self.button.set_tooltip_text(Some(&label));
        self.button
            .update_property(&[gtk::accessible::Property::Label(&label)]);
    }
}
