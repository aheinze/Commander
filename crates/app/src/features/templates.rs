//! XDG `~/Templates` discovery and non-destructive file creation from templates.

use dualpane_core::tr;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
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
    let mut copy = TemplateCopy {
        vfs,
        created: false,
        result: None,
        parents: Vec::new(),
    };
    if let Err(error) = copy.copy(template.as_path(), &candidate) {
        // Half a template would only be in the way of the next attempt.
        if copy.created
            && let Ok(metadata) = vfs.stat(&candidate, false)
        {
            let _ = dualpane_engine::remove_tree(vfs, &candidate, metadata.kind);
        }
        return Err(tr!("Could not create from template: {error}", error));
    }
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

/// Templates are the user's own files; only what is created may need `vfs`.
struct TemplateCopy<'a> {
    vfs: &'a dyn Vfs,
    /// The new item exists, so a failure has something to clean up.
    created: bool,
    /// Device and inode of a new folder, which can be inside its own template.
    result: Option<(u64, u64)>,
    /// The template's folders on the way to the current one.
    parents: Vec<(u64, u64)>,
}

impl TemplateCopy<'_> {
    fn copy(&mut self, source: &Path, destination: &VPath) -> io::Result<()> {
        let written = |error: VfsError| io::Error::other(error.to_string());
        let identity = |metadata: &fs::Metadata| (metadata.dev(), metadata.ino());
        let metadata = match fs::metadata(source) {
            // Links lend their contents. One that leads nowhere, or back to a
            // folder around it, has none and is copied itself.
            Err(_) if source.is_symlink() => return self.copy_link(source, destination),
            result => result?,
        };
        if metadata.is_dir() {
            if self.result == Some(identity(&metadata)) {
                return Ok(());
            }
            if self.parents.contains(&identity(&metadata)) {
                return self.copy_link(source, destination);
            }
            let children = fs::read_dir(source)?.collect::<io::Result<Vec<_>>>()?;
            self.vfs.create_dir(destination).map_err(written)?;
            if !self.created {
                self.created = true;
                self.result = fs::symlink_metadata(destination.as_path())
                    .ok()
                    .map(|metadata| identity(&metadata));
            }
            self.parents.push(identity(&metadata));
            for child in children {
                let target = destination.join_name(&child.file_name());
                self.copy(&child.path(), &target)?;
            }
            self.parents.pop();
            return Ok(());
        }
        let mut reader = fs::File::open(source)?;
        let mut writer = self
            .vfs
            .create_write(destination, SizeHint::Exact(metadata.len()))
            .map_err(written)?;
        self.created = true;
        io::copy(&mut reader, &mut writer)?;
        writer.flush()?;
        drop(writer);
        // Script templates stay executable. Some servers have no permissions.
        if let Err(error) = self
            .vfs
            .set_mode(destination, metadata.permissions().mode() & 0o777)
        {
            tracing::debug!(%destination, %error, "template permissions not copied");
        }
        Ok(())
    }

    fn copy_link(&mut self, source: &Path, destination: &VPath) -> io::Result<()> {
        self.vfs
            .create_symlink(&VPath::from(fs::read_link(source)?), destination)
            .map_err(|error| io::Error::other(error.to_string()))?;
        self.created = true;
        Ok(())
    }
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

    fn create(template: &Path, folder: &Path, name: &str) -> Result<VPath, String> {
        create_from_template(
            &dualpane_vfs::LocalFs,
            &VPath::from(template),
            &VPath::from(folder),
            OsStr::new(name),
        )
    }

    #[test]
    fn a_template_can_be_created_inside_itself() {
        let fixture = tempfile::tempdir().unwrap();
        let template = fixture.path().join("template");
        fs::create_dir_all(template.join("inner")).unwrap();
        fs::write(template.join("inner/file"), "content").unwrap();
        for folder in [template.clone(), template.join("inner")] {
            let created = create(&template, &folder, "new").unwrap();
            assert_eq!(
                fs::read_to_string(created.as_path().join("inner/file")).unwrap(),
                "content"
            );
            assert!(!created.as_path().join("new").exists());
            assert!(!created.as_path().join("inner/new").exists());
            fs::remove_dir_all(created.as_path()).unwrap();
        }
    }

    #[test]
    fn links_without_contents_stay_links() {
        use std::os::unix::fs::symlink;
        let fixture = tempfile::tempdir().unwrap();
        let template = fixture.path().join("template");
        fs::create_dir_all(template.join("inner")).unwrap();
        fs::write(template.join("file"), "content").unwrap();
        symlink("missing", template.join("dangling")).unwrap();
        symlink("file", template.join("alias")).unwrap();
        symlink("..", template.join("inner/up")).unwrap();
        let created = create(&template, fixture.path(), "new").unwrap();
        let path = |name: &str| created.as_path().join(name);
        assert_eq!(
            fs::read_link(path("dangling")).unwrap(),
            Path::new("missing")
        );
        assert_eq!(fs::read_link(path("inner/up")).unwrap(), Path::new(".."));
        assert!(!path("alias").is_symlink());
        assert_eq!(fs::read_to_string(path("alias")).unwrap(), "content");
    }

    #[test]
    fn a_failed_template_leaves_nothing_behind() {
        let fixture = tempfile::tempdir().unwrap();
        let template = fixture.path().join("template");
        fs::create_dir_all(&template).unwrap();
        fs::write(template.join("a"), "content").unwrap();
        let secret = template.join("b");
        fs::write(&secret, "secret").unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&secret).is_ok() {
            return; // An administrator can read it.
        }
        assert!(create(&template, fixture.path(), "new").is_err());
        assert!(!fixture.path().join("new").exists());
        fs::write(fixture.path().join("taken"), "mine").unwrap();
        assert!(create(&template, fixture.path(), "taken").is_err());
        assert_eq!(
            fs::read_to_string(fixture.path().join("taken")).unwrap(),
            "mine"
        );
    }
}
