use super::*;
use relm4::{Component, ComponentController};
use std::path::Path;

fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "-c",
            "user.name=Commander Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn initialize(directory: &Path, branch: &str) {
    std::fs::create_dir_all(directory).unwrap();
    git(directory, &["init", "-b", branch]);
    std::fs::write(directory.join("notes.txt"), "initial\n").unwrap();
    git(directory, &["add", "notes.txt"]);
    git(directory, &["commit", "-m", "Initial notes"]);
}

#[test]
fn repository_status_handles_nested_paths_changes_tracking_and_worktrees() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("project");
    initialize(&root, "main");
    let cancel = CancelToken::new();
    let status = || read_status(&VPath::from(root.as_path()), &cancel).unwrap();
    assert_eq!(status().branch_label(), "main");
    assert!(!status().changed);
    let index = std::fs::read(root.join(".git/index")).unwrap();
    std::fs::write(root.join("notes.txt"), "edited\n").unwrap();
    assert!(status().changed);
    assert_eq!(
        std::fs::read(root.join(".git/index")).unwrap(),
        index,
        "background status must not write or lock the index"
    );
    git(&root, &["add", "notes.txt"]);
    assert!(status().changed, "staged changes count too");
    git(&root, &["commit", "-m", "Edit notes"]);
    git(&root, &["branch", "upstream", "HEAD~1"]);
    git(&root, &["branch", "--set-upstream-to=upstream"]);
    assert_eq!((status().ahead, status().behind), (1, 0));
    assert!(status().tooltip().contains("Tracking upstream"));
    git(&root, &["branch", "-f", "upstream", "HEAD"]);
    git(&root, &["checkout", "--detach", "HEAD~1"]);
    assert!(status().branch_label().starts_with("HEAD · "));
    git(&root, &["checkout", "main"]);

    let child = root.join("empty-child");
    std::fs::create_dir(&child).unwrap();
    assert_eq!(
        read_status(&VPath::from(child.as_path()), &cancel)
            .unwrap()
            .branch,
        "main"
    );
    std::fs::write(root.join("untracked\n# branch.head impostor"), "untracked").unwrap();
    assert!(status().changed);
    assert_eq!(status().branch, "main");
    let worktree = fixture.path().join("worktree");
    git(
        &root,
        &["worktree", "add", "-b", "topic", worktree.to_str().unwrap()],
    );
    let info = read_status(&VPath::from(worktree.as_path()), &cancel).unwrap();
    assert_eq!(info.branch, "topic");
    assert!(!info.changed);
    assert!(read_status(&VPath::from(fixture.path()), &cancel).is_none());

    let empty = fixture.path().join("new-repository");
    std::fs::create_dir(&empty).unwrap();
    git(&empty, &["init", "-b", "new-project"]);
    let info = read_status(&VPath::from(empty.as_path()), &cancel).unwrap();
    assert_eq!(info.branch_label(), "new-project");
    assert!(info.tooltip().contains("No commits yet"));
}

/// Writes a script that leaves a file called `name` when it runs.
fn marker(directory: &Path, name: &str, then: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let script = directory.join(format!("{name}.sh"));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ntouch '{}'\n{then}\n",
            directory.join(name).display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script.to_str().unwrap().to_owned()
}

/// Takes the names of the programs that ran.
fn ran(directory: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none() {
            std::fs::remove_file(&path).unwrap();
            names.push(path.file_name().unwrap().to_str().unwrap().to_owned());
        }
    }
    names.sort();
    names
}

/// Makes Git compare the content again, as it does after unpacking a folder.
fn change_dates(repository: &Path, seconds: u64) {
    for entry in std::fs::read_dir(repository).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds))
                .unwrap();
        }
    }
}

fn plain_git(repository: &Path, args: &[&str]) {
    Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(args)
        .output()
        .unwrap();
}

#[test]
fn looking_at_a_repository_never_runs_what_its_configuration_names() {
    let fixture = tempfile::tempdir().unwrap();
    let marks = fixture.path().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let repository = fixture.path().join("downloaded");
    initialize(&repository, "main");
    let set = |key: &str, value: &str| {
        git(&repository, &["config", key, value]);
    };

    // A submodule with settings of its own.
    let library = fixture.path().join("library");
    initialize(&library, "main");
    let source = library.to_str().unwrap();
    git(
        &repository,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            source,
            "library",
        ],
    );
    let submodule = repository.join("library");

    // A signed commit, which `log.showSignature` hands to a program.
    let signer = marker(
        &marks,
        "sign",
        "cat >/dev/null\necho '[GNUPG:] SIG_CREATED D' >&2\n\
         printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nx\\n-----END PGP SIGNATURE-----\\n'",
    );
    std::fs::write(
        repository.join(".gitattributes"),
        "a.txt filter=local\nb.txt filter=in=cluded.by\nc.txt filter=worktree\nd.txt filter=process\n* diff=shown\n",
    )
    .unwrap();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        std::fs::write(repository.join(name), format!("{name}\n")).unwrap();
    }
    git(&repository, &["add", "."]);
    let program = format!("gpg.program={signer}");
    git(
        &repository,
        &["-c", &program, "commit", "-S", "-m", "Signed"],
    );
    git(&repository, &["branch", "upstream"]);
    git(&repository, &["branch", "--set-upstream-to=upstream"]);
    ran(&marks);

    let mark = |name: &str, then: &str| marker(&marks, name, then);
    for key in [
        "core.alternateRefsCommand",
        "core.askPass",
        "core.editor",
        "core.gitProxy",
        "core.pager",
        "core.sshCommand",
        "credential.helper",
        "diff.external",
        "diff.shown.command",
        "diff.shown.textconv",
        "gpg.program",
        "gpg.ssh.program",
        "interactive.diffFilter",
        "merge.shown.driver",
        "pager.branch",
        "pager.log",
        "pager.status",
        "uploadpack.packObjectsHook",
    ] {
        set(key, &mark(&key.replace('.', "-"), "cat"));
    }
    for command in ["status", "log", "branch", "config", "rev-parse"] {
        set(
            &format!("alias.{command}"),
            &format!("!{}", mark(&format!("alias-{command}"), "")),
        );
    }
    set("log.showSignature", "true");
    set("status.submoduleSummary", "true");
    set("diff.submodule", "diff");
    set("core.untrackedCache", "true");
    // Hooks: both the folder and the newer settings.
    let hooks = repository.join("planted-hooks");
    std::fs::create_dir(&hooks).unwrap();
    for hook in [
        "post-index-change",
        "fsmonitor-watchman",
        "reference-transaction",
    ] {
        std::fs::copy(mark(hook, ""), hooks.join(hook)).unwrap();
        std::fs::copy(mark(hook, ""), repository.join(".git/hooks").join(hook)).unwrap();
    }
    set("core.hooksPath", hooks.to_str().unwrap());
    set("hook.planted.command", &mark("hook-setting", ""));
    set("hook.planted.event", "post-index-change");
    // Filters: the repository's own file, one it includes, and a worktree's.
    set("filter.local.clean", &mark("filter-local", "cat"));
    set("filter.local.required", "true");
    set("filter.process.process", &mark("filter-process", ""));
    set("filter.process.clean", &mark("filter-process-clean", "cat"));
    let included = repository.join("planted.config");
    git(
        &repository,
        &[
            "config",
            "--file",
            included.to_str().unwrap(),
            "filter.in=cluded.by.clean",
            &mark("filter-included", "cat"),
        ],
    );
    set("include.path", included.to_str().unwrap());
    set("extensions.worktreeConfig", "true");
    git(
        &repository,
        &[
            "config",
            "--worktree",
            "filter.worktree.clean",
            &mark("filter-worktree", "cat"),
        ],
    );
    // The submodule gets the same treatment.
    std::fs::write(submodule.join(".gitattributes"), "* filter=submodule\n").unwrap();
    git(
        &submodule,
        &[
            "config",
            "filter.submodule.clean",
            &mark("submodule-filter", "cat"),
        ],
    );
    for (directory, name) in [
        (&submodule, "submodule-fsmonitor"),
        (&repository, "fsmonitor"),
    ] {
        git(
            directory,
            &["config", "core.fsmonitor", &mark(name, "exit 1")],
        );
    }
    ran(&marks);

    let cancel = CancelToken::new();
    let look = |seconds| {
        change_dates(&repository, seconds);
        change_dates(&submodule, seconds);
        let status = read_status(&VPath::from(repository.as_path()), &cancel).unwrap();
        assert_eq!(status.branch, "main");
        assert_eq!(ran(&marks), Vec::<String>::new(), "pane status");
        for item in [
            "a.txt",
            "b.txt",
            "c.txt",
            "d.txt",
            "library",
            "library/notes.txt",
            "",
        ] {
            let path = VPath::from(repository.join(item));
            let info = git_info_for_path(&path, &cancel).unwrap();
            assert!(info.last_commit.is_some(), "{item}");
            assert_eq!(ran(&marks), Vec::<String>::new(), "inspector on {item:?}");
        }
    };
    look(0);

    // The same calls without the protection do run them.
    change_dates(&repository, 20);
    change_dates(&submodule, 20);
    plain_git(&repository, &["status", "--porcelain"]);
    plain_git(&repository, &["log", "-1", "--format=%h"]);
    let unprotected = ran(&marks);
    for name in [
        "filter-included",
        "filter-local",
        "filter-process",
        "filter-worktree",
        "fsmonitor",
        "gpg-program",
        "post-index-change",
        "submodule-filter",
        "submodule-fsmonitor",
    ] {
        assert!(
            unprotected.iter().any(|ran| ran == name),
            "{name} is not a working plant: {unprotected:?}"
        );
    }
    look(40);
}

#[test]
fn missing_objects_are_not_fetched_through_a_planted_remote() {
    let fixture = tempfile::tempdir().unwrap();
    let marks = fixture.path().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let script = marker(&marks, "remote", "exit 1");
    for (index, (url, key, value)) in [
        (format!("ext::{script}"), "protocol.ext.allow", "always"),
        ("/".into(), "remote.origin.uploadpack", &*script),
        (
            "ssh://example.invalid/x".into(),
            "core.sshCommand",
            &*script,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let repository = fixture.path().join(format!("partial-{index}"));
        initialize(&repository, "main");
        let tree = git(&repository, &["rev-parse", "HEAD^{tree}"]);
        for (key, value) in [
            ("core.repositoryFormatVersion", "1"),
            ("extensions.partialClone", "origin"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.url", &*url),
            (key, value),
        ] {
            git(&repository, &["config", key, value]);
        }
        let object = repository
            .join(".git/objects")
            .join(&tree[..2])
            .join(&tree[2..]);
        std::fs::remove_file(object).unwrap();
        // The index remembers the tree and would answer without it.
        std::fs::write(repository.join("notes.txt"), "changed\n").unwrap();
        plain_git(&repository, &["add", "notes.txt"]);
        ran(&marks);

        let cancel = CancelToken::new();
        let path = VPath::from(repository.join("notes.txt"));
        assert!(read_status(&VPath::from(repository.as_path()), &cancel).is_none());
        assert!(
            git_info_for_path(&path, &cancel).is_none(),
            "an unknown state is not clean"
        );
        assert_eq!(ran(&marks), Vec::<String>::new(), "{url}");
        plain_git(&repository, &["status", "--porcelain"]);
        assert_eq!(ran(&marks), ["remote"], "{url} is not a working plant");
    }
}

#[test]
fn filters_from_the_users_own_configuration_keep_working() {
    use std::os::unix::ffi::OsStrExt;
    let listing = b"global\0filter.lfs.clean\ngit-lfs clean -- %f\0\
        global\0filter.lfs.required\0\
        system\0filter.untouched.clean\ntidy\0\
        local\0filter.lfs.process\nplanted\0\
        worktree\0filter.a=b.c\xff.smudge\nplanted\0\
        local\0hook.x.command\nplanted\0";
    let settings = read_only::without_repository_programs(listing);
    let value = |key: &[u8]| {
        settings
            .iter()
            .find(|(name, _)| name.as_bytes() == key)
            .map(|(_, value)| value.to_str().unwrap())
    };
    assert_eq!(value(b"filter.lfs.clean"), Some("git-lfs clean -- %f"));
    assert_eq!(value(b"filter.lfs.required"), Some("true"));
    assert_eq!(value(b"filter.lfs.process"), Some(""));
    assert_eq!(value(b"filter.untouched.clean"), None);
    assert_eq!(value(b"filter.a=b.c\xff.clean"), Some(""));
    assert_eq!(value(b"hook.x.enabled"), Some("false"));
}

#[test]
fn a_linked_folder_shows_the_repository_it_leads_to() {
    let fixture = tempfile::tempdir().unwrap();
    let repository = fixture.path().join("project");
    initialize(&repository, "main");
    let link = fixture.path().join("shortcut");
    std::os::unix::fs::symlink(&repository, &link).unwrap();
    std::fs::write(repository.join("notes.txt"), "changed\n").unwrap();
    let info = git_info_for_path(&VPath::from(link), &CancelToken::new()).unwrap();
    assert_eq!(info.branch, "main");
    assert_eq!(info.item_summary, "1 modified");
}

#[test]
fn porcelain_headers_and_renames_cannot_be_confused_with_filenames() {
    let output = b"# branch.oid abcdef123456789\0# branch.head topic\0# branch.upstream origin/topic\0# branch.ab +2 -3\0# future.header ignored\0\
        2 R. N... 100644 100644 100644 a b R100 renamed\0# branch.head not-a-branch\0\
        u UU N... 100644 100644 100644 100644 a b c conflict\0? untracked\0";
    let info = parse_status(&output[..]).unwrap();
    assert_eq!(info.branch, "topic");
    assert_eq!(info.summary(), "! ↑2 ↓3");
    assert!(info.tooltip().contains("merge conflicts"));
    let clean = parse_status(&b"# branch.oid abcdef123\0# branch.head main\0"[..]).unwrap();
    assert!(clean.summary().is_empty());
    assert!(parse_status(&b"fatal: not a git repository\0"[..]).is_none());
}

#[test]
fn unavailable_slow_and_cancelled_queries_are_silent_and_stale_results_are_discarded() {
    let cancel = CancelToken::new();
    assert!(
        query(
            Command::new("/nonexistent/commander-test-git"),
            &cancel,
            QUERY_TIMEOUT
        )
        .is_none()
    );
    let mut slow = Command::new("/bin/sleep");
    slow.arg("10");
    let started = Instant::now();
    assert!(query(slow, &cancel, Duration::from_millis(40)).is_none());
    assert!(started.elapsed() < Duration::from_secs(2));
    cancel.cancel();
    assert!(query(Command::new("git"), &cancel, QUERY_TIMEOUT).is_none());

    let mut state = PaneGitState::default();
    let old = VPath::from("/old");
    state.prepare(Some(old.clone()));
    let cancel = CancelToken::new();
    state.inflight = Some((old.clone(), cancel.clone()));
    state.prepare(Some(VPath::from("/new")));
    assert!(cancel.is_cancelled());
    // Returning to the old path still must not accept its cancelled query.
    state.prepare(Some(old.clone()));
    state.finish(
        &old,
        Some(GitStatus {
            branch: "stale".into(),
            ..GitStatus::default()
        }),
    );
    assert!(state.info.is_none());
    assert!(state.inflight.is_none());
}

#[track_caller]
fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "Git footer timed out at {}",
            std::panic::Location::caller()
        );
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(2));
    }
}

fn snapshot(window: &adw::ApplicationWindow, name: &str) {
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(2));
    }
    let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") else {
        return;
    };
    let child = gtk::prelude::GtkWindowExt::child(window).unwrap();
    let node = crate::app::ux_tests::snapshot_node(&child);
    window
        .renderer()
        .unwrap()
        .render_texture(node, None)
        .save_to_png(
            Path::new(&directory)
                .join("snapshots")
                .join(format!("{name}.png")),
        )
        .unwrap();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_pane_git_tracks_each_directory_and_fits_quietly_in_the_footer() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let left = fixture.path().join("Commander");
    let right = fixture.path().join("Design-library");
    initialize(&left, "main");
    initialize(&right, "feature/refine-navigation");
    std::fs::write(left.join("notes.txt"), "changes\n").unwrap();
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let mut session = SessionState {
        dual_pane: true,
        sidebar_visible: false,
        preview_visible: false,
        window_width: 1320,
        window_height: 720,
        ..SessionState::default()
    };
    session.left.view_mode = PaneViewMode::List;
    session.right.view_mode = PaneViewMode::List;
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(VPath::from(left.as_path())),
                right: Some(VPath::from(right.as_path())),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(session),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    wait_until(|| {
        app.widgets().panes[0].git.root.is_visible() && app.widgets().panes[1].git.root.is_visible()
    });
    assert_eq!(app.widgets().panes[0].git.branch.text(), "main");
    assert_eq!(app.widgets().panes[0].git.summary.text(), "*");
    assert_eq!(
        app.widgets().panes[1].git.branch.text(),
        "feature/refine-navigation"
    );
    assert!(!app.widgets().panes[1].git.summary.is_visible());
    for (appearance, name) in [
        (AppearanceMode::Dark, "git-footer-dark"),
        (AppearanceMode::Light, "git-footer-light"),
    ] {
        apply_appearance(appearance);
        snapshot(app.widget(), name);
    }

    // A branch switch outside Commander refreshes even though the folder's files are unchanged.
    git(
        &left,
        &[
            "switch",
            "-c",
            "feature/a-very-long-branch-name-for-narrow-file-panels",
        ],
    );
    wait_until(|| {
        app.widgets().panes[0]
            .git
            .branch
            .text()
            .starts_with("feature/a-very-long")
    });
    assert_eq!(
        app.widgets().panes[1].git.branch.text(),
        "feature/refine-navigation"
    );
    app.widget().set_default_size(720, 680);
    // GTK may clamp to the existing toolbar's minimum width.
    wait_until(|| app.widget().width() < 1000);
    apply_appearance(AppearanceMode::Dark);
    snapshot(app.widget(), "git-footer-narrow-dark");
    apply_appearance(AppearanceMode::Light);
    snapshot(app.widget(), "git-footer-narrow-light");
    let widgets = app.widgets();
    assert_eq!(
        widgets.panes[0].status.text(),
        "1 item · Focus on notes.txt"
    );
    assert!(!widgets.panes[0].status.layout().is_ellipsized());
    assert_eq!(widgets.panes[1].status.text(), "1 item");
    for pane in &widgets.panes {
        assert!(pane.git.root.width() < 290, "Git context must stay compact");
        assert!(
            pane.status.width() > 120,
            "item/selection status keeps room"
        );
    }
    drop(widgets);

    app.emit(AppMsg::NavigateExact(
        PaneId::Left,
        VPath::from(fixture.path()),
    ));
    wait_until(|| !app.widgets().panes[0].git.root.is_visible());
    assert!(app.widgets().panes[1].git.root.is_visible());
    app.emit(AppMsg::NavigateExact(
        PaneId::Left,
        VPath::from(left.as_path()),
    ));
    wait_until(|| app.widgets().panes[0].git.root.is_visible());
    app.emit(AppMsg::NewTab(PaneId::Left));
    app.emit(AppMsg::NavigateExact(
        PaneId::Left,
        VPath::from(right.as_path()),
    ));
    wait_until(|| app.widgets().panes[0].git.branch.text() == "feature/refine-navigation");
    app.emit(AppMsg::SelectTab(PaneId::Left, 0));
    wait_until(|| {
        app.widgets().panes[0]
            .git
            .branch
            .text()
            .starts_with("feature/a-very-long")
    });
    app.widget().close();
}
