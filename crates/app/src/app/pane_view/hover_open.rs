//! Opens a folder or tab when dragged files rest on it.
use super::*;

/// Long enough to cross a row on the way to another one.
const REST: Duration = Duration::from_millis(800);
/// How far the pointer moves before the next folder may open.
const NUDGE: f64 = 10.0;

struct Pending {
    widget: glib::WeakRef<gtk::Widget>,
    destination: VPath,
    timer: glib::SourceId,
}

#[derive(Default)]
pub(in crate::app) struct HoverOpen {
    pending: RefCell<Option<Pending>>,
    /// Where files would land if they were dropped now.
    target: glib::WeakRef<gtk::Widget>,
    pointer: Cell<(f64, f64)>,
    /// Where the last folder opened. Its content appears under a pointer that
    /// has not moved, and must not open in turn.
    opened_at: Cell<Option<(f64, f64)>>,
    /// Files of a drag that started in this window. They never open.
    pub(in crate::app) dragged: RefCell<Vec<VPath>>,
}

impl HoverOpen {
    fn cancel(&self) {
        if let Some(pending) = self.pending.take() {
            pending.timer.remove();
            if let Some(widget) = pending.widget.upgrade() {
                widget.remove_css_class("file-drop-opening");
            }
        }
    }

    fn is_waiting(&self, widget: &gtk::Widget) -> bool {
        self.pending
            .borrow()
            .as_ref()
            .is_some_and(|pending| pending.widget.upgrade().as_ref() == Some(widget))
    }

    fn stop_waiting(&self, widget: &gtk::Widget) {
        if self.is_waiting(widget) {
            self.cancel();
        }
    }

    /// Highlights `widget`, unless something inside it takes the files instead.
    pub(super) fn mark(&self, widget: &gtk::Widget) {
        if let Some(target) = self.target.upgrade().filter(|target| target != widget) {
            if target.is_mapped() && target.is_ancestor(widget) {
                widget.remove_css_class("file-drop-target");
                return;
            }
            target.remove_css_class("file-drop-target");
        }
        self.target.set(Some(widget));
        widget.add_css_class("file-drop-target");
    }

    pub(super) fn leave(&self, widget: &gtk::Widget) {
        widget.remove_css_class("file-drop-target");
        if self.target.upgrade().as_ref() == Some(widget) {
            self.target.set(None);
        }
        self.stop_waiting(widget);
    }

    pub(super) fn finish(&self) {
        self.cancel();
        if let Some(target) = self.target.upgrade() {
            self.leave(&target);
        }
        self.opened_at.set(None);
        self.dragged.borrow_mut().clear();
    }
}

/// The pointer moved over `widget` with files for `destination`.
pub(super) fn rest(
    ui: &Rc<FileDragUiState>,
    widget: &gtk::Widget,
    (x, y): (f64, f64),
    destination: &VPath,
    message: Option<AppMsg>,
    input: &relm4::Sender<AppMsg>,
) {
    let hover = &ui.hover;
    let pointer = widget
        .root()
        .and_then(|root| {
            let point = gtk::graphene::Point::new(x as f32, y as f32);
            widget.compute_point(&root, &point)
        })
        .map_or((x, y), |point| (f64::from(point.x()), f64::from(point.y())));
    hover.pointer.set(pointer);
    if let Some((x, y)) = hover.opened_at.get() {
        if (pointer.0 - x).hypot(pointer.1 - y) < NUDGE {
            return;
        }
        hover.opened_at.set(None);
    }
    if hover.is_waiting(widget)
        && hover
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|pending| pending.destination == *destination)
    {
        return;
    }
    let Some(message) = message.filter(|_| !hover.dragged.borrow().contains(destination)) else {
        // The pane behind a row sees the same movement and must not stop it.
        hover.stop_waiting(widget);
        return;
    };
    hover.cancel();
    widget.add_css_class("file-drop-opening");
    let state = Rc::clone(ui);
    let input = input.clone();
    let timer = glib::timeout_add_local_once(REST, move || {
        let Some(pending) = state.hover.pending.take() else {
            return;
        };
        if let Some(widget) = pending.widget.upgrade() {
            widget.remove_css_class("file-drop-opening");
            if widget.is_mapped() {
                state.hover.opened_at.set(Some(state.hover.pointer.get()));
                let _ = input.send(message);
            }
        }
    });
    hover.pending.replace(Some(Pending {
        widget: widget.downgrade(),
        destination: destination.clone(),
        timer,
    }));
}
