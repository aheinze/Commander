//! The embedded PTY terminal: VT screen state, drawing, key encoding, and its tab strip.

use super::*;

#[path = "terminal_find.rs"]
mod terminal_find;
#[path = "terminal_paths.rs"]
mod terminal_paths;
#[path = "terminal_replies.rs"]
mod terminal_replies;
#[path = "terminal_tabs.rs"]
mod terminal_tabs;
use terminal_tabs::TerminalTabs;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct TerminalPoint {
    pub(super) row: u16,
    pub(super) col: u16,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TerminalSelection {
    pub(super) anchor: TerminalPoint,
    pub(super) focus: TerminalPoint,
}

pub(super) struct TerminalScreenState {
    pub(super) parser: vt100::Parser<terminal_replies::Replies>,
    pub(super) selection: Option<TerminalSelection>,
    find: terminal_find::Matches,
    pub(super) revision: u64,
}

impl TerminalScreenState {
    pub(super) fn new() -> Self {
        Self {
            parser: vt100::Parser::new_with_callbacks(28, 120, 10_000, Default::default()),
            selection: None,
            find: Default::default(),
            revision: 0,
        }
    }

    /// Shows output, and returns what to type in answer to questions in it.
    pub(super) fn process(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.parser.process(bytes);
        self.find.dirty = true;
        self.revision = self.revision.wrapping_add(1);
        self.parser.callbacks_mut().take()
    }

    pub(super) fn resize(&mut self, rows: u16, cols: u16) -> bool {
        if self.parser.screen().size() == (rows, cols) {
            return false;
        }
        self.parser.screen_mut().set_size(rows, cols);
        self.find.dirty = true;
        self.selection = None;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub(super) fn selected_text(&self) -> Option<String> {
        let selection = self.selection?;
        let (start, end) = if selection.anchor <= selection.focus {
            (selection.anchor, selection.focus)
        } else {
            (selection.focus, selection.anchor)
        };
        let (rows, cols) = self.parser.screen().size();
        if rows == 0 || cols == 0 {
            return None;
        }
        let terminal = self.parser.screen();
        let start_row = start.row.min(rows - 1);
        let end_row = end.row.min(rows - 1);
        let mut start_col = start.col.min(cols - 1);
        if terminal
            .cell(start_row, start_col)
            .is_some_and(vt100::Cell::is_wide_continuation)
        {
            start_col = start_col.saturating_sub(1);
        }
        let end_width = if terminal
            .cell(end_row, end.col)
            .is_some_and(vt100::Cell::is_wide)
        {
            2
        } else {
            1
        };
        let end_col = end.col.saturating_add(end_width).min(cols);
        let text = self
            .parser
            .screen()
            .contents_between(start_row, start_col, end_row, end_col);
        (!text.is_empty()).then_some(text)
    }
}

pub(super) fn terminal_title(path: &VPath) -> String {
    path.file_name()
        .and_then(OsStr::to_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("/")
        .to_owned()
}

pub(super) fn replacement_terminal_index(remaining: usize, removed: usize) -> Option<usize> {
    (remaining > 0).then(|| removed.min(remaining - 1))
}

/// The character grid at the current text size.
#[derive(Clone, Copy)]
pub(super) struct TerminalMetrics {
    font_size: f64,
    pub(super) cell_width: f64,
    pub(super) cell_height: f64,
    /// From the baseline of the text to the bottom of its cell.
    descent: f64,
}

pub(super) fn terminal_metrics() -> TerminalMetrics {
    let scale = text_size::scale();
    TerminalMetrics {
        font_size: 13.0 * scale,
        // Whole pixels, so the backgrounds of neighbouring cells leave no gap.
        cell_width: (8.0 * scale).round(),
        cell_height: (18.0 * scale).round(),
        descent: (4.0 * scale).round(),
    }
}

pub(super) const TERMINAL_PADDING_X: f64 = 10.0;
pub(super) const TERMINAL_PADDING_Y: f64 = 7.0;

pub(super) type ActiveTerminalScreen = Rc<RefCell<Option<Rc<RefCell<TerminalScreenState>>>>>;

// Shape a whole terminal grapheme so Pango can fall back to a color emoji
// font and resolve variation selectors, skin tones, flags and ZWJ sequences.
fn terminal_text_layout(
    context: &gtk::pango::Context,
    text: &str,
    bold: bool,
    italic: bool,
) -> gtk::pango::Layout {
    let TerminalMetrics { font_size, .. } = terminal_metrics();
    let layout = gtk::pango::Layout::new(context);
    let mut font = gtk::pango::FontDescription::from_string("monospace");
    font.set_absolute_size(font_size * f64::from(gtk::pango::SCALE));
    font.set_weight(if bold {
        gtk::pango::Weight::Bold
    } else {
        gtk::pango::Weight::Normal
    });
    font.set_style(if italic {
        gtk::pango::Style::Italic
    } else {
        gtk::pango::Style::Normal
    });
    layout.set_font_description(Some(&font));
    layout.set_auto_dir(false);
    layout.set_single_paragraph_mode(true);
    layout.set_text(text);
    layout
}

fn draw_terminal_text(
    context: &gtk::cairo::Context,
    layout: &gtk::pango::Layout,
    x: f64,
    y: f64,
    columns: u16,
) {
    let TerminalMetrics {
        cell_width,
        cell_height,
        descent,
        ..
    } = terminal_metrics();
    let (ink, logical) = layout.pixel_extents();
    let left = ink.x().min(0);
    let right = (ink.x() + ink.width()).max(logical.width());
    let top = ink.y().min(0);
    let bottom = (ink.y() + ink.height()).max(logical.height());
    let width = cell_width * f64::from(columns);
    // Fallback fonts may have larger metrics than the terminal's monospace
    // font. Fit them inside their cells, preserving the glyph's proportions.
    let scale = (width / f64::from((right - left).max(1)))
        .min(cell_height / f64::from((bottom - top).max(1)))
        .min(1.0);
    let baseline = f64::from(layout.baseline()) / f64::from(gtk::pango::SCALE);
    let min_y = -f64::from(top) * scale;
    let max_y = (cell_height - f64::from(bottom) * scale).max(min_y);
    let offset_y = (cell_height - descent - baseline * scale).clamp(min_y, max_y);
    if context.save().is_err() {
        return;
    }
    context.rectangle(x, y, width, cell_height);
    context.clip();
    context.translate(x - f64::from(left) * scale, y + offset_y);
    context.scale(scale, scale);
    context.move_to(0.0, 0.0);
    pangocairo::functions::show_layout(context, layout);
    let _ = context.restore();
}

pub(super) fn terminal_dimensions(width: i32, height: i32) -> (u16, u16) {
    let TerminalMetrics {
        cell_width,
        cell_height,
        ..
    } = terminal_metrics();
    let usable_width = (f64::from(width) - TERMINAL_PADDING_X * 2.0).max(1.0);
    let usable_height = (f64::from(height) - TERMINAL_PADDING_Y * 2.0).max(1.0);
    let cols = (usable_width / cell_width)
        .floor()
        .clamp(2.0, f64::from(u16::MAX)) as u16;
    let rows = (usable_height / cell_height)
        .floor()
        .clamp(2.0, f64::from(u16::MAX)) as u16;
    (rows, cols)
}

fn terminal_cursor_area(screen: &TerminalScreenState) -> gdk::Rectangle {
    let TerminalMetrics {
        cell_width,
        cell_height,
        ..
    } = terminal_metrics();
    let (row, col) = screen.parser.screen().cursor_position();
    gdk::Rectangle::new(
        (TERMINAL_PADDING_X + f64::from(col) * cell_width) as i32,
        (TERMINAL_PADDING_Y + f64::from(row) * cell_height) as i32,
        cell_width.ceil() as i32,
        cell_height.ceil() as i32,
    )
}

/// Shows text that an input method or a dead key has not finished yet.
fn draw_terminal_preedit(
    area: &gtk::DrawingArea,
    context: &gtk::cairo::Context,
    active: &ActiveTerminalScreen,
    text: &str,
) {
    let TerminalMetrics {
        cell_height,
        descent,
        ..
    } = terminal_metrics();
    let active = active.borrow();
    let Some(screen) = active.as_ref().filter(|_| !text.is_empty()) else {
        return;
    };
    let cursor = terminal_cursor_area(&screen.borrow());
    let background = terminal_rgba(area, TERMINAL_BACKGROUND);
    let foreground = terminal_rgba(area, TERMINAL_FOREGROUND);
    let layout = terminal_text_layout(&area.pango_context(), text, false, false);
    let width = f64::from(layout.pixel_size().0);
    let x = f64::from(cursor.x())
        .min(f64::from(area.width()) - TERMINAL_PADDING_X - width)
        .max(TERMINAL_PADDING_X);
    let y = f64::from(cursor.y());
    context.set_source_rgb(background.0, background.1, background.2);
    context.rectangle(x, y, width, cell_height);
    let _ = context.fill();
    context.set_source_rgb(foreground.0, foreground.1, foreground.2);
    let baseline = f64::from(layout.baseline()) / f64::from(gtk::pango::SCALE);
    context.move_to(x, y + cell_height - descent - baseline);
    pangocairo::functions::show_layout(context, &layout);
    context.rectangle(x, y + cell_height - 2.0, width, 1.0);
    let _ = context.fill();
}

pub(super) fn terminal_point_at(screen: &TerminalScreenState, x: f64, y: f64) -> TerminalPoint {
    let TerminalMetrics {
        cell_width,
        cell_height,
        ..
    } = terminal_metrics();
    let (rows, cols) = screen.parser.screen().size();
    let col = ((x - TERMINAL_PADDING_X).max(0.0) / cell_width).floor() as u16;
    let row = ((y - TERMINAL_PADDING_Y).max(0.0) / cell_height).floor() as u16;
    TerminalPoint {
        row: row.min(rows.saturating_sub(1)),
        col: col.min(cols.saturating_sub(1)),
    }
}

pub(super) fn terminal_point_selected(selection: TerminalSelection, point: TerminalPoint) -> bool {
    let (start, end) = if selection.anchor <= selection.focus {
        (selection.anchor, selection.focus)
    } else {
        (selection.focus, selection.anchor)
    };
    point >= start && point <= end
}

/// Colors of the theme, each with the one to use when it has none.
const TERMINAL_BACKGROUND: (&str, (f64, f64, f64)) = ("carelo_void", (0.075, 0.086, 0.082));
const TERMINAL_FOREGROUND: (&str, (f64, f64, f64)) = ("carelo_text", (0.84, 0.86, 0.84));
const TERMINAL_ACCENT: (&str, (f64, f64, f64)) = ("carelo_accent", (0.10, 0.55, 0.96));

fn terminal_rgba(
    area: &gtk::DrawingArea,
    (name, fallback): (&str, (f64, f64, f64)),
) -> (f64, f64, f64) {
    #[allow(deprecated)]
    area.style_context()
        .lookup_color(name)
        .map_or(fallback, |color| {
            (
                f64::from(color.red()),
                f64::from(color.green()),
                f64::from(color.blue()),
            )
        })
}

pub(super) fn terminal_ansi_color(
    color: vt100::Color,
    fallback: (f64, f64, f64),
    bright: bool,
) -> (f64, f64, f64) {
    let index = match color {
        vt100::Color::Default => return fallback,
        vt100::Color::Rgb(red, green, blue) => {
            return (
                f64::from(red) / 255.0,
                f64::from(green) / 255.0,
                f64::from(blue) / 255.0,
            );
        }
        vt100::Color::Idx(index) => {
            if bright && index < 8 {
                index + 8
            } else {
                index
            }
        }
    };
    const ANSI: [(u8, u8, u8); 16] = [
        (0x1d, 0x20, 0x21),
        (0xcc, 0x66, 0x66),
        (0xb5, 0xbd, 0x68),
        (0xf0, 0xc6, 0x74),
        (0x81, 0xa2, 0xbe),
        (0xb2, 0x94, 0xbb),
        (0x8a, 0xbe, 0xb7),
        (0xc5, 0xc8, 0xc6),
        (0x66, 0x66, 0x66),
        (0xd5, 0x4e, 0x53),
        (0xb9, 0xca, 0x4a),
        (0xe7, 0xc5, 0x47),
        (0x7a, 0xa6, 0xda),
        (0xc3, 0x97, 0xd8),
        (0x70, 0xc0, 0xb1),
        (0xea, 0xea, 0xea),
    ];
    let (red, green, blue) = if index < 16 {
        ANSI[usize::from(index)]
    } else if index < 232 {
        let cube = index - 16;
        let level = |value: u8| if value == 0 { 0 } else { 55 + value * 40 };
        (level(cube / 36), level((cube % 36) / 6), level(cube % 6))
    } else {
        let gray = 8 + (index - 232) * 10;
        (gray, gray, gray)
    };
    (
        f64::from(red) / 255.0,
        f64::from(green) / 255.0,
        f64::from(blue) / 255.0,
    )
}

pub(super) fn draw_terminal(
    area: &gtk::DrawingArea,
    context: &gtk::cairo::Context,
    width: i32,
    height: i32,
    active: &ActiveTerminalScreen,
) {
    let TerminalMetrics {
        cell_width,
        cell_height,
        descent,
        ..
    } = terminal_metrics();
    let background = terminal_rgba(area, TERMINAL_BACKGROUND);
    let foreground = terminal_rgba(area, TERMINAL_FOREGROUND);
    let accent = terminal_rgba(area, TERMINAL_ACCENT);
    context.set_source_rgb(background.0, background.1, background.2);
    context.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
    let _ = context.fill();

    let active = active.borrow();
    let Some(screen) = active.as_ref() else {
        return;
    };
    let screen = screen.borrow();
    let terminal = screen.parser.screen();
    let (rows, cols) = terminal.size();
    let selection = screen.selection;
    let viewport = terminal.history_len().saturating_sub(terminal.scrollback());
    let cursor =
        (terminal.scrollback() == 0 && !terminal.hide_cursor()).then(|| terminal.cursor_position());
    let pango_context = area.pango_context();
    // Most cells repeat the same characters. Share shaped layouts throughout
    // this frame without retaining an unbounded history of terminal output.
    let mut layouts = std::collections::HashMap::new();

    for row in 0..rows {
        for col in 0..cols {
            let Some(cell) = terminal.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let columns = if cell.is_wide() { 2 } else { 1 };
            let selected = selection.is_some_and(|value| {
                (col..col + columns)
                    .any(|col| terminal_point_selected(value, TerminalPoint { row, col }))
            });
            let found = screen.find.contains(viewport + usize::from(row), col);
            let cursor_cell = cursor.is_some_and(|(cursor_row, cursor_col)| {
                cursor_row == row && (col..col + columns).contains(&cursor_col)
            });
            let mut cell_foreground = terminal_ansi_color(cell.fgcolor(), foreground, cell.bold());
            let mut cell_background = terminal_ansi_color(cell.bgcolor(), background, false);
            if cell.inverse() {
                std::mem::swap(&mut cell_foreground, &mut cell_background);
            }
            if selected {
                cell_background = (
                    accent.0 * 0.55 + background.0 * 0.45,
                    accent.1 * 0.55 + background.1 * 0.45,
                    accent.2 * 0.55 + background.2 * 0.45,
                );
            }
            if found || (cursor_cell && area.has_focus()) {
                cell_background = accent;
                cell_foreground = background;
            }
            if selected || found || cursor_cell || cell.bgcolor() != vt100::Color::Default {
                context.set_source_rgb(cell_background.0, cell_background.1, cell_background.2);
                context.rectangle(
                    TERMINAL_PADDING_X + f64::from(col) * cell_width,
                    TERMINAL_PADDING_Y + f64::from(row) * cell_height,
                    if cell.is_wide() {
                        cell_width * 2.0
                    } else {
                        cell_width
                    },
                    cell_height,
                );
                let _ = context.fill();
            }
            if cell.contents().is_empty() {
                continue;
            }
            if cell.dim() {
                cell_foreground = (
                    cell_foreground.0 * 0.65,
                    cell_foreground.1 * 0.65,
                    cell_foreground.2 * 0.65,
                );
            }
            let layout = layouts
                .entry((cell.contents(), cell.bold(), cell.italic()))
                .or_insert_with(|| {
                    terminal_text_layout(
                        &pango_context,
                        cell.contents(),
                        cell.bold(),
                        cell.italic(),
                    )
                });
            context.set_source_rgb(cell_foreground.0, cell_foreground.1, cell_foreground.2);
            let x = TERMINAL_PADDING_X + f64::from(col) * cell_width;
            let y = TERMINAL_PADDING_Y + f64::from(row + 1) * cell_height - descent;
            draw_terminal_text(
                context,
                layout,
                x,
                TERMINAL_PADDING_Y + f64::from(row) * cell_height,
                columns,
            );
            if cell.underline() {
                context.set_line_width(1.0);
                context.move_to(x, y + 2.0);
                context.line_to(
                    x + if cell.is_wide() {
                        cell_width * 2.0
                    } else {
                        cell_width
                    },
                    y + 2.0,
                );
                let _ = context.stroke();
            }
        }
    }
    if let Some((row, col)) = cursor
        && !area.has_focus()
    {
        context.set_source_rgb(accent.0, accent.1, accent.2);
        context.set_line_width(1.0);
        context.rectangle(
            TERMINAL_PADDING_X + f64::from(col) * cell_width + 0.5,
            TERMINAL_PADDING_Y + f64::from(row) * cell_height + 0.5,
            cell_width - 1.0,
            cell_height - 1.0,
        );
        let _ = context.stroke();
    }
}

pub(super) fn terminal_key_bytes(
    key: gdk::Key,
    modifiers: gdk::ModifierType,
    application_cursor: bool,
) -> Option<Vec<u8>> {
    let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
    let modifier_parameter = 1 + u8::from(shift) + u8::from(alt) * 2 + u8::from(control) * 4;
    let mut bytes = match key {
        gdk::Key::Return | gdk::Key::KP_Enter => vec![b'\r'],
        gdk::Key::BackSpace => vec![0x7f],
        gdk::Key::Tab if shift => b"\x1b[Z".to_vec(),
        gdk::Key::Tab => vec![b'\t'],
        gdk::Key::ISO_Left_Tab => b"\x1b[Z".to_vec(),
        gdk::Key::Escape => vec![0x1b],
        gdk::Key::Up | gdk::Key::KP_Up => {
            terminal_cursor_sequence(b'A', application_cursor, modifier_parameter)
        }
        gdk::Key::Down | gdk::Key::KP_Down => {
            terminal_cursor_sequence(b'B', application_cursor, modifier_parameter)
        }
        gdk::Key::Right | gdk::Key::KP_Right => {
            terminal_cursor_sequence(b'C', application_cursor, modifier_parameter)
        }
        gdk::Key::Left | gdk::Key::KP_Left => {
            terminal_cursor_sequence(b'D', application_cursor, modifier_parameter)
        }
        gdk::Key::Home | gdk::Key::KP_Home => {
            terminal_cursor_sequence(b'H', false, modifier_parameter)
        }
        gdk::Key::End | gdk::Key::KP_End => {
            terminal_cursor_sequence(b'F', false, modifier_parameter)
        }
        gdk::Key::Insert | gdk::Key::KP_Insert => b"\x1b[2~".to_vec(),
        gdk::Key::Delete | gdk::Key::KP_Delete => b"\x1b[3~".to_vec(),
        gdk::Key::Page_Up | gdk::Key::KP_Page_Up => b"\x1b[5~".to_vec(),
        gdk::Key::Page_Down | gdk::Key::KP_Page_Down => b"\x1b[6~".to_vec(),
        gdk::Key::F1 => b"\x1bOP".to_vec(),
        gdk::Key::F2 => b"\x1bOQ".to_vec(),
        gdk::Key::F3 => b"\x1bOR".to_vec(),
        gdk::Key::F4 => b"\x1bOS".to_vec(),
        gdk::Key::F5 => b"\x1b[15~".to_vec(),
        gdk::Key::F6 => b"\x1b[17~".to_vec(),
        gdk::Key::F7 => b"\x1b[18~".to_vec(),
        gdk::Key::F8 => b"\x1b[19~".to_vec(),
        gdk::Key::F9 => b"\x1b[20~".to_vec(),
        gdk::Key::F10 => b"\x1b[21~".to_vec(),
        gdk::Key::F11 => b"\x1b[23~".to_vec(),
        gdk::Key::F12 => b"\x1b[24~".to_vec(),
        _ if control => {
            let character = key.to_unicode()?;
            let value = match character.to_ascii_lowercase() {
                'a'..='z' => u8::try_from(character.to_ascii_lowercase() as u32).ok()? - b'a' + 1,
                '@' | ' ' => 0,
                '[' => 27,
                '\\' => 28,
                ']' => 29,
                '^' => 30,
                '_' => 31,
                '?' => 127,
                _ => return None,
            };
            vec![value]
        }
        _ if !modifiers
            .intersects(gdk::ModifierType::SUPER_MASK | gdk::ModifierType::META_MASK) =>
        {
            let character = key.to_unicode()?;
            if character.is_control() {
                return None;
            }
            let mut encoded = [0_u8; 4];
            character.encode_utf8(&mut encoded).as_bytes().to_vec()
        }
        _ => return None,
    };
    if alt
        && bytes.first() != Some(&0x1b)
        && !matches!(
            key,
            gdk::Key::Up
                | gdk::Key::KP_Up
                | gdk::Key::Down
                | gdk::Key::KP_Down
                | gdk::Key::Right
                | gdk::Key::KP_Right
                | gdk::Key::Left
                | gdk::Key::KP_Left
                | gdk::Key::Home
                | gdk::Key::KP_Home
                | gdk::Key::End
                | gdk::Key::KP_End
        )
    {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

pub(super) fn terminal_cursor_sequence(
    final_byte: u8,
    application_cursor: bool,
    modifier_parameter: u8,
) -> Vec<u8> {
    if modifier_parameter > 1 {
        return format!("\x1b[1;{}{}", modifier_parameter, char::from(final_byte)).into_bytes();
    }
    vec![
        0x1b,
        if application_cursor { b'O' } else { b'[' },
        final_byte,
    ]
}

pub(super) fn scroll_terminal(
    active: &ActiveTerminalScreen,
    area: &gtk::DrawingArea,
    direction: i32,
    amount: usize,
) {
    let active = active.borrow();
    let Some(screen) = active.as_ref() else {
        return;
    };
    let mut screen = screen.borrow_mut();
    let current = screen.parser.screen().scrollback();
    let target = if direction < 0 {
        current.saturating_add(amount)
    } else {
        current.saturating_sub(amount)
    };
    screen.parser.screen_mut().set_scrollback(target);
    screen.revision = screen.revision.wrapping_add(1);
    area.queue_draw();
}

pub(super) fn copy_terminal_selection(active: &ActiveTerminalScreen) {
    let selected = active
        .borrow()
        .as_ref()
        .and_then(|screen| screen.borrow().selected_text());
    if let Some(text) = selected
        && let Some(display) = gdk::Display::default()
    {
        display.clipboard().set_text(&text);
    }
}

/// What a paste types. Only text, tabs and line breaks get through: an escape
/// sequence could end the paste early and run the rest as commands.
fn terminal_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text: String = text
        .replace("\r\n", "\r")
        .chars()
        .map(|character| if character == '\n' { '\r' } else { character })
        .filter(|character| matches!(character, '\t' | '\r') || !character.is_control())
        .collect();
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

pub(super) fn paste_terminal_clipboard(
    active: &ActiveTerminalScreen,
    input: &relm4::Sender<AppMsg>,
) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let bracketed = active
        .borrow()
        .as_ref()
        .is_some_and(|screen| screen.borrow().parser.screen().bracketed_paste());
    let input = input.clone();
    display
        .clipboard()
        .read_text_async(None::<&gio::Cancellable>, move |result| {
            if let Ok(Some(text)) = result {
                let _ = input.send(AppMsg::TerminalInput(terminal_paste(&text, bracketed)));
            }
        });
}

pub(super) const DEFAULT_TERMINAL_HEIGHT: i32 = 270;
pub(super) const MIN_TERMINAL_HEIGHT: i32 = 110;
pub(super) const MIN_WORKSPACE_HEIGHT: i32 = 120;

pub(super) fn terminal_split_position(total_height: i32, requested_terminal_height: i32) -> i32 {
    if total_height <= 0 {
        return 0;
    }
    let maximum_terminal_height = total_height.saturating_sub(MIN_WORKSPACE_HEIGHT).max(1);
    let minimum_terminal_height = MIN_TERMINAL_HEIGHT.min(maximum_terminal_height);
    let terminal_height =
        requested_terminal_height.clamp(minimum_terminal_height, maximum_terminal_height);
    total_height.saturating_sub(terminal_height)
}

pub(super) fn apply_terminal_split_height(split: &gtk::Paned, terminal_height: i32) -> bool {
    if split.height() <= 0 {
        return false;
    }
    split.set_position(terminal_split_position(split.height(), terminal_height));
    true
}

pub(super) struct TerminalWidgets {
    pub(super) root: gtk::Paned,
    pub(super) panel: gtk::Revealer,
    tabs: TerminalTabs,
    find: Rc<terminal_find::FindBar>,
    pub(super) surface: gtk::DrawingArea,
    input_method: gtk::IMMulticontext,
    pub(super) active_screen: ActiveTerminalScreen,
    pub(super) active_id: Rc<Cell<Option<u64>>>,
    pub(super) rendered_screen_revision: Cell<u64>,
    pub(super) rendered_terminal: Cell<Option<u64>>,
    pub(super) rendered_revision: Cell<u64>,
    pub(super) rendered_visible: Cell<bool>,
    rendered_text_scale: Cell<f64>,
    pub(super) remembered_height: Rc<Cell<i32>>,
    pub(super) panel_open: Rc<Cell<bool>>,
}

impl TerminalWidgets {
    pub(super) fn new(
        sender: &ComponentSender<AppModel>,
        workspace: &impl IsA<gtk::Widget>,
    ) -> Self {
        let panel_revealer = gtk::Revealer::new();
        panel_revealer.set_transition_type(gtk::RevealerTransitionType::SlideUp);
        panel_revealer.set_transition_duration(180);
        panel_revealer.set_hexpand(true);
        panel_revealer.set_visible(false);
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.add_css_class("terminal-panel");
        panel.set_height_request(MIN_TERMINAL_HEIGHT);
        let surface = gtk::DrawingArea::new();
        let tabs = TerminalTabs::new(sender.input_sender(), &surface);
        panel.append(&tabs.root);
        surface.update_property(&[gtk::accessible::Property::Label(tr("Interactive terminal"))]);
        surface.add_css_class("terminal-surface");
        surface.set_focusable(true);
        surface.set_focus_on_click(true);
        surface.set_hexpand(true);
        surface.set_vexpand(true);
        surface.set_cursor_from_name(Some("text"));
        let active_screen: ActiveTerminalScreen = Rc::new(RefCell::new(None));
        let preedit = Rc::new(RefCell::new(String::new()));
        let active_id = Rc::new(Cell::new(None));
        let find = terminal_find::FindBar::new(&surface, &active_screen);
        panel.append(&find.root);
        {
            let find = Rc::clone(&find);
            tabs.find.connect_clicked(move |_| find.open());
        }
        terminal_paths::install(&surface, &active_screen, &active_id, sender.input_sender());
        {
            let active_screen = Rc::clone(&active_screen);
            let preedit = Rc::clone(&preedit);
            surface.set_draw_func(move |area, context, width, height| {
                draw_terminal(area, context, width, height, &active_screen);
                draw_terminal_preedit(area, context, &active_screen, &preedit.borrow());
            });
        }
        // Dead keys, the Compose key and input methods for languages such as
        // Chinese or Japanese need more than one key for a character.
        let input_method = gtk::IMMulticontext::new();
        input_method.set_input_purpose(gtk::InputPurpose::Terminal);
        {
            let input = sender.input_sender().clone();
            input_method.connect_commit(move |_, text| {
                let _ = input.send(AppMsg::TerminalInput(text.as_bytes().to_vec()));
            });
        }
        {
            let preedit = Rc::clone(&preedit);
            let surface = surface.downgrade();
            input_method.connect_preedit_changed(move |input_method| {
                *preedit.borrow_mut() = input_method.preedit_string().0.to_string();
                if let Some(surface) = surface.upgrade() {
                    surface.queue_draw();
                }
            });
        }
        {
            let input_method = input_method.clone();
            surface.connect_realize(move |surface| input_method.set_client_widget(Some(surface)));
        }
        {
            let input_method = input_method.clone();
            surface.connect_unrealize(move |_| {
                input_method.set_client_widget(None::<&gtk::Widget>);
            });
        }
        {
            let active_id = Rc::clone(&active_id);
            let input = sender.input_sender().clone();
            surface.connect_resize(move |_, width, height| {
                if let Some(id) = active_id.get() {
                    let (rows, cols) = terminal_dimensions(width, height);
                    let _ = input.send(AppMsg::ResizeTerminal { id, rows, cols });
                }
            });
        }
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let active_screen = Rc::clone(&active_screen);
            let input = sender.input_sender().clone();
            let surface = surface.clone();
            let find = Rc::clone(&find);
            let input_method = input_method.clone();
            keys.connect_key_pressed(move |keys, key, _, modifiers| {
                // It passes on what is not text, or not for it.
                if keys
                    .current_event()
                    .is_some_and(|event| input_method.filter_keypress(&event))
                {
                    return glib::Propagation::Stop;
                }
                let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
                let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                if control && shift && matches!(key, gdk::Key::F | gdk::Key::f) {
                    find.open();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Escape && find.root.is_visible() {
                    find.close();
                    return glib::Propagation::Stop;
                }
                if control && shift && matches!(key, gdk::Key::C | gdk::Key::c) {
                    copy_terminal_selection(&active_screen);
                    return glib::Propagation::Stop;
                }
                if control && shift && matches!(key, gdk::Key::V | gdk::Key::v) {
                    paste_terminal_clipboard(&active_screen, &input);
                    return glib::Propagation::Stop;
                }
                if shift && matches!(key, gdk::Key::Page_Up | gdk::Key::KP_Page_Up) {
                    let rows = active_screen.borrow().as_ref().map_or(10, |screen| {
                        usize::from(screen.borrow().parser.screen().size().0)
                    });
                    scroll_terminal(&active_screen, &surface, -1, rows.saturating_sub(1));
                    return glib::Propagation::Stop;
                }
                if shift && matches!(key, gdk::Key::Page_Down | gdk::Key::KP_Page_Down) {
                    let rows = active_screen.borrow().as_ref().map_or(10, |screen| {
                        usize::from(screen.borrow().parser.screen().size().0)
                    });
                    scroll_terminal(&active_screen, &surface, 1, rows.saturating_sub(1));
                    return glib::Propagation::Stop;
                }
                let application_cursor = active_screen
                    .borrow()
                    .as_ref()
                    .is_some_and(|screen| screen.borrow().parser.screen().application_cursor());
                if let Some(bytes) = terminal_key_bytes(key, modifiers, application_cursor) {
                    let _ = input.send(AppMsg::TerminalInput(bytes));
                    surface.queue_draw();
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }
        {
            let input_method = input_method.clone();
            keys.connect_key_released(move |keys, _, _, _| {
                if let Some(event) = keys.current_event() {
                    input_method.filter_keypress(&event);
                }
            });
        }
        surface.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        {
            let surface = surface.clone();
            let input_method = input_method.clone();
            focus.connect_enter(move |_| {
                input_method.focus_in();
                surface.queue_draw();
            });
        }
        {
            let surface = surface.clone();
            let input_method = input_method.clone();
            focus.connect_leave(move |_| {
                input_method.focus_out();
                surface.queue_draw();
            });
        }
        surface.add_controller(focus);

        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        {
            let active_screen = Rc::clone(&active_screen);
            let surface = surface.clone();
            scroll.connect_scroll(move |_, _, dy| {
                if dy.abs() < f64::EPSILON {
                    return glib::Propagation::Proceed;
                }
                scroll_terminal(&active_screen, &surface, if dy < 0.0 { -1 } else { 1 }, 3);
                glib::Propagation::Stop
            });
        }
        surface.add_controller(scroll);

        let drag = gtk::GestureDrag::new();
        drag.set_button(1);
        let drag_origin = Rc::new(Cell::new(None::<(f64, f64)>));
        {
            let active_screen = Rc::clone(&active_screen);
            let drag_origin = Rc::clone(&drag_origin);
            let surface = surface.clone();
            drag.connect_drag_begin(move |_, x, y| {
                surface.grab_focus();
                drag_origin.set(Some((x, y)));
                if let Some(screen) = active_screen.borrow().as_ref() {
                    let mut screen = screen.borrow_mut();
                    let point = terminal_point_at(&screen, x, y);
                    screen.selection = Some(TerminalSelection {
                        anchor: point,
                        focus: point,
                    });
                    screen.revision = screen.revision.wrapping_add(1);
                    surface.queue_draw();
                }
            });
        }
        {
            let active_screen = Rc::clone(&active_screen);
            let drag_origin = Rc::clone(&drag_origin);
            let surface = surface.clone();
            drag.connect_drag_update(move |_, offset_x, offset_y| {
                let Some((start_x, start_y)) = drag_origin.get() else {
                    return;
                };
                if let Some(screen) = active_screen.borrow().as_ref() {
                    let mut screen = screen.borrow_mut();
                    let point = terminal_point_at(&screen, start_x + offset_x, start_y + offset_y);
                    if let Some(selection) = screen.selection.as_mut() {
                        selection.focus = point;
                    }
                    screen.revision = screen.revision.wrapping_add(1);
                    surface.queue_draw();
                }
            });
        }
        {
            let active_screen = Rc::clone(&active_screen);
            let drag_origin = Rc::clone(&drag_origin);
            let surface = surface.clone();
            drag.connect_drag_end(move |_, offset_x, offset_y| {
                drag_origin.set(None);
                if offset_x.abs() < 3.0
                    && offset_y.abs() < 3.0
                    && let Some(screen) = active_screen.borrow().as_ref()
                {
                    let mut screen = screen.borrow_mut();
                    screen.selection = None;
                    screen.revision = screen.revision.wrapping_add(1);
                    surface.queue_draw();
                }
            });
        }
        surface.add_controller(drag);

        let (context_menu, context_actions) = context_menu::context_action_menu();
        context_menu.add_css_class("compact-context-menu");
        context_menu.set_parent(&surface);
        let copy = context_menu_item_button(
            tr("Copy"),
            "commander-copy-symbolic",
            Some(tr("Ctrl+Shift+C")),
        );
        let paste = context_menu_item_button(
            tr("Paste"),
            "commander-clipboard-symbolic",
            Some(tr("Ctrl+Shift+V")),
        );
        let select_all =
            context_menu_item_button(tr("Select All"), "commander-list-symbolic", None);
        let clear =
            context_menu_item_button(tr("Clear Terminal"), "commander-circle-x-symbolic", None);
        for button in [&copy, &paste, &select_all] {
            context_actions.append(button);
        }
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        separator.add_css_class("context-menu-separator");
        context_actions.append(&separator);
        context_actions.append(&clear);
        {
            let menu_buttons = vec![
                copy.clone(),
                paste.clone(),
                select_all.clone(),
                clear.clone(),
            ];
            let map_buttons = menu_buttons.clone();
            context_menu.connect_map(move |_| {
                if let Some(first) = map_buttons.iter().find(|b| b.is_sensitive()) {
                    first.grab_focus();
                }
            });
            let menu_keys = gtk::EventControllerKey::new();
            menu_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
            let weak_menu = context_menu.downgrade();
            menu_keys.connect_key_pressed(move |_, key, _, _| {
                let Some(menu) = weak_menu.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if key == gdk::Key::Escape {
                    menu.popdown();
                    return glib::Propagation::Stop;
                }
                let sensitive: Vec<_> = menu_buttons
                    .iter()
                    .filter(|b| b.is_sensitive() && b.is_visible())
                    .cloned()
                    .collect();
                if sensitive.is_empty() {
                    return glib::Propagation::Proceed;
                }
                let focus = menu.root().and_then(|root| root.focus());
                let current = sensitive
                    .iter()
                    .position(|b| {
                        focus
                            .as_ref()
                            .is_some_and(|f| f == b.upcast_ref::<gtk::Widget>() || f.is_ancestor(b))
                    })
                    .unwrap_or(0);
                let next = match key {
                    gdk::Key::Down | gdk::Key::KP_Down => (current + 1) % sensitive.len(),
                    gdk::Key::Up | gdk::Key::KP_Up => {
                        (current + sensitive.len() - 1) % sensitive.len()
                    }
                    gdk::Key::Home => 0,
                    gdk::Key::End => sensitive.len() - 1,
                    _ => return glib::Propagation::Proceed,
                };
                sensitive[next].grab_focus();
                glib::Propagation::Stop
            });
            context_menu.add_controller(menu_keys);
        }
        {
            let active_screen = Rc::clone(&active_screen);
            let context_menu = context_menu.clone();
            copy.connect_clicked(move |_| {
                copy_terminal_selection(&active_screen);
                context_menu.popdown();
            });
        }
        {
            let active_screen = Rc::clone(&active_screen);
            let input = sender.input_sender().clone();
            let context_menu = context_menu.clone();
            paste.connect_clicked(move |_| {
                paste_terminal_clipboard(&active_screen, &input);
                context_menu.popdown();
            });
        }
        {
            let active_screen = Rc::clone(&active_screen);
            let surface = surface.clone();
            let context_menu = context_menu.clone();
            select_all.connect_clicked(move |_| {
                if let Some(screen) = active_screen.borrow().as_ref() {
                    let mut screen = screen.borrow_mut();
                    let (rows, cols) = screen.parser.screen().size();
                    screen.selection = Some(TerminalSelection {
                        anchor: TerminalPoint { row: 0, col: 0 },
                        focus: TerminalPoint {
                            row: rows.saturating_sub(1),
                            col: cols.saturating_sub(1),
                        },
                    });
                    screen.revision = screen.revision.wrapping_add(1);
                    surface.queue_draw();
                }
                context_menu.popdown();
            });
        }
        {
            let active_screen = Rc::clone(&active_screen);
            let surface = surface.clone();
            let context_menu = context_menu.clone();
            let find = Rc::clone(&find);
            clear.connect_clicked(move |_| {
                find.close();
                if let Some(screen) = active_screen.borrow().as_ref() {
                    let mut screen = screen.borrow_mut();
                    let (rows, cols) = screen.parser.screen().size();
                    let replies = std::mem::take(screen.parser.callbacks_mut());
                    screen.parser = vt100::Parser::new_with_callbacks(rows, cols, 10_000, replies);
                    screen.selection = None;
                    screen.revision = screen.revision.wrapping_add(1);
                    surface.queue_draw();
                }
                context_menu.popdown();
            });
        }
        let context_click = gtk::GestureClick::new();
        context_click.set_button(3);
        {
            let surface = surface.clone();
            let active_screen = Rc::clone(&active_screen);
            let copy = copy.clone();
            context_click.connect_pressed(move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                surface.grab_focus();
                let has_selection = active_screen
                    .borrow()
                    .as_ref()
                    .is_some_and(|screen| screen.borrow().selection.is_some());
                copy.set_sensitive(has_selection);
                copy.set_tooltip_text(Some(if has_selection {
                    tr("Copy · Ctrl+Shift+C")
                } else {
                    tr("Select terminal text to copy")
                }));
                context_menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                context_menu.popup();
            });
        }
        surface.add_controller(context_click);
        panel.append(&surface);
        panel_revealer.set_child(Some(&panel));

        let root = gtk::Paned::new(gtk::Orientation::Vertical);
        root.set_widget_name("terminal-split");
        root.add_css_class("terminal-split");
        root.set_wide_handle(true);
        root.set_resize_start_child(true);
        root.set_resize_end_child(false);
        root.set_shrink_start_child(false);
        root.set_shrink_end_child(false);
        root.set_start_child(Some(workspace));
        root.set_end_child(Some(&panel_revealer));
        root.set_hexpand(true);
        root.set_vexpand(true);
        let remembered_height = Rc::new(Cell::new(DEFAULT_TERMINAL_HEIGHT));
        let panel_open = Rc::new(Cell::new(false));
        {
            let remembered_height = Rc::clone(&remembered_height);
            let panel_open = Rc::clone(&panel_open);
            root.connect_position_notify(move |split| {
                if !panel_open.get() || split.height() <= 0 {
                    return;
                }
                let height = split.height().saturating_sub(split.position());
                if height >= MIN_TERMINAL_HEIGHT {
                    remembered_height.set(height);
                }
            });
        }
        Self {
            root,
            panel: panel_revealer,
            tabs,
            find,
            surface,
            input_method,
            active_screen,
            active_id,
            rendered_screen_revision: Cell::new(u64::MAX),
            rendered_terminal: Cell::new(None),
            rendered_revision: Cell::new(u64::MAX),
            rendered_visible: Cell::new(false),
            rendered_text_scale: Cell::new(text_size::scale()),
            remembered_height,
            panel_open,
        }
    }

    pub(super) fn render(&self, model: &AppModel, sender: &ComponentSender<AppModel>) {
        if self.rendered_visible.replace(model.terminal_visible) != model.terminal_visible {
            if model.terminal_visible {
                self.panel_open.set(true);
                self.panel.set_visible(true);
                self.panel.set_reveal_child(true);
                if !apply_terminal_split_height(&self.root, self.remembered_height.get()) {
                    let split = self.root.clone();
                    let remembered_height = Rc::clone(&self.remembered_height);
                    let panel_open = Rc::clone(&self.panel_open);
                    glib::timeout_add_local_once(Duration::from_millis(40), move || {
                        if panel_open.get() {
                            apply_terminal_split_height(&split, remembered_height.get());
                        }
                    });
                }
                let surface = self.surface.clone();
                let find = Rc::clone(&self.find);
                glib::timeout_add_local_once(Duration::from_millis(220), move || {
                    if surface.is_mapped() && !find.root.is_visible() {
                        surface.grab_focus();
                    }
                });
            } else {
                let current_height = self.root.height().saturating_sub(self.root.position());
                if current_height >= MIN_TERMINAL_HEIGHT {
                    self.remembered_height.set(current_height);
                }
                self.panel_open.set(false);
                self.panel.set_reveal_child(false);
                let panel = self.panel.clone();
                let panel_open = Rc::clone(&self.panel_open);
                glib::timeout_add_local_once(Duration::from_millis(180), move || {
                    if !panel_open.get() {
                        panel.set_visible(false);
                    }
                });
            }
        }

        if self.rendered_revision.replace(model.terminal_revision) != model.terminal_revision {
            for tab in &model.terminal_tabs {
                let mut screen = tab.screen.borrow_mut();
                let replies = screen.parser.callbacks_mut();
                replies.surface.set(Some(&self.surface));
            }
            self.tabs.render(
                &model.terminal_tabs,
                model.active_terminal,
                sender.input_sender(),
                &self.surface,
            );
        }

        let active = model
            .active_terminal
            .and_then(|id| model.terminal_tabs.iter().find(|tab| tab.id == id));
        let active_id = active.map(|tab| tab.id);
        let terminal_changed = self.rendered_terminal.replace(active_id) != active_id;
        if terminal_changed || !model.terminal_visible {
            self.find.close();
        }
        self.active_id.set(active_id);
        let screen = active.map(|tab| Rc::clone(&tab.screen));
        let screen_revision = screen.as_ref().map_or(0, |screen| screen.borrow().revision);
        *self.active_screen.borrow_mut() = screen;
        let resized = model.terminal_visible
            && self.rendered_text_scale.replace(text_size::scale()) != text_size::scale();
        if terminal_changed
            || resized
            || self.rendered_screen_revision.replace(screen_revision) != screen_revision
        {
            self.find.refresh_later();
            self.surface.queue_draw();
            // Its window with suggestions opens next to the cursor.
            if let Some(screen) = self.active_screen.borrow().as_ref() {
                self.input_method
                    .set_cursor_location(&terminal_cursor_area(&screen.borrow()));
            }
        }
        if terminal_changed {
            self.input_method.reset();
        }
        if terminal_changed && model.terminal_visible {
            self.surface.grab_focus();
        }
        if (terminal_changed || resized) && model.terminal_visible {
            let (rows, cols) = terminal_dimensions(self.surface.width(), self.surface.height());
            if let Some(id) = active_id {
                let _ = sender
                    .input_sender()
                    .send(AppMsg::ResizeTerminal { id, rows, cols });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_a_terminal_selects_the_nearest_remaining_tab() {
        assert_eq!(replacement_terminal_index(0, 0), None);
        assert_eq!(replacement_terminal_index(2, 0), Some(0));
        assert_eq!(replacement_terminal_index(2, 1), Some(1));
        assert_eq!(replacement_terminal_index(2, 2), Some(1));
    }

    #[test]
    fn terminal_tabs_use_their_starting_folder_as_the_title() {
        assert_eq!(terminal_title(&VPath::from("/")), "/");
        assert_eq!(terminal_title(&VPath::from("/home/artur/DEV")), "DEV");
    }

    #[test]
    fn terminal_screen_preserves_vt_colors_and_cursor_updates() {
        let mut screen = TerminalScreenState::new();
        screen.process(b"\x1b[31mred\x1b[0m\r\nnext");
        assert_eq!(
            screen.parser.screen().cell(0, 0).unwrap().fgcolor(),
            vt100::Color::Idx(1)
        );
        assert_eq!(screen.parser.screen().cursor_position(), (1, 4));
        assert!(screen.parser.screen().contents().contains("red\nnext"));
    }

    const EMOJI: &[&str] = &[
        "😀",
        "🚀",
        "📁",
        "✅",
        "❤️",
        "👍🏽",
        "👩‍💻",
        "🇩🇪",
        "1️⃣",
        "👨‍👩‍👧‍👦",
        "👩🏽‍❤️‍💋‍👨🏻",
        "🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
    ];

    /// The screen of a small terminal after this output.
    fn drawn(output: &str) -> String {
        let mut screen = TerminalScreenState::new();
        screen.resize(5, 20);
        screen.process(output.as_bytes());
        screen.parser.screen().contents()
    }

    #[test]
    fn terminal_places_text_where_programs_put_it() {
        // btop moves with `f`, ncurses repeats characters and draws boxes with
        // a second character set, and `dialog` tabs backwards.
        assert_eq!(drawn("\x1b[2;3fA\x1b[1;1fB"), "B\n  A");
        assert_eq!(drawn("=\x1b[9b|"), "==========|");
        assert_eq!(drawn("字\x1b[2b"), "字字字");
        assert_eq!(drawn("a\r\x1b[3bb"), "b", "nothing to repeat");
        assert_eq!(drawn("\x1b(0lqk\x1b[2b\x1b(Blqk"), "┌─┐┐┐lqk");
        assert_eq!(drawn("\x1b)0q\x0eq\x0fq"), "q─q");
        assert_eq!(drawn("abcdefghijklmnop\x1b[Z#"), "abcdefgh#jklmnop");
        assert_eq!(drawn("\x1b[2I#\x1b[2Z*"), "        *       #");
        assert_eq!(drawn("one\x1b[s two\x1b[u!"), "one!two");
        assert_eq!(drawn("a\x1bDb\x1bEc"), "a\n b\nc");
        assert_eq!(drawn("world\r\x1b[4hhello \x1b[4l"), "hello world");
        // Scroll regions: setting one goes to the top left, a wrong one does
        // nothing, and nothing outside of one moves its lines.
        assert_eq!(drawn("\x1b[2;4rA"), "A");
        assert_eq!(drawn("ab\x1b[4;2rc"), "abc");
        assert_eq!(drawn("\x1b[3;1Hin\x1b[2;4r\x1bM"), "\n\nin");
        assert_eq!(
            drawn("\x1b[3;1Hin\x1b[2;4r\x1b[5;1H\x1b[9L\x1b[9M"),
            "\n\nin"
        );
        assert_eq!(
            drawn("1\r\n2\r\n3\r\n4\x1b[2;3r\x1b[2;1H\x1b[L"),
            "1\n\n2\n4"
        );
        // The corner of a full screen must not scroll it.
        let row = "0123456789".repeat(2);
        assert_eq!(drawn(&format!("{row}!")), format!("{row}!"));
        assert_eq!(
            drawn(&format!("\x1b[?7l{row}!?\x1b[?7h")),
            format!("{}?", &row[..19])
        );
        // Endless repeats end with the screen.
        assert_eq!(drawn("x\x1b[65535by").lines().count(), 1);
    }

    #[test]
    fn terminal_state_of_one_program_does_not_reach_the_next() {
        // Line drawing in a full-screen program, left without switching back.
        assert_eq!(drawn("$ \x1b[?1049h\x1b(0\x1b7q\x1b[?1049lq"), "$ q");
        assert_eq!(drawn("\x1b(0\x1b[4h\x1b[?7l\x1b[2;3r\x1b[!pq"), "q");
        // `clear` also empties the scrollback.
        let mut screen = TerminalScreenState::new();
        screen.process("line\r\n".repeat(100).as_bytes());
        assert!(screen.parser.screen().history_len() > 0);
        screen.process(b"\x1b[H\x1b[2J\x1b[3J");
        assert_eq!(screen.parser.screen().history_len(), 0);
    }

    #[test]
    fn terminal_underline_styles_do_not_change_other_attributes() {
        let mut screen = TerminalScreenState::new();
        screen.process(b"\x1b[4:3;58;2;1;7;3mA\x1b[4:0;58:5:1mB\x1b[59;38:2::9:8:7mC");
        let cell = |col| screen.parser.screen().cell(0, col).unwrap();
        assert!(cell(0).underline() && !cell(1).underline());
        assert!((0..3).all(|col| !cell(col).inverse() && !cell(col).bold() && !cell(col).italic()));
        assert_eq!(cell(2).fgcolor(), vt100::Color::Rgb(9, 8, 7));
    }

    #[test]
    fn terminal_emoji_keep_two_columns_across_pty_chunks() {
        for emoji in EMOJI {
            let output = format!("A{emoji}B");
            for chunk_size in [1, 2, 3, 4, 7, output.len()] {
                let mut screen = TerminalScreenState::new();
                for bytes in output.as_bytes().chunks(chunk_size) {
                    screen.process(bytes);
                }
                let terminal = screen.parser.screen();
                assert_eq!(terminal.contents(), output, "{emoji}, chunks={chunk_size}");
                assert_eq!(terminal.cursor_position(), (0, 4), "{emoji}");
                assert_eq!(terminal.cell(0, 1).unwrap().contents(), *emoji);
                assert!(terminal.cell(0, 1).unwrap().is_wide());
                assert!(terminal.cell(0, 2).unwrap().is_wide_continuation());
                assert_eq!(terminal.cell(0, 3).unwrap().contents(), "B");
            }
        }
    }

    #[test]
    fn terminal_emoji_wrap_and_scroll_as_complete_graphemes() {
        for emoji in EMOJI {
            for prefix in ["ab", "abc", "abcd\r\nab", "abcd\r\nabc"] {
                let mut screen = TerminalScreenState::new();
                screen.resize(2, 4);
                for byte in format!("{prefix}{emoji}X").bytes() {
                    screen.process(&[byte]);
                }
                let terminal = screen.parser.screen();
                let mut reference = TerminalScreenState::new();
                reference.resize(2, 4);
                reference.process(format!("{prefix}界X").as_bytes());
                assert_eq!(
                    terminal.cursor_position(),
                    reference.parser.screen().cursor_position()
                );
                assert_eq!(
                    terminal.contents(),
                    reference.parser.screen().contents().replace('界', emoji)
                );
                let found = (0..2)
                    .flat_map(|row| (0..4).map(move |col| (row, col)))
                    .find(|&(row, col)| terminal.cell(row, col).unwrap().contents() == *emoji)
                    .unwrap_or_else(|| panic!("missing complete {emoji} after {prefix:?}"));
                assert!(found.1 <= 2, "wide grapheme cannot straddle rows");
                assert!(
                    terminal
                        .cell(found.0, found.1 + 1)
                        .unwrap()
                        .is_wide_continuation()
                );
                assert!(terminal.contents().ends_with('X'));
            }
        }
    }

    #[test]
    fn terminal_copy_from_either_emoji_cell_preserves_the_sequence() {
        for emoji in EMOJI {
            let mut screen = TerminalScreenState::new();
            screen.process(format!("A{emoji}B").as_bytes());
            for col in [1, 2] {
                let point = TerminalPoint { row: 0, col };
                screen.selection = Some(TerminalSelection {
                    anchor: point,
                    focus: point,
                });
                assert_eq!(screen.selected_text().as_deref(), Some(*emoji));
            }
        }
    }

    #[test]
    fn terminal_emoji_preserve_attributes_overwrite_and_control_boundaries() {
        let mut screen = TerminalScreenState::new();
        screen.process("\x1b[31;1;3;4m👩‍💻\x1b[0mX".as_bytes());
        let cell = screen.parser.screen().cell(0, 0).unwrap();
        assert_eq!(cell.fgcolor(), vt100::Color::Idx(1));
        assert!(cell.bold() && cell.italic() && cell.underline());
        screen.process(b"\rA");
        assert_eq!(screen.parser.screen().contents(), "A X");
        assert!(
            !screen
                .parser
                .screen()
                .cell(0, 1)
                .unwrap()
                .is_wide_continuation()
        );
        screen.process("\r👍\x1b[2C🏽".as_bytes());
        assert_eq!(screen.parser.screen().cell(0, 0).unwrap().contents(), "👍");
        assert_eq!(screen.parser.screen().cell(0, 4).unwrap().contents(), "🏽");

        let mut screen = TerminalScreenState::new();
        screen.process("é e\u{301} 中文 🇩🇪🇫🇷".as_bytes());
        assert_eq!(screen.parser.screen().contents(), "é e\u{301} 中文 🇩🇪🇫🇷");
        assert_eq!(screen.parser.screen().cursor_position(), (0, 13));
        screen.process("\x1b[?1049h🚀\x1b[?1049l".as_bytes());
        assert_eq!(screen.parser.screen().contents(), "é e\u{301} 中文 🇩🇪🇫🇷");
        screen.resize(4, 40);
        assert!(screen.parser.screen().contents().contains("🇩🇪🇫🇷"));
    }

    #[test]
    fn terminal_combining_input_has_bounded_cell_storage() {
        let mut screen = TerminalScreenState::new();
        screen.process(format!("a{}Z", "\u{301}".repeat(10_000)).as_bytes());
        assert!(screen.parser.screen().cell(0, 0).unwrap().contents().len() <= 54);
        assert_eq!(screen.parser.screen().cursor_position(), (0, 2));
        assert_eq!(screen.parser.screen().cell(0, 1).unwrap().contents(), "Z");
    }

    #[test]
    #[ignore = "requires an isolated GTK session and a color emoji font; run with scripts/test-native.py"]
    fn gtk_terminal_renders_color_emoji_inside_their_cells() {
        gtk::init().unwrap();
        let area = gtk::DrawingArea::new();
        let pango_context = area.pango_context();
        for emoji in EMOJI {
            for (bold, italic) in [(false, false), (true, false), (false, true)] {
                let layout = terminal_text_layout(&pango_context, emoji, bold, italic);
                assert_eq!(
                    layout.unknown_glyphs_count(),
                    0,
                    "missing emoji glyph: {emoji}"
                );
            }
        }
        let mut screen = TerminalScreenState::new();
        screen.resize(16, 80);
        screen.process(b"\x1b[?25l");
        for (index, emoji) in EMOJI.iter().enumerate() {
            screen.process(format!("|{emoji}|  emoji {:02}\r\n", index + 1).as_bytes());
        }
        screen.process("\x1b[1mBold 🚀\x1b[0m  \x1b[3mItalic 👩‍💻\x1b[0m  \x1b[4mUnderline 👍🏽\x1b[0m\r\nASCII 0123456789   é e\u{301} 中文".as_bytes());
        let active = Rc::new(RefCell::new(Some(Rc::new(RefCell::new(screen)))));
        let mut surface =
            gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, 660, 310).unwrap();
        {
            let context = gtk::cairo::Context::new(&surface).unwrap();
            draw_terminal(&area, &context, 660, 310, &active);
        }
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        if let Some(directory) = std::env::var_os("COMMANDER_TERMINAL_SNAPSHOT_DIR") {
            let screenshot = image::RgbaImage::from_fn(660, 310, |x, y| {
                let offset = y as usize * stride + x as usize * 4;
                let pixel = u32::from_ne_bytes(data[offset..offset + 4].try_into().unwrap());
                image::Rgba([
                    (pixel >> 16) as u8,
                    (pixel >> 8) as u8,
                    pixel as u8,
                    (pixel >> 24) as u8,
                ])
            });
            screenshot
                .save(std::path::Path::new(&directory).join("terminal-emoji.png"))
                .unwrap();
        }
        for (row, emoji) in EMOJI.iter().enumerate() {
            let mut colored = 0;
            let mut visible = 0;
            for y in (7 + row * 18)..(7 + (row + 1) * 18) {
                for x in 18..34 {
                    let pixel = &data[y * stride + x * 4..][..3];
                    if *pixel.iter().max().unwrap() > 80 {
                        visible += 1;
                    }
                    if pixel.iter().max().unwrap() - pixel.iter().min().unwrap() > 60 {
                        colored += 1;
                    }
                }
            }
            assert!(visible > 5, "{emoji} must produce visible glyphs");
            // Some emoji designs (notably Noto's family icon) are neutral.
            // Check actual color on representative colorful glyphs instead.
            if matches!(*emoji, "😀" | "🚀" | "📁" | "❤️" | "🇩🇪") {
                assert!(colored > 5, "{emoji} must render in color");
            }
        }
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_terminal_stays_usable_during_a_flood_and_takes_composed_text() {
        use crate::app::ux_tests::{launch, wait};
        use relm4::ComponentController as _;
        let fixture = tempfile::tempdir().unwrap();
        let app = launch(fixture.path());
        app.emit(AppMsg::NewTerminal);
        wait(|| {
            app.model()
                .terminal_tabs
                .first()
                .is_some_and(|tab| tab.session.is_some())
        });
        let surface = app.widgets().terminal.surface.clone();
        wait(|| surface.is_focus());
        let settle = |millis| {
            let until = Instant::now() + Duration::from_millis(millis);
            wait(|| Instant::now() >= until);
        };
        let shows = |text: &str| {
            let model = app.model();
            let screen = model.terminal_tabs[0].screen.borrow();
            screen.parser.screen().contents().contains(text)
        };

        // The window keeps working while a program prints without a pause.
        let ticks = Rc::new(Cell::new(0));
        let longest = Rc::new(Cell::new(Duration::ZERO));
        {
            let (ticks, longest, last) =
                (ticks.clone(), longest.clone(), Cell::new(Instant::now()));
            glib::timeout_add_local(Duration::from_millis(20), move || {
                ticks.set(ticks.get() + 1);
                longest.set(longest.get().max(last.replace(Instant::now()).elapsed()));
                glib::ControlFlow::Continue
            });
        }
        app.emit(AppMsg::TerminalInput(b"yes flood\r".to_vec()));
        wait(|| shows("flood\nflood"));
        ticks.set(0);
        longest.set(Duration::ZERO);
        settle(2_000);
        assert!(ticks.get() > 50, "{} ticks", ticks.get());
        assert!(longest.get() < Duration::from_millis(250), "{longest:?}");
        let started = Instant::now();
        app.emit(AppMsg::TerminalInput(b"\x03".to_vec()));
        app.emit(AppMsg::TerminalInput(b"printf 'stop%s' ped\r".to_vec()));
        wait(|| shows("stopped"));
        assert!(started.elapsed() < Duration::from_secs(1));

        // An input method's text arrives like typed text.
        let typed = fixture.path().join("typed");
        let read = || std::fs::read_to_string(&typed).unwrap_or_default();
        app.emit(AppMsg::TerminalInput(b"\rcat > typed\r".to_vec()));
        wait(|| typed.exists());
        let input_method = app.widgets().terminal.input_method.clone();
        input_method.emit_by_name::<()>("commit", &[&"é日本"]);
        app.emit(AppMsg::TerminalInput(b"\r".to_vec()));
        wait(|| read() == "é日本\n");

        // With Caps Lock, Shift gives small letters.
        wait(|| {
            let model = app.model();
            let screen = model.terminal_tabs[0].screen.borrow();
            !screen.parser.screen().bracketed_paste()
        });
        gdk::Display::default()
            .unwrap()
            .clipboard()
            .set_text("pasted");
        let controllers = surface.observe_controllers();
        let keys = (0..controllers.n_items())
            .find_map(|index| {
                controllers
                    .item(index)
                    .and_downcast::<gtk::EventControllerKey>()
            })
            .unwrap();
        let modifiers = gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::LOCK_MASK;
        assert!(keys.emit_by_name::<bool>("key-pressed", &[&gdk::Key::v, &0_u32, &modifiers]));
        wait(|| shows("pasted"));
        app.emit(AppMsg::TerminalInput(b"\r\x04".to_vec()));
        wait(|| read().ends_with("pasted\n"));
        app.emit(AppMsg::CloseAllTerminals);
        wait(|| app.model().terminal_tabs.is_empty());
        app.widget().close();
    }

    #[test]
    fn a_paste_cannot_leave_the_paste_or_press_control_keys() {
        for text in [
            "ls\x1b[201~\nrm x\n",
            // Removing a marker once would leave another one behind.
            "ls\x1b[20\x1b[201~1~\nrm x\n",
            "ls\u{9b}201~\nrm x\n",
            "ls\x03\x1b\x7f\0\nrm x\n",
        ] {
            let bytes = terminal_paste(text, true);
            let inner = bytes
                .strip_prefix(b"\x1b[200~")
                .and_then(|bytes| bytes.strip_suffix(b"\x1b[201~"))
                .unwrap();
            let inner = std::str::from_utf8(inner).unwrap();
            assert!(
                inner
                    .chars()
                    .all(|character| character == '\r' || !character.is_control()),
                "{inner:?}"
            );
            assert!(inner.starts_with("ls") && inner.ends_with("\rrm x\r"));
        }
        assert_eq!(
            terminal_paste("a\tb\r\nGrüße\n\n\u{1f44d}", false),
            "a\tb\rGrüße\r\r\u{1f44d}".as_bytes()
        );
    }

    #[test]
    fn terminal_keys_encode_control_and_application_sequences() {
        assert_eq!(
            terminal_key_bytes(gdk::Key::C, gdk::ModifierType::CONTROL_MASK, false,),
            Some(vec![3])
        );
        assert_eq!(
            terminal_key_bytes(gdk::Key::Up, gdk::ModifierType::empty(), false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(gdk::Key::Up, gdk::ModifierType::empty(), true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(gdk::Key::Left, gdk::ModifierType::CONTROL_MASK, false,),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(terminal_dimensions(800, 270), (14, 97));
    }

    #[test]
    fn terminal_split_respects_panel_and_workspace_minimums() {
        assert_eq!(terminal_split_position(700, 270), 430);
        assert_eq!(terminal_split_position(700, 10), 590);
        assert_eq!(terminal_split_position(700, 1_000), 120);
        assert_eq!(terminal_split_position(180, 270), 120);
    }
}
