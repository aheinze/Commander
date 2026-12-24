//! XDG `~/Templates` discovery and non-destructive file creation from templates.

use dualpane_core::tr;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use dualpane_core::{SizeHint, VPath};
use dualpane_vfs::{Vfs, VfsError};
use relm4::gtk::glib;

/// One discovered template file or folder in the user's XDG Templates directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemplateEntry {
    pub name: String,
    pub path: VPath,
    pub is_dir: bool,
}

/// Returns the user's XDG Templates directory (`XDG_TEMPLATES_DIR` or `~/Templates`).
pub fn templates_dir() -> Option<PathBuf> {
    if let Some(dir) = glib::user_special_dir(glib::UserDirectory::Templates) {
        return Some(dir);
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join("Templates"))
}

/// Lists non-hidden templates from the user's XDG Templates directory.
pub fn list_templates() -> Vec<TemplateEntry> {
    let Some(dir) = templates_dir() else {
        return Vec::new();
    };
    list_templates_in(&dir)
}

/// Lists non-hidden templates from a specific directory.
pub fn list_templates_in(dir: &Path) -> Vec<TemplateEntry> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let is_dir = path.is_dir();
        items.push(TemplateEntry {
            name,
            path: VPath::from(path),
            is_dir,
        });
    }
    items.sort_by_key(|left| left.name.to_lowercase());
    items
}

/// Copies a template file or directory into `destination_dir` under `target_name`
/// without overwriting any existing item.
pub fn create_from_template(
    vfs: &dyn Vfs,
    template: &VPath,
    destination_dir: &VPath,
    target_name: &OsStr,
) -> Result<VPath, String> {
    if target_name.is_empty()
        || target_name == OsStr::new(".")
        || target_name == OsStr::new("..")
        || target_name.to_string_lossy().contains('/')
    {
        return Err(tr("Enter a valid file name without path separators").to_owned());
    }
    let candidate = destination_dir.join_name(target_name);
    if vfs.stat(&candidate, false).is_ok() {
        return Err(tr!(
            "{path} already exists",
            path = candidate.as_path().display()
        ));
    }
    copy_template(vfs, template.as_path(), &candidate)
        .map_err(|error| tr!("Could not create from template: {error}", error))?;
    Ok(candidate)
}

/// Suggests a non-colliding file name in `destination_dir` based on `template_name`.
pub fn unique_template_name(destination_dir: &VPath, template_name: &str) -> String {
    let candidate = destination_dir.join_name(OsStr::new(template_name));
    if !candidate.as_path().exists() {
        return template_name.to_owned();
    }
    let path = Path::new(template_name);
    let stem = path
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or(template_name);
    let ext = path.extension().and_then(OsStr::to_str);
    for index in 2..10_000 {
        let name = match ext {
            Some(ext) if !stem.is_empty() => format!("{stem} ({index}).{ext}"),
            _ => format!("{template_name} ({index})"),
        };
        if !destination_dir
            .join_name(&OsString::from(&name))
            .as_path()
            .exists()
        {
            return name;
        }
    }
    template_name.to_owned()
}

/// Templates are the user's own files; only `destination` may need `vfs`.
fn copy_template(vfs: &dyn Vfs, source: &Path, destination: &VPath) -> io::Result<()> {
    let written = |error: VfsError| io::Error::other(error.to_string());
    let metadata = fs::metadata(source)?;
    if metadata.is_dir() {
        vfs.create_dir(destination).map_err(written)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let target = destination.join_name(&entry.file_name());
            copy_template(vfs, &entry.path(), &target)?;
        }
        return Ok(());
    }
    let mut reader = fs::File::open(source)?;
    let mut writer = vfs
        .create_write(destination, SizeHint::Exact(metadata.len()))
        .map_err(written)?;
    io::copy(&mut reader, &mut writer)?;
    writer.flush()?;
    drop(writer);
    // Script templates stay executable. Some servers have no permissions.
    if let Err(error) = vfs.set_mode(destination, metadata.permissions().mode() & 0o777) {
        tracing::debug!(%destination, %error, "template permissions not copied");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_and_instantiates_templates_without_overwriting() {
        let fixture = tempfile::tempdir().unwrap();
        let templates = fixture.path().join("Templates");
        let target = fixture.path().join("work");
        fs::create_dir_all(templates.join("Rust Starter")).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(templates.join("Notes.md"), "# Notes\n").unwrap();
        fs::write(templates.join(".hidden"), "ignore").unwrap();
        fs::write(templates.join("Rust Starter/main.rs"), "fn main() {}\n").unwrap();

        let listed = list_templates_in(&templates);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].name, "Notes.md");
        assert!(!listed[0].is_dir);
        assert_eq!(listed[1].name, "Rust Starter");
        assert!(listed[1].is_dir);

        let created = create_from_template(
            &dualpane_vfs::LocalFs,
            &listed[0].path,
            &VPath::from(target.as_path()),
            OsStr::new("Notes.md"),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(created.as_path()).unwrap(), "# Notes\n");

        // Second copy gets a unique suggested name and refuses overwrite of existing name.
        assert_eq!(
            unique_template_name(&VPath::from(target.as_path()), "Notes.md"),
            "Notes (2).md"
        );
        assert!(
            create_from_template(
                &dualpane_vfs::LocalFs,
                &listed[0].path,
                &VPath::from(target.as_path()),
                OsStr::new("Notes.md"),
            )
            .is_err()
        );

        let created_dir = create_from_template(
            &dualpane_vfs::LocalFs,
            &listed[1].path,
            &VPath::from(target.as_path()),
            OsStr::new("MyApp"),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(created_dir.as_path().join("main.rs")).unwrap(),
            "fn main() {}\n"
        );
    }
}
