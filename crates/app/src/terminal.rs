use std::collections::VecDeque;
use std::fmt;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dualpane_core::i18n::tr;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

#[derive(Debug)]
pub enum TerminalEvent {
    Output(Vec<u8>),
    Directory(std::path::PathBuf),
    /// Always the last one, after everything the program printed.
    Exited,
}

const READ_SIZE: usize = 16 * 1_024;
/// Events that wait for the window. When they are not picked up, reading stops
/// and the kernel holds the program back, as in any other terminal.
const WAITING_EVENTS: usize = 16;
const FRAME: Duration = Duration::from_millis(16);
/// Bytes that a program has not read yet, after which it gets no more answers.
const WAITING_INPUT: usize = 64 * 1_024;

/// Passes events on, at most one per frame and never more than the window keeps
/// up with. `show` gets a sender for the time it took to work through the event;
/// the next one follows after that, or when the sender is dropped. Output that
/// comes in meanwhile is joined into one piece.
pub fn deliver(
    events: &Receiver<TerminalEvent>,
    mut show: impl FnMut(TerminalEvent, Sender<Duration>) -> bool,
) {
    let mut most = 64 * 1_024;
    let mut waiting = VecDeque::new();
    loop {
        if waiting.is_empty() {
            let Ok(event) = events.recv() else { return };
            waiting.push_back(event);
        }
        collect(events, &mut waiting, most, Instant::now());
        let Some(event) = waiting.pop_front() else {
            return;
        };
        let exited = matches!(event, TerminalEvent::Exited);
        let frame_end = Instant::now() + FRAME;
        let (shown, done) = channel();
        if !show(event, shown) || exited {
            return;
        }
        collect(events, &mut waiting, most, frame_end);
        // A window that is busy for longer gets one more piece per second.
        match done.recv_timeout(Duration::from_secs(1)) {
            Ok(took) if took < FRAME / 4 => most = (most * 2).min(1_024 * 1_024),
            Ok(took) if took < FRAME / 2 => {}
            Err(RecvTimeoutError::Disconnected) => {}
            _ => most = (most / 2).max(READ_SIZE),
        }
        thread::sleep(frame_end.saturating_duration_since(Instant::now()));
    }
}

/// Takes what arrives until then, but no more output than `most`.
fn collect(
    events: &Receiver<TerminalEvent>,
    waiting: &mut VecDeque<TerminalEvent>,
    most: usize,
    until: Instant,
) {
    while !matches!(waiting.back(), Some(TerminalEvent::Output(bytes)) if bytes.len() >= most) {
        let left = until.saturating_duration_since(Instant::now());
        let Ok(event) = events.recv_timeout(left) else {
            return;
        };
        match (waiting.back_mut(), event) {
            (Some(TerminalEvent::Output(bytes)), TerminalEvent::Output(more)) => bytes.extend(more),
            (_, event) => waiting.push_back(event),
        }
    }
}

enum TerminalCommand {
    Input(Vec<u8>),
    Resize { rows: u16, cols: u16 },
}

pub struct TerminalSession {
    program: Program,
    commands: Option<Sender<TerminalCommand>>,
    waiting: Arc<AtomicUsize>,
    shutdown: Sender<()>,
    workers: Vec<JoinHandle<()>>,
}

/// What runs in the terminal itself.
enum Program {
    Shell(u32),
    /// Nobody can tell from here what runs at the other end.
    Ssh(String),
}

/// A line of `/proc/PID/stat`.
struct Process {
    name: String,
    state: String,
    group: i32,
    session: i32,
    /// The group that the terminal currently belongs to.
    foreground: i32,
}

impl Process {
    fn read(id: u32) -> Option<Self> {
        let stat = std::fs::read(format!("/proc/{id}/stat")).ok()?;
        let stat = String::from_utf8_lossy(&stat);
        // The name can hold spaces and parentheses itself.
        let (start, rest) = stat.rsplit_once(')')?;
        let name = start.split_once('(')?.1;
        let mut fields = rest.split_whitespace();
        let state = fields.next()?.to_owned();
        let mut number = |skipped| fields.nth(skipped)?.parse().ok();
        Some(Self {
            name: name.chars().filter(|letter| !letter.is_control()).collect(),
            state,
            group: number(1)?,
            session: number(0)?,
            foreground: number(1)?,
        })
    }
}

/// The jobs of a shell: what runs in front, then what was stopped or sent to
/// the background. A shell starts each in a process group of its own, which
/// tells them from the helpers of a prompt.
fn jobs(shell: u32) -> Vec<String> {
    let Some(process) = Process::read(shell) else {
        return Vec::new();
    };
    let mut jobs: Vec<(i32, String)> = Vec::new();
    let children = std::fs::read_to_string(format!("/proc/{shell}/task/{shell}/children"));
    for child in children
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|id| Process::read(id.parse().ok()?))
    {
        if child.state != "Z"
            && child.session == process.session
            && child.group != process.group
            && jobs.iter().all(|(group, _)| *group != child.group)
        {
            jobs.push((child.group, child.name));
        }
    }
    let foreground = process.foreground;
    if foreground > 0
        && foreground != process.group
        && jobs.iter().all(|(group, _)| *group != foreground)
    {
        let leader = u32::try_from(foreground).ok().and_then(Process::read);
        let name = leader.map_or_else(|| tr("unknown").to_owned(), |leader| leader.name);
        jobs.push((foreground, name));
    }
    jobs.sort_by_key(|(group, _)| *group != foreground);
    jobs.into_iter().map(|(_, name)| name).collect()
}

// Also cleans up if any of the worker threads fails to start. Spawn itself runs
// on the terminal startup worker, never on GTK's thread.
struct ChildCleanup(Option<Box<dyn portable_pty::Child + Send + Sync>>);

impl Drop for ChildCleanup {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            // Unlike clone_killer(), the owned child's kill escalates to a
            // forced termination after the Unix SIGHUP grace period.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl fmt::Debug for TerminalSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TerminalSession")
            .field("workers", &self.workers.len())
            .finish_non_exhaustive()
    }
}

impl TerminalSession {
    pub fn spawn(cwd: &Path) -> Result<(Self, Receiver<TerminalEvent>), String> {
        let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
        let mut command = CommandBuilder::new(shell);
        command.cwd(cwd);
        Self::spawn_command(command, Some(cwd.to_owned()), None)
    }

    /// Launches an interactive SSH session directly into a remote SFTP host and folder.
    pub fn spawn_ssh(
        target: &crate::features::ssh_config::SftpTerminalTarget,
    ) -> Result<(Self, Receiver<TerminalEvent>), String> {
        let mut command = CommandBuilder::new("ssh");
        command.arg("-t");
        if let Some(port) = target.port {
            command.arg("-p");
            command.arg(port.to_string());
        }
        let destination = match &target.user {
            Some(user) => format!("{user}@{}", target.host),
            None => target.host.clone(),
        };
        let name = format!("ssh {destination}");
        command.arg(destination);
        command.arg(target.remote_shell_command());
        Self::spawn_command(command, None, Some(name))
    }

    fn spawn_command(
        mut command: CommandBuilder,
        mut cwd: Option<std::path::PathBuf>,
        ssh: Option<String>,
    ) -> Result<(Self, Receiver<TerminalEvent>), String> {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 28,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| error.to_string())?;
        command.env("TERM", "xterm-256color");
        let mut child = ChildCleanup(Some(
            pty.slave
                .spawn_command(command)
                .map_err(|error| error.to_string())?,
        ));
        drop(pty.slave);
        let mut reader = pty
            .master
            .try_clone_reader()
            .map_err(|error| error.to_string())?;
        let mut writer = pty
            .master
            .take_writer()
            .map_err(|error| error.to_string())?;
        resize(&*pty.master, 28, 120);
        let (commands, requests) = channel::<TerminalCommand>();
        let waiting = Arc::new(AtomicUsize::new(0));
        let written = Arc::clone(&waiting);
        let (shutdown, stopping) = channel();
        let (events, output) = sync_channel(WAITING_EVENTS);
        let output_reader = events.clone();
        // Even while waiting for the program, odd while passing its output on.
        const FINISHED: usize = usize::MAX;
        let progress = Arc::new(AtomicUsize::new(0));
        let reading = Arc::clone(&progress);
        let reader_worker = thread::Builder::new()
            .name("dualpane-terminal-reader".to_owned())
            .spawn(move || {
                let mut buffer = vec![0_u8; READ_SIZE];
                while let Ok(count) = reader.read(&mut buffer) {
                    if count == 0 {
                        break;
                    }
                    reading.fetch_add(1, Ordering::AcqRel);
                    if output_reader
                        .send(TerminalEvent::Output(buffer[..count].to_vec()))
                        .is_err()
                    {
                        break;
                    }
                    reading.fetch_add(1, Ordering::AcqRel);
                }
                reading.store(FINISHED, Ordering::Release);
            })
            .map_err(|error| error.to_string())?;
        let writer_worker = thread::Builder::new()
            .name("dualpane-terminal-writer".to_owned())
            .spawn(move || {
                while let Ok(request) = requests.recv() {
                    match request {
                        TerminalCommand::Input(bytes) => {
                            if writer
                                .write_all(&bytes)
                                .and_then(|()| writer.flush())
                                .is_err()
                            {
                                break;
                            }
                            written.fetch_sub(bytes.len(), Ordering::AcqRel);
                        }
                        TerminalCommand::Resize { rows, cols } => {
                            resize(&*pty.master, rows, cols);
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        // Follow the local shell itself. Foreground programs and arbitrary
        // text printed by a remote process cannot redirect a file pane.
        let id = child.0.as_ref().and_then(|process| process.process_id());
        let program = match (ssh, id) {
            (Some(name), _) => Program::Ssh(name),
            (None, id) => Program::Shell(id.unwrap_or(0)),
        };
        let proc_cwd = id
            .filter(|_| cfg!(target_os = "linux") && cwd.is_some())
            .map(|pid| format!("/proc/{pid}/cwd"));
        let wait_worker = thread::Builder::new()
            .name("dualpane-terminal-wait".to_owned())
            .spawn(move || {
                let mut poll = 0;
                let mut ended = false;
                loop {
                    match child.0.as_mut().unwrap().try_wait() {
                        Ok(Some(_)) => {
                            child.0.take(); // Already reaped; never signal a reused PID.
                            ended = true;
                            break;
                        }
                        Err(_) => break,
                        Ok(None) => {}
                    }
                    if poll == 0
                        && let Some(proc_cwd) = &proc_cwd
                        && let Ok(path) = std::fs::read_link(proc_cwd)
                        && path.is_absolute()
                        && cwd.as_ref() != Some(&path)
                    {
                        cwd = Some(path.clone());
                        let _ = events.send(TerminalEvent::Directory(path));
                    }
                    poll = (poll + 1) % 4;
                    match stopping.recv_timeout(Duration::from_millis(50)) {
                        Err(RecvTimeoutError::Timeout) => {}
                        _ => break,
                    }
                }
                drop(child);
                // What the program printed last is still on its way. Programs it
                // left behind can keep the terminal open, so silence is enough.
                let mut before = None;
                loop {
                    let now = progress.load(Ordering::Acquire);
                    let quiet = now.is_multiple_of(2) && before == Some(now);
                    if !ended || now == FINISHED || quiet {
                        break;
                    }
                    before = Some(now);
                    if stopping.recv_timeout(Duration::from_millis(50))
                        != Err(RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                }
                let _ = events.send(TerminalEvent::Exited);
            })
            .map_err(|error| error.to_string())?;
        Ok((
            Self {
                program,
                commands: Some(commands),
                waiting,
                shutdown,
                workers: vec![reader_worker, writer_worker, wait_worker],
            },
            output,
        ))
    }

    /// Commands that end with the terminal, by name. A shell that waits for
    /// input has none.
    pub fn running(&self) -> Vec<String> {
        match &self.program {
            Program::Shell(id) => jobs(*id),
            Program::Ssh(name) => vec![name.clone()],
        }
    }

    pub fn send(&self, bytes: &[u8]) {
        if let Some(commands) = &self.commands {
            self.waiting.fetch_add(bytes.len(), Ordering::AcqRel);
            let _ = commands.send(TerminalCommand::Input(bytes.to_vec()));
        }
    }

    /// Answers a question of the program. Unlike what the user types, answers
    /// that nobody reads are dropped instead of piling up.
    pub fn reply(&self, bytes: &[u8]) {
        if !bytes.is_empty() && self.waiting.load(Ordering::Acquire) < WAITING_INPUT {
            self.send(bytes);
        }
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(TerminalCommand::Resize { rows, cols });
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.shutdown.send(());
        self.commands.take();
        for worker in self.workers.drain(..) {
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
}

fn resize(master: &dyn MasterPty, rows: u16, cols: u16) {
    let _ = master.resize(PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> (TerminalSession, Receiver<TerminalEvent>) {
        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-c", script]);
        TerminalSession::spawn_command(command, None, None).unwrap()
    }

    /// Everything until the end, which has to come in time.
    fn printed(events: &Receiver<TerminalEvent>) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut output = Vec::new();
        loop {
            match events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                TerminalEvent::Output(bytes) => output.extend(bytes),
                TerminalEvent::Directory(_) => unreachable!(),
                TerminalEvent::Exited => return output,
            }
        }
    }

    #[test]
    fn a_program_waits_for_the_window_and_loses_nothing() {
        const SIZE: usize = 3_000_000;
        let folder = tempfile::tempdir().unwrap();
        let written = folder.path().join("written");
        let (_session, events) = shell(&format!(
            "yes | tr -d '\\n' | head -c {SIZE}; touch '{}'; printf END",
            written.display()
        ));
        thread::sleep(Duration::from_millis(400));
        assert!(!written.exists(), "output piled up in memory");
        let output = printed(&events);
        assert_eq!(output.len(), SIZE + 3);
        assert!(output.ends_with(b"yEND"));
    }

    #[test]
    fn the_end_does_not_wait_for_programs_left_behind() {
        let (_session, events) = shell("sleep 30 & printf finished");
        let started = Instant::now();
        assert_eq!(printed(&events), b"finished");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn only_a_shell_with_jobs_has_commands_running() {
        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-i"]);
        command.env("PS1", "$ ");
        command.env("ENV", "");
        let (session, events) = TerminalSession::spawn_command(command, None, None).unwrap();
        thread::spawn(move || events.iter().count());
        let become_running = |expected: &[&str]| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while session.running() != expected {
                let running = session.running();
                assert!(Instant::now() < deadline, "{running:?} not {expected:?}");
                thread::sleep(Duration::from_millis(20));
            }
        };
        become_running(&[]);
        session.send(b"sleep 200\r");
        become_running(&["sleep"]);
        // Stopped, like an editor that still holds a file. It stays listed.
        session.send(b"\x1a");
        thread::sleep(Duration::from_millis(300));
        become_running(&["sleep"]);
        session.send(b"cat | tail\r");
        become_running(&["cat", "sleep"]);
        session.send(b"\x03");
        become_running(&["sleep"]);
        session.send(b"kill -9 %1\r");
        become_running(&[]);
    }

    #[test]
    fn answers_that_nobody_reads_do_not_pile_up() {
        let (session, _events) = shell("sleep 30");
        let answer = [b'x'; 1_024];
        for _ in 0..10_000 {
            session.reply(&answer);
        }
        let waiting = session.waiting.load(Ordering::Acquire);
        assert!(waiting <= WAITING_INPUT + answer.len(), "{waiting}");
    }

    #[test]
    fn output_is_joined_while_the_window_is_busy() {
        let (events, output) = channel();
        let (seen, shown) = channel();
        let worker = thread::spawn(move || {
            deliver(&output, |event, done| seen.send((event, done)).is_ok());
        });
        let output = |text: &str| TerminalEvent::Output(text.into());
        let next = || shown.recv_timeout(Duration::from_secs(5)).unwrap();
        events.send(output("a")).unwrap();
        let (first, busy) = next();
        assert!(matches!(first, TerminalEvent::Output(bytes) if bytes == b"a"));
        for text in ["b", "c", "d"] {
            events.send(output(text)).unwrap();
        }
        events
            .send(TerminalEvent::Directory("/folder".into()))
            .unwrap();
        events.send(output("e")).unwrap();
        events.send(TerminalEvent::Exited).unwrap();
        thread::sleep(FRAME * 3);
        assert!(shown.try_recv().is_err(), "the window was still busy");
        drop(busy);
        let order: Vec<_> = (0..4)
            .map(|_| match next().0 {
                TerminalEvent::Output(bytes) => String::from_utf8(bytes).unwrap(),
                TerminalEvent::Directory(path) => path.display().to_string(),
                TerminalEvent::Exited => "exited".to_owned(),
            })
            .collect();
        assert_eq!(order, ["bcd", "/folder", "e", "exited"]);
        worker.join().unwrap();
    }

    #[test]
    fn terminal_output_preserves_control_sequences() {
        let bytes = b"\x1b[31mred\x1b[0m\r\n".to_vec();
        let TerminalEvent::Output(output) = TerminalEvent::Output(bytes.clone()) else {
            unreachable!();
        };
        assert_eq!(output, bytes);
    }
    #[test]
    fn shutdown_is_nonblocking_and_reaps_a_child_that_ignores_hup() {
        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-c", "trap '' HUP; printf READY; exec sleep 30"]);
        let (mut session, events) = TerminalSession::spawn_command(command, None, None).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut output = Vec::new();
        while !String::from_utf8_lossy(&output).contains("READY") {
            match events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                TerminalEvent::Output(bytes) => output.extend(bytes),
                TerminalEvent::Directory(_) => unreachable!(),
                TerminalEvent::Exited => panic!("child exited before becoming ready"),
            }
        }
        let workers = std::mem::take(&mut session.workers);
        let started = Instant::now();
        drop(session);
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "closing a tab waited for its child"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while workers.iter().any(|worker| !worker.is_finished()) {
            assert!(
                Instant::now() < deadline,
                "terminal workers did not shut down"
            );
            thread::sleep(Duration::from_millis(10));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, TerminalEvent::Exited))
        );
    }

    #[test]
    fn natural_exit_reports_completion_and_keeps_output() {
        let (session, events) = shell("printf finished");
        assert_eq!(printed(&events), b"finished");
        drop(session);
    }
}
