//! Saved profiles store the folder pair and comparison rules, never a plan.
use super::*;

impl Comparison {
    pub(super) fn install_profiles(self: &Rc<Self>) {
        let pop = gtk::Popover::new();
        self.profile_menu.set_popover(Some(&pop));
        let weak = Rc::downgrade(self);
        pop.connect_show(move |pop| {
            if let Some(state) = weak.upgrade() {
                state.profile_contents(pop);
            }
        });
    }

    fn profile_contents(self: &Rc<Self>, pop: &gtk::Popover) {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_margin_top(6);
        content.set_margin_bottom(6);
        content.set_margin_start(6);
        content.set_margin_end(6);
        content.set_width_request(330);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name = gtk::Entry::builder()
            .placeholder_text(tr("Profile name"))
            .hexpand(true)
            .max_length(80)
            .build();
        let save = power_tools::button(tr("Save"));
        save.add_css_class("suggested-action");
        line.append(&name);
        line.append(&save);
        content.append(&line);
        let hint = power_tools::summary(Some(tr(
            "Save both folders, direction, verification, mirror and exclusions. Loading compares again.",
        )));
        hint.set_max_width_chars(40);
        content.append(&hint);
        let context = Rc::downgrade(self);
        let popup = pop.downgrade();
        let entry = name.clone();
        save.connect_clicked(move |_| {
            let Some(state) = context.upgrade() else {
                return;
            };
            let key = entry.text().trim().to_owned();
            let error = if key.is_empty() {
                Some(tr("Enter a name for this profile."))
            } else if state.profiles.borrow().contains_key(&key) {
                Some(tr("That profile name is already in use."))
            } else if Exclusions::parse(&state.exclude.text()).is_err() {
                Some(tr("Check the exclusion patterns."))
            } else {
                None
            };
            if let Some(error) = error {
                hint.set_text(error);
                hint.add_css_class("error");
                return;
            }
            let roots = state.roots.borrow();
            let profile = SyncProfile {
                left: roots.0.to_storage_string(),
                right: roots.1.to_storage_string(),
                reverse: state.direction.selected() == 1,
                mirror: state.mirror.is_active(),
                verify: state.verify.is_active(),
                exclusions: state.exclude.text().to_string(),
            };
            state
                .profiles
                .borrow_mut()
                .insert(key.clone(), profile.clone());
            let _ = state.input.send(AppMsg::SetSyncProfile(key, Some(profile)));
            if let Some(pop) = popup.upgrade() {
                pop.popdown();
            }
        });
        let save = save.downgrade();
        name.connect_activate(move |_| {
            if let Some(save) = save.upgrade() {
                save.emit_clicked();
            }
        });
        let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
        for (key, profile) in self.profiles.borrow().iter() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let load = gtk::Button::new();
            load.add_css_class("flat");
            load.set_hexpand(true);
            load.set_widget_name("load-sync-profile");
            let title = gtk::Label::new(Some(key));
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.set_width_chars(1);
            title.set_xalign(0.0);
            let left = VPath::from_storage_string(&profile.left);
            let right = VPath::from_storage_string(&profile.right);
            let arrow = if profile.reverse { "←" } else { "→" };
            let mode = if profile.mirror {
                tr("Mirror")
            } else {
                tr("Update")
            };
            load.set_tooltip_text(Some(&format!("{mode} · {left} {arrow} {right}")));
            load.set_child(Some(&title));
            let remove = icon_button("commander-x-symbolic", tr("Remove saved profile"));
            remove.set_widget_name("remove-sync-profile");
            remove.add_css_class("flat");
            row.append(&load);
            row.append(&remove);
            list.append(&row);
            let popup = pop.downgrade();
            let weak = Rc::downgrade(self);
            let key = key.clone();
            remove.connect_clicked(move |_| {
                let Some(state) = weak.upgrade() else { return };
                state.profiles.borrow_mut().remove(&key);
                let _ = state.input.send(AppMsg::SetSyncProfile(key.clone(), None));
                if let Some(pop) = popup.upgrade() {
                    pop.popdown();
                }
            });
            let popup = pop.downgrade();
            let weak = Rc::downgrade(self);
            let profile = profile.clone();
            load.connect_clicked(move |_| {
                if let Some(pop) = popup.upgrade() {
                    pop.popdown();
                }
                let Some(state) = weak.upgrade().filter(|s| !s.busy.get()) else {
                    return;
                };
                if !left.as_path().is_absolute() || !right.as_path().is_absolute() {
                    state
                        .status
                        .error(tr("This profile needs two absolute folder paths."));
                    return;
                }
                state.updating.set(true);
                for (label, path) in state.endpoints.iter().zip([&left, &right]) {
                    label.set_text(&path.to_string());
                    label.set_tooltip_text(Some(&path.to_string()));
                }
                state.roots.replace((left.clone(), right.clone()));
                state.direction.set_selected(u32::from(profile.reverse));
                state.verify.set_active(profile.verify);
                state.mirror.set_active(profile.mirror);
                state.exclude.set_text(&profile.exclusions);
                state.updating.set(false);
                state.compare();
            });
        }
        if list.first_child().is_some() {
            let scroll = gtk::ScrolledWindow::builder()
                .child(&list)
                .max_content_height(260)
                .propagate_natural_height(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build();
            content.append(&scroll);
        }
        pop.set_child(Some(&content));
    }
}
