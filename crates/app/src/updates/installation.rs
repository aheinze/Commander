use dualpane_core::tr;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Format, Method, install, numeric_version};

#[derive(Clone, Debug)]
pub(crate) struct Installation {
    pub preferred: Option<Format>,
    /// `None` if the user has to install updates in another way.
    pub method: Option<Method>,
    pub description: String,
}

impl Installation {
    pub fn detect() -> Self {
        let executable = super::executable();
        if let Some(image) = executable.and_then(|executable| {
            running_appimage(
                executable,
                std::env::var_os("APPIMAGE"),
                std::env::var_os("APPDIR"),
            )
        }) {
            // The new file is written next to the old one and then takes its place.
            let writable = image
                .parent()
                .is_some_and(|folder| tempfile::tempfile_in(folder).is_ok());
            return Self {
                preferred: Some(Format::AppImage),
                description: if writable {
                    tr("AppImage installation. Installing the update replaces the AppImage file and keeps its name.")
                } else {
                    tr("AppImage installation. Download the new AppImage and replace it after closing Commander.")
                }
                .into(),
                method: writable.then_some(Method::AppImage(image)),
            };
        }
        if std::env::var_os("FLATPAK_ID").is_some() || std::env::var_os("SNAP").is_some() {
            return Self {
                preferred: None,
                method: None,
                description: tr(
                    "Managed by your software store. Use the store to update this installation.",
                )
                .into(),
            };
        }
        if let Some(executable) = executable {
            for (binary, args, format) in [
                ("/usr/bin/dpkg-query", vec!["-S", "--"], Format::Deb),
                (
                    "/usr/bin/rpm",
                    vec!["-qf", "--qf", "%{NAME}", "--"],
                    Format::Rpm,
                ),
                ("/usr/bin/pacman", vec!["-Qqo", "--"], Format::Arch),
            ] {
                if !Path::new(binary).is_file() {
                    continue;
                }
                let Some(owner) = Command::new(binary)
                    .args(args)
                    .arg(executable)
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .ok()
                    .filter(|output| output.status.success())
                else {
                    continue;
                };
                let managed = is_commander(&owner.stdout)
                    && Path::new(install::PKEXEC).is_file()
                    && format
                        .installer()
                        .is_some_and(|(program, _)| Path::new(program).is_file())
                    // Image-based systems do not change installed packages in place.
                    && !Path::new("/run/ostree-booted").exists();
                return Self {
                    preferred: Some(format),
                    description: if managed {
                        tr("Installed as a system package. Installing the update asks for administrator access and uses your package manager.")
                    } else {
                        tr("Managed by your system package manager. Prefer its updates; a downloaded package can be installed manually.")
                    }
                    .into(),
                    method: managed.then(|| Method::Package(executable.to_owned())),
                };
            }
        }
        Self {
            preferred: None,
            method: None,
            description:
                tr("Source build or unrecognized installation. Choose a package for a manual installation, or rebuild from the release tag.").into(),
        }
    }
}

/// The AppImage that this program runs from. Programs started by another AppImage
/// inherit its variables, so the running file has to be inside the mounted image.
pub(super) fn running_appimage(
    executable: &Path,
    image: Option<OsString>,
    mounted: Option<OsString>,
) -> Option<PathBuf> {
    let mounted = Path::new(&mounted?).canonicalize().ok()?;
    let image = Path::new(&image?).canonicalize().ok()?;
    (executable.canonicalize().ok()?.starts_with(mounted) && image.is_file()).then_some(image)
}

/// `dpkg-query` prints `package: path`, the others only the package.
pub(super) fn is_commander(owner: &[u8]) -> bool {
    std::str::from_utf8(owner)
        .is_ok_and(|text| text.split(':').next().map(str::trim) == Some("commander"))
}

pub(super) fn host_glibc() -> Option<Vec<u32>> {
    let output = Command::new("/usr/bin/getconf")
        .arg("GNU_LIBC_VERSION")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    numeric_version(text.trim().strip_prefix("glibc ")?)
}
