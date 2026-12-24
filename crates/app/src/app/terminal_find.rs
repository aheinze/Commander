//! Literal search across the active VT buffer, including soft-wrapped lines.
use super::*;

type Position = (usize, u16);

#[derive(Default)]
pub(super) struct Matches {
    query: String,
    ranges: Vec<std::ops::RangeInclusive<Position>>,
    current: usize,
    pub(super) dirty: bool,
}

impl Matches {
    pub(super) fn contains(&self, row: usize, col: u16) -> bool {
        !self.dirty
            && self
                .ranges
                .get(self.current)
                .is_some_and(|range| range.contains(&(row, col)))
    }

    fn collect(&mut self, screen: &vt100::Screen, query: &str) {
        let changed = self.query != query;
        self.query = query.to_string();
        self.dirty = false;
        self.ranges.clear();
        if query.is_empty() {
            return;
        }
        let Ok(pattern) = regex::RegexBuilder::new(&regex::escape(query))
            .case_insensitive(true)
            .build()
        else {
            return;
        };
        let mut line = String::new();
        // Keep byte offsets at cell boundaries. A grapheme may use many bytes
        // and two columns, and the next match may start on a wrapped row.
        let mut offsets = Vec::new();
        let last = screen.history_len() + usize::from(screen.size().0) - 1;
        for (row, (cells, wrapped)) in screen.history_rows().enumerate() {
            let end = cells
                .iter()
                .rposition(|c| !c.contents().is_empty())
                .map_or(0, |col| col + 1);
            for (col, cell) in cells[..end].iter().enumerate() {
                if cell.is_wide_continuation() {
                    continue;
                }
                offsets.push((line.len(), (row, col as u16)));
                if cell.contents().is_empty() {
                    line.push(' ');
                } else {
                    line.push_str(cell.contents());
                }
            }
            if wrapped && row < last {
                continue;
            }
            for hit in pattern.find_iter(&line) {
                let start = offsets.partition_point(|(offset, _)| *offset <= hit.start()) - 1;
                let end = offsets.partition_point(|(offset, _)| *offset < hit.end()) - 1;
                self.ranges.push(offsets[start].1..=offsets[end].1);
            }
            line.clear();
            offsets.clear();
        }
        let newest = self.ranges.len().saturating_sub(1);
        self.current = if changed {
            newest
        } else {
            self.current.min(newest)
        };
    }

    fn step(&mut self, screen: &mut vt100::Screen, direction: i32) {
        let count = self.ranges.len();
        if count == 0 {
            return;
        }
        self.current = match direction {
            -1 => (self.current + count - 1) % count,
            1 => (self.current + 1) % count,
            _ => self.current,
        };
        let row = self.ranges[self.current].start().0;
        let center = screen.history_len() + usize::from(screen.size().0) / 2;
        screen.set_scrollback(center.saturating_sub(row));
    }
}

pub(super) struct FindBar {
    pub(super) root: gtk::Box,
    pub(super) entry: gtk::SearchEntry,
    status: gtk::Label,
    previous: gtk::Button,
    next: gtk::Button,
    surface: glib::WeakRef<gtk::DrawingArea>,
    active: ActiveTerminalScreen,
    pending: Cell<bool>,
}

impl FindBar {
    pub(super) fn new(surface: &gtk::DrawingArea, active: &ActiveTerminalScreen) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        root.add_css_class("terminal-find");
        root.set_visible(false);
        let entry = gtk::SearchEntry::new();
        entry.set_hexpand(true);
        entry.set_placeholder_text(Some(tr("Find in terminal…")));
        entry.update_property(&[gtk::accessible::Property::Label(tr("Find in terminal"))]);
        let status = gtk::Label::new(None);
        status.add_css_class("dim-label");
        let previous = icon_button(
            "commander-chevron-left-symbolic",
            tr("Previous match · Shift+Enter"),
        );
        let next = icon_button("commander-chevron-right-symbolic", tr("Next match · Enter"));
        let close = icon_button("commander-x-symbolic", tr("Close search · Esc"));
        root.append(&entry);
        root.append(&status);
        for button in [&previous, &next, &close] {
            button.add_css_class("flat");
            button.add_css_class("terminal-action");
            root.append(button);
        }
        let bar = Rc::new(Self {
            root,
            entry,
            status,
            previous,
            next,
            surface: surface.downgrade(),
            active: Rc::clone(active),
            pending: Cell::new(false),
        });
        for (button, step) in [(&bar.previous, -1), (&bar.next, 1)] {
            let weak = Rc::downgrade(&bar);
            button.connect_clicked(move |_| {
                if let Some(bar) = weak.upgrade() {
                    bar.update(Some(step));
                    bar.entry.grab_focus();
                }
            });
        }
        let weak = Rc::downgrade(&bar);
        close.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.close();
            }
        });
        let weak = Rc::downgrade(&bar);
        bar.entry.connect_search_changed(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.update(Some(0));
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&bar);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(bar) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Escape => bar.close(),
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    bar.update(Some(if mods.contains(gdk::ModifierType::SHIFT_MASK) {
                        -1
                    } else {
                        1
                    }))
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        bar.root.add_controller(keys);
        bar
    }

    pub(super) fn open(&self) {
        self.root.set_visible(true);
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
        self.update(Some(0));
    }

    pub(super) fn close(&self) {
        if !self.root.is_visible() {
            return;
        }
        self.root.set_visible(false);
        self.entry.set_text("");
        if let Some(screen) = self.active.borrow().as_ref() {
            screen.borrow_mut().find = Matches::default();
        }
        if let Some(surface) = self.surface.upgrade() {
            surface.queue_draw();
            surface.grab_focus();
        }
    }

    // Coalesce bursts of PTY output without forcing the user back to a
    // match when they are reading elsewhere in the scrollback.
    pub(super) fn refresh_later(self: &Rc<Self>) {
        if !self.root.is_visible() || self.pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(180), move || {
            if let Some(bar) = weak.upgrade() {
                bar.pending.set(false);
                bar.update(None);
            }
        });
    }

    fn update(&self, step: Option<i32>) {
        if !self.root.is_visible() {
            return;
        }
        let active = self.active.borrow();
        let Some(screen) = active.as_ref() else {
            return;
        };
        let mut state = screen.borrow_mut();
        let TerminalScreenState { find, parser, .. } = &mut *state;
        let text = self.entry.text();
        let changed = text.as_str() != find.query;
        if find.dirty || changed {
            find.collect(parser.screen(), &text);
        }
        if let Some(step) = step {
            find.step(parser.screen_mut(), if changed { 0 } else { step });
        }
        let count = find.ranges.len();
        self.status.set_label(&if text.is_empty() {
            String::new()
        } else if count == 0 {
            tr("No matches").to_owned()
        } else {
            tr!("{number} of {count}", number = find.current + 1, count)
        });
        self.previous.set_sensitive(count > 0);
        self.next.set_sensitive(count > 0);
        if let Some(surface) = self.surface.upgrade() {
            surface.queue_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_maps_wide_cells_and_soft_wraps_across_scrollback() {
        let mut parser = vt100::Parser::new(3, 8, 24);
        parser.process("字abNEEDLE\r\nother\r\nnext\r\nneedle".as_bytes());
        let mut matches = Matches::default();
        matches.collect(parser.screen(), "needle");
        assert_eq!(matches.ranges.len(), 2);
        assert_eq!(parser.screen().scrollback(), 0);
        matches.step(parser.screen_mut(), -1);
        assert!(parser.screen().scrollback() > 0);
        assert!(matches.contains(0, 4));
        assert!(matches.contains(1, 1));
        assert!(!matches.contains(1, 2));
        matches.step(parser.screen_mut(), -1);
        assert_eq!(parser.screen().scrollback(), 0);
        matches.step(parser.screen_mut(), 1);
        assert_eq!(matches.current, 0);
        matches.collect(parser.screen(), "othernext");
        assert!(matches.ranges.is_empty());
    }
}
