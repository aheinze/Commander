//! The text size chosen in Settings, and the measurements that follow it.

use super::*;
use regex::{Captures, Regex};

#[cfg(test)]
mod tests;

/// The choices in Settings, in percent of the designed size.
pub(super) const TEXT_SIZES: [u16; 8] = [80, 90, 100, 110, 125, 150, 175, 200];

/// The narrowest a grid card's content may be, as in `style.css`.
const CARD_WIDTH: i32 = 116;

thread_local! {
    static SCALE: Cell<f64> = const { Cell::new(1.0) };
    static BREAKPOINTS: RefCell<Vec<(glib::WeakRef<adw::Breakpoint>, i32)>> =
        const { RefCell::new(Vec::new()) };
}

/// How much larger than designed text is drawn.
pub(super) fn scale() -> f64 {
    SCALE.get()
}

/// A length that has to hold the same text at every size.
pub(super) fn scaled(length: i32) -> i32 {
    (f64::from(length) * scale()).round() as i32
}

/// The closest size Commander offers. A settings file can hold any number.
pub(super) fn supported(percent: u16) -> u16 {
    TEXT_SIZES
        .into_iter()
        .min_by_key(|size| size.abs_diff(percent))
        .unwrap_or(100)
}

/// The size a command leads to. At either end it stays the same.
pub(super) fn after(command: CommandId, percent: u16) -> u16 {
    match command {
        CommandId::IncreaseTextSize => TEXT_SIZES.into_iter().find(|size| *size > percent),
        CommandId::DecreaseTextSize => TEXT_SIZES.into_iter().rfind(|size| *size < percent),
        _ => Some(100),
    }
    .unwrap_or(percent)
}

pub(super) fn is_command(command: CommandId) -> bool {
    matches!(
        command,
        CommandId::IncreaseTextSize | CommandId::DecreaseTextSize | CommandId::ResetTextSize
    )
}

/// Draws all text at this size. Returns how much it grew, or nothing if it already was.
pub(super) fn apply(percent: u16) -> Option<f64> {
    let new = f64::from(supported(percent)) / 100.0;
    let old = SCALE.replace(new);
    if old == new {
        return None;
    }
    theme::reload_stylesheet();
    BREAKPOINTS.with_borrow_mut(|breakpoints| {
        breakpoints.retain(|(breakpoint, width)| {
            breakpoint.upgrade().is_some_and(|breakpoint| {
                breakpoint.set_condition(Some(&narrower_than(*width)));
                true
            })
        });
    });
    Some(new / old)
}

/// A breakpoint for the width at which text no longer fits. It follows the text size.
pub(super) fn breakpoint(width: i32) -> adw::Breakpoint {
    let breakpoint = adw::Breakpoint::new(narrower_than(width));
    BREAKPOINTS.with_borrow_mut(|breakpoints| breakpoints.push((breakpoint.downgrade(), width)));
    breakpoint
}

fn narrower_than(width: i32) -> adw::BreakpointCondition {
    adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        f64::from(scaled(width)),
        adw::LengthUnit::Px,
    )
}

/// The width a grid card needs, with its padding and margins.
pub(super) fn card_extent() -> i32 {
    scaled(CARD_WIDTH) + 36
}

pub(super) fn default_miller_width() -> i32 {
    scaled(280)
}

pub(super) fn clamp_miller_width(width: i32) -> i32 {
    width.clamp(scaled(220), scaled(600))
}

/// Every font size in the stylesheet is in pixels, so this reaches all text.
pub(super) fn scale_stylesheet(css: &str) -> std::borrow::Cow<'_, str> {
    let scale = scale();
    if scale == 1.0 {
        return css.into();
    }
    let size = Regex::new(r"\b(font-size|line-height):\s*([0-9.]+)px").unwrap();
    let mut css = size
        .replace_all(css, |capture: &Captures<'_>| {
            let length = capture[2].parse::<f64>().unwrap() * scale;
            format!("{}: {length:.2}px", &capture[1])
        })
        .into_owned();
    css.push_str(&format!(
        "\n.file-card {{ min-width: {}px; }}\n",
        scaled(CARD_WIDTH)
    ));
    css.into()
}

impl AppModel {
    /// Applies the size and lets widths that hold text grow or shrink with it.
    pub(super) fn set_text_size(&mut self, percent: u16) {
        self.text_size = supported(percent);
        let Some(growth) = apply(percent) else {
            return;
        };
        let resized = |width: i32| (f64::from(width) * growth).round() as i32;
        for width in self.list_columns.widths.values_mut() {
            *width = resized(*width);
        }
        for pane in &mut self.panes {
            for column in &mut pane.miller_columns {
                column.width = clamp_miller_width(resized(column.width));
            }
            for folder in pane.folder_views.values_mut() {
                folder.column_width = resized(folder.column_width);
            }
            pane.miller_revision = pane.miller_revision.wrapping_add(1);
        }
        self.refresh_grid_column_estimates();
    }
}
