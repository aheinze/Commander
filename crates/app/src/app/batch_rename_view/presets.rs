//! Named chains are shared by pane and search-result renames.
use super::*;

impl Batch {
    pub(super) fn install_presets(self: &Rc<Self>, menu: &gtk::MenuButton) {
        let popover = gtk::Popover::new();
        menu.set_popover(Some(&popover));
        let weak = Rc::downgrade(self);
        popover.connect_show(move |pop| {
            if let Some(state) = weak.upgrade() {
                state.preset_contents(pop);
            }
        });
    }

    fn preset_contents(self: &Rc<Self>, pop: &gtk::Popover) {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_margin_top(6);
        content.set_margin_bottom(6);
        content.set_margin_start(6);
        content.set_margin_end(6);
        content.set_width_request(330);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name = gtk::Entry::builder()
            .placeholder_text(tr("Preset name"))
            .hexpand(true)
            .max_length(80)
            .build();
        let save = power_tools::button(tr("Save"));
        save.add_css_class("suggested-action");
        line.append(&name);
        line.append(&save);
        content.append(&line);
        let hint = power_tools::summary(Some(tr(
            "Save the steps and extension setting. Loading keeps the current file order.",
        )));
        hint.set_max_width_chars(40);
        content.append(&hint);
        let weak = Rc::downgrade(self);
        let popup = pop.downgrade();
        let entry = name.clone();
        save.connect_clicked(move |_| {
            let Some(state) = weak.upgrade() else { return };
            let key = entry.text().trim().to_owned();
            let error = if key.is_empty() {
                Some(tr("Enter a preset name."))
            } else if state.presets.borrow().contains_key(&key) {
                Some(tr("That preset name is already in use."))
            } else if state.planned.borrow().is_empty() {
                Some(tr("Check the preview before saving this preset."))
            } else {
                None
            };
            if let Some(error) = error {
                hint.set_text(error);
                hint.add_css_class("error");
                return;
            }
            let preset = state.preset();
            state
                .presets
                .borrow_mut()
                .insert(key.clone(), preset.clone());
            let _ = state.input.send(AppMsg::SetRenamePreset(key, Some(preset)));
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
        for (key, preset) in self.presets.borrow().iter() {
            if preset.steps.is_empty() {
                continue;
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let load = gtk::Button::new();
            load.add_css_class("flat");
            load.set_hexpand(true);
            load.set_widget_name("load-rename-preset");
            let title = gtk::Label::new(Some(key));
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.set_width_chars(1);
            title.set_xalign(0.0);
            let steps: Vec<_> = preset
                .steps
                .iter()
                .map(|step| tr(editor::METHODS[editor::method(step)]))
                .collect();
            load.set_tooltip_text(Some(&steps.join(" → ")));
            load.set_child(Some(&title));
            let remove = icon_button("commander-x-symbolic", tr("Remove saved preset"));
            remove.set_widget_name("remove-rename-preset");
            remove.add_css_class("flat");
            row.append(&load);
            row.append(&remove);
            list.append(&row);
            let popup = pop.downgrade();
            let weak = Rc::downgrade(self);
            let key = key.clone();
            remove.connect_clicked(move |_| {
                let Some(state) = weak.upgrade() else { return };
                state.presets.borrow_mut().remove(&key);
                let _ = state.input.send(AppMsg::SetRenamePreset(key.clone(), None));
                if let Some(pop) = popup.upgrade() {
                    pop.popdown();
                }
            });
            let popup = pop.downgrade();
            let weak = Rc::downgrade(self);
            let preset = preset.clone();
            load.connect_clicked(move |_| {
                if let Some(pop) = popup.upgrade() {
                    pop.popdown();
                }
                let Some(state) = weak.upgrade() else { return };
                state.updating.set(true);
                state.editor.keep.set_active(preset.keep_extensions);
                state.steps.replace(preset.steps.clone());
                state.select_step(0);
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
