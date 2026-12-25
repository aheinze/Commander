# Release checks

Run these checks against the exact working tree that will be packaged. A passing
build alone does not validate file operations or native interactions.

## Automated gates

```console
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
python3 -B -m unittest discover -s packaging -p 'test_*.py'
python3 scripts/test-native.py --backend wayland
cargo build --release --package dualpane-app --locked
```

The CI workflow runs automatically on pushes to `main` and pull requests, and can
also be started manually. It cancels superseded runs on the same branch and retains
native regression artifacts on failure. Both jobs use Ubuntu 24.04; the headless
job runs the checks below plus real FTP/SFTP fixtures and performance gates.

The native runner requires Python 3, `dbus-run-session`, GNU `timeout`, and Mutter
with headless Wayland support. `--backend x11` instead uses Xvfb, `xvfb-run`, and
`xauth`. Build dependencies are the same GTK/libadwaita dependencies as the app.
An existing `PKG_CONFIG_PATH` is honored.
The terminal rendering regression also requires a color emoji font, such as
Noto Color Emoji (`fonts-noto-color-emoji` on Debian/Ubuntu).

Every ignored app test is discovered automatically, except the FTP and SFTP integration
tests run by the separate loopback fixtures below. Each native test receives its own process,
display, private D-Bus session without host service activation, and temporary XDG
runtime. Configuration, cache, state, logs, and screenshots are isolated under a
new `target/native-tests/` directory, including a private copy of the test executable
so concurrent Cargo builds cannot replace it mid-run. Tests do not load the developer's Commander
session. Use `--filter search` to select names, or `--timeout 180` on a slow host.
An empty test selection fails. `results.json` records each exit status and duration;
CI uploads these artifacts even when a regression fails.

The native suite checks selection/reveal in all three views, Favorites labels,
Miller keyboard targeting in ancestor columns, filename type-ahead and repeated
matches, live refresh, filtering, selection commands, and focus/selection restoration
across tabs (including empty/error columns and Left/Up navigation),
activity controls (including low-space recheck, override, and cancellation),
reviewed Recovery retries after restart (including stale-record rejection), archive round trips, archive panel edits (copy/paste/drop, folder trees, rename, removal, conflicts,
recovery copies, undo/redo across restarts, recovery restoration, shared action
availability, and tab refresh), archive folder browsing (nested archives,
tabs, session restore, copy out, cancellation, and read-only inspector state),
secure-delete review and cancellation, captured selections, stale-file rejection,
and overwrite verification with disposable fixtures,
live filesystem updates, previews, remote
connection forms, saved remote editing, custom names and offline persistence,
cancellable connection attempts (stale results, tab/pane ownership and timeout),
close confirmation and bounded shutdown with a stalled worker, terminal tabs,
bundled icons, large search results, comparison
and sync review, settings Cancel/Apply, keyboard capture and conflict reassignment, shortcut persistence,
About diagnostics, tab folder menus (including inactive tabs, both panes, selection isolation,
and deferred archive/delete confirmations), formatted Markdown and heading links,
per-pane Git status (external branch changes, tab switches, non-repository folders,
and compact footers in light and dark appearances),
the window, menus, and dialogs in German (texts that are cut off or left in English),
and both modern and GTK 4.14-compatible stylesheets. It runs
separately from `cargo test`, because GTK must initialize on one thread per process.

For the 100,000-entry latency gate, generate a new fixture once, then reuse it:

```console
cargo xtask gen-fixtures --root target/fixtures/flat-100k --files 100000 --files-per-directory 100000
cargo xtask check-m1-budgets --root target/fixtures/flat-100k/bucket-000000
```

## Release update checks

`cargo test --package dualpane-app updates::tests --locked` covers semantic version
ordering, stable-only selection, ETag reuse, rate-limit backoff, unsigned releases,
Ed25519 signature verification, architecture/glibc selection, corrupt downloads,
cancellation, destination-file races, detection of the installed format, AppImage
replacement, and what the administrator's side refuses to install. Packaging tests also reject mismatched
signing keys, incomplete inventories, and changed assets before signing.

Run `python3 scripts/test-native.py --backend wayland --filter gtk_updates` for the
About update controls, progress/error states, skipped versions, and cancellation
on dialog closure. These tests use fixtures and never contact GitHub or launch an
installer.

Run `python3 scripts/test-updates.py` after changing how packages are installed. In
disposable Fedora, Ubuntu, and Arch containers, it installs an update through the real
PolicyKit and package managers, and checks that a refused request and a changed package
leave the installed version alone. The first run downloads the images and prepares
`localhost/commander-update-*:dev`; later runs reuse them. `--only fedora` runs one
distribution.

Before publishing, configure the signing key described in the
[packaging guide](../packaging/README.md#update-signing-key), then check a signed
release from a previously installed build: install the update from Settings, restart,
and confirm the version. Also verify a saved package with `sha256sum -c SHA256SUMS`.

## Search guarantees

Search retains accessible matches when a child folder, file, or directory entry
cannot be read. An error toast reports incomplete coverage and the first error,
with Copy preserving the full diagnostic. The inline status retains the result
count and search progress. An inaccessible root or invalid query produces an
error toast instead of reporting an empty successful search.

New searches append batches as they arrive. Completion sorts by path and
retains selections. Repeat a search with the Wildcards chip and check that
enabling Contents or Regex turns off Wildcards. Results are capped at 10,000
with an explicit limit toast. All matches remain accessible through a virtualized
list. Type, extension, size, and date filters run before content reads.
Content scans default to 8 MiB per file and allow up to 64 MiB. Larger files
and binary files are skipped. Symbolic-link entries can be included, but linked
directories are never traversed. Stop and dialog closure invalidate late batches
and completions. Content reads check cancellation at least every 128 KiB.
A filesystem call already blocked in the OS must return first.

## Sidebar group regressions

Run `python3 scripts/test-native.py --backend wayland --filter gtk_sidebar` after
changes to sidebar groups. It covers saved collapsed state, keyboard ownership,
independent add controls, refreshed devices and favorites, and context menus.
Collapsed content must not take keyboard focus; Trash and section headers remain
reachable. The session round-trip and legacy-session tests cover state persistence
and expanded defaults for older sessions.

## Notification regressions

Run `python3 scripts/test-native.py --backend wayland --filter gtk_toasts` for the
shared notification gate. It checks replacement of inline pane errors, plain-text
rendering, redraw suppression, the four-toast queue, error priority, full diagnostic
copying, compact Unicode text, dialog overlays, debounced field validation, recovery
actions, and timeout dismissal. Light/dark and compact-dialog screenshots are saved
with the test artifacts. The current field tooltip must survive toast dismissal
and clear once the value is valid; closing a dialog must not emit late validation.

Exercise errors in search, comparison, previews, remote forms, settings updates,
custom tools, and recovery when changing those flows. Confirm feedback stays visible
above the active dialog and does not add inline error or information rows. Normal
counts/progress, static instructions, durable reports, and safety confirmations
must remain available. Keep the affected native workflow tests in the release gate.

## Reviewed folder synchronization

Run Compare directories from the command palette with the two pane folders open.
Choose the source direction, optionally compare file contents with SHA-256, and
review the complete action list before applying it. Update keeps destination-only
items. Mirror offers to move them to Trash. Checked type conflicts and unsupported
entries block Apply. Uncheck them and verify that unrelated changes can proceed.

Run `python3 scripts/test-native.py --backend wayland --filter gtk_compare`.
Check that folder selection updates its children and space totals, that changing
filters preserves checked changes, and that **Clear all** also clears hidden rows.
Open a side-by-side comparison, close it, and verify the selection is intact.
Save and reload a profile from another folder pair. Check that the saved paths
and rules return and no files change before Apply.

Metadata comparison uses file sizes and modification times. Content comparison
also detects different bytes with identical sizes and timestamps. Directories are
compared by their children; symbolic links by their targets, without traversal.
Unreadable entries fail the comparison rather than producing an incomplete plan.

Apply rechecks the reviewed snapshot before making changes and checks each target
again before its operation. Identical/nested roots and redirected parent symlinks
are rejected. Copies use staged writes, content verification, durable writes, and
retained replacement backups through the operation engine. Mirror removals run
after copies and recheck directory contents before moving them to Trash. Confirm
that a nested excluded or unchecked file survives while selected siblings move to
Trash, in both directions. Internal recovery files also prevent whole-folder removal.

A sync is not a transaction across the whole tree. On failure or cancellation,
already completed actions remain applied and the status reports how many finished.
Compare again before retrying. Snapshot checks reduce stale-plan risk but do not
lock the filesystem against other processes. Cancellation waits for an in-flight
filesystem call to return.

## Transfer failure and remote integration checks

Workspace tests inject disk-full errors, connection loss, flush/sync errors,
cancellation, and a process exit during copying. They cover replacement copies,
cross-device moves, readable nonseekable streams, readable recovery journals, and
retrying interrupted jobs. Assertions check source/original preservation and
temporary-file cleanup where the process is still alive.

The real FTP fixture additionally checks authenticated and anonymous mounts,
rejected credentials, opening a requested subfolder, a verified copy, and stopping
the server during a larger copy while preserving the original destination:

```console
python3 -m venv target/ftp-venv
target/ftp-venv/bin/pip install pyftpdlib==2.1.0
target/ftp-venv/bin/python -B scripts/test-ftp.py
```

Install the distro's GVfs FTP backend, GVfs FUSE bridge, FUSE 3, and D-Bus first
(Ubuntu: `gvfs gvfs-backends gvfs-fuse fuse3 dbus-daemon python3-venv`). The fixture
binds only to loopback, uses throwaway credentials and files, and starts a private
D-Bus session with service activation for GVfs. It unmounts only its own FUSE
mount. Logs and result JSON go to a new `target/ftp-tests/` directory. These two
tests are also enabled in CI.

SMB, AFP and WebDAV run against Samba, Netatalk and WsgiDAV in a disposable Fedora
container whose ports are published on loopback only:

```console
python3 -B scripts/test-remotes.py
```

Each protocol mounts through GVfs and its FUSE bridge in a private D-Bus session,
checks that a wrong password is refused, uploads a nested tree with a non-ASCII
name, replaces it in place, lists it, downloads and compares every byte, and deletes
it. GVfs ignores the port in AFP addresses, so AFP needs port 548. Rootless Podman
cannot publish it on the host; AFP then runs in a Fedora client container that shares
the servers' network namespace and mounts through its own GVfs and FUSE (it needs
`/dev/fuse` and runs the host-built test binary, so build on a system no newer than
Fedora 44). CI uses rootful Docker, which publishes the port. Logs, server output and
result JSON go to `target/remote-tests/`. Install the GVfs SMB, AFP and WebDAV
backends and Podman or Docker first.

Administrator access runs against the real GVfs admin service and PolicyKit in the
same Fedora client image:

```console
python3 -B scripts/test-admin.py
```

Three disposable containers without a network each use a PolicyKit policy of their own:
one grants access, one refuses to start the service, and one refuses every later step.
The test runs there as an ordinary user, so it never asks for or uses administrator
rights on the host. It checks owner, group, mode, access lists, timestamps and contents
after copying, replacing, moving across filesystems, renaming, editing, changing the
owner and deleting, and that a refusal changes nothing. Eight threads also use the
service at once, because GVfs 1.60 crashes the program unless Commander keeps one of
its files open. Containers need the `DAC_READ_SEARCH` capability for GVfs's service.
Logs and result JSON go to `target/admin-tests/`. This check is not part of CI.
Run `python3 scripts/test-native.py --backend wayland --filter gtk_refused` for the
offers, dialogs and job cards, which use a stand-in for the administrator.

Before a release, also confirm one real prompt on a desktop: create a folder in `/opt`,
delete it again, and dismiss the prompt once.

The SFTP fixture uses the installed OpenSSH server and GVfs SFTP/FUSE backends:

```console
python3 -B scripts/test-sftp.py
```

It starts an unprivileged server bound to loopback with throwaway SSH keys, pins
that server's host key, and supplies a private SSH configuration through a wrapper.
The default loopback mode never reads or changes the user's SSH configuration or
known-hosts file. Each scenario uses a private D-Bus session and FUSE mount, cleaned
up afterward. Install
`openssh-server` and `openssh-client` alongside the GVfs dependencies above, and run
as a normal user. Logs and result JSON are saved under `target/sftp-tests/`.
The fixture moves a nested folder with spaces, a literal backslash, hard-linked
files, and subsecond timestamps to SFTP, browses it, verifies a copy back to local
storage, and permanently removes only its disposable remote folder.
A private loopback proxy also drops connections during uploads and downloads,
then reconnects and retries from durable Recovery records. These checks preserve
unfinished move sources and existing destination contents, and reuse completed
transfers even when GVfs changes inode IDs after remounting. Further scenarios
stall directory I/O through the full 30-second listing timeout, cancel a blocked
listing without joining its worker, and cancel a stalled upload without publishing
partial contents once I/O returns. Kernel filesystem calls themselves are not
forcibly interrupted. Use `--filter disconnect` to run only reconnect scenarios.
Another scenario replaces files in an existing nested remote tree (contents, a file
turned folder and a folder turned file, Unicode names), then downloads onto and moves
onto existing trees, and deletes files, a folder and the tree, checking the server's
copy directly. Undoing that replacement deletes the new copies (SFTP has no trash) and
restores the server tree exactly; it also checks undo of a plain copy, undo and redo
of a replacing move, and that discarded history deletes every retained backup.
Three more browse a large folder: GVfs reports one shared inode for most of its files,
so selecting one must not select others; sorting by size and date must cover rows that
were never shown; and rechecking an unchanged folder must report no change. All nine
loopback scenarios run in CI.

To check an actual server using an existing key/agent and verified host key:

```console
python3 -B scripts/test-sftp.py --remote user@host --browse /absolute/remote/folder
```

This explicit mode uses the user's SSH configuration. It creates a new
`/tmp/commander-sftp-*` directory on that server for the round trip and removes
that exact directory afterward. The optional `--browse` directory is listed
read-only. Connection faults are never injected into real-server traffic. Check
the cleanup message and test logs; this mode requires permission to create a
temporary directory on the server.

SFTP contents bypass GVfs's FUSE bridge, where every block waits for its own round
trip (about 1.5 MB/s up and 6 MB/s down at 20 ms of latency). Between a local folder
and SFTP, files from 256 KiB (uploads) or 1 MiB (downloads) use GVfs push/pull,
smaller files are created and written in one GIO stream, and reads, verification
included, run up to 16 ranged GIO streams at once. Measured against a loopback
OpenSSH server with 20 ms of added round-trip time, verified uploads reach about
21 MB/s, verified downloads 23 MB/s, and 1000 small files upload at 14 per second
(`cp` through FUSE: 9). Without GIO's GVfs client (`GIO_USE_VFS=local`, a missing
module) and for every other protocol, transfers keep the FUSE path. The SFTP round
trip asserts which path each file took and that modification times arrive.

GVfs's FUSE bridge implements no `fsync`, and the kernel reports success for it, so
durable transfers cannot force remote data to stable storage. Errors GVfs hits while
closing a remote file never reach the caller either. Transfers therefore always verify
by reading every byte back; on remotes, that read-back is the integrity check.
Background refreshes keep a stalled folder's last rows and do not start another
listing while an earlier one is still blocked in the kernel. A saved remote's folder
whose mount is gone when it is listed (restored after a restart, or reopened from
history) is reconnected once from its saved address, then reopened; both panes share
one connection. A mount that disappears while Commander runs moves its panes away
instead, because GVfs reports an unmount from another app like a dropped connection.

Workspace regressions also cover stalled listing open/enumeration, cancellation
without joining blocked I/O, symlink-safe recursive permissions, permission removal
in child-first order, terminal shutdown with SIGHUP ignored, and non-UTF-8 session
paths/selections. The native suite verifies lossless right-click targets, remote
polling, and frozen targets in permanent-delete confirmations. Its Column-view
error/retry fixture uses denied permissions so it cannot race the watcher that
closes a deleted branch.

## Clean native package lifecycle

Build on the Ubuntu 24.04 baseline with `release.py`, then build a second revision
of the same binary to exercise the package manager's upgrade path:

```console
python3 release.py --formats deb,rpm --revision 1 --output target/packages-r1
python3 release.py --formats deb,rpm --revision 2 --output target/packages-r2
python3 -B scripts/test-packages.py --initial target/packages-r1 --upgrade target/packages-r2 --output target/package-checks
```

The runner uses rootless Podman by default; `--runtime docker` uses Docker. It
checks checksums, installs real dependencies in fresh Ubuntu 24.04 and Fedora 44
containers, launches under Xvfb, validates desktop/icon files, upgrades, launches
again, and removes the package while checking user-config retention. CSS parser
errors, invalid negative widget sizes, and critical runtime errors fail the launch check. All package installation
happens inside disposable containers. The output directory must be new; logs and
`results.json` record the distribution, image, duration, and exit code.

The release workflow runs this gate on both target architectures before publishing.
Containers exercise dependency resolution and package lifecycle; they do not
replace full desktop-session, graphics-driver, or older-version data-migration tests.

## Before a public release

Use [the packaging workflow](../packaging/README.md) to build and verify artifacts
for each supported architecture. Validate install, launch, upgrade, and uninstall
on clean machines for each claimed distribution; a developer-host build does not
cover dependency resolution on those systems. Check the packaged app's icons,
previews, keyboard navigation, and persistence in both supported desktop sessions.

In each session, start a copy that takes over five seconds and switch to another
application. Check that the desktop's notification names Commander with its icon and
that clicking it brings the window forward. The native suite only covers the messages.

Run the FTP, SFTP and SMB/AFP/WebDAV fixtures. NFS still needs a manual check
against a disposable export, including a connection lost during transfer. Keep remote integration and clean installation
results attached to the release being approved. These checks are not replaced by
the self-contained native suite.

Archive password interoperability uses an independent 7-Zip reader/writer. With
`7z` installed, run `cargo test -p dualpane-app --locked encrypted_archives_interoperate_with_7zip -- --ignored`.
The native archive tests cover password confirmation, wrong-password retry,
cancellation, creation, extraction, and encrypted edits followed by undo.
