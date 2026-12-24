//! Git calls for folders nobody has vouched for.
//!
//! A downloaded or unpacked folder can bring its own Git configuration, and many
//! settings name programs to run. Commander only reads, so none of them may start.

use super::*;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::process::{ChildStdout, ExitStatus};

/// `git rev-parse --local-env-vars`: the folder decides which repository is
/// meant, even if Commander was launched by Git.
const REPOSITORY_VARIABLES: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

pub(in crate::app) struct ReadOnlyGit<'a> {
    directory: &'a Path,
    cancel: &'a CancelToken,
    timeout: Duration,
    settings: Vec<(OsString, OsString)>,
}

impl<'a> ReadOnlyGit<'a> {
    /// `timeout` applies to each call.
    pub(in crate::app) fn open(
        directory: &'a Path,
        cancel: &'a CancelToken,
        timeout: Duration,
    ) -> Option<Self> {
        let mut git = Self {
            directory,
            cancel,
            timeout,
            settings: [
                ("core.fsmonitor", "false"),
                ("core.hooksPath", "/dev/null"),
                ("log.showSignature", "false"),
            ]
            .map(|(key, value)| (key.into(), value.into()))
            .to_vec(),
        };
        let command = git.command([
            "config",
            "--show-scope",
            "-z",
            "--get-regexp",
            r"^(filter|hook)\.",
        ]);
        let (status, listing) = run(command, cancel, timeout, |mut output| {
            let mut listing = Vec::new();
            output.read_to_end(&mut listing).map(|_| listing)
        })?;
        // Git answers 1 when there is no such setting.
        if !matches!(status.code(), Some(0 | 1)) {
            return None;
        }
        git.settings
            .extend(without_repository_programs(&listing.ok()?));
        Some(git)
    }

    pub(super) fn command<S: AsRef<OsStr>>(
        &self,
        arguments: impl IntoIterator<Item = S>,
    ) -> Command {
        let mut command = Command::new("git");
        for variable in REPOSITORY_VARIABLES {
            command.env_remove(variable);
        }
        // Unlike `-c`, these variables can hold any driver name, even with a “=”.
        command.env("GIT_CONFIG_COUNT", self.settings.len().to_string());
        for (index, (key, value)) in self.settings.iter().enumerate() {
            command
                .env(format!("GIT_CONFIG_KEY_{index}"), key)
                .env(format!("GIT_CONFIG_VALUE_{index}"), value);
        }
        // A partial clone would fetch missing objects through any remote helper.
        // An empty list of protocols also overrides `protocol.<name>.allow`.
        command
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "");
        command
            .args(["--no-pager", "--no-optional-locks", "-C"])
            .arg(self.directory)
            .args(arguments);
        command
    }

    /// What a successful call printed.
    pub(in crate::app) fn text<S: AsRef<OsStr>>(
        &self,
        arguments: impl IntoIterator<Item = S>,
    ) -> Option<String> {
        let (status, output) = run(
            self.command(arguments),
            self.cancel,
            self.timeout,
            |mut output| {
                let mut bytes = Vec::new();
                output.read_to_end(&mut bytes).map(|_| bytes)
            },
        )?;
        let output = output.ok()?;
        status
            .success()
            .then(|| String::from_utf8_lossy(&output).into_owned())
    }
}

/// Settings that switch off every filter and hook the repository defines.
/// Filters from the user's own configuration, such as Git LFS, keep working.
pub(super) fn without_repository_programs(listing: &[u8]) -> Vec<(OsString, OsString)> {
    let mut own = BTreeMap::new();
    let mut drivers = BTreeSet::new();
    let mut fields = listing.split(|byte| *byte == 0);
    while let (Some(scope), Some(setting)) = (fields.next(), fields.next()) {
        let mut parts = setting.splitn(2, |byte| *byte == b'\n');
        let key = parts.next().unwrap_or_default();
        let value = parts.next().unwrap_or(b"true");
        if matches!(scope, b"system" | b"global") {
            own.insert(key, value);
        } else if let Some(end) = key.iter().rposition(|byte| *byte == b'.') {
            drivers.insert(&key[..end]);
        }
    }
    let mut settings = Vec::new();
    for driver in drivers {
        let defaults: &[(&str, &str)] = if driver.starts_with(b"hook") {
            &[(".enabled", "false")]
        } else {
            &[
                (".clean", ""),
                (".smudge", ""),
                (".process", ""),
                (".required", "false"),
            ]
        };
        for (variable, default) in defaults {
            let key = [driver, variable.as_bytes()].concat();
            let value = own.get(key.as_slice()).copied();
            settings.push((
                OsString::from_vec(key),
                OsStr::from_bytes(value.unwrap_or(default.as_bytes())).to_owned(),
            ));
        }
    }
    settings
}

/// Runs a command without input or messages, and stops it when it takes too long.
pub(super) fn run<T: Send + 'static>(
    mut command: Command,
    cancel: &CancelToken,
    timeout: Duration,
    read: impl FnOnce(ChildStdout) -> T + Send + 'static,
) -> Option<(ExitStatus, T)> {
    if cancel.is_cancelled() {
        return None;
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    // Reading on its own thread never blocks Git on a full output pipe.
    let reader = match thread::Builder::new()
        .name("commander-git-output".to_owned())
        .spawn(move || read(stdout))
    {
        Ok(reader) => reader,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };
    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancel.is_cancelled() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let output = reader.join().ok()?;
    Some((status?, output))
}
