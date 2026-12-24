//! Navigation and file drops for local terminal tabs.
use super::*;

fn quoted_paths(paths: &[VPath]) -> Option<String> {
    let names = paths
        .iter()
        .map(|path| {
            let name = path.as_path().to_str()?;
            // Never inject a newline, editing key or terminal escape sequence.
            (path.as_path().is_absolute() && !name.chars().any(char::is_control)).then_some(name)
        })
        .collect::<Option<Vec<_>>>()?;
    if names.is_empty() {
        return None;
    }
    shlex::try_join(names).ok()
}

fn path_under_cursor(screen: &vt100::Screen, point: TerminalPoint) -> Option<String> {
    let (rows, cols) = screen.size();
    let mut first = point.row;
    while first > 0 && screen.row_wrapped(first - 1) {
        first -= 1;
    }
    let mut text = String::new();
    let mut index = None;
    for row in first..rows {
        for col in 0..cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            if row == point.row && (col == point.col || (cell.is_wide() && col + 1 == point.col)) {
                index = Some(text.len());
            }
            if cell.contents().is_empty() {
                text.push(' ');
            } else {
                text.push_str(cell.contents());
            }
        }
        if !screen.row_wrapped(row) {
            break;
        }
    }
    let index = index?;
    // Accept quoted and backslash-escaped spaces. Never interpret the text
    // as shell commands or expand substitutions from terminal output.
    static TOKEN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let tokens =
        TOKEN.get_or_init(|| regex::Regex::new(r#""[^"]+"|'[^']+'|(?:\\ |[^\s"'<>|])+"#).unwrap());
    let token = tokens
        .find_iter(&text)
        .find(|m| m.range().contains(&index))?
        .as_str();
    if token.starts_with(['"', '\'']) {
        return Some(token[1..token.len() - 1].to_owned());
    }
    let mut path = token
        .trim_matches(['(', ')', '[', ']', ',', ';'])
        .trim_end_matches(':');
    for _ in 0..2 {
        if let Some((name, suffix)) = path.rsplit_once(':')
            && !suffix.is_empty()
            && suffix.bytes().all(|c| c.is_ascii_digit())
        {
            path = name;
        }
    }
    (!path.is_empty() && !path.contains("://")).then(|| path.replace("\\ ", " "))
}

pub(super) fn install(
    surface: &gtk::DrawingArea,
    screen: &ActiveTerminalScreen,
    id: &Rc<Cell<Option<u64>>>,
    input: &relm4::Sender<AppMsg>,
) {
    surface.set_tooltip_text(Some(tr(
        "Ctrl+click a path to reveal it · Drop files to insert paths",
    )));
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    {
        let id = Rc::clone(id);
        let input = input.clone();
        drop.connect_drop(move |target, value, _, _| {
            let (Some(id), Some(paths)) = (id.get(), pane_view::paths_from_file_list(value)) else {
                return false;
            };
            if let Some(widget) = target.widget() {
                widget.grab_focus();
            }
            input.send(AppMsg::TerminalDrop(id, paths)).is_ok()
        });
    }
    surface.add_controller(drop);
    let click = gtk::GestureClick::new();
    click.set_button(1);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let screen = Rc::clone(screen);
    let id = Rc::clone(id);
    let input = input.clone();
    click.connect_pressed(move |gesture, _, x, y| {
        if !gesture
            .current_event_state()
            .contains(gdk::ModifierType::CONTROL_MASK)
        {
            return;
        }
        if let (Some(id), Some(screen)) = (id.get(), screen.borrow().as_ref()) {
            let screen = screen.borrow();
            if let Some(text) =
                path_under_cursor(screen.parser.screen(), terminal_point_at(&screen, x, y))
            {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let _ = input.send(AppMsg::TerminalPath(id, text));
            }
        }
    });
    surface.add_controller(click);
}

impl AppModel {
    pub(in crate::app) fn set_follow_shell(
        &mut self,
        follow: bool,
        sender: &ComponentSender<Self>,
    ) {
        if let Some(tab) = self
            .terminal_tabs
            .iter_mut()
            .find(|t| Some(t.id) == self.active_terminal)
            && tab.local_cwd.is_some()
        {
            tab.follow_shell = follow;
            self.terminal_revision = self.terminal_revision.wrapping_add(1);
            if follow {
                self.follow_terminal_folder(sender);
            }
        }
    }

    pub(in crate::app) fn insert_terminal_folder(&mut self) {
        let folder = self.pane(self.active_pane).current_directory().clone();
        if let Some(id) = self.active_terminal {
            self.insert_terminal_paths(id, &[folder], true);
        }
    }

    pub(in crate::app) fn insert_terminal_paths(&mut self, id: u64, paths: &[VPath], cd: bool) {
        if !self.terminal_visible || self.active_terminal != Some(id) {
            return;
        }
        if !self
            .terminal_tabs
            .iter()
            .any(|t| t.id == id && t.local_cwd.is_some() && t.session.is_some())
        {
            notifications::info(tr("Insert paths in a running local terminal"));
            return;
        }
        let Some(mut text) = quoted_paths(paths) else {
            notifications::error(tr("These paths cannot be inserted safely in a shell"));
            return;
        };
        if cd {
            text.insert_str(0, "cd ");
        }
        self.on_terminal_input(text.into_bytes());
    }

    pub(in crate::app) fn resolve_terminal_path(
        &mut self,
        id: u64,
        text: &str,
        sender: &ComponentSender<Self>,
    ) {
        if self.active_terminal != Some(id) {
            return;
        }
        let Some(cwd) = self
            .terminal_tabs
            .iter()
            .find(|tab| tab.id == id)
            .and_then(|tab| tab.local_cwd.as_ref())
        else {
            notifications::info(tr("Path navigation is available in local terminals"));
            return;
        };
        let path = if text == "~" {
            home_path().as_path().to_owned()
        } else if let Some(relative) = text.strip_prefix("~/") {
            home_path().as_path().join(relative)
        } else {
            cwd.as_path().join(text)
        };
        let pane = self.active_pane;
        let input = sender.input_sender().clone();
        let vfs = Arc::clone(&self.vfs);
        match thread::Builder::new()
            .name("dualpane-terminal-path".into())
            .spawn(move || {
                // Resolve parent components while retaining the final symlink's name.
                let path = match (path.parent(), path.file_name()) {
                    (Some(parent), Some(name)) => parent.canonicalize().map(|p| p.join(name)),
                    _ => path.canonicalize(),
                };
                let result = path.map_err(|e| e.to_string()).and_then(|p| {
                    let path = VPath::from(p);
                    vfs.stat(&path, false)
                        .map(|meta| (path, meta.kind))
                        .map_err(|e| e.to_string())
                });
                let _ = input.send(AppMsg::TerminalPathReady(id, pane, result));
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => notifications::error(&error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_tokens_handle_wrapping_wide_cells_spaces_and_locations() {
        let mut screen = vt100::Parser::new(6, 14, 8);
        screen.process("→ 'a 文件.txt'\r\nsrc/app/file.rs:9:15:\r\none\\ two.rs".as_bytes());
        let at = |row, col| path_under_cursor(screen.screen(), TerminalPoint { row, col });
        assert_eq!(at(0, 6).as_deref(), Some("a 文件.txt"));
        assert_eq!(at(2, 1).as_deref(), Some("src/app/file.rs"));
        assert_eq!(at(3, 5).as_deref(), Some("one two.rs"));
    }

    #[test]
    fn inserted_paths_are_individual_shell_words_without_control_characters() {
        let names = ["/a b", "/x'$(false);", "/a&b"];
        let text = quoted_paths(&names.map(VPath::from)).unwrap();
        assert_eq!(shlex::split(&text).unwrap(), names);
        for bad in ["/line\nbreak", "/a\u{1b}b", "/a\rb", "relative"] {
            assert!(quoted_paths(&[VPath::from(bad)]).is_none());
        }
    }
}
