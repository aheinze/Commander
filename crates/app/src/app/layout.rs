//! Keep enabled file panes inside their allocated split, including late allocations.
use super::*;

// Stacked panes need their full headers and footers even at minimum window
// height. Otherwise GTK measures one child below its minimum during resize.
pub(super) fn configure_pane_shrinking(paned: &gtk::Paned) {
    let horizontal = paned.orientation() == gtk::Orientation::Horizontal;
    paned.set_shrink_start_child(horizontal);
    paned.set_shrink_end_child(horizontal);
}

pub(super) fn install_pane_constraints(paned: &gtk::Paned) {
    let pending = Rc::new(Cell::new(false));
    // Width/height are getters on GtkWidget, not notifying GObject properties.
    // Paned's min/max-position properties track the actual allocated bounds.
    for property in ["min-position", "max-position", "position", "orientation"] {
        let pending = Rc::clone(&pending);
        paned.connect_notify_local(Some(property), move |paned, _| schedule(paned, &pending));
    }
    let map_pending = Rc::clone(&pending);
    paned.connect_map(move |paned| schedule(paned, &map_pending));
    for child in [paned.start_child(), paned.end_child()]
        .into_iter()
        .flatten()
    {
        let weak = paned.downgrade();
        let pending = Rc::clone(&pending);
        child.connect_visible_notify(move |_| {
            if let Some(paned) = weak.upgrade() {
                schedule(&paned, &pending);
            }
        });
    }
}

fn schedule(paned: &gtk::Paned, pending: &Rc<Cell<bool>>) {
    if pending.replace(true) {
        return;
    }
    let weak = paned.downgrade();
    let pending = Rc::clone(pending);
    // Run after allocation instead of queueing a resize from inside allocation.
    // Coalescing also avoids chasing intermediate inspector/revealer positions.
    glib::idle_add_local_once(move || {
        pending.set(false);
        let Some(paned) = weak.upgrade() else { return };
        if !paned.is_mapped()
            || !paned.start_child().is_some_and(|child| child.is_visible())
            || !paned.end_child().is_some_and(|child| child.is_visible())
        {
            return;
        }
        let minimum = paned.min_position();
        let maximum = paned.max_position();
        let available = maximum.saturating_sub(minimum);
        if available <= 0 {
            return;
        }
        // In the vertical layout GTK already includes both minimum heights.
        let margin = if paned.orientation() == gtk::Orientation::Horizontal {
            240.min(available / 2)
        } else {
            0
        };
        let position = paned.position().clamp(minimum + margin, maximum - margin);
        if position != paned.position() {
            paned.set_position(position);
        }
    });
}

fn paned_separator_extent(paned: &gtk::Paned) -> i32 {
    let mut child = paned.first_child();
    while let Some(widget) = child {
        if widget.css_name() == "separator" {
            // The GTK 4.14 theme reserves part of the divider in its borders.
            // Account for the whole allocation when centering or hit-testing.
            return widget.measure(paned.orientation(), -1).0;
        }
        child = widget.next_sibling();
    }
    0
}

pub(super) fn equal_split_position(paned: &gtk::Paned) -> Option<i32> {
    if !paned.start_child().is_some_and(|w| w.is_visible())
        || !paned.end_child().is_some_and(|w| w.is_visible())
    {
        return None;
    }
    let horizontal = paned.orientation() == gtk::Orientation::Horizontal;
    let total = if horizontal {
        paned.width()
    } else {
        paned.height()
    };
    if total <= 0 {
        return None;
    }
    let handle_size = paned_separator_extent(paned);
    let desired = (total - handle_size) / 2;
    let min_pos = paned.min_position();
    let max_pos = paned.max_position();
    let target = if max_pos >= min_pos {
        desired.clamp(min_pos, max_pos)
    } else {
        desired
    };
    (target > 0).then_some(target)
}

#[derive(Clone, Copy)]
struct DividerPress {
    at: Instant,
    x: f64,
    y: f64,
    position: i32,
}

/// Detect double-clicks on a `GtkPaned` divider from an ancestor widget in the
/// capture phase.
///
/// `GtkPaned`'s internal `GtkGestureDrag` claims the first press on the handle,
/// which cancels any `GtkGestureClick` on the same press and resets GTK's
/// `n_press` counter back to 1. Tracking the previous divider press ourselves
/// from an ancestor's capture phase detects the second press reliably and
/// claims it before `GtkPaned` can begin a drag.
pub(super) fn install_divider_double_click<F: Fn(&gtk::Paned) + 'static>(
    host: &impl IsA<gtk::Widget>,
    paned: &gtk::Paned,
    on_double_click: F,
) {
    let click = gtk::GestureClick::new();
    click.set_button(gdk::BUTTON_PRIMARY);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let host_ref = host.as_ref().downgrade();
    let paned_ref = paned.clone();
    let last_press: Rc<Cell<Option<DividerPress>>> = Rc::new(Cell::new(None));
    click.connect_pressed(move |gesture, presses, x, y| {
        if !paned_ref.is_mapped()
            || !paned_ref.start_child().is_some_and(|w| w.is_visible())
            || !paned_ref.end_child().is_some_and(|w| w.is_visible())
        {
            last_press.set(None);
            return;
        }
        let Some(host_ref) = host_ref.upgrade() else {
            return;
        };
        let Some(picked) = host_ref.pick(x, y, gtk::PickFlags::DEFAULT) else {
            last_press.set(None);
            return;
        };
        if picked != *paned_ref.upcast_ref::<gtk::Widget>() && !picked.is_ancestor(&paned_ref) {
            last_press.set(None);
            return;
        }
        let Some(point) =
            host_ref.compute_point(&paned_ref, &gtk::graphene::Point::new(x as f32, y as f32))
        else {
            last_press.set(None);
            return;
        };
        let px = f64::from(point.x());
        let py = f64::from(point.y());
        let horizontal = paned_ref.orientation() == gtk::Orientation::Horizontal;
        let handle_size = paned_separator_extent(&paned_ref);
        let pos = paned_ref.position();
        let handle_center = f64::from(pos) + f64::from(handle_size) * 0.5;
        let coord = if horizontal { px } else { py };
        let hit_radius = (f64::from(handle_size) * 0.5 + 5.0).max(6.0);
        let picked_separator = picked.css_name() == "separator"
            && picked.parent().as_ref() == Some(paned_ref.upcast_ref());
        let on_divider = picked_separator || (coord - handle_center).abs() <= hit_radius;
        if !on_divider {
            last_press.set(None);
            return;
        }
        let now = Instant::now();
        let max_interval = Duration::from_millis(
            gtk::Settings::default()
                .map_or(400, |s| s.gtk_double_click_time())
                .clamp(250, 800) as u64,
        );
        let is_double_click = presses == 2
            || last_press.get().is_some_and(|prev| {
                now.saturating_duration_since(prev.at) <= max_interval
                    && (px - prev.x).hypot(py - prev.y) <= 12.0
                    && (pos - prev.position).abs() <= 4
            });
        if is_double_click {
            last_press.set(None);
            gesture.set_state(gtk::EventSequenceState::Claimed);
            on_double_click(&paned_ref);
        } else {
            last_press.set(Some(DividerPress {
                at: now,
                x: px,
                y: py,
                position: pos,
            }));
        }
    });
    host.add_controller(click);
}

/// Leave at least five eighths of the workspace to the files wherever the
/// inspector's minimum width permits it. The saved width is a preference.
pub(super) fn docked_width(workspace: i32, preferred: i32) -> i32 {
    preferred.min((workspace.saturating_mul(3) / 8).clamp(PREVIEW_MIN_WIDTH, PREVIEW_MAX_WIDTH))
}

#[derive(Clone, Copy)]
pub(super) enum Panel {
    Sidebar,
    Inspector,
}

impl Panel {
    pub(super) fn width(self, available: i32, preferred: i32) -> i32 {
        match self {
            Self::Sidebar => preferred.clamp(
                SIDEBAR_MIN_WIDTH,
                (available / 3).clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH),
            ),
            Self::Inspector => docked_width(available, preferred.max(PREVIEW_MIN_WIDTH)),
        }
    }

    fn position(self, available: i32, width: i32) -> i32 {
        match self {
            Self::Sidebar => width,
            Self::Inspector => available - width,
        }
    }

    fn visible(self, paned: &gtk::Paned) -> bool {
        let child = match self {
            Self::Sidebar => paned.start_child(),
            Self::Inspector => paned.end_child(),
        };
        paned.is_mapped() && child.is_some_and(|child| child.is_visible())
    }
}

impl AppModel {
    pub(super) fn workspace_width(&self, window: i32) -> i32 {
        if self.sidebar_visible {
            // Reserve the one-pixel divider beside the sidebar.
            (window - Panel::Sidebar.width(window, self.sidebar_width) - 1).max(1)
        } else {
            window
        }
    }

    pub(super) fn file_area_width(&self) -> i32 {
        let workspace = self.workspace_width(self.window_width);
        if self.preview_visible && !self.preview_floating {
            (workspace - docked_width(workspace, self.preview_width)).max(1)
        } else {
            workspace
        }
    }
}

/// A GtkPaned position changes both on divider drags and on parent allocations.
/// Only changes within a settled allocation count as user preferences.
pub(super) struct PanelSplit {
    panel: Panel,
    preferred: Cell<i32>,
    allocation: Cell<i32>,
    fitting: Cell<bool>,
    save: RefCell<Option<glib::SourceId>>,
}

impl PanelSplit {
    pub fn install(
        panel: Panel,
        paned: &gtk::Paned,
        preferred: i32,
        input: relm4::Sender<AppMsg>,
    ) -> Rc<Self> {
        let state = Rc::new(Self {
            panel,
            preferred: Cell::new(preferred),
            allocation: Cell::new(0),
            fitting: Cell::new(false),
            save: RefCell::new(None),
        });
        let sizing = state.clone();
        paned.connect_map(move |paned| sizing.fit(paned));
        let sizing = state.clone();
        paned.connect_max_position_notify(move |paned| sizing.fit(paned));
        let sizing = state.clone();
        paned.connect_position_notify(move |paned| {
            if sizing.fitting.get()
                || !panel.visible(paned)
                || paned.width() != sizing.allocation.get()
            {
                return;
            }
            let width = match panel {
                Panel::Sidebar => paned.position(),
                Panel::Inspector => paned.width() - paned.position(),
            };
            let requested = panel.width(paned.width(), width);
            if requested != width {
                sizing.fit(paned);
            }
            if requested == panel.width(paned.width(), sizing.preferred.get()) {
                return;
            }
            sizing.preferred.set(requested);
            sizing.cancel_save();
            let weak = Rc::downgrade(&sizing);
            let input = input.clone();
            let id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
                if let Some(state) = weak.upgrade() {
                    state.save.borrow_mut().take();
                    let _ = input.send(match panel {
                        Panel::Inspector => AppMsg::PreviewWidth(requested),
                        Panel::Sidebar => AppMsg::SidebarWidth(requested),
                    });
                }
            });
            sizing.save.replace(Some(id));
        });
        state
    }

    fn cancel_save(&self) {
        if let Some(id) = self.save.borrow_mut().take() {
            id.remove();
        }
    }

    pub fn restore(self: &Rc<Self>, paned: &gtk::Paned, preferred: i32) {
        self.cancel_save();
        self.preferred.set(preferred);
        self.fit(paned);
    }

    fn fit(self: &Rc<Self>, paned: &gtk::Paned) {
        if self.fitting.replace(true) {
            return;
        }
        let weak = paned.downgrade();
        let state = self.clone();
        glib::idle_add_local_once(move || {
            if let Some(paned) = weak.upgrade().filter(|p| state.panel.visible(p)) {
                let width = paned.width();
                state.allocation.set(width);
                let fitted = state.panel.width(width, state.preferred.get());
                let position = state
                    .panel
                    .position(width, fitted)
                    .max(paned.min_position())
                    .min(paned.max_position());
                if position != paned.position() {
                    paned.set_position(position);
                }
            }
            state.fitting.set(false);
        });
    }
}
