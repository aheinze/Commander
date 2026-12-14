//! Reorder shortcuts independently of file drops, which target the actual folder.
use super::*;

#[derive(Clone, Debug, glib::Boxed)]
#[boxed_type(name = "CommanderFavoriteDrag")]
struct FavoriteDrag(VPath);

pub(in crate::app) fn row(
    button: &gtk::Button,
    tooltip: &str,
    sender: &relm4::Sender<AppMsg>,
    message: impl Fn() -> AppMsg + 'static,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    row.add_css_class("sidebar-favorite");
    button.set_hexpand(true);
    let remove = icon_button("commander-x-symbolic", tooltip);
    remove.add_css_class("flat");
    remove.add_css_class("sidebar-remove");
    let input = sender.clone();
    remove.connect_clicked(move |_| {
        let _ = input.send(message());
    });
    row.append(button);
    row.append(&remove);
    row
}

pub(in crate::app) fn install_drag(button: &gtk::Button, path: &VPath) {
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::MOVE);
    let favorite = FavoriteDrag(path.clone());
    drag.connect_prepare(move |source, x, y| {
        if let Some(row) = source.widget() {
            let paintable = gtk::WidgetPaintable::new(Some(&row));
            source.set_icon(Some(&paintable), x as i32, y as i32);
        }
        Some(gdk::ContentProvider::for_value(&favorite.to_value()))
    });
    button.add_controller(drag);
}

/// Midpoints define insertion slots. Motion and drop share the same calculation.
fn insertion(list: &gtk::Widget, y: f64) -> usize {
    let mut slot = 0;
    let mut child = list.first_child();
    while let Some(row) = child {
        if let Some(bounds) = row.compute_bounds(list)
            && y < f64::from(bounds.y() + bounds.height() / 2.0)
        {
            break;
        }
        slot += 1;
        child = row.next_sibling();
    }
    slot
}

fn show_slot(list: &gtk::Widget, slot: Option<usize>) {
    let mut child = list.first_child();
    let mut index = 0;
    while let Some(row) = child {
        child = row.next_sibling();
        for (class, active) in [
            ("favorite-before", slot == Some(index)),
            ("favorite-after", child.is_none() && slot == Some(index + 1)),
        ] {
            if active {
                row.add_css_class(class);
            } else {
                row.remove_css_class(class);
            }
        }
        index += 1;
    }
}

fn highlight(target: &gtk::DropTarget, _: f64, y: f64) -> gdk::DragAction {
    if let Some(list) = target.widget() {
        show_slot(&list, Some(insertion(&list, y)));
    }
    gdk::DragAction::MOVE
}

pub(in crate::app) fn install_drop(
    list: &gtk::Box,
    bookmarks: &[VPath],
    input: &relm4::Sender<AppMsg>,
) {
    let target = gtk::DropTarget::new(FavoriteDrag::static_type(), gdk::DragAction::MOVE);
    target.connect_enter(highlight);
    target.connect_motion(highlight);
    target.connect_leave(|target| {
        if let Some(list) = target.widget() {
            show_slot(&list, None);
        }
    });
    let paths = bookmarks.to_vec();
    let input = input.clone();
    target.connect_drop(move |target, value, _, y| {
        let Some(list) = target.widget() else {
            return false;
        };
        show_slot(&list, None);
        let Ok(drag) = value.get::<FavoriteDrag>() else {
            return false;
        };
        let Some(from) = paths.iter().position(|path| path == &drag.0) else {
            return false;
        };
        let before = insertion(&list, y);
        let message = if before >= paths.len() {
            AppMsg::MoveBookmarkToEnd(from)
        } else {
            AppMsg::MoveBookmark { from, before }
        };
        input.send(message).is_ok()
    });
    list.add_controller(target);
}

#[cfg(test)]
mod tests;
