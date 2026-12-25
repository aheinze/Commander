//! Answers to the questions that programs ask the terminal about itself.
//!
//! Programs write them like any other output and read the answer as if it had
//! been typed. Without one they wait for a while, or take a wrong guess.

use super::*;

/// The rest is dropped. Nothing real asks this much at once.
const MOST: usize = 64 * 1_024;

#[derive(Default)]
pub(in crate::app) struct Replies {
    /// What the terminal is drawn on, and so what decides its colors.
    pub(super) surface: glib::WeakRef<gtk::DrawingArea>,
    answers: Vec<u8>,
}

impl Replies {
    pub(super) fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.answers)
    }

    fn answer(&mut self, text: &str) {
        if self.answers.len() + text.len() <= MOST {
            self.answers.extend_from_slice(text.as_bytes());
        }
    }

    fn answer_color(&mut self, name: &str, (red, green, blue): (f64, f64, f64), end: &str) {
        let part = |value: f64| (value.clamp(0.0, 1.0) * f64::from(u16::MAX)).round() as u16;
        self.answer(&format!(
            "\x1b]{name};rgb:{:04x}/{:04x}/{:04x}{end}",
            part(red),
            part(green),
            part(blue)
        ));
    }

    fn color(&self, color: (&str, (f64, f64, f64))) -> (f64, f64, f64) {
        self.surface
            .upgrade()
            .map_or(color.1, |surface| terminal_rgba(&surface, color))
    }
}

/// What an answer about a mode says: 1 for on, 2 for off, 0 for unknown.
fn mode_state(screen: &vt100::Screen, private: bool, mode: u16) -> u8 {
    match screen.mode_enabled(private, mode) {
        Some(true) => 1,
        Some(false) => 2,
        None => 0,
    }
}

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        let asked = params
            .first()
            .and_then(|param| param.first())
            .copied()
            .unwrap_or(0);
        let (rows, cols) = screen.size();
        let text = match (first, second, command, asked) {
            // What it is: a VT102, which moves lines and characters around.
            (None, None, 'c', 0) => "\x1b[?6c".to_owned(),
            (Some(b'>'), None, 'c', 0) => {
                let part = |text: &str| text.parse::<u32>().unwrap_or(0);
                let version = part(env!("CARGO_PKG_VERSION_MAJOR")) * 10_000
                    + part(env!("CARGO_PKG_VERSION_MINOR")) * 100
                    + part(env!("CARGO_PKG_VERSION_PATCH"));
                format!("\x1b[>0;{version};1c")
            }
            (Some(b'>'), None, 'q', 0) => {
                concat!("\x1bP>|Commander(", env!("CARGO_PKG_VERSION"), ")\x1b\\").to_owned()
            }
            (None, None, 'n', 5) => "\x1b[0n".to_owned(),
            (None | Some(b'?'), None, 'n', 6) => {
                let (row, col) = screen.reported_cursor_position();
                let private = if first.is_some() { "?" } else { "" };
                format!("\x1b[{private}{};{}R", row + 1, col + 1)
            }
            // Dark or light, by how bright the background looks.
            (Some(b'?'), None, 'n', 996) => {
                let (red, green, blue) = self.color(TERMINAL_BACKGROUND);
                let light = red * 0.299 + green * 0.587 + blue * 0.114 > 0.5;
                format!("\x1b[?997;{}n", if light { 2 } else { 1 })
            }
            (Some(b'$'), None, 'p', mode) => {
                format!("\x1b[{mode};{}$y", mode_state(screen, false, mode))
            }
            (Some(b'?'), Some(b'$'), 'p', mode) => {
                format!("\x1b[?{mode};{}$y", mode_state(screen, true, mode))
            }
            (None, None, 't', 14) => format!(
                "\x1b[4;{};{}t",
                f64::from(rows) * terminal_metrics().cell_height,
                f64::from(cols) * terminal_metrics().cell_width
            ),
            (None, None, 't', 16) => {
                let metrics = terminal_metrics();
                format!("\x1b[6;{};{}t", metrics.cell_height, metrics.cell_width)
            }
            (None, None, 't', 18) => format!("\x1b[8;{rows};{cols}t"),
            _ => return,
        };
        self.answer(&text);
    }

    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]], bel_terminated: bool) {
        let end = if bel_terminated { "\x07" } else { "\x1b\\" };
        let number = |text: &[u8]| std::str::from_utf8(text).ok()?.parse::<u8>().ok();
        match params {
            [b"4", colors @ ..] => {
                for [index, value] in colors.as_chunks().0 {
                    if value == b"?"
                        && let Some(index) = number(index)
                    {
                        let shown = terminal_ansi_color(
                            vt100::Color::Idx(index),
                            Default::default(),
                            false,
                        );
                        self.answer_color(&format!("4;{index}"), shown, end);
                    }
                }
            }
            // Further parameters stand for the numbers that follow.
            [first @ (b"10" | b"11" | b"12"), ..] => {
                let colors = [
                    ("10", TERMINAL_FOREGROUND),
                    ("11", TERMINAL_BACKGROUND),
                    ("12", TERMINAL_ACCENT),
                ];
                let asked = colors
                    .iter()
                    .skip_while(|(name, _)| name.as_bytes() != *first);
                for ((name, color), value) in asked.zip(&params[1..]) {
                    if *value == b"?" {
                        self.answer_color(name, self.color(*color), end);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the terminal types for this output.
    fn answers(output: &str) -> String {
        let mut screen = TerminalScreenState::new();
        String::from_utf8(screen.process(output.as_bytes())).unwrap()
    }

    #[test]
    fn programs_learn_about_the_terminal_and_its_cursor() {
        assert_eq!(answers("just text \x1b[31min red\x1b[m\r\n"), "");
        assert_eq!(answers("\x1b[c"), "\x1b[?6c");
        assert_eq!(answers("\x1b[0c"), "\x1b[?6c");
        assert!(answers("\x1b[>c").starts_with("\x1b[>0;"));
        assert_eq!(
            answers("\x1b[>q"),
            format!("\x1bP>|Commander({})\x1b\\", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(answers("\x1b[5n"), "\x1b[0n");
        assert_eq!(answers("one\r\ntwo\x1b[6n"), "\x1b[2;4R");
        assert_eq!(answers("one\r\ntwo\x1b[?6n"), "\x1b[?2;4R");
        // A full row leaves the cursor on its last column until more follows.
        assert_eq!(
            answers(&format!("{}\x1b[6n", "x".repeat(120))),
            "\x1b[1;120R"
        );
        // In origin mode rows count from the top of the scroll region.
        assert_eq!(answers("\x1b[5;10r\x1b[?6h\x1b[2;3H\x1b[6n"), "\x1b[2;3R");
        assert_eq!(answers("\x1b[18t"), "\x1b[8;28;120t");
        assert_eq!(answers("\x1b[14t\x1b[16t"), "\x1b[4;504;960t\x1b[6;18;8t");
        // A question that arrives in pieces gets one answer.
        let mut screen = TerminalScreenState::new();
        assert!(screen.process(b"\x1b[").is_empty());
        assert_eq!(screen.process(b"6n"), b"\x1b[1;1R");
        assert!(screen.process(b"done").is_empty());
    }

    #[test]
    fn programs_learn_which_modes_and_colors_are_in_use() {
        assert_eq!(answers("\x1b[?2004$p"), "\x1b[?2004;2$y");
        assert_eq!(answers("\x1b[?2004h\x1b[?2004$p"), "\x1b[?2004;1$y");
        assert_eq!(answers("\x1b[?7$p\x1b[?25$p"), "\x1b[?7;1$y\x1b[?25;1$y");
        assert_eq!(answers("\x1b[?1049h\x1b[?1049$p"), "\x1b[?1049;1$y");
        assert_eq!(answers("\x1b[4h\x1b[4$p"), "\x1b[4;1$y");
        assert_eq!(answers("\x1b[?2026$p"), "\x1b[?2026;0$y");
        // Without a window there is only the dark fallback.
        assert_eq!(answers("\x1b[?996n"), "\x1b[?997;1n");
        assert_eq!(
            answers("\x1b]11;?\x1b\\"),
            "\x1b]11;rgb:1333/1604/14fe\x1b\\"
        );
        // It ends like the question.
        assert_eq!(answers("\x1b]4;1;?\x07"), "\x1b]4;1;rgb:cccc/6666/6666\x07");
        assert_eq!(answers("\x1b]10;?;?\x07").matches("rgb:").count(), 2);
        // Setting a color, and nonsense, is no question.
        assert_eq!(
            answers("\x1b]11;#ffffff\x07\x1b]4;999;?\x07\x1b]4;1\x07"),
            ""
        );
    }

    #[test]
    fn a_flood_of_questions_gets_a_bounded_answer() {
        assert!(answers(&"\x1b[c".repeat(100_000)).len() <= MOST);
        // Nothing a program sends is typed back, only what is known here.
        assert_eq!(answers("\x1b]2;rm -rf\x07\x1b[21t\x1b]52;c;?\x07"), "");
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_programs_in_a_terminal_read_the_answers() {
        use crate::app::ux_tests::{launch, wait};
        use relm4::ComponentController as _;
        let fixture = tempfile::tempdir().unwrap();
        let app = launch(fixture.path());
        app.emit(AppMsg::NewTerminal);
        wait(|| {
            let model = app.model();
            let tab = model.terminal_tabs.first();
            tab.is_some_and(|tab| tab.session.is_some())
        });
        let background = |file: &str| {
            app.emit(AppMsg::TerminalInput(
                format!(
                    "stty raw -echo; printf '\\033]11;?\\007'; head -c 24 > {file}; stty sane\r"
                )
                .into_bytes(),
            ));
            let read = || std::fs::read_to_string(fixture.path().join(file)).unwrap_or_default();
            wait(|| read().len() == 24);
            let surface = &app.widgets().terminal.surface;
            let mut shown = Replies::default();
            shown.answer_color("11", terminal_rgba(surface, TERMINAL_BACKGROUND), "\x07");
            assert_eq!(read().as_bytes(), shown.take());
            read()
        };
        apply_appearance(AppearanceMode::Dark);
        let dark = background("dark");
        apply_appearance(AppearanceMode::Light);
        assert_ne!(background("light"), dark);
        wait(|| app.model().running_commands(None).is_empty());
        app.emit(AppMsg::CloseAllTerminals);
        wait(|| app.model().terminal_tabs.is_empty());
        app.widget().close();
    }
}
