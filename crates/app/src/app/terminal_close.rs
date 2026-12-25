//! Closing terminals, and the question before that ends a running command.

use super::*;

/// Names in one sentence. Further ones only add to its length.
const NAMES: usize = 5;

pub(super) fn command_names(commands: &[String]) -> String {
    let mut names = commands[..commands.len().min(NAMES)].join(", ");
    if commands.len() > NAMES {
        names.push_str(", …");
    }
    names
}

/// What the question says about the commands that are about to end.
pub(super) fn stopping_commands(commands: &[String]) -> String {
    tr_n!(
        count = commands.len(),
        "This command will be stopped: {names}",
        "These commands will be stopped: {names}",
        names = command_names(commands)
    )
}

impl AppModel {
    /// Commands that end when this terminal closes, or all of them for `None`.
    pub(super) fn running_commands(&self, terminal: Option<u64>) -> Vec<String> {
        self.terminal_tabs
            .iter()
            .filter(|tab| terminal.is_none_or(|id| tab.id == id))
            .filter_map(|tab| tab.session.as_ref())
            .flat_map(TerminalSession::running)
            .collect()
    }

    /// Closes this terminal, or all of them for `None`, but asks first when that
    /// would stop a command.
    pub(super) fn request_close_terminals(
        &mut self,
        terminal: Option<u64>,
        sender: &ComponentSender<Self>,
    ) {
        let running = self.running_commands(terminal);
        if running.is_empty() {
            self.close_terminals(terminal, sender);
            return;
        }
        let (heading, close) = if terminal.is_some() {
            (
                tr("Close terminal while a command is running?"),
                tr("Close terminal"),
            )
        } else {
            (
                tr("Close all terminals while commands are running?"),
                tr("Close all terminals"),
            )
        };
        let dialog = AlertSheet::new(Some(heading), Some(&stopping_commands(&running)));
        dialog.add_response("keep", tr("Keep open"));
        dialog.add_response("close", close);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("keep");
        dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
        let input = sender.input_sender().clone();
        dialog.connect_response(Some("close"), move |_, _| {
            let _ = input.send(AppMsg::EndTerminals(terminal));
        });
        dialog.present(self.shutdown.window().as_ref());
    }

    pub(super) fn close_terminals(
        &mut self,
        terminal: Option<u64>,
        sender: &ComponentSender<Self>,
    ) {
        match terminal {
            Some(id) => {
                let active = self.active_terminal == Some(id);
                self.close_terminal(id);
                if active {
                    self.follow_terminal_folder(sender);
                }
            }
            None => self.close_all_terminals(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ux_tests::{button, launch, wait};
    use relm4::ComponentController;

    #[test]
    fn long_lists_of_commands_stay_short() {
        let commands = |count| vec!["make".to_owned(); count];
        assert_eq!(command_names(&commands(2)), "make, make");
        assert_eq!(
            command_names(&commands(9)),
            "make, make, make, make, make, …"
        );
        assert_eq!(
            stopping_commands(&commands(1)),
            "This command will be stopped: make"
        );
    }

    #[test]
    #[ignore = "requires an isolated GTK session; run in the native suite"]
    fn gtk_closing_asks_before_it_stops_a_command() {
        let fixture = tempfile::tempdir().unwrap();
        let app = launch(fixture.path());
        let open = |count| {
            app.emit(AppMsg::NewTerminal);
            wait(|| {
                let model = app.model();
                model.terminal_tabs.len() == count
                    && model.terminal_tabs.iter().all(|tab| tab.session.is_some())
            });
            app.model().active_terminal.unwrap()
        };
        let start = |command: &str| {
            app.emit(AppMsg::TerminalInput(format!("{command}\r").into_bytes()));
        };
        let dialog = || app.widget().visible_dialog();
        let answer = |label: &str| {
            wait(|| dialog().is_some());
            button(&dialog().unwrap(), label).unwrap().emit_clicked();
            wait(|| dialog().is_none());
        };

        // A shell that waits for input just closes.
        let idle = open(1);
        wait(|| app.model().running_commands(None).is_empty());
        app.emit(AppMsg::CloseTerminal(idle));
        wait(|| app.model().terminal_tabs.is_empty());
        assert!(dialog().is_none());

        // A command keeps its terminal until the user decides.
        let busy = open(1);
        start("sleep 300");
        wait(|| app.model().running_commands(Some(busy)) == ["sleep"]);
        app.emit(AppMsg::CloseTerminal(busy));
        wait(|| dialog().is_some());
        assert_eq!(
            dialog().unwrap().default_widget(),
            Some(button(&dialog().unwrap(), "Keep open").unwrap().upcast())
        );
        answer("Keep open");
        assert_eq!(app.model().running_commands(Some(busy)), ["sleep"]);

        // Another terminal is free to close meanwhile.
        let other = open(2);
        wait(|| app.model().running_commands(Some(other)).is_empty());
        app.emit(AppMsg::CloseTerminal(other));
        wait(|| app.model().terminal_tabs.len() == 1);
        assert!(dialog().is_none());
        app.emit(AppMsg::CloseAllTerminals);
        answer("Keep open");
        assert_eq!(app.model().terminal_tabs.len(), 1);

        // So does closing the window, and restarting for an update.
        for message in [AppMsg::RequestClose, AppMsg::Restart] {
            app.emit(message);
            answer("Keep working");
            wait(|| !app.model().shutdown.confirming);
            assert!(app.model().shutdown.started.is_none());
            assert_eq!(app.model().running_commands(Some(busy)), ["sleep"]);
        }

        app.emit(AppMsg::CloseTerminal(busy));
        answer("Close terminal");
        wait(|| app.model().terminal_tabs.is_empty());

        let last = open(1);
        start("sleep 300");
        wait(|| !app.model().running_commands(Some(last)).is_empty());
        app.emit(AppMsg::RequestClose);
        answer("Stop and quit");
        wait(|| !app.widget().is_visible());
    }
}
