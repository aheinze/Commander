//! Installing a verified update and starting it.
//!
//! An AppImage is replaced by the user who owns it. A package needs administrator
//! rights: Commander starts itself through PolicyKit with `--install-update`, and
//! that process trusts only the release signature, not the one that started it.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

pub(super) const PKEXEC: &str = "/usr/bin/pkexec";
const MANIFEST: &str = "update.json";
const SIGNATURE: &str = "update.json.sig";

/// How this installation can be updated from within Commander.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Method {
    /// Puts the new version in the place of this AppImage.
    AppImage(PathBuf),
    /// Hands the package to the system's package manager, which replaces this program.
    Package(PathBuf),
}

pub(crate) enum Step {
    Downloading(u64),
    /// From here on, cancelling has no effect.
    Installing,
}

struct Installed {
    version: Version,
    program: PathBuf,
}

/// Locked while an installation runs, so two dialogs cannot start one each.
static INSTALLED: Mutex<Option<Installed>> = Mutex::new(None);
static RESTART: AtomicBool = AtomicBool::new(false);

/// The version that is installed, but not running yet.
pub(crate) fn installed() -> Option<Version> {
    let installed = INSTALLED.try_lock().ok()?;
    installed.as_ref().map(|update| update.version.clone())
}

/// Starts the installed version as soon as this one has ended.
pub(crate) fn request_restart() {
    RESTART.store(true, Ordering::Relaxed);
}

/// Replaces this process with the installed version, if that was requested.
pub(crate) fn restart_if_requested() -> std::io::Result<()> {
    let program = match INSTALLED.try_lock() {
        Ok(installed) if RESTART.load(Ordering::Relaxed) => {
            installed.as_ref().map(|update| update.program.clone())
        }
        _ => None,
    };
    let Some(program) = program else {
        return Ok(());
    };
    let mut command = Command::new(program);
    // Another open window would otherwise take over the start, and none appears.
    command.arg("--new-window");
    if let Some(mounted) = std::env::var_os("APPDIR") {
        for (name, value) in std::env::vars_os() {
            match without_mount(&value, Path::new(&mounted)) {
                Some(kept) if kept == value => {}
                Some(kept) => {
                    command.env(name, kept);
                }
                None => {
                    command.env_remove(name);
                }
            }
        }
    }
    Err(command.exec())
}

/// Drops the paths inside the old AppImage, which is gone after the restart.
/// Returns `None` if nothing else is left.
pub(super) fn without_mount(value: &OsString, mounted: &Path) -> Option<OsString> {
    let paths: Vec<_> = std::env::split_paths(value).collect();
    let kept: Vec<_> = paths
        .iter()
        .filter(|path| !path.starts_with(mounted))
        .collect();
    if kept.len() == paths.len() {
        return Some(value.clone());
    }
    std::env::join_paths(&kept)
        .ok()
        .filter(|joined| !joined.is_empty())
}

pub(crate) fn install(
    update: &Available,
    cancel: &CancelToken,
    mut progress: impl FnMut(Step),
) -> Result<Version> {
    let (asset, method) = update.installable().ok_or_else(|| {
        Failure::new(tr(
            "Commander cannot install this update itself. Download it instead.",
        ))
    })?;
    let mut installed = INSTALLED
        .try_lock()
        .map_err(|_| Failure::new(tr("Another installation is still running.")))?;
    let program = match method {
        Method::AppImage(image) => {
            let folder = image
                .parent()
                .ok_or_else(|| Failure::new(tr("Choose a local destination folder.")))?;
            let file = download::fetch(update, asset, folder, cancel, |received| {
                progress(Step::Downloading(received));
            })?;
            progress(Step::Installing);
            replace_appimage(file, image)?;
            image
        }
        Method::Package(program) => {
            let staging = tempfile::tempdir()?;
            download::fetch(update, asset, staging.path(), cancel, |received| {
                progress(Step::Downloading(received));
            })?
            .persist_noclobber(staging.path().join(&asset.name))
            .map_err(|error| Failure::from(error.error))?;
            std::fs::write(staging.path().join(MANIFEST), &update.proof.manifest)?;
            std::fs::write(staging.path().join(SIGNATURE), &update.proof.signature)?;
            check_cancel(cancel)?;
            progress(Step::Installing);
            let output = Command::new(PKEXEC)
                .args(["--disable-internal-agent".as_ref(), program.as_os_str()])
                .args(["--install-update", &update.version.to_string()])
                .arg(staging.path())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .output()?;
            authorized(&output)?;
            confirm_version(program, &update.version)?;
            program
        }
    };
    *installed = Some(Installed {
        version: update.version.clone(),
        program: program.clone(),
    });
    Ok(update.version.clone())
}

/// Keeps the file's name, which menu entries and shortcuts point to.
pub(super) fn replace_appimage(file: tempfile::NamedTempFile, image: &Path) -> Result<()> {
    let mode = std::fs::metadata(image)?.permissions().mode() & 0o777;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode | 0o100))?;
    file.as_file().sync_all()?;
    file.persist(image)
        .map_err(|error| Failure::from(error.error))?;
    Ok(())
}

/// Reads how the administrator process ended. The first two codes are `pkexec`'s own.
pub(super) fn authorized(output: &Output) -> Result<()> {
    match output.status.code() {
        Some(0) => Ok(()),
        Some(126) => Err(Failure::new(tr(
            "The update was not installed because administrator access was not granted.",
        ))),
        Some(127) => Err(Failure::new(tr!(
            "Could not get administrator access: {error}",
            error = last_lines(&output.stderr)
        ))),
        _ => Err(Failure::new(tr!(
            "Could not install the update: {error}",
            error = last_lines(&output.stderr)
        ))),
    }
}

/// Package managers explain a failure at the end of what they print.
fn last_lines(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return tr("No reason was given.").into();
    }
    lines[lines.len().saturating_sub(4)..].join(" ")
}

/// A package manager can succeed without changing anything, such as for a held package.
fn confirm_version(program: &Path, version: &Version) -> Result<()> {
    let output = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()?;
    let printed = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && printed.split_whitespace().last() == Some(&version.to_string()) {
        return Ok(());
    }
    Err(Failure::new(tr(
        "The package manager finished, but the new version of Commander is not in place.",
    )))
}

/// The administrator's side of [`install`], started through PolicyKit.
pub(crate) fn install_as_administrator(version: &str, directory: &Path) -> Result<()> {
    let format = Installation::detect()
        .preferred
        .filter(|format| format.installer().is_some())
        .ok_or_else(|| {
            Failure::new(tr(
                "Commander cannot install this update itself. Download it instead.",
            ))
        })?;
    install_package(
        PUBLIC_KEY,
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        format,
        version,
        directory,
        |package| run_installer(format, package),
    )
}

/// Everything in `directory` can be changed by the user while this runs. Only the
/// copy in a folder of the administrator's own is checked and installed.
pub(super) fn install_package(
    key: Option<&str>,
    current: &str,
    architecture: &str,
    format: Format,
    version: &str,
    directory: &Path,
    run: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let unsupported = |_| Failure::new(tr("The release has an unsupported version number."));
    let version = Version::parse(version).map_err(unsupported)?;
    let current = Version::parse(current).map_err(unsupported)?;
    if !version.pre.is_empty() || version.cmp_precedence(&current).is_le() {
        return Err(Failure::new(tr(
            "This version, or a newer one, is already installed. Restart Commander to use it.",
        )));
    }
    let key = key.ok_or_else(|| Failure::new(tr("The release signing key is invalid.")))?;
    let read = |name, maximum| read_bounded(File::open(directory.join(name))?, maximum);
    let manifest = verified_manifest(
        &read(MANIFEST, MAX_METADATA)?,
        &read(SIGNATURE, 64)?,
        key,
        &version,
    )?;
    let asset = manifest
        .assets
        .iter()
        .find(|asset| asset.format == format && asset.architecture == architecture)
        .ok_or_else(|| {
            Failure::new(tr(
                "The update manifest contains an invalid or duplicate package.",
            ))
        })?;
    let staging = tempfile::tempdir()?;
    let package = staging.path().join(&asset.name);
    download::verify(
        File::open(directory.join(&asset.name))?,
        asset,
        staging.path(),
        &CancelToken::new(),
        |_| {},
    )?
    .persist_noclobber(&package)
    .map_err(|error| Failure::from(error.error))?;
    run(&package)
}

fn run_installer(format: Format, package: &Path) -> Result<()> {
    let Some((program, arguments)) = format.installer() else {
        return Ok(());
    };
    let output = Command::new(program)
        .args(arguments)
        .arg(package)
        .env("DEBIAN_FRONTEND", "noninteractive")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(Failure::new(last_lines(&output.stderr)))
    }
}
