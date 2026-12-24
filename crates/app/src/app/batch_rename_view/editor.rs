//! One editor is reused for every step in the chain.
use super::*;
use rename_preview::CaseMode;

pub(super) const METHODS: [&str; 4] = [
    mark("Replace"),
    mark("Add Text"),
    mark("Number & Fields"),
    mark("Change Case"),
];

pub(super) fn method(step: &Step) -> usize {
    match step {
        Step::Replace { .. } => 0,
        Step::AddText { .. } => 1,
        Step::Number { .. } => 2,
        Step::Case { .. } => 3,
    }
}

pub(super) struct Editor {
    tabs: Vec<gtk::ToggleButton>,
    sections: [gtk::Box; 4],
    pub find: gtk::Entry,
    replacement: gtk::Entry,
    match_case: gtk::CheckButton,
    regex: gtk::CheckButton,
    prefix: gtk::Entry,
    suffix: gtk::Entry,
    pub template: gtk::Entry,
    start: gtk::SpinButton,
    padding: gtk::SpinButton,
    case_mode: gtk::DropDown,
    pub keep: gtk::CheckButton,
}

impl Editor {
    pub fn new(root: &gtk::Box) -> Self {
        let tabs_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tabs_bar.add_css_class("segmented-control");
        tabs_bar.add_css_class("batch-rename-tabs");
        tabs_bar.set_homogeneous(true);

        let mut tab_buttons: Vec<gtk::ToggleButton> = Vec::with_capacity(METHODS.len());
        for (index, label) in METHODS.iter().enumerate() {
            let btn = gtk::ToggleButton::with_label(tr(label));
            btn.add_css_class("segmented-button");
            if index == 0 {
                btn.set_active(true);
            } else if let Some(first) = tab_buttons.first() {
                btn.set_group(Some(first));
            }
            tab_buttons.push(btn);
        }
        for btn in &tab_buttons {
            tabs_bar.append(btn);
        }
        root.append(&tabs_bar);

        let config_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        config_card.add_css_class("batch-rename-card");

        let find = gtk::Entry::builder()
            .placeholder_text(tr("Text to find"))
            .build();
        let replacement = gtk::Entry::builder()
            .placeholder_text(tr("Replacement (regex groups use $1 or ${name})"))
            .build();
        let match_case = gtk::CheckButton::with_label(tr("Match case"));
        let regex = gtk::CheckButton::with_label(tr("Regular expression"));
        let replace_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        replace_box.append(&power_tools::field(tr("Find"), &find));
        replace_box.append(&power_tools::field(tr("Replace"), &replacement));
        let toggles = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        toggles.add_css_class("batch-rename-toggles");
        toggles.append(&match_case);
        toggles.append(&regex);
        replace_box.append(&toggles);
        let prefix = gtk::Entry::builder()
            .placeholder_text(tr("Text before filename"))
            .build();
        let suffix = gtk::Entry::builder()
            .placeholder_text(tr("Text after filename"))
            .build();
        let add_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        add_box.append(&power_tools::field(tr("Prefix"), &prefix));
        add_box.append(&power_tools::field(tr("Suffix"), &suffix));
        let template = gtk::Entry::new();
        template.set_text("{name} {n}");
        template.set_placeholder_text(Some(tr("Template with fields")));
        let start = gtk::SpinButton::with_range(0.0, 999_999.0, 1.0);
        start.set_value(1.0);
        let padding = gtk::SpinButton::with_range(1.0, 8.0, 1.0);
        padding.set_value(2.0);
        let number_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let template_row = power_tools::field(tr("Template"), &template);
        template_row.append(&field_picker(&template));
        number_box.append(&template_row);
        let numbers = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        numbers.append(&power_tools::field(tr("Start"), &start));
        numbers.append(&power_tools::field(tr("Digits"), &padding));
        number_box.append(&numbers);
        let case_mode =
            gtk::DropDown::from_strings(&[tr("lowercase"), tr("UPPERCASE"), tr("Title Case")]);
        let case_box = power_tools::field(tr("Case"), &case_mode);
        for section in [&replace_box, &add_box, &number_box, &case_box] {
            config_card.append(section);
        }
        let keep = gtk::CheckButton::with_label(tr("Keep file extensions unchanged"));
        keep.set_active(true);
        let footer_opts = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer_opts.add_css_class("batch-rename-options-footer");
        footer_opts.append(&keep);
        config_card.append(&footer_opts);
        root.append(&config_card);

        Self {
            tabs: tab_buttons,
            sections: [replace_box, add_box, number_box, case_box],
            find,
            replacement,
            match_case,
            regex,
            prefix,
            suffix,
            template,
            start,
            padding,
            case_mode,
            keep,
        }
    }
    pub fn connect(&self, changed: impl Fn() + Clone + 'static) {
        for tab in &self.tabs {
            let changed = changed.clone();
            tab.connect_toggled(move |button| {
                if button.is_active() {
                    changed();
                }
            });
        }
        for entry in [
            &self.find,
            &self.replacement,
            &self.prefix,
            &self.suffix,
            &self.template,
        ] {
            let changed = changed.clone();
            entry.connect_changed(move |_| changed());
        }
        for toggle in [&self.match_case, &self.regex, &self.keep] {
            let changed = changed.clone();
            toggle.connect_toggled(move |_| changed());
        }
        for spin in [&self.start, &self.padding] {
            let changed = changed.clone();
            spin.connect_value_changed(move |_| changed());
        }
        self.case_mode.connect_selected_notify(move |_| changed());
    }

    pub fn read(&self) -> Step {
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.is_active())
            .unwrap_or_default();
        self.show_section(index);
        match index {
            0 => Step::Replace {
                find: self.find.text().into(),
                replacement: self.replacement.text().into(),
                match_case: self.match_case.is_active(),
                regex: self.regex.is_active(),
            },
            1 => Step::AddText {
                prefix: self.prefix.text().into(),
                suffix: self.suffix.text().into(),
            },
            2 => Step::Number {
                template: self.template.text().into(),
                start: self.start.value_as_int() as u32,
                padding: self.padding.value_as_int() as u8,
            },
            _ => Step::Case {
                mode: match self.case_mode.selected() {
                    1 => CaseMode::Upper,
                    2 => CaseMode::Title,
                    _ => CaseMode::Lower,
                },
            },
        }
    }

    fn show_section(&self, index: usize) {
        for (i, section) in self.sections.iter().enumerate() {
            section.set_visible(i == index);
        }
    }

    pub fn load(&self, step: &Step) {
        // Reset hidden methods as well, so switching tabs can't reuse a different step's inputs.
        let (find, replacement, match_case, regex) = match step {
            Step::Replace {
                find,
                replacement,
                match_case,
                regex,
            } => (find.as_str(), replacement.as_str(), *match_case, *regex),
            _ => ("", "", false, false),
        };
        self.find.set_text(find);
        self.replacement.set_text(replacement);
        self.match_case.set_active(match_case);
        self.regex.set_active(regex);
        let (prefix, suffix) = match step {
            Step::AddText { prefix, suffix } => (prefix.as_str(), suffix.as_str()),
            _ => ("", ""),
        };
        self.prefix.set_text(prefix);
        self.suffix.set_text(suffix);
        let (template, start, padding) = match step {
            Step::Number {
                template,
                start,
                padding,
            } => (template.as_str(), *start, *padding),
            _ => ("{name} {n}", 1, 2),
        };
        self.template.set_text(template);
        self.start.set_value(start.into());
        self.padding.set_value(padding.into());
        self.case_mode.set_selected(match step {
            Step::Case {
                mode: CaseMode::Upper,
            } => 1,
            Step::Case {
                mode: CaseMode::Title,
            } => 2,
            _ => 0,
        });
        self.tabs[method(step)].set_active(true);
        self.show_section(method(step));
    }
}

fn field_picker(entry: &gtk::Entry) -> gtk::MenuButton {
    let menu = gtk::MenuButton::builder().label(tr("Insert field")).build();
    let popover = gtk::Popover::new();
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for (field, description) in [
        ("{name}", tr("Name after earlier steps")),
        ("{n}", tr("Sequence number")),
        ("{original}", tr("Name before the first step")),
        ("{stem}", tr("Original name without extension")),
        ("{ext}", tr("Original extension without dot")),
        ("{parent}", tr("Parent folder")),
        ("{size}", tr("Size in bytes")),
        ("{date}", tr("Modified date (YYYY-MM-DD)")),
        ("{time}", tr("Modified time (HH-MM-SS)")),
    ] {
        let button = gtk::Button::new();
        button.add_css_class("flat");
        button.set_widget_name(&format!("insert-{field}"));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let token = gtk::Label::new(Some(field));
        token.add_css_class("monospace");
        token.set_width_chars(10);
        token.set_xalign(0.0);
        row.append(&token);
        row.append(&gtk::Label::new(Some(description)));
        button.set_child(Some(&row));
        list.append(&button);
        let popup = popover.downgrade();
        let entry = entry.clone();
        button.connect_clicked(move |_| {
            if let Some(popup) = popup.upgrade() {
                popup.popdown();
            }
            entry.delete_selection();
            let mut cursor = entry.position();
            entry.insert_text(field, &mut cursor);
            entry.grab_focus_without_selecting();
            entry.set_position(cursor);
        });
    }
    let hint = power_tools::summary(Some(tr(
        "Turn off extension protection to place the extension yourself. Use {{ or }} for literal braces.",
    )));
    hint.set_max_width_chars(44);
    list.append(&hint);
    popover.set_child(Some(&list));
    menu.set_popover(Some(&popover));
    menu
}
