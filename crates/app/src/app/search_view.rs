//! The recursive search panel.

use super::*;

mod actions;
mod library;
mod presentation;

#[cfg(test)]
#[path = "search_view_tests.rs"]
mod tests;

pub(super) struct SearchWidgets {
    library: library::Library,
    presentation: Rc<presentation::Presentation>,
    pub(super) dialog: adw::Dialog,
    pub(super) parent: adw::ApplicationWindow,
    pub(super) query: gtk::SearchEntry,
    pub(super) content: gtk::ToggleButton,
    pub(super) status: gtk::Label,
    pub(super) results: gtk::ListView,
    scrolled: gtk::ScrolledWindow,
    footer: gtk::Box,
    #[cfg(test)]
    pub(super) result_store: gio::ListStore,
    pub(super) actions: Rc<actions::Controls>,
    pub(super) stop: gtk::Button,
    pub(super) rendered_open: Rc<Cell<bool>>,
    closing_from_model: Rc<Cell<bool>>,
    pub(super) rendered_preset: Cell<bool>,
    pub(super) rendered_results: RefCell<Vec<SearchHit>>,
}

/// A pill toggle used for the search facets.
fn facet_chip(label: &str, tooltip: &str) -> gtk::ToggleButton {
    let chip = gtk::ToggleButton::with_label(label);
    chip.add_css_class("search-chip");
    chip.set_tooltip_text(Some(tooltip));
    chip
}

/// A labeled vertical field inside the structured search filters grid.
fn stacked_filter_field(label: &str, control: &impl IsA<gtk::Widget>) -> gtk::Box {
    let field = gtk::Box::new(gtk::Orientation::Vertical, 5);
    field.add_css_class("search-filter-field");
    field.set_hexpand(true);
    let caption = gtk::Label::new(Some(label));
    caption.set_xalign(0.0);
    caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    caption.add_css_class("search-facet-label");
    control
        .as_ref()
        .update_property(&[gtk::accessible::Property::Label(label)]);
    control.set_hexpand(true);
    field.append(&caption);
    field.append(control);
    field
}

// GtkSpinButton commits its adjustment on blur. Include a valid typed value
// in the draft immediately, before the user tabs away or clicks Search.
fn spin_value(spin: &gtk::SpinButton) -> i32 {
    let adjustment = spin.adjustment();
    spin.text()
        .parse::<i32>()
        .ok()
        .filter(|value| (adjustment.lower()..=adjustment.upper()).contains(&f64::from(*value)))
        .unwrap_or_else(|| spin.value_as_int())
}

impl SearchWidgets {
    pub(super) fn new(
        parent: &adw::ApplicationWindow,
        sender: &ComponentSender<AppModel>,
        keymap: Keymap,
    ) -> Self {
        let rendered_open = Rc::new(Cell::new(false));
        let closing_from_model = Rc::new(Cell::new(false));
        let dialog = adw::Dialog::builder()
            .title(tr("Search"))
            .content_width(760)
            .content_height(600)
            .presentation_mode(adw::DialogPresentationMode::Floating)
            .build();
        dialog.add_css_class("utility-dialog");
        dialog.add_css_class("search-dialog");
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("search-sheet");

        let query_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        query_row.add_css_class("dialog-search-bar");
        let query = gtk::SearchEntry::new();
        query.set_hexpand(true);
        query.set_placeholder_text(Some(tr("Search names, paths, and file contents…")));
        query.add_css_class("dialog-search");
        let search = gtk::Button::with_label(tr("Search"));
        search.add_css_class("suggested-action");
        search.add_css_class("dialog-button");
        search.set_valign(gtk::Align::Center);
        query_row.append(&query);
        query_row.append(&search);
        let stop = gtk::Button::with_label(tr("Stop"));
        stop.set_tooltip_text(Some(tr("Stop the current search")));
        stop.add_css_class("dialog-button");
        stop.set_valign(gtk::Align::Center);
        stop.set_visible(false);
        {
            let input = sender.input_sender().clone();
            stop.connect_clicked(move |_| {
                let _ = input.send(AppMsg::CancelSearch);
            });
        }
        query_row.append(&stop);
        root.append(&query_row);

        let facets_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        facets_bar.add_css_class("search-facets");
        let facets = facet_flow();
        facets.set_hexpand(true);
        let content = facet_chip(tr("Contents"), tr("Also search inside file contents"));
        let hidden = facet_chip(tr("Hidden"), tr("Include hidden files and folders"));
        let case_sensitive = facet_chip(tr("Match case"), tr("Case-sensitive matching"));
        let regex = facet_chip(tr("Regex"), tr("Treat the query as a regular expression"));
        let wildcards = facet_chip(
            tr("Wildcards"),
            tr("Match names or paths with * and ? (for example, *.rs)"),
        );
        for other in [&regex, &content] {
            for (toggle, opposite) in [(other, &wildcards), (&wildcards, other)] {
                let weak = opposite.downgrade();
                toggle.connect_toggled(move |button| {
                    if button.is_active()
                        && let Some(other) = weak.upgrade()
                    {
                        other.set_active(false);
                    }
                });
            }
        }
        let symlinks = facet_chip(
            tr("Symlinks"),
            tr("Include symbolic link entries without following linked folders"),
        );
        symlinks.set_active(true);
        let ignored = facet_chip(tr("Ignored"), tr("Include ignored and build folders"));
        for chip in [
            &content,
            &hidden,
            &case_sensitive,
            &regex,
            &wildcards,
            &symlinks,
            &ignored,
        ] {
            facets.append(chip);
        }
        facets_bar.append(&facets);

        let filters = gtk::ToggleButton::new();
        filters.update_property(&[gtk::accessible::Property::Label(tr("Filters"))]);
        filters.add_css_class("search-chip");
        filters.add_css_class("search-chip-filters");
        filters.set_valign(gtk::Align::Start);
        filters.set_tooltip_text(Some(tr(
            "Type, extension, date, tag, size, and depth filters",
        )));
        let filters_content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        filters_content.set_halign(gtk::Align::Center);
        filters_content.set_valign(gtk::Align::Center);
        let filters_icon = gtk::Image::from_icon_name("commander-settings-2-symbolic");
        filters_icon.set_pixel_size(13);
        let filters_label = gtk::Label::new(Some(tr("Filters")));
        let filters_badge = gtk::Label::new(None);
        filters_badge.add_css_class("search-filters-badge");
        filters_badge.set_visible(false);
        filters_content.append(&filters_icon);
        filters_content.append(&filters_label);
        filters_content.append(&filters_badge);
        filters.set_child(Some(&filters_content));
        facets_bar.append(&filters);
        root.append(&facets_bar);

        let advanced_revealer = gtk::Revealer::new();
        advanced_revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        advanced_revealer.set_transition_duration(140);
        advanced_revealer.set_reveal_child(false);

        let advanced = gtk::Box::new(gtk::Orientation::Vertical, 10);
        advanced.add_css_class("search-advanced");
        advanced.add_css_class("search-filters-card");

        let filters_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        filters_header.add_css_class("search-filters-header");
        let filters_heading = gtk::Label::new(Some(tr("Filters")));
        filters_heading.add_css_class("search-filters-heading");
        filters_heading.set_xalign(0.0);
        let filters_summary = gtk::Label::new(Some(tr("0 means any size or depth")));
        filters_summary.add_css_class("search-filters-summary");
        filters_summary.set_xalign(0.0);
        filters_summary.set_hexpand(true);
        filters_summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let reset_filters = gtk::Button::with_label(tr("Reset"));
        reset_filters.add_css_class("flat");
        reset_filters.add_css_class("search-filters-reset");
        reset_filters.set_tooltip_text(Some(tr("Reset all filters to defaults")));
        reset_filters.set_sensitive(false);
        filters_header.append(&filters_heading);
        filters_header.append(&filters_summary);
        filters_header.append(&reset_filters);
        advanced.append(&filters_header);

        let grid = gtk::Grid::new();
        grid.add_css_class("search-filters-grid");
        grid.set_column_homogeneous(true);
        grid.set_column_spacing(12);
        grid.set_row_spacing(10);

        let kind =
            gtk::DropDown::from_strings(&[tr("Any type"), tr("Files"), tr("Folders"), tr("Links")]);
        kind.set_tooltip_text(Some(tr("Limit results by item type")));
        let extension = gtk::Entry::new();
        extension.set_placeholder_text(Some(tr("e.g. rs")));
        extension.set_width_chars(6);
        extension.set_tooltip_text(Some(tr("Match file extension without leading dot")));
        let modified = gtk::DropDown::from_strings(&[
            tr("Any date"),
            tr("Today"),
            tr("Last 7 days"),
            tr("Last 30 days"),
            tr("Last year"),
        ]);
        modified.set_tooltip_text(Some(tr("Limit results by last modified time")));
        let tag_filter = gtk::DropDown::from_strings(&[
            tr("Any tag"),
            tr("Red"),
            tr("Orange"),
            tr("Yellow"),
            tr("Green"),
            tr("Blue"),
            tr("Purple"),
        ]);
        tag_filter.set_tooltip_text(Some(tr("Limit results by color tag")));

        let min_size = gtk::SpinButton::with_range(0.0, 1_000_000.0, 1.0);
        min_size.set_width_chars(3);
        min_size.set_tooltip_text(Some(tr("Minimum file size in MiB · 0 means any")));
        let max_size = gtk::SpinButton::with_range(0.0, 1_000_000.0, 1.0);
        max_size.set_width_chars(3);
        max_size.set_tooltip_text(Some(tr("Maximum file size in MiB · 0 means any")));
        let depth = gtk::SpinButton::with_range(0.0, 100.0, 1.0);
        depth.set_width_chars(3);
        depth.set_value(0.0);
        depth.set_tooltip_text(Some(tr(
            "Maximum folder depth · 0 searches every subfolder",
        )));
        let content_limit =
            gtk::SpinButton::with_range(1.0, (MAX_CONTENT_BYTES / 1_048_576) as f64, 1.0);
        content_limit.set_width_chars(3);
        content_limit.set_value(8.0);
        content_limit.set_tooltip_text(Some(tr(
            "Maximum file size read during content search (enable Contents)",
        )));

        let content_limit_field = stacked_filter_field(tr("Content limit (MiB)"), &content_limit);
        content_limit_field.set_sensitive(content.is_active());
        {
            let content_limit_field = content_limit_field.clone();
            content.connect_toggled(move |chip| {
                content_limit_field.set_sensitive(chip.is_active());
            });
        }

        grid.attach(&stacked_filter_field(tr("Type"), &kind), 0, 0, 1, 1);
        grid.attach(
            &stacked_filter_field(tr("Extension"), &extension),
            1,
            0,
            1,
            1,
        );
        grid.attach(&stacked_filter_field(tr("Modified"), &modified), 2, 0, 1, 1);
        grid.attach(&stacked_filter_field(tr("Tag"), &tag_filter), 3, 0, 1, 1);

        grid.attach(
            &stacked_filter_field(tr("Min size (MiB)"), &min_size),
            0,
            1,
            1,
            1,
        );
        grid.attach(
            &stacked_filter_field(tr("Max size (MiB)"), &max_size),
            1,
            1,
            1,
            1,
        );
        grid.attach(&stacked_filter_field(tr("Max depth"), &depth), 2, 1, 1, 1);
        grid.attach(&content_limit_field, 3, 1, 1, 1);

        advanced.append(&grid);
        advanced_revealer.set_child(Some(&advanced));
        root.append(&advanced_revealer);

        let options = {
            let wildcards = wildcards.clone();
            let query = query.clone();
            let content = content.clone();
            let hidden = hidden.clone();
            let depth = depth.clone();
            let case_sensitive = case_sensitive.clone();
            let regex = regex.clone();
            let symlinks = symlinks.clone();
            let ignored = ignored.clone();
            let kind = kind.clone();
            let extension = extension.clone();
            let min_size = min_size.clone();
            let max_size = max_size.clone();
            let modified = modified.clone();
            let tag_filter = tag_filter.clone();
            let content_limit = content_limit.clone();
            move || {
                let depth_value = spin_value(&depth);
                let min_mib = u64::try_from(spin_value(&min_size)).unwrap_or(0);
                let max_mib = u64::try_from(spin_value(&max_size)).unwrap_or(0);
                SearchOptions {
                    query: query.text().to_string(),
                    search_content: content.is_active(),
                    include_hidden: hidden.is_active(),
                    max_depth: (depth_value > 0).then_some(depth_value as usize),
                    case_sensitive: case_sensitive.is_active(),
                    regex: regex.is_active(),
                    wildcards: wildcards.is_active(),
                    extension: (!extension.text().trim().is_empty())
                        .then(|| extension.text().trim().to_owned()),
                    kind: match kind.selected() {
                        1 => Some(EntryKind::File),
                        2 => Some(EntryKind::Directory),
                        3 => Some(EntryKind::Symlink),
                        _ => None,
                    },
                    min_size: (min_mib > 0).then_some(min_mib.saturating_mul(1_048_576)),
                    max_size: (max_mib > 0).then_some(max_mib.saturating_mul(1_048_576)),
                    modified_days: [None, Some(1), Some(7), Some(30), Some(365)]
                        [modified.selected() as usize],
                    include_symlinks: symlinks.is_active(),
                    include_ignored: ignored.is_active(),
                    tag: match tag_filter.selected() {
                        1 => Some("red".to_owned()),
                        2 => Some("orange".to_owned()),
                        3 => Some("yellow".to_owned()),
                        4 => Some("green".to_owned()),
                        5 => Some("blue".to_owned()),
                        6 => Some("purple".to_owned()),
                        _ => None,
                    },
                    tag_map: BTreeMap::new(),
                    max_content_bytes: u64::try_from(spin_value(&content_limit))
                        .unwrap_or(8)
                        .saturating_mul(1_048_576),
                }
            }
        };
        let refresh = gtk::Button::from_icon_name("commander-refresh-cw-symbolic");
        refresh.add_css_class("flat");
        refresh.set_tooltip_text(Some(tr("Refresh the last submitted search")));
        refresh.update_property(&[gtk::accessible::Property::Label(tr(
            "Refresh the last submitted search",
        ))]);
        connect_button(&refresh, sender, || AppMsg::RefreshSearch);
        let presentation = Rc::new(presentation::Presentation::new(
            &search,
            &refresh,
            options.clone(),
        ));
        let update_filter_indicators = {
            let presentation = Rc::downgrade(&presentation);
            let filters = filters.downgrade();
            let reset_filters = reset_filters.downgrade();
            move || {
                let (Some(presentation), Some(filters)) =
                    (presentation.upgrade(), filters.upgrade())
                else {
                    return;
                };
                let draft = presentation.edited();
                let active = presentation::advanced_filters(&draft);
                if active.is_empty() {
                    filters.remove_css_class("has-active-filters");
                    filters_badge.set_visible(false);
                    filters_summary.set_text(tr("0 means any size or depth"));
                } else {
                    filters.add_css_class("has-active-filters");
                    filters_badge.set_text(&active.len().to_string());
                    filters_badge.set_visible(true);
                    filters_summary.set_text(&active.join(" · "));
                }
                filters_summary.set_tooltip_text(Some(&filters_summary.text()));
                if let Some(reset) = reset_filters.upgrade() {
                    reset.set_sensitive(
                        !active.is_empty()
                            || draft.max_content_bytes
                                != SearchOptions::default().max_content_bytes,
                    );
                }
            }
        };
        for toggle in [
            &content,
            &hidden,
            &case_sensitive,
            &regex,
            &wildcards,
            &ignored,
            &symlinks,
        ] {
            let update = update_filter_indicators.clone();
            toggle.connect_toggled(move |_| update());
        }
        for dropdown in [&kind, &modified, &tag_filter] {
            let update = update_filter_indicators.clone();
            dropdown.connect_selected_notify(move |_| update());
        }
        for spin in [&min_size, &max_size, &depth, &content_limit] {
            let update = update_filter_indicators.clone();
            spin.connect_changed(move |_| update());
        }
        {
            let update = update_filter_indicators.clone();
            extension.connect_changed(move |_| update());
        }
        {
            let presentation = Rc::downgrade(&presentation);
            query.connect_changed(move |_| {
                if let Some(presentation) = presentation.upgrade() {
                    presentation.edited();
                }
            });
        }
        {
            let kind = kind.clone();
            let extension = extension.clone();
            let modified = modified.clone();
            let tag_filter = tag_filter.clone();
            let min_size = min_size.clone();
            let max_size = max_size.clone();
            let depth = depth.clone();
            let content_limit = content_limit.clone();
            let refresh = update_filter_indicators;
            reset_filters.connect_clicked(move |_| {
                kind.set_selected(0);
                extension.set_text("");
                modified.set_selected(0);
                tag_filter.set_selected(0);
                min_size.set_value(0.0);
                max_size.set_value(0.0);
                depth.set_value(0.0);
                content_limit.set_value(8.0);
                refresh();
            });
        }
        {
            let revealer = advanced_revealer.clone();
            filters.connect_toggled(move |chip| revealer.set_reveal_child(chip.is_active()));
        }

        let status = gtk::Label::new(Some(tr("0 results")));
        status.add_css_class("search-status");
        status.set_xalign(0.0);
        let status_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        status_row.add_css_class("search-summary");
        status_row.append(&status);
        status_row.append(&presentation.applied);
        status_row.append(&refresh);
        root.append(&status_row);
        root.append(&presentation.previous);
        root.append(&presentation.empty);
        let actions = actions::Controls::new(sender.input_sender().clone(), keymap);
        #[cfg(test)]
        let result_store = actions.store.clone();
        let results = gtk::ListView::new(
            Some(actions.selection.clone()),
            Some(result_factory(Rc::clone(&actions))),
        );
        results.set_single_click_activate(false);
        results.add_css_class("search-results");
        results.add_css_class("navigation-sidebar");
        results.update_property(&[gtk::accessible::Property::Label(tr("Search results")),
            gtk::accessible::Property::Description(tr("Select results with Control or Shift. Double-click or press Enter to open. Alt+Enter shows the containing folder. Shift+F10 opens file actions."))]);
        actions.install_keys(&results);
        {
            let actions = Rc::clone(&actions);
            results.connect_activate(move |_, position| actions.activate(position));
        }
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&results)
            .build();
        root.append(&scrolled);
        let footer = dialogs::dialog_actions();
        footer.prepend(&actions.count);
        footer.append(&actions.reveal);
        footer.append(&actions.copy);
        footer.append(&actions.more);
        root.append(&footer);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&chrome::dialog_header(&dialog));
        view.set_content(Some(&root));
        dialog.set_child(Some(&notifications::wrap(&view)));

        let apply = {
            let query = query.clone();
            let content = content.clone();
            let extension = extension.clone();
            move |o: &SearchOptions| {
                query.set_text(&o.query);
                case_sensitive.set_active(o.case_sensitive);
                content.set_active(o.search_content);
                regex.set_active(o.regex);
                wildcards.set_active(o.wildcards);
                hidden.set_active(o.include_hidden);
                ignored.set_active(o.include_ignored);
                symlinks.set_active(o.include_symlinks);
                depth.set_value(o.max_depth.unwrap_or_default() as f64);
                min_size.set_value((o.min_size.unwrap_or_default() / 1_048_576) as f64);
                max_size.set_value((o.max_size.unwrap_or_default() / 1_048_576) as f64);
                content_limit.set_value((o.max_content_bytes / 1_048_576) as f64);
                kind.set_selected(match o.kind {
                    Some(EntryKind::File) => 1,
                    Some(EntryKind::Directory) => 2,
                    Some(EntryKind::Symlink) => 3,
                    _ => 0,
                });
                extension.set_text(o.extension.as_deref().unwrap_or_default());
                modified.set_selected(match o.modified_days {
                    Some(1) => 1,
                    Some(7) => 2,
                    Some(30) => 3,
                    Some(365) => 4,
                    _ => 0,
                });
                tag_filter.set_selected(
                    ["", "red", "orange", "yellow", "green", "blue", "purple"]
                        .iter()
                        .position(|color| Some(*color) == o.tag.as_deref())
                        .unwrap_or_default() as u32,
                );
            }
        };
        let library =
            library::Library::new(&query_row, sender.input_sender().clone(), options, apply);
        let input = sender.input_sender().clone();
        let current = Rc::downgrade(&presentation);
        let send_search = move || {
            if let Some(current) = current.upgrade() {
                let _ = input.send(AppMsg::RunSearch(current.edited()));
            }
        };
        {
            let send_search = send_search.clone();
            search.connect_clicked(move |_| send_search());
        }
        {
            let send_search = send_search.clone();
            extension.connect_activate(move |_| send_search());
        }
        query.connect_activate(move |_| send_search());
        {
            let dialog = dialog.downgrade();
            query.connect_stop_search(move |_| {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            });
        }
        {
            let input = sender.input_sender().clone();
            let rendered_open = Rc::clone(&rendered_open);
            let closing_from_model = Rc::clone(&closing_from_model);
            let parent = parent.downgrade();
            dialog.connect_closed(move |dialog| {
                if closing_from_model.replace(false) {
                    // Finish the old close before honoring a rapid reopen.
                    // Otherwise the old animation can close the new dialog.
                    let dialog = dialog.downgrade();
                    let parent = parent.clone();
                    let rendered_open = Rc::clone(&rendered_open);
                    let closing_from_model = Rc::clone(&closing_from_model);
                    glib::idle_add_local_once(move || {
                        if rendered_open.get()
                            && !closing_from_model.get()
                            && let (Some(dialog), Some(parent)) =
                                (dialog.upgrade(), parent.upgrade())
                        {
                            dialog.present(Some(&parent));
                        }
                    });
                } else {
                    rendered_open.set(false);
                    let _ = input.send(AppMsg::CloseSearch);
                }
            });
        }

        Self {
            presentation,
            library,
            dialog,
            parent: parent.clone(),
            query,
            content,
            status,
            results,
            scrolled,
            footer,
            #[cfg(test)]
            result_store,
            actions,
            stop,
            rendered_open,
            closing_from_model,
            rendered_preset: Cell::new(false),
            rendered_results: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn render(&self, model: &AppModel, _sender: &ComponentSender<AppModel>) {
        let visibility_changed = self.rendered_open.replace(model.search_open) != model.search_open;
        if visibility_changed {
            if model.search_open {
                if !self.closing_from_model.get() {
                    self.dialog.present(Some(&self.parent));
                }
                self.query.grab_focus();
            } else if !self.closing_from_model.get() {
                self.closing_from_model.set(true);
                if !self.dialog.close() {
                    self.closing_from_model.set(false);
                }
            }
        }
        if !model.search_open {
            self.actions.close_menu();
            return;
        }
        self.actions.update(model);
        self.library.sync(model);
        if self.rendered_preset.replace(model.search_content_preset) != model.search_content_preset
            || visibility_changed
        {
            self.content.set_active(model.search_content_preset);
        }
        self.presentation.sync(model);
        self.stop.set_visible(model.search_loading);
        let report = &model.search_results;
        let count = report.hits.len();
        self.scrolled.set_visible(count > 0);
        self.footer.set_visible(count > 0);
        self.status.set_visible(
            count > 0
                || (!model.search_loading
                    && model.search_error.is_none()
                    && (model.search_session.is_some() || model.search_tag.is_some())),
        );
        self.status.set_label(&if model.search_loading {
            tr_n!(
                count,
                "Searching… {count} result",
                "Searching… {count} results"
            )
        } else if model.search_error.is_some() {
            tr_n!(
                count,
                "Stopped · {count} result",
                "Stopped · {count} results"
            )
        } else {
            tr_n!(count, "{count} result", "{count} results")
        });
        let feedback = if model.search_loading
            || (model.search_error.is_none()
                && report.first_error.is_none()
                && report.skipped_entries == 0
                && !report.limit_reached)
        {
            None
        } else {
            Some(model.search_error.clone().unwrap_or_else(|| {
                let summary = report.summary();
                report
                    .first_error
                    .as_ref()
                    .map_or(summary.clone(), |error| format!("{summary}\n{error}"))
            }))
        };
        notifications::observe(
            "search",
            feedback.as_deref(),
            if model.search_error.is_some() || report.first_error.is_some() {
                notifications::Kind::Error
            } else {
                notifications::Kind::Info
            },
        );
        let mut rendered = self.rendered_results.borrow_mut();
        if *rendered != report.hits {
            if report.hits.starts_with(&rendered) {
                let added = &report.hits[rendered.len()..];
                self.actions.append(added);
                rendered.extend_from_slice(added);
            } else {
                self.actions.replace(&report.hits);
                rendered.clone_from(&report.hits);
            }
            if report.hits.is_empty()
                && let Some(adjustment) = self.results.vadjustment()
            {
                adjustment.set_value(0.0);
            }
        }
    }
}

fn facet_flow() -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(7)
        .row_spacing(6)
        .column_spacing(6)
        .build()
}

fn result_factory(actions: Rc<actions::Controls>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, object| {
        let item = object.downcast_ref::<gtk::ListItem>().unwrap();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("search-result-row");
        let icon = gtk::Image::new();
        icon.set_pixel_size(20);
        icon.add_css_class("search-result-icon");
        let labels = gtk::Box::new(gtk::Orientation::Vertical, 2);
        labels.set_hexpand(true);
        let name = gtk::Label::new(None);
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_width_chars(1);
        name.add_css_class("search-result-name");
        let path = gtk::Label::new(None);
        path.set_xalign(0.0);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        path.set_width_chars(1);
        path.add_css_class("search-result-path");
        labels.append(&name);
        labels.append(&path);
        let snippet = gtk::Label::new(None);
        snippet.set_xalign(0.0);
        snippet.set_width_chars(1);
        snippet.set_ellipsize(gtk::pango::EllipsizeMode::End);
        snippet.add_css_class("search-result-snippet");
        labels.append(&snippet);
        let detail = gtk::Label::new(None);
        detail.add_css_class("search-result-detail");
        row.append(&icon);
        row.append(&labels);
        row.append(&detail);
        item.set_child(Some(&row));
        let gesture = gtk::GestureClick::new();
        gesture.set_button(3);
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak_item = item.downgrade();
        let weak_row = row.downgrade();
        let controls = Rc::clone(&actions);
        gesture.connect_pressed(move |gesture, _, x, y| {
            let (Some(item), Some(row)) = (weak_item.upgrade(), weak_row.upgrade()) else {
                return;
            };
            let position = item.position();
            if position == gtk::INVALID_LIST_POSITION {
                return;
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if !controls.selection.is_selected(position) {
                controls.selection.select_item(position, true);
            }
            row.grab_focus();
            controls.menu(row.upcast_ref(), Some((x, y)));
        });
        row.add_controller(gesture);
        item.connect_notify_local(Some("item"), move |item, _| {
            let Some(value) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
                return;
            };
            let hit = value.borrow::<SearchHit>();
            let file_name = hit.path.file_name().unwrap_or_default();
            crate::icons::set_file_icon(&icon, hit.kind, file_name);
            let basename = file_name.to_string_lossy();
            let full = hit.path.to_string();
            name.set_text(&basename);
            path.set_text(&full);
            snippet.set_visible(false);
            row.set_tooltip_text(Some(&full));
            detail.set_text(&format_size(hit.size, hit.kind));
            if let Some(range) = &hit.path_match
                && !range.is_empty()
                && let Some(text) = full.get(range.clone())
            {
                if let Some(prefix) = full.strip_suffix(basename.as_ref())
                    && range.start >= prefix.len()
                {
                    name.set_markup(&highlight(
                        &full[prefix.len()..range.start],
                        text,
                        &full[range.end..],
                    ));
                } else {
                    path.set_markup(&highlight(&full[..range.start], text, &full[range.end..]));
                }
            }
            if let Some(found) = &hit.content_match {
                snippet.set_markup(&highlight(&found.before, &found.text, &found.after));
                snippet.set_visible(true);
                detail.set_text(&tr!(
                    "Ln {number} · Col {column}",
                    number = found.line + 1,
                    column = found.column + 1
                ));
                row.set_tooltip_text(Some(&tr!(
                    "{full}\nOpen at line {number}",
                    full,
                    number = found.line + 1
                )));
            }
        });
    });
    factory
}

fn highlight(before: &str, matched: &str, after: &str) -> String {
    format!(
        r##"{}<span background="#e6ac37" background_alpha="28%" weight="bold" underline="single">{}</span>{}"##,
        glib::markup_escape_text(before),
        glib::markup_escape_text(matched),
        glib::markup_escape_text(after)
    )
}
