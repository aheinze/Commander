//! Keep the submitted search and the editable form separate, including during
//! streaming, history restores and refreshes triggered by file operations.
use super::*;

pub(super) struct Presentation {
    pub run: gtk::Button,
    pub refresh: gtk::Button,
    pub applied: gtk::Label,
    pub previous: gtk::Label,
    pub empty: gtk::Box,
    pub title: gtk::Label,
    message: gtk::Label,
    icon: gtk::Image,
    submitted: RefCell<Option<SearchOptions>>,
    different_folder: Cell<bool>,
    draft: Box<dyn Fn() -> SearchOptions>,
}

impl Presentation {
    pub fn new(
        run: &gtk::Button,
        refresh: &gtk::Button,
        draft: impl Fn() -> SearchOptions + 'static,
    ) -> Self {
        let applied = gtk::Label::new(None);
        applied.add_css_class("search-applied");
        applied.set_hexpand(true);
        applied.set_xalign(0.0);
        applied.set_ellipsize(gtk::pango::EllipsizeMode::End);
        applied.set_single_line_mode(true);
        let previous = gtk::Label::new(Some(
            "Previous results · Press Enter in the search field to update",
        ));
        previous.add_css_class("search-previous");
        previous.set_xalign(0.0);
        previous.set_wrap(true);
        previous.set_visible(false);
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 6);
        empty.add_css_class("search-empty");
        empty.set_vexpand(true);
        empty.set_valign(gtk::Align::Center);
        let icon = gtk::Image::from_icon_name("commander-search-symbolic");
        icon.set_pixel_size(28);
        let title = gtk::Label::new(None);
        title.add_css_class("search-empty-title");
        let message = gtk::Label::new(None);
        message.add_css_class("dialog-hint");
        message.set_wrap(true);
        message.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        message.set_justify(gtk::Justification::Center);
        message.set_max_width_chars(58);
        message.set_lines(3);
        message.set_ellipsize(gtk::pango::EllipsizeMode::End);
        empty.append(&icon);
        empty.append(&title);
        empty.append(&message);
        Self {
            run: run.clone(),
            refresh: refresh.clone(),
            applied,
            previous,
            empty,
            icon,
            title,
            message,
            submitted: RefCell::new(None),
            different_folder: Cell::new(false),
            draft: Box::new(draft),
        }
    }

    pub fn edited(&self) -> SearchOptions {
        let draft = (self.draft)();
        let stale = self.different_folder.get()
            || self
                .submitted
                .borrow()
                .as_ref()
                .is_some_and(|options| !same_criteria(options, &draft));
        self.previous.set_visible(stale);
        let label = if stale { "Update results" } else { "Search" };
        if self.run.label().as_deref() != Some(label) {
            self.run.set_label(label);
        }
        draft
    }

    pub fn sync(&self, model: &AppModel) {
        let session = model.search_session.as_ref();
        let folder = model.pane(model.active_pane).current_directory();
        let submitted = session.map(|s| &s.options);
        let moved = session.is_some_and(|s| &s.root != folder);
        let changed_folder = self.different_folder.replace(moved) != moved;
        if changed_folder || self.submitted.borrow().as_ref() != submitted {
            self.submitted.replace(submitted.cloned());
            self.edited();
        }
        let summary = if let Some(session) = session {
            format!("{} · {}", description(&session.options), session.root)
        } else if let Some(tag) = &model.search_tag {
            format!("Tag {tag} · All locations")
        } else {
            format!("In {folder}")
        };
        if self.applied.text().as_str() != summary {
            self.applied.set_text(&summary);
            self.applied.set_tooltip_text(Some(&summary));
        }
        self.refresh.set_visible(session.is_some());
        self.refresh.set_sensitive(!model.search_loading);
        self.run
            .set_tooltip_text(Some(&format!("Search in {folder}")));
        let report = &model.search_results;
        self.empty.set_visible(report.hits.is_empty());
        if !report.hits.is_empty() {
            return;
        }
        let (heading, hint) = if model.search_loading {
            ("Searching…", "Results will appear as files are found.")
        } else if let Some(error) = &model.search_error {
            if error == "Search stopped" {
                ("Search stopped", "Run the search again to start over.")
            } else {
                ("Couldn’t complete the search", error.as_str())
            }
        } else if report.skipped_entries > 0 || report.first_error.is_some() {
            (
                "No matches in the items searched",
                report
                    .first_error
                    .as_deref()
                    .unwrap_or("Some items could not be searched."),
            )
        } else if session.is_some() {
            (
                "No matches found",
                "Try a shorter query or remove a filter.",
            )
        } else if model.search_tag.is_some() {
            (
                "No files with this tag",
                "Choose another tag or search the current folder.",
            )
        } else {
            (
                "Search this folder and its subfolders",
                "Enter a name or path. Turn on Contents to search inside files.",
            )
        };
        self.icon
            .set_icon_name(Some(if model.search_error.is_some() {
                "commander-info-symbolic"
            } else {
                "commander-search-symbolic"
            }));
        self.title.set_text(heading);
        self.message.set_text(hint);
        self.message.set_tooltip_text(Some(hint));
    }
}

// Ignore differences which cannot change the matching behavior. The tag map
// belongs to the worker and the byte limit only applies in Contents mode.
fn same_criteria(a: &SearchOptions, b: &SearchOptions) -> bool {
    fn normalized(options: &SearchOptions) -> SearchOptions {
        let mut o = options.clone();
        o.tag_map.clear();
        if !o.search_content {
            o.max_content_bytes = 0;
        }
        if let Some(ext) = &mut o.extension {
            *ext = ext.trim_start_matches('.').to_ascii_lowercase();
        }
        o
    }
    a == b || normalized(a) == normalized(b)
}

pub(super) fn description(o: &SearchOptions) -> String {
    let mut parts = Vec::new();
    if !o.query.is_empty() {
        parts.push(format!("“{}”", o.query));
    }
    for (enabled, label) in [
        (o.search_content, "Contents"),
        (o.regex, "Regex"),
        (o.wildcards, "Wildcards"),
        (o.case_sensitive, "Match case"),
        (o.include_hidden, "Hidden"),
        (o.include_ignored, "Ignored"),
        (!o.include_symlinks, "Skip links"),
    ] {
        if enabled {
            parts.push(label.to_owned());
        }
    }
    parts.extend(advanced_filters(o));
    parts.join(" · ")
}

pub(super) fn advanced_filters(o: &SearchOptions) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(kind) = o.kind {
        parts.push(
            match kind {
                EntryKind::Directory => "Folders",
                EntryKind::Symlink => "Links",
                _ => "Files",
            }
            .into(),
        );
    }
    if let Some(ext) = &o.extension {
        parts.push(format!("*.{}", ext.trim_start_matches('.')));
    }
    if let Some(days) = o.modified_days {
        parts.push(if days == 1 {
            "Today".into()
        } else {
            format!("Last {days} days")
        });
    }
    if let Some(tag) = &o.tag {
        parts.push(format!("Tag {tag}"));
    }
    if let Some(min) = o.min_size {
        parts.push(format!("≥ {}", format_size(min, EntryKind::File)));
    }
    if let Some(max) = o.max_size {
        parts.push(format!("≤ {}", format_size(max, EntryKind::File)));
    }
    if let Some(depth) = o.max_depth {
        parts.push(format!("Depth {depth}"));
    }
    if o.search_content && o.max_content_bytes != SearchOptions::default().max_content_bytes {
        parts.push(format!(
            "Contents ≤ {}",
            format_size(o.max_content_bytes, EntryKind::File)
        ));
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_effective_filters_change_the_applied_search() {
        let options = SearchOptions {
            query: "report".into(),
            extension: Some(".PDF".into()),
            ..Default::default()
        };
        let mut draft = options.clone();
        draft.extension = Some("pdf".into());
        draft.max_content_bytes = 16 * 1024 * 1024;
        draft.tag_map.insert("file".into(), "red".into());
        assert!(same_criteria(&draft, &options));
        assert_eq!(description(&draft), "“report” · *.pdf");
        draft.search_content = true;
        assert!(!same_criteria(&draft, &options));
        assert!(description(&draft).contains("16.0 MiB"));
        let mut applied = draft.clone();
        applied.max_content_bytes /= 2;
        assert!(!same_criteria(&draft, &applied));
    }
}
