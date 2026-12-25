//! Quick Edit tools operate on the existing GTK buffer so tags and search
//! positions remain independent of wrapping, theme, and UTF-8 byte lengths.
use super::*;

pub(super) fn line_numbers(view: &gtk::TextView) {
    let gutter = gtk::DrawingArea::new();
    gutter.add_css_class("quick-edit-lines");
    gutter.set_content_width(text_size::scaled(54));
    gutter.set_can_target(false);
    let weak = view.downgrade();
    gutter.set_draw_func(move |area, cr, width, height| {
        let Some(view) = weak.upgrade() else { return };
        let rect = view.visible_rect();
        let (mut iter, _) = view.line_at_y(rect.y());
        iter.set_line_offset(0);
        let layout = view.create_pango_layout(None);
        let current = view
            .buffer()
            .iter_at_mark(&view.buffer().get_insert())
            .line();
        let color = area.color();
        loop {
            let y = view.iter_location(&iter).y() - rect.y();
            if y >= height {
                break;
            }
            if y > -60 {
                layout.set_text(&(iter.line() + 1).to_string());
                cr.set_source_rgba(
                    color.red().into(),
                    color.green().into(),
                    color.blue().into(),
                    if current == iter.line() { 1.0 } else { 0.72 },
                );
                cr.move_to(f64::from(width - layout.pixel_size().0 - 8), f64::from(y));
                pangocairo::functions::show_layout(cr, &layout);
            }
            if iter.line() + 1 >= view.buffer().line_count() {
                break;
            }
            iter.forward_line();
        }
    });
    let edge = gutter.downgrade();
    view.buffer().connect_cursor_position_notify(move |_| {
        if let Some(edge) = edge.upgrade() {
            edge.queue_draw();
        }
    });
    if let Some(scroll) = view.vadjustment() {
        let edge = gutter.downgrade();
        scroll.connect_value_changed(move |_| {
            if let Some(edge) = edge.upgrade() {
                edge.queue_draw();
            }
        });
    }
    view.set_gutter(gtk::TextWindowType::Left, Some(&gutter));
}

pub(super) fn highlight(view: &gtk::TextView, path: VPath) {
    let pending = Rc::new(RefCell::new(None::<CancelToken>));
    view.buffer().connect_changed(move |buffer| {
        let cancel = CancelToken::new();
        if let Some(old) = pending.replace(Some(cancel.clone())) {
            old.cancel();
        }
        let weak = buffer.downgrade();
        let path = path.clone();
        glib::timeout_add_local_once(Duration::from_millis(180), move || {
            if cancel.is_cancelled() {
                return;
            }
            let Some(buffer) = weak.upgrade() else { return };
            let end = buffer.iter_at_offset(buffer.char_count().min(128 * 1024));
            let text = buffer.text(&buffer.start_iter(), &end, true).to_string();
            glib::spawn_future_local(async move {
                let worker = cancel.clone();
                let result = gio::spawn_blocking(move || {
                    dualpane_thumbs::highlight_text(&path, &text, &worker)
                })
                .await;
                if !cancel.is_cancelled()
                    && let Ok(Ok(spans)) = result
                    && let Some(buffer) = weak.upgrade()
                {
                    preview::text::apply_highlights(&buffer, &spans);
                }
            });
        });
    });
}

/// GTK offsets count Unicode characters. Scan the UTF-8 once and convert
/// offsets incrementally, even for millions of matches on a single line.
fn pattern(query: &str) -> Result<regex::Regex, &'static str> {
    regex::RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .build()
        .map_err(|_| tr("Find text is too long."))
}

pub(super) fn find(
    buffer: &gtk::TextBuffer,
    query: &str,
    forward: bool,
    advance: bool,
) -> Result<Option<(i32, i32, usize, usize)>, &'static str> {
    if query.is_empty() {
        return Ok(None);
    }
    let cursor = buffer.cursor_position();
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    let mut fallback = None;
    let mut chosen = None;
    let mut count = 0;
    let (mut byte, mut offset) = (0, 0);
    for hit in pattern(query)?.find_iter(&text) {
        count += 1;
        let start = offset + text[byte..hit.start()].chars().count() as i32;
        offset = start + hit.as_str().chars().count() as i32;
        byte = hit.end();
        let range = (start, offset, count);
        if forward {
            fallback.get_or_insert(range);
            if start > cursor || (!advance && start == cursor) {
                chosen.get_or_insert(range);
            }
        } else {
            fallback = Some(range);
            if offset <= cursor {
                chosen = Some(range);
            }
        }
    }
    Ok(chosen
        .or(fallback)
        .map(|(start, end, index)| (start, end, index, count)))
}

const LIMIT: &str = mark("Replacement would exceed the 4 MiB limit. No changes made.");

pub(super) fn replace(
    buffer: &gtk::TextBuffer,
    query: &str,
    replacement: &str,
    all: bool,
) -> Result<usize, &'static str> {
    if query.is_empty() {
        return Ok(0);
    }
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    let (start, end, updated, count) = if all {
        // Construct a bounded result before touching the buffer. This also
        // avoids triggering syntax parsing and undo records for every match.
        let mut out = String::new();
        let mut prev = 0;
        let mut count = 0;
        for hit in pattern(query)?.find_iter(&text) {
            let next = &text[prev..hit.start()];
            if out.len() + next.len() + replacement.len() > MAX_EDIT_BYTES as usize {
                return Err(LIMIT);
            }
            out.push_str(next);
            out.push_str(replacement);
            prev = hit.end();
            count += 1;
        }
        if count == 0 {
            return Ok(0);
        }
        if out.len() + text.len() - prev > MAX_EDIT_BYTES as usize {
            return Err(LIMIT);
        }
        out.push_str(&text[prev..]);
        (buffer.start_iter(), buffer.end_iter(), out, count)
    } else {
        let selected = buffer.selection_bounds().filter(|(a, b)| {
            let part = buffer.text(a, b, true);
            pattern(query).is_ok_and(|pat| {
                pat.find(&part)
                    .is_some_and(|hit| hit.range() == (0..part.len()))
            })
        });
        let (a, b) = if let Some(range) = selected {
            range
        } else {
            let Some((a, b, _, _)) = find(buffer, query, true, false)? else {
                return Ok(0);
            };
            (buffer.iter_at_offset(a), buffer.iter_at_offset(b))
        };
        if text.len() - buffer.text(&a, &b, true).len() + replacement.len()
            > MAX_EDIT_BYTES as usize
        {
            return Err(LIMIT);
        }
        (a, b, replacement.to_owned(), 1)
    };
    let cursor = buffer.cursor_position();
    let (mut start, mut end) = (start, end);
    buffer.begin_user_action();
    buffer.delete(&mut start, &mut end);
    buffer.insert(&mut start, &updated);
    if all {
        buffer.place_cursor(&buffer.iter_at_offset(cursor.min(buffer.char_count())));
    } else {
        buffer.place_cursor(&start);
    }
    buffer.end_user_action();
    Ok(count)
}

pub(super) fn confirm_discard(
    parent: &adw::Dialog,
    closing: bool,
    action: impl Fn(bool) + 'static,
) {
    let alert = AlertSheet::new(
        Some(if closing {
            tr("Save changes before closing?")
        } else {
            tr("Reload from disk?")
        }),
        Some(tr("Discarding changes will lose your unsaved edits.")),
    );
    alert.add_response("cancel", tr("Cancel"));
    alert.add_response(
        "discard",
        if closing {
            tr("Discard")
        } else {
            tr("Discard and reload")
        },
    );
    alert.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
    if closing {
        alert.add_response("save", tr("Save"));
        alert.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    }
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    alert.connect_response(None, move |_, id| match id {
        "discard" => action(false),
        "save" => action(true),
        _ => {}
    });
    alert.present(Some(parent));
}

/// Poll on a worker so edits from another process or a remote client become
/// visible even when the folder itself is not being watched.
pub(super) fn watch(
    dialog: &adw::Dialog,
    banner: gtk::Label,
    vfs: Arc<dyn Vfs>,
    path: VPath,
    version_state: Rc<Cell<Option<Version>>>,
    saving: Rc<Cell<bool>>,
) {
    let stopped = Rc::new(Cell::new(false));
    let stop = stopped.clone();
    dialog.connect_closed(move |_| stop.set(true));
    let weak = dialog.downgrade();
    let interval = if crate::gvfs_fs::under_gvfs(&path) {
        5
    } else {
        1
    };
    glib::spawn_future_local(async move {
        loop {
            glib::timeout_future(Duration::from_secs(interval)).await;
            if stopped.get() || weak.upgrade().is_none() {
                break;
            }
            let Some(expected) = version_state.get() else {
                continue;
            };
            if saving.get() {
                continue;
            }
            let (fs, file) = (vfs.clone(), path.clone());
            let changed = gio::spawn_blocking(move || match version(fs.as_ref(), &file) {
                Ok(actual) => Some(actual != expected),
                // Not being allowed to look says nothing about the file.
                Err(_) => {
                    let refused = fs
                        .stat(&file, false)
                        .is_err_and(|error| crate::admin_fs::refused(&error));
                    (!refused).then_some(true)
                }
            })
            .await
            .unwrap_or(Some(true));
            if let Some(changed) = changed
                && !saving.get()
                && version_state.get() == Some(expected)
            {
                banner.set_visible(changed);
            }
        }
    });
}
