//! Visual Disk Usage Analyzer dialog with interactive proportional bar chart,
//! drill-down breadcrumbs, and quick cleanup actions.

use std::cell::{Cell, RefCell};
use std::f64::consts::FRAC_PI_2;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::features::disk_usage::{self, DiskNode};

const BAR_PALETTE: &[(f64, f64, f64)] = &[
    (0.32, 0.56, 0.96),
    (0.24, 0.74, 0.58),
    (0.94, 0.64, 0.24),
    (0.88, 0.36, 0.40),
    (0.66, 0.48, 0.92),
    (0.28, 0.72, 0.84),
    (0.80, 0.50, 0.76),
    (0.56, 0.62, 0.68),
];

#[derive(Clone, Debug)]
struct ChartSegment {
    index: usize,
    x0: f64,
    x1: f64,
    name: String,
    bytes: u64,
    pct: f64,
    is_dir: bool,
}

fn rounded_rect(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

/// Opens the visual Disk Usage Analyzer for `root_dir`.
pub(super) fn show(vfs: Arc<dyn Vfs>, root_dir: VPath, sender: &ComponentSender<AppModel>) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let title = root_dir
        .file_name()
        .map_or_else(|| root_dir.to_string(), display_name);
    let (dialog, view) = dialogs::utility_dialog(
        &tr!("Disk Usage · {title}", title),
        800,
        620,
        "disk-usage-dialog",
    );
    let (root, actions) = power_tools::layout(&view);

    let nav_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    nav_row.add_css_class("disk-usage-nav");
    let up_btn = icon_button("commander-arrow-up-symbolic", tr("Up one level"));
    up_btn.add_css_class("flat");
    up_btn.add_css_class("disk-usage-up");
    up_btn.set_sensitive(false);
    let breadcrumbs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    breadcrumbs.add_css_class("disk-usage-breadcrumbs");
    breadcrumbs.set_hexpand(true);
    let summary = gtk::Label::new(Some(tr("Scanning folder sizes…")));
    summary.add_css_class("disk-usage-summary");
    summary.set_xalign(1.0);
    nav_row.append(&up_btn);
    nav_row.append(&breadcrumbs);
    nav_row.append(&summary);
    root.append(&nav_row);

    let chart_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    chart_card.add_css_class("disk-usage-chart-card");
    let chart = gtk::DrawingArea::new();
    chart.set_content_height(28);
    chart.set_hexpand(true);
    let hover_caption = gtk::Label::new(Some(tr(
        "Click a folder bar or row to drill down · Hover a segment to inspect",
    )));
    hover_caption.set_xalign(0.0);
    hover_caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    hover_caption.add_css_class("disk-usage-caption");
    chart_card.append(&chart);
    chart_card.append(&hover_caption);
    root.append(&chart_card);

    let list_box = gtk::ListBox::new();
    list_box.add_css_class("disk-usage-list");
    list_box.set_selection_mode(gtk::SelectionMode::Single);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(&list_box)
        .build();
    scroller.add_css_class("power-tools-table-card");
    root.append(&scroller);

    let trash_btn = power_tools::button(tr("Move to Trash"));
    trash_btn.add_css_class("destructive-action");
    trash_btn.set_sensitive(false);
    let reveal_btn = power_tools::button(tr("Reveal in Pane"));
    reveal_btn.add_css_class("suggested-action");
    reveal_btn.set_sensitive(false);
    actions.prepend(&trash_btn);
    actions.append(&power_tools::cancel_button(&dialog));
    actions.append(&reveal_btn);

    let cancel = CancelToken::new();
    {
        let cancel = cancel.clone();
        dialog.connect_closed(move |_| {
            cancel.cancel();
        });
    }

    let stack_state: Rc<RefCell<Vec<DiskNode>>> = Rc::new(RefCell::new(Vec::new()));
    let segments: Rc<RefCell<Vec<ChartSegment>>> = Rc::new(RefCell::new(Vec::new()));
    let hovered_segment: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));

    // Interactive rounded Cairo bar chart
    {
        let stack_state = Rc::clone(&stack_state);
        let segments = Rc::clone(&segments);
        let hovered_segment = Rc::clone(&hovered_segment);
        chart.set_draw_func(move |_, cr, width, height| {
            let w = f64::from(width);
            let h = f64::from(height);
            rounded_rect(cr, 0.0, 2.0, w, (h - 4.0).max(4.0), 6.0);
            cr.set_source_rgba(0.5, 0.53, 0.58, 0.14);
            let _ = cr.fill();

            let mut segs = segments.borrow_mut();
            segs.clear();
            let stack = stack_state.borrow();
            let Some(current) = stack.last() else {
                return;
            };
            if current.bytes == 0 || w <= 2.0 {
                return;
            }
            let total = current.bytes as f64;
            let bar_y = 2.0;
            let bar_h = (h - 4.0).max(4.0);

            cr.save().ok();
            rounded_rect(cr, 0.0, bar_y, w, bar_h, 6.0);
            cr.clip();

            let hovered = hovered_segment.get();
            let mut x = 0.0;
            for (idx, child) in current.children.iter().take(BAR_PALETTE.len()).enumerate() {
                let frac = (child.bytes as f64) / total;
                let seg_w = (frac * w).max(0.0);
                if seg_w < 2.0 {
                    continue;
                }
                let draw_w = (seg_w - 1.5).max(1.0);
                let (r, g, b) = BAR_PALETTE[idx % BAR_PALETTE.len()];
                let alpha = match hovered {
                    Some(h_idx) if h_idx != idx => 0.45,
                    _ => 0.92,
                };
                cr.set_source_rgba(r, g, b, alpha);
                cr.rectangle(x, bar_y, draw_w, bar_h);
                let _ = cr.fill();
                segs.push(ChartSegment {
                    index: idx,
                    x0: x,
                    x1: x + seg_w,
                    name: child.name.clone(),
                    bytes: child.bytes,
                    pct: frac * 100.0,
                    is_dir: child.is_dir,
                });
                x += seg_w;
            }
            if x < w {
                let alpha = if hovered.is_some() { 0.18 } else { 0.34 };
                cr.set_source_rgba(0.55, 0.58, 0.64, alpha);
                cr.rectangle(x, bar_y, w - x, bar_h);
                let _ = cr.fill();
            }
            cr.restore().ok();
        });
    }

    type RenderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_ref: RenderSlot = Rc::new(RefCell::new(None));
    let render_current: Rc<dyn Fn()> = {
        let stack_state = Rc::clone(&stack_state);
        let list_box = list_box.clone();
        let breadcrumbs = breadcrumbs.clone();
        let summary = summary.clone();
        let hover_caption = hover_caption.clone();
        let up_btn = up_btn.clone();
        let reveal_btn = reveal_btn.clone();
        let trash_btn = trash_btn.clone();
        let chart = chart.clone();
        let hovered_segment = Rc::clone(&hovered_segment);
        let segments = Rc::clone(&segments);
        let render_ref = Rc::clone(&render_ref);
        Rc::new(move || {
            hovered_segment.set(None);
            // Those of the previous folder must not answer until the next drawing.
            segments.borrow_mut().clear();
            while let Some(child) = list_box.first_child() {
                list_box.remove(&child);
            }
            while let Some(child) = breadcrumbs.first_child() {
                breadcrumbs.remove(&child);
            }
            let stack = stack_state.borrow();
            up_btn.set_sensitive(stack.len() > 1);
            reveal_btn.set_sensitive(false);
            trash_btn.set_sensitive(false);
            for (depth, node) in stack.iter().enumerate() {
                if depth > 0 {
                    let sep = gtk::Label::new(Some("›"));
                    sep.add_css_class("breadcrumb-separator");
                    breadcrumbs.append(&sep);
                }
                let crumb_name = node
                    .path
                    .file_name()
                    .map_or_else(|| node.path.to_string(), display_name);
                let btn = gtk::Button::with_label(&crumb_name);
                btn.add_css_class("flat");
                btn.add_css_class("breadcrumb-button");
                if depth + 1 == stack.len() {
                    btn.add_css_class("current-folder");
                }
                btn.set_tooltip_text(Some(&node.path.to_string()));
                let stack_state = Rc::clone(&stack_state);
                let render_ref = Rc::clone(&render_ref);
                btn.connect_clicked(move |_| {
                    if stack_state.borrow().len() > depth + 1 {
                        stack_state.borrow_mut().truncate(depth + 1);
                        if let Some(render) = render_ref.borrow().as_ref() {
                            render();
                        }
                    }
                });
                breadcrumbs.append(&btn);
            }
            let Some(current) = stack.last() else {
                return;
            };
            let mut totals = tr_n!(
                count = current.item_count,
                "{size} · {count} item",
                "{size} · {count} items",
                size = format_size(current.bytes, EntryKind::File)
            );
            if current.unread > 0 {
                totals = format!(
                    "{totals} · {}",
                    tr_n!(
                        count = current.unread,
                        "{count} item could not be read",
                        "{count} items could not be read"
                    )
                );
            }
            summary.set_text(&totals);
            hover_caption.set_text(tr(
                "Click a folder bar or row to drill down · Hover a segment to inspect",
            ));
            let total = current.bytes.max(1) as f64;
            for (idx, child) in current.children.iter().take(500).enumerate() {
                let row = gtk::Box::new(gtk::Orientation::Vertical, 4);
                row.add_css_class("disk-usage-row");

                let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                swatch.add_css_class("disk-usage-swatch");
                swatch.set_size_request(8, 8);
                swatch.set_valign(gtk::Align::Center);
                if idx < BAR_PALETTE.len() {
                    swatch.add_css_class(&format!("disk-swatch-{idx}"));
                } else {
                    swatch.add_css_class("disk-swatch-other");
                }
                let icon = gtk::Image::from_icon_name(if child.is_dir {
                    "commander-folder-symbolic"
                } else {
                    "commander-file-symbolic"
                });
                icon.set_pixel_size(15);
                let name = gtk::Label::new(Some(&child.name));
                name.set_xalign(0.0);
                name.set_hexpand(true);
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                let pct = (child.bytes as f64 / total) * 100.0;
                let size_label = gtk::Label::new(Some(&format!(
                    "{} ({}%)",
                    format_size(child.bytes, EntryKind::File),
                    i18n::decimal(pct)
                )));
                size_label.add_css_class("disk-usage-row-size");
                top.append(&swatch);
                top.append(&icon);
                top.append(&name);
                top.append(&size_label);
                row.append(&top);

                let bar = gtk::ProgressBar::new();
                bar.add_css_class("disk-usage-bar");
                bar.set_fraction((child.bytes as f64 / total).clamp(0.0, 1.0));
                row.append(&bar);
                list_box.append(&row);
            }
            chart.queue_draw();
        })
    };
    *render_ref.borrow_mut() = Some(Rc::clone(&render_current));

    // Chart hover & click interactions
    {
        let motion = gtk::EventControllerMotion::new();
        {
            let segments = Rc::clone(&segments);
            let hovered_segment = Rc::clone(&hovered_segment);
            let hover_caption = hover_caption.clone();
            let chart_ref = chart.clone();
            motion.connect_motion(move |_, x, _| {
                let hit = segments
                    .borrow()
                    .iter()
                    .find(|s| x >= s.x0 && x <= s.x1)
                    .cloned();
                let next = hit.as_ref().map(|s| s.index);
                if hovered_segment.get() != next {
                    hovered_segment.set(next);
                    if let Some(seg) = hit {
                        let hint = if seg.is_dir {
                            tr(" · Click to open")
                        } else {
                            ""
                        };
                        hover_caption.set_text(&format!(
                            "{} — {} ({}%){hint}",
                            seg.name,
                            format_size(seg.bytes, EntryKind::File),
                            i18n::decimal(seg.pct)
                        ));
                    } else {
                        hover_caption.set_text(tr(
                            "Click a folder bar or row to drill down · Hover a segment to inspect",
                        ));
                    }
                    chart_ref.queue_draw();
                }
            });
        }
        let hovered_leave = Rc::clone(&hovered_segment);
        let caption_leave = hover_caption.clone();
        let chart_leave = chart.clone();
        motion.connect_leave(move |_| {
            if hovered_leave.replace(None).is_some() {
                caption_leave.set_text(tr(
                    "Click a folder bar or row to drill down · Hover a segment to inspect",
                ));
                chart_leave.queue_draw();
            }
        });
        chart.add_controller(motion);
    }
    {
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        let segments = Rc::clone(&segments);
        let stack_state = Rc::clone(&stack_state);
        let list_box = list_box.clone();
        let render = Rc::clone(&render_current);
        click.connect_pressed(move |_, _, x, _| {
            let hit = segments
                .borrow()
                .iter()
                .find(|s| x >= s.x0 && x <= s.x1)
                .map(|s| (s.index, s.is_dir));
            let Some((idx, is_dir)) = hit else {
                return;
            };
            if is_dir {
                let next = stack_state
                    .borrow()
                    .last()
                    .and_then(|cur| cur.children.get(idx))
                    .cloned();
                if let Some(child) = next {
                    stack_state.borrow_mut().push(child);
                    render();
                }
            } else if let Some(row) = list_box.row_at_index(idx as i32) {
                list_box.select_row(Some(&row));
            }
        });
        chart.add_controller(click);
    }

    {
        let stack_state = Rc::clone(&stack_state);
        let render = Rc::clone(&render_current);
        up_btn.connect_clicked(move |_| {
            if stack_state.borrow().len() > 1 {
                stack_state.borrow_mut().pop();
                render();
            }
        });
    }
    {
        let reveal_btn = reveal_btn.clone();
        let trash_btn = trash_btn.clone();
        list_box.connect_row_selected(move |_, row| {
            let has_selection = row.is_some();
            reveal_btn.set_sensitive(has_selection);
            trash_btn.set_sensitive(has_selection);
        });
    }
    {
        let stack_state = Rc::clone(&stack_state);
        let render = Rc::clone(&render_current);
        list_box.connect_row_activated(move |_, row| {
            let next = usize::try_from(row.index()).ok().and_then(|idx| {
                let stack = stack_state.borrow();
                let child = stack.last()?.children.get(idx)?;
                child.is_dir.then(|| child.clone())
            });
            if let Some(child) = next {
                stack_state.borrow_mut().push(child);
                render();
            }
        });
    }
    {
        let stack_state = Rc::clone(&stack_state);
        let list_box = list_box.clone();
        let input = sender.input_sender().clone();
        let weak_dialog = dialog.downgrade();
        reveal_btn.connect_clicked(move |_| {
            let target = list_box
                .selected_row()
                .and_then(|r| usize::try_from(r.index()).ok())
                .and_then(|idx| {
                    let stack = stack_state.borrow();
                    stack.last()?.children.get(idx).map(|c| c.path.clone())
                });
            if let Some(path) = target {
                let _ = input.send(AppMsg::ExternalRequest(
                    crate::file_manager_dbus::ExternalRequest::Items(vec![path]),
                ));
                if let Some(win) = weak_dialog.upgrade() {
                    win.close();
                }
            }
        });
    }
    {
        let stack_state = Rc::clone(&stack_state);
        let list_box = list_box.clone();
        let input = sender.input_sender().clone();
        let render = Rc::clone(&render_current);
        trash_btn.connect_clicked(move |_| {
            let selected_idx = list_box
                .selected_row()
                .and_then(|r| usize::try_from(r.index()).ok());
            let Some(idx) = selected_idx else {
                return;
            };
            let removed = {
                let mut stack = stack_state.borrow_mut();
                let Some(removed) = disk_usage::remove_child(&mut stack, idx) else {
                    return;
                };
                removed
            };
            let hit = SearchHit {
                path: removed.path.clone(),
                kind: if removed.is_dir {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                },
                size: removed.bytes,
                path_match: None,
                content_match: None,
            };
            let destination = removed
                .path
                .parent()
                .unwrap_or_else(|| removed.path.clone());
            let _ = input.send(AppMsg::SearchAction(search_actions::Request {
                command: CommandId::Trash,
                hits: vec![hit],
                pane: PaneId::Left,
                destination,
            }));
            render();
        });
    }

    let (tx, rx) = mpsc::channel::<Result<DiskNode, String>>();
    {
        let cancel = cancel.clone();
        let _ = thread::Builder::new()
            .name("commander-disk-usage".to_owned())
            .spawn(move || {
                let _ = tx.send(disk_usage::analyze_directory(
                    vfs.as_ref(),
                    &root_dir,
                    &cancel,
                ));
            });
    }

    let weak_dialog = dialog.downgrade();
    let render = Rc::clone(&render_current);
    glib::timeout_add_local(Duration::from_millis(40), move || {
        if weak_dialog.upgrade().is_none() {
            return glib::ControlFlow::Break;
        }
        if let Ok(result) = rx.try_recv() {
            match result {
                Ok(tree) => {
                    *stack_state.borrow_mut() = vec![tree];
                    render();
                }
                Err(error) => {
                    summary.set_text(&problem::explain(&error).text());
                    summary.set_tooltip_text(Some(&error));
                }
            }
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });

    dialog.present(Some(&parent));
}

#[cfg(test)]
#[path = "disk_usage_view_tests.rs"]
mod tests;
