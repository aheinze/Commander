use std::ffi::OsString;
use std::path::{Component, PathBuf};

use dualpane_core::VPath;
use thiserror::Error;

/// Startup options intentionally parsed without a heavy command-line dependency.
#[derive(Clone, Debug, Default)]
pub struct AppOptions {
    pub left: Option<VPath>,
    pub right: Option<VPath>,
    pub reveal_left: Option<VPath>,
    pub extra_folders: Vec<VPath>,
    pub new_window: bool,
    pub profile_startup: bool,
    pub benchmark_mode: bool,
    pub benchmark_filter: Option<String>,
    pub quit_after_first_paint: bool,
}

/// Result of parsing arguments.
#[derive(Clone, Debug)]
pub enum ParseOutcome {
    Run(AppOptions),
    Help,
    Version,
    /// Started by Commander through PolicyKit, with a folder that holds the update.
    InstallUpdate {
        version: String,
        folder: PathBuf,
    },
}

/// Command-line parsing errors.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("missing value after {0}")]
    MissingValue(&'static str),
    #[error("unknown option: {0}")]
    UnknownOption(String),
}

/// Parses process arguments.
///
/// # Errors
///
/// Returns missing-value and unknown-option failures.
pub fn parse() -> Result<ParseOutcome, CliError> {
    parse_from(std::env::args_os().skip(1))
}

fn parse_path_or_uri(argument: OsString) -> VPath {
    let path = match argument.to_str() {
        Some(value) => crate::file_manager_dbus::uri_or_path_to_vpath(value),
        None => VPath::from(PathBuf::from(argument)),
    };
    from_working_directory(path)
}

/// Panes need the full path, for their title and for the way up.
fn from_working_directory(path: VPath) -> VPath {
    if path.as_path().is_absolute() {
        return path;
    }
    let Ok(mut full) = std::env::current_dir() else {
        return path;
    };
    for component in path.as_path().components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                full.pop();
            }
            other => full.push(other),
        }
    }
    VPath::from(full)
}

fn parse_from(arguments: impl IntoIterator<Item = OsString>) -> Result<ParseOutcome, CliError> {
    let mut options = AppOptions::default();
    let mut positional: Vec<VPath> = Vec::new();
    let mut after_double_dash = false;
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        if after_double_dash {
            positional.push(parse_path_or_uri(argument));
            continue;
        }
        match argument.to_str() {
            Some("--") => after_double_dash = true,
            Some("--left") => {
                options.left = Some(parse_path_or_uri(
                    arguments.next().ok_or(CliError::MissingValue("--left"))?,
                ));
            }
            Some("--right") => {
                options.right = Some(parse_path_or_uri(
                    arguments.next().ok_or(CliError::MissingValue("--right"))?,
                ));
            }
            Some("--new-window" | "-n") => options.new_window = true,
            Some("--benchmark") => {
                let path = parse_path_or_uri(
                    arguments
                        .next()
                        .ok_or(CliError::MissingValue("--benchmark"))?,
                );
                options.left = Some(path.clone());
                options.right = Some(path);
                options.profile_startup = true;
                options.benchmark_mode = true;
                options.new_window = true;
            }
            Some("--profile-startup") => options.profile_startup = true,
            Some("--benchmark-filter") => {
                options.benchmark_filter = Some(
                    arguments
                        .next()
                        .ok_or(CliError::MissingValue("--benchmark-filter"))?
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            Some("--quit-after-first-paint") => options.quit_after_first_paint = true,
            Some("--install-update") => {
                let mut value = || {
                    arguments
                        .next()
                        .ok_or(CliError::MissingValue("--install-update"))
                };
                return Ok(ParseOutcome::InstallUpdate {
                    version: value()?.to_string_lossy().into_owned(),
                    folder: value()?.into(),
                });
            }
            Some("--help" | "-h") => return Ok(ParseOutcome::Help),
            Some("--version" | "-V") => return Ok(ParseOutcome::Version),
            Some(value) if value.starts_with('-') => {
                return Err(CliError::UnknownOption(value.to_owned()));
            }
            _ => positional.push(parse_path_or_uri(argument)),
        }
    }

    for target in positional {
        if target.as_path().is_file() {
            if options.left.is_none() {
                if let Some(parent) = target.parent() {
                    options.left = Some(parent);
                }
                options.reveal_left = Some(target);
            } else {
                options.extra_folders.push(target);
            }
        } else if options.left.is_none() {
            options.left = Some(target);
        } else if options.right.is_none() {
            options.right = Some(target);
        } else {
            options.extra_folders.push(target);
        }
    }

    Ok(ParseOutcome::Run(options))
}

pub fn help() -> &'static str {
    "Commander native file manager\n\nUSAGE:\n    commander [OPTIONS] [PATH_OR_URI...]\n\nOPTIONS:\n    --left PATH                  Initial left-pane directory\n    --right PATH                 Initial right-pane directory\n    -n, --new-window             Open a new Commander window\n    --profile-startup            Emit startup/listing timing spans\n    --benchmark PATH             Open PATH in both panes for profiling\n    --benchmark-filter QUERY     Measure type-ahead during the UI benchmark\n    --quit-after-first-paint     Exit after both panes paint their first listing\n    -h, --help                   Show this help\n    -V, --version                Show the Commander version"
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{ParseOutcome, parse_from};

    #[test]
    fn version_flag_returns_without_starting_the_app() {
        assert!(matches!(
            parse_from([OsString::from("--version")]).expect("parse"),
            ParseOutcome::Version
        ));
        assert!(matches!(
            parse_from([OsString::from("-V")]).expect("parse"),
            ParseOutcome::Version
        ));
    }

    #[test]
    fn installing_an_update_needs_a_version_and_a_folder() {
        let parse = |arguments: &[&str]| parse_from(arguments.iter().map(OsString::from));
        assert!(matches!(
            parse(&["--install-update", "1.0.0", "/tmp/update"]).expect("parse"),
            ParseOutcome::InstallUpdate { version, folder }
                if version == "1.0.0" && folder == std::path::Path::new("/tmp/update")
        ));
        assert!(parse(&["--install-update", "1.0.0"]).is_err());
    }

    #[test]
    fn benchmark_sets_both_panes_and_profiling() {
        let outcome =
            parse_from([OsString::from("--benchmark"), OsString::from("/tmp")]).expect("parse");
        let ParseOutcome::Run(options) = outcome else {
            panic!("unexpected help");
        };

        assert_eq!(options.left.as_ref().unwrap().to_string(), "/tmp");
        assert_eq!(options.right.as_ref().unwrap().to_string(), "/tmp");
        assert!(options.profile_startup);
        assert!(options.benchmark_mode);
        assert!(options.new_window);
    }

    #[test]
    fn benchmark_filter_keeps_the_query() {
        let outcome = parse_from([
            OsString::from("--benchmark-filter"),
            OsString::from("entry-9876"),
        ])
        .expect("parse");
        let ParseOutcome::Run(options) = outcome else {
            panic!("unexpected help");
        };
        assert_eq!(options.benchmark_filter.as_deref(), Some("entry-9876"));
    }

    #[test]
    fn positional_paths_and_file_uris_populate_panes() {
        let outcome = parse_from([
            OsString::from("file:///tmp/first%20dir"),
            OsString::from("/var/tmp"),
            OsString::from("--new-window"),
        ])
        .expect("parse");
        let ParseOutcome::Run(options) = outcome else {
            panic!("unexpected help");
        };
        assert_eq!(options.left.as_ref().unwrap().to_string(), "/tmp/first dir");
        assert_eq!(options.right.as_ref().unwrap().to_string(), "/var/tmp");
        assert!(options.new_window);
    }

    #[test]
    fn positional_file_sets_parent_and_reveal_target() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hello.txt");
        std::fs::write(&file, b"hi").unwrap();
        let outcome = parse_from([file.as_os_str().to_os_string()]).expect("parse");
        let ParseOutcome::Run(options) = outcome else {
            panic!("unexpected help");
        };
        assert_eq!(options.left.as_ref().unwrap().as_path(), dir.path());
        assert_eq!(options.reveal_left.as_ref().unwrap().as_path(), file);
    }

    #[test]
    fn relative_paths_start_at_the_working_directory() {
        let here = std::env::current_dir().unwrap();
        for (argument, left, reveal) in [
            (".", here.clone(), None),
            ("..", here.parent().unwrap().to_owned(), None),
            ("src/../src", here.join("src"), None),
            ("Cargo.toml", here.clone(), Some(here.join("Cargo.toml"))),
            (
                "./src/cli.rs",
                here.join("src"),
                Some(here.join("src/cli.rs")),
            ),
        ] {
            let ParseOutcome::Run(options) = parse_from([OsString::from(argument)]).unwrap() else {
                panic!("unexpected help");
            };
            assert_eq!(options.left.unwrap().as_path(), left, "{argument}");
            assert_eq!(
                options.reveal_left.map(|path| path.as_path().to_owned()),
                reveal,
                "{argument}"
            );
        }
    }
}
