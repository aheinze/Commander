//! Search history stores reusable filters, never result paths or live tag maps.
use super::*;

pub(super) struct Library {
    current: Rc<RefCell<crate::session::Searches>>,
    enabled: Rc<Cell<bool>>,
}

impl Library {
    pub(super) fn sync(&self, model: &AppModel) {
        self.enabled.set(model.workflow.remember_recent);
        if *self.current.borrow() != model.searches {
            self.current.replace(model.searches.clone());
        }
    }

    pub(super) fn new(
        row: &gtk::Box,
        input: relm4::Sender<AppMsg>,
        capture: impl Fn() -> SearchOptions + 'static,
        apply: impl Fn(&SearchOptions) + 'static,
    ) -> Self {
        let button = gtk::MenuButton::builder()
            .icon_name("commander-rotate-ccw-clock-symbolic")
            .tooltip_text(tr("Saved searches and history"))
            .valign(gtk::Align::Center)
            .build();
        let popup = gtk::Popover::new();
        button.set_popover(Some(&popup));
        row.append(&button);
        let current = Rc::new(RefCell::new(crate::session::Searches::default()));
        let enabled = Rc::new(Cell::new(true));
        let state = Self {
            current: current.clone(),
            enabled: enabled.clone(),
        };
        let capture = Rc::new(capture);
        let apply = Rc::new(apply);
        popup.connect_show(move |popup| {
            let outer = gtk::Box::new(gtk::Orientation::Vertical, 8);
            outer.set_width_request(306);
            outer.set_margin_top(6);
            outer.set_margin_bottom(6);
            outer.set_margin_start(6);
            outer.set_margin_end(6);
            let name = gtk::Entry::builder()
                .hexpand(true)
                .placeholder_text(tr("Name this search"))
                .max_length(80)
                .build();
            let save = gtk::Button::with_label(tr("Save"));
            save.add_css_class("suggested-action");
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            line.append(&name);
            line.append(&save);
            outer.append(&line);
            let feedback = gtk::Label::new(None);
            feedback.set_xalign(0.0);
            feedback.set_wrap(true);
            feedback.set_max_width_chars(40);
            feedback.add_css_class("dim-label");
            feedback.set_text(tr("Run a search in the active folder"));
            outer.append(&feedback);
            let snapshot = current.borrow().clone();
            {
                let input = input.clone();
                let name = name.clone();
                let pop = popup.downgrade();
                let capture = capture.clone();
                let current = current.clone();
                save.connect_clicked(move |_| {
                    let options = capture();
                    let key = name.text().trim().to_owned();
                    let error = if key.is_empty() {
                        Some(tr("Enter a search name."))
                    } else if current.borrow().saved.contains_key(&key) {
                        Some(tr("That name is already saved."))
                    } else if options.query.trim().is_empty() && options.tag.is_none() {
                        Some(tr("Enter a query or choose a tag first."))
                    } else {
                        None
                    };
                    if let Some(message) = error {
                        feedback.set_text(message);
                        feedback.add_css_class("error");
                        return;
                    }
                    if let Err(message) = options.pattern() {
                        feedback.set_text(
                            &message
                                .lines()
                                .next()
                                .unwrap_or(tr("Check the search filters."))
                                .chars()
                                .take(100)
                                .collect::<String>(),
                        );
                        feedback.add_css_class("error");
                        return;
                    }
                    let _ = input.send(AppMsg::SaveSearch(key, options));
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                });
            }
            let save = save.downgrade();
            name.connect_activate(move |_| {
                if let Some(save) = save.upgrade() {
                    save.emit_clicked();
                }
            });
            let list = gtk::Box::new(gtk::Orientation::Vertical, 3);
            let scroll = gtk::ScrolledWindow::builder()
                .child(&list)
                .max_content_height(290)
                .propagate_natural_height(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build();
            outer.append(&scroll);
            for saved in [true, false] {
                let section = gtk::Label::new(Some(if saved { tr("Saved") } else { tr("Recent") }));
                section.set_xalign(0.0);
                section.add_css_class("heading");
                list.append(&section);
                let items: Vec<_> = if saved {
                    snapshot
                        .saved
                        .iter()
                        .map(|(name, opt)| (Some(name), opt))
                        .collect()
                } else {
                    snapshot.recent.iter().map(|opt| (None, opt)).collect()
                };
                if items.is_empty() {
                    let empty = gtk::Label::new(Some(if saved {
                        tr("No saved searches")
                    } else if enabled.get() {
                        tr("No recent searches")
                    } else {
                        tr("History is off in Settings")
                    }));
                    empty.set_xalign(0.0);
                    empty.add_css_class("dim-label");
                    list.append(&empty);
                }
                for (title, options) in items {
                    let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                    let run = gtk::Button::new();
                    run.add_css_class("flat");
                    run.set_widget_name(if saved {
                        "run-saved-search"
                    } else {
                        "run-recent-search"
                    });
                    run.set_hexpand(true);
                    let desc = presentation::description(options);
                    let label = gtk::Label::new(Some(title.map_or(&desc, String::as_str)));
                    label.set_xalign(0.0);
                    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    run.set_child(Some(&label));
                    run.set_tooltip_text(Some(&desc));
                    let pop = popup.downgrade();
                    let apply = apply.clone();
                    let send = input.clone();
                    let options = options.clone();
                    run.connect_clicked(move |_| {
                        apply(&options);
                        let _ = send.send(AppMsg::RunSearch(options.clone()));
                        if let Some(pop) = pop.upgrade() {
                            pop.popdown();
                        }
                    });
                    line.append(&run);
                    if let Some(title) = title {
                        let remove = icon_button("commander-x-symbolic", tr("Remove saved search"));
                        remove.add_css_class("flat");
                        let send = input.clone();
                        let name = title.clone();
                        let pop = popup.downgrade();
                        remove.connect_clicked(move |_| {
                            let _ = send.send(AppMsg::RemoveSearch(name.clone()));
                            if let Some(pop) = pop.upgrade() {
                                pop.popdown();
                            }
                        });
                        line.append(&remove);
                    }
                    list.append(&line);
                }
            }
            if !snapshot.recent.is_empty() {
                let clear = gtk::Button::with_label(tr("Clear search history"));
                let input = input.clone();
                let pop = popup.downgrade();
                clear.connect_clicked(move |_| {
                    let _ = input.send(AppMsg::ClearSearchHistory);
                    if let Some(pop) = pop.upgrade() {
                        pop.popdown();
                    }
                });
                outer.append(&clear);
            }
            popup.set_child(Some(&outer));
        });
        state
    }
}
