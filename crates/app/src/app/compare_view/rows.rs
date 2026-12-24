use super::*;

// Only keep weak references to the small set of realized rows. The list
// recycles them as it scrolls. A toggle must read its current snapshot index.
pub(super) struct BoundCheck {
    item: glib::WeakRef<gtk::ListItem>,
    button: glib::WeakRef<gtk::CheckButton>,
    size: glib::WeakRef<gtk::Label>,
    action: glib::WeakRef<gtk::Label>,
}

fn index(item: &gtk::ListItem) -> Option<usize> {
    let obj = item.item().and_downcast::<glib::BoxedAnyObject>()?;
    let index = *obj.borrow::<usize>();
    Some(index)
}

fn render_choice(
    check: &gtk::CheckButton,
    size: &gtk::Label,
    action: &gtk::Label,
    review: &Review,
    i: usize,
) {
    let result = &review.rows[i];
    let entry = &review.snapshot().entries[i];
    let directory = entry
        .left
        .iter()
        .chain(&entry.right)
        .any(|m| m.kind == EntryKind::Directory);
    check.set_sensitive(result.total > 0);
    check.set_inconsistent(result.partial());
    check.set_active(result.full());
    let protected = (entry.protected || result.partial()) && result.kind == ReviewKind::Trash;
    action.set_text(if protected {
        tr("Keep folder")
    } else {
        result.kind.label()
    });
    action.set_tooltip_text(if protected {
        Some(tr(
            "Only checked children will move to Trash. Other items keep this folder in place.",
        ))
    } else {
        None
    });
    for class in [
        "compare-pill-blocked",
        "compare-pill-trash",
        "compare-pill-replace",
        "compare-pill-copy",
        "dim-label",
    ] {
        action.remove_css_class(class);
    }
    action.add_css_class(match result.kind {
        ReviewKind::Conflict => "compare-pill-blocked",
        ReviewKind::Trash if !protected => "compare-pill-trash",
        ReviewKind::Modified => "compare-pill-replace",
        ReviewKind::New | ReviewKind::Create => "compare-pill-copy",
        _ => "dim-label",
    });
    if directory {
        if result.total > 0 {
            size.set_text(&tr!(
                "{selected} of {total} selected",
                selected = result.selected,
                total = result.total
            ));
        } else {
            size.set_text("");
        }
        return;
    }
    let side = |meta: &Option<dualpane_core::Metadata>| {
        meta.as_ref()
            .map_or_else(|| "—".into(), |m| format_size(m.size, m.kind))
    };
    let arrow = if review.snapshot().direction == SyncDirection::LeftToRight {
        "→"
    } else {
        "←"
    };
    size.set_text(&format!(
        "{} {arrow} {}",
        side(&entry.left),
        side(&entry.right)
    ));
}

impl Comparison {
    pub(super) fn install_rows(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.filter.connect_selected_notify(move |_| {
            if let Some(state) = weak.upgrade()
                && !state.updating.get()
            {
                state.render_rows();
            }
        });
        let weak = Rc::downgrade(self);
        self.select.connect_toggled(move |check| {
            if let Some(state) = weak.upgrade()
                && !state.updating.get()
            {
                state.select_filter(state.filter(), check.is_active());
            }
        });
        let weak = Rc::downgrade(self);
        self.clear.connect_clicked(move |_| {
            if let Some(state) = weak.upgrade() {
                state.select_filter(Filter::All, false);
            }
        });
        let weak = Rc::downgrade(self);
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            let Some(state) = weak.upgrade() else { return };
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.add_css_class("compare-action-row");
            let check = gtk::CheckButton::new();
            let action = gtk::Label::new(None);
            action.add_css_class("compare-action-pill");
            action.set_width_chars(14);
            action.set_valign(gtk::Align::Center);
            let path = gtk::Label::new(None);
            path.set_xalign(0.0);
            path.set_hexpand(true);
            path.set_width_chars(1);
            path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            let size = gtk::Label::new(None);
            size.add_css_class("compare-action-size");
            state.checks.borrow_mut().push(BoundCheck {
                item: item.downgrade(),
                button: check.downgrade(),
                size: size.downgrade(),
                action: action.downgrade(),
            });
            let diff = power_tools::button(tr("Compare files"));
            diff.set_tooltip_text(Some(tr("Show left and right files side by side")));
            diff.add_css_class("flat");
            row.append(&check);
            row.append(&action);
            row.append(&path);
            row.append(&size);
            row.append(&diff);
            item.set_child(Some(&row));
            let weak_item = item.downgrade();
            let weak_state = weak.clone();
            check.connect_toggled(move |button| {
                let Some(state) = weak_state
                    .upgrade()
                    .filter(|s| !s.updating.get() && !s.busy.get())
                else {
                    return;
                };
                let Some(i) = weak_item.upgrade().and_then(|item| index(&item)) else {
                    return;
                };
                if let Some(review) = state.review.borrow_mut().as_mut() {
                    review.set_checked(i, button.is_active());
                }
                state.update_selection();
            });
            let weak_item = item.downgrade();
            let weak_state = weak.clone();
            diff.connect_clicked(move |_| {
                if let Some(state) = weak_state.upgrade()
                    && let Some(i) = weak_item.upgrade().and_then(|item| index(&item))
                {
                    state.preview(i);
                }
            });
            let weak_state = weak.clone();
            item.connect_notify_local(Some("item"), move |item, _| {
                let Some(state) = weak_state.upgrade() else {
                    return;
                };
                let review = state.review.borrow();
                let (Some(review), Some(i)) = (review.as_ref(), index(item)) else {
                    return;
                };
                let Some(entry) = review.snapshot().entries.get(i) else {
                    return;
                };
                let previous = state.updating.replace(true);
                render_choice(&check, &size, &action, review, i);
                state.updating.set(previous);
                let name = entry.relative_path.to_string_lossy();
                check.update_property(&[gtk::accessible::Property::Label(&name)]);
                let directory = entry
                    .left
                    .iter()
                    .chain(&entry.right)
                    .any(|m| m.kind == EntryKind::Directory);
                path.set_text(&if directory {
                    format!("{name}/")
                } else {
                    name.to_string()
                });
                row.set_tooltip_text(Some(&name));
                diff.set_visible(
                    [&entry.left, &entry.right]
                        .iter()
                        .all(|m| m.as_ref().is_some_and(|m| m.kind == EntryKind::File)),
                );
            });
        });
        self.list.set_factory(Some(&factory));
        let weak = Rc::downgrade(self);
        self.list.connect_activate(move |_, position| {
            if let Some(state) = weak.upgrade()
                && let Some(obj) = state
                    .store
                    .item(position)
                    .and_downcast::<glib::BoxedAnyObject>()
            {
                state.preview(*obj.borrow::<usize>());
            }
        });
    }

    fn preview(&self, i: usize) {
        let review = self.review.borrow();
        let Some(plan) = review.as_ref().map(Review::snapshot) else {
            return;
        };
        let Some(entry) = plan.entries.get(i) else {
            return;
        };
        if ![&entry.left, &entry.right]
            .iter()
            .all(|m| m.as_ref().is_some_and(|m| m.kind == EntryKind::File))
        {
            return;
        }
        let path = |root: &VPath| VPath::from(root.as_path().join(&entry.relative_path));
        power_tools::compare(self.vfs.clone(), path(&plan.left), path(&plan.right));
    }

    fn filter(&self) -> Filter {
        Filter::OPTIONS
            .get(self.filter.selected() as usize)
            .map_or(Filter::Changes, |x| x.0)
    }

    fn select_filter(&self, filter: Filter, checked: bool) {
        if let Some(review) = self.review.borrow_mut().as_mut() {
            review.set_filter_checked(filter, checked);
        }
        self.update_selection();
    }

    pub(super) fn render_rows(&self) {
        let filter = self.filter();
        let review = self.review.borrow();
        let Some(review) = review.as_ref() else {
            return;
        };
        self.filter.set_sensitive(true);
        let rows: Vec<_> = review
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| filter.includes(r))
            .map(|(i, _)| glib::BoxedAnyObject::new(i))
            .collect();
        self.store.splice(0, self.store.n_items(), &rows);
        self.empty.set_visible(rows.is_empty());
        if rows.is_empty() {
            self.empty.set_text(match filter {
                Filter::Changes => tr("No changes in this direction"),
                Filter::All => tr("No items to compare"),
                _ => tr("No items match this filter"),
            });
        }
        self.update_selection();
    }

    fn update_selection(&self) {
        let review = self.review.borrow();
        let Some(review) = review.as_ref() else {
            return;
        };
        self.updating.set(true);
        self.checks.borrow_mut().retain(|bound| {
            let (Some(item), Some(button)) = (bound.item.upgrade(), bound.button.upgrade()) else {
                return false;
            };
            if let Some(i) = index(&item)
                && i < review.rows.len()
                && let Some(size) = bound.size.upgrade()
                && let Some(action) = bound.action.upgrade()
            {
                render_choice(&button, &size, &action, review, i);
            }
            true
        });
        let filter = self.filter();
        let (mut visible, mut selected, mut hidden) = (0, 0, 0);
        for row in review.rows.iter().filter(|r| r.unit) {
            if filter.includes(row) {
                visible += 1;
                selected += row.selected;
            } else {
                hidden += row.selected;
            }
        }
        self.select.set_sensitive(visible > 0);
        self.select
            .set_inconsistent(selected > 0 && selected < visible);
        self.select.set_active(visible > 0 && selected == visible);
        self.clear.set_sensitive(selected + hidden > 0);
        self.updating.set(false);
        let plan = review.snapshot();
        let reverse = plan.direction == SyncDirection::RightToLeft;
        let direction = if reverse {
            tr("Right → Left")
        } else {
            tr("Left → Right")
        };
        let mode = if self.mirror.is_active() {
            tr("Mirror")
        } else {
            tr("Update")
        };
        let shown = self.store.n_items();
        self.route.set_text(&tr!(
            "{direction} · {mode} · {shown} shown",
            direction,
            mode,
            shown
        ));
        let totals = review.totals();
        let n = totals.changes();
        let replacements = totals.replacements;
        let mut summary = tr_n!(
            replacements,
            "{new} new · {replacements} replacement · {trash} to Trash",
            "{new} new · {replacements} replacements · {trash} to Trash",
            new = totals.new,
            trash = totals.trash
        );
        if hidden > 0 {
            summary.push_str(&tr!(" · {hidden} selected outside this filter", hidden));
        }
        if totals.conflicts > 0 {
            summary.push_str(tr(
                " · Uncheck conflicts or resolve them and compare again.",
            ));
            self.summary.add_css_class("warning");
        } else {
            self.summary.remove_css_class("warning");
        }
        self.summary.set_text(&summary);
        let basis = if plan.verified {
            tr("SHA-256")
        } else {
            tr("sizes and modification times")
        };
        let available = self.available.get()[usize::from(!reverse)];
        let free = available.map_or_else(
            || tr("Free space unknown").into(),
            |bytes| {
                tr!(
                    "{size} available",
                    size = format_size(bytes, EntryKind::File)
                )
            },
        );
        let required = format_size(totals.bytes, EntryKind::File);
        let low = available.is_some_and(|bytes| totals.bytes > bytes);
        let warning = if low {
            tr(" · Insufficient space")
        } else {
            ""
        };
        self.space.set_text(&tr!(
            "{required} required · {free}{warning} · Compared by {basis}",
            required,
            free,
            warning,
            basis
        ));
        if low {
            self.space.add_css_class("warning");
        } else {
            self.space.remove_css_class("warning");
        }
        self.apply.set_label(&tr_n!(
            count = n,
            "Apply {count} change",
            "Apply {count} changes"
        ));
        self.apply
            .set_sensitive(n > 0 && totals.conflicts == 0 && !self.busy.get());
    }
}
