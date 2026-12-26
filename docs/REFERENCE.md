# Commander reference

Detailed usage, implementation notes, file-operation behavior, and development
commands. For a product overview and quick start, see the [README](../README.md).
Commands and file paths below assume the repository root.

## Workspace

- `dualpane-core`: shared domain and cancellation primitives
- `dualpane-vfs`: virtual filesystem seam and local implementation
- `dualpane-engine`: cancellable file-operation jobs
- `dualpane-index`: directory snapshots, sorting, filtering, and watch diffing
- `dualpane-thumbs`: thumbnail scheduling and caches
- `dualpane-platform`: the sole home for platform-specific code and audited `unsafe`
- `dualpane-app`: Relm4 application and binary
- `xtask`: repository automation and fixture generation

The domain, VFS, engine, and index crates remain independent of GTK and can be built
and tested without a display server.

## Developer commands

```console
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask i18n
cargo xtask gen-fixtures
cargo xtask check-m1-budgets
cargo run --release --package dualpane-app
```

Run `python3 scripts/test-native.py --backend wayland` for isolated native interaction
regressions, including the tests normally ignored by `cargo test`. Logs and screenshots
are saved under `target/native-tests/`. See [release checks](RELEASE_CHECKS.md) for
dependencies, performance gates, and the installation/remote checks needed before release.

For everyday development, `./dev.sh` launches the current working tree using the
fast debug profile. Use `./dev.sh --release` for realistic performance, or place
Commander arguments after `--`, such as `./dev.sh -- --left /tmp`.

`cargo xtask i18n` collects the texts of the program for [translation](../po/README.md).
Run it after adding or changing a text.

`cargo xtask gen-fixtures` creates `target/fixtures/large-tree` atomically. Pass
`--root`, `--files`, `--files-per-directory`, or `--payload-bytes` to override its
deterministic defaults. It refuses to overwrite an existing path.

The M1 latency gate expects one flat 100k-entry directory. Generate it and run the
release-mode checks with:

```console
cargo xtask gen-fixtures --root target/fixtures/flat-100k --files 100000 --files-per-directory 100000
cargo xtask check-m1-budgets --root target/fixtures/flat-100k/bucket-000000
cargo bench --package dualpane-benches --bench index_pipeline
```

## Settings and keyboard customization

Open Settings from the command palette or the main menu. Workflow controls restore
previous tabs on startup, keep folders first, browse archives inside Commander, and
choose parallel or sequential transfers. Context menu tools are available from the
same page.

The Keyboard page lets you switch between Classic and Modern profiles, search
commands, and record a replacement shortcut. A conflict names the action currently
using the key; Assign moves that shortcut while preserving its other bindings.
Remove leaves an action unassigned. Reset restores defaults for the selected profile.
Tab navigates the recorder, Enter assigns a captured key, and Escape cancels.
Custom bindings apply in the file panes; text fields, dialogs, and terminals retain
their own navigation. Overrides are saved to the existing `keymaps.toml` file.

Appearance includes color themes and switches for the inspector's folder-size
scans and Git information. History controls recent-location recording and its
limit, with a clear action. This only affects the Recent list; tabs, per-folder
state, bookmarks, workspaces, and operation recovery are separate. Disabling tab
restoration starts in Home on the next launch; explicit `--left` and `--right`
paths take precedence.

### Text size

Settings → Appearance → Text size draws all text between 80% and 200% of its normal
size, including menus, dialogs, text previews, and the terminal. It takes effect when
you choose Apply. List columns, grid cards, and dialogs grow or shrink with the text,
and column widths you have set keep their proportions. Icons, thumbnails, and PDF pages
keep their size, and so do the sidebar and the inspector, which you can drag wider. A
running program in the terminal is told about its new number of rows and columns.

`Ctrl++` and `Ctrl+-` go to the next larger or smaller size at once, and `Ctrl+0`
returns to 100%. The keys on the number pad work too. In the Modern profile, where
`Ctrl++` and `Ctrl+-` select and deselect by pattern, use `Ctrl+Alt++` and `Ctrl+Alt+-`.
They also work in the terminal and in text fields, but not while a dialog is open. In a
PDF preview they zoom the pages instead. Look for **text size** on the Keyboard page to
choose other keys.

### Language

Commander speaks English and German. It follows the language of the desktop, with
`LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, and `LANG` read as in other Linux programs. English
is used when there is no matching translation. Settings → Appearance → Language chooses
a fixed language instead. The choice takes effect the next time Commander starts.

Numbers and times follow the region of the desktop, not the language. An English
Commander on a system with German number formats shows 2,3 GiB. Names of months and
the order of a date belong to the language.

These texts stay as they are in every language:

- command-line help and command-line errors
- log files and the details copied from the About page
- the technical message of the system, such as the text under **Details** in an error
- names of formats, protocols, and commands

A few texts come from GTK itself, such as the menu of a text field. They follow the
desktop, not the setting. The translations are part of the program, so no language
package is needed. [Translations](../po/README.md) explains how to improve one or add
a language.

### Applying changes

Settings changes are staged until Apply. Cancel or closing the dialog discards them.
About shows the app version, creator profile, license, platform and runtime versions,
source/issue links, and a Copy details button that excludes paths and personal data.
**Check for updates** checks stable GitHub Releases on request. Newer releases show
release notes and compatible package downloads when the release signature can be
verified.

**Install update** downloads the package that matches how Commander was installed,
checks its signed size and SHA-256, and installs it. An AppImage is replaced in place
and keeps its file name, so shortcuts continue to work. Debian, RPM, and Arch packages
go through `apt-get`, `dnf`, or `pacman` after the system asks for administrator
access. **Restart Commander** then starts the new version; until you choose it, the
running version stays open. If an operation is still running, the usual question about
closing Commander appears first.

The button is missing when Commander cannot update itself: Flatpak and Snap
installations, source builds, image-based systems such as Fedora Silverblue, and
AppImages in a folder you cannot change. **Download…** saves a verified package to a
local folder for a manual installation instead.

Update checks, downloads, and **Skip this version** take effect immediately and
are separate from Apply/Cancel. Closing Settings cancels a check or download. An
installation that has begun continues, and its result appears in the main window.
The last successful check, API cache, rate-limit backoff, and skipped version are
stored in `updates.json` beside the session state. A manual check can revisit a
skipped version. Commander never checks for or installs updates
without being asked.
See the [packaging guide](../packaging/README.md#in-app-update-behavior) for signing
setup, compatibility, cancellation, and temporary-file limits.

## Appearance

The interface uses flat surfaces, compact controls, and a shared type scale across
file panes, the sidebar, menus, dialogs, and the inspector. All text in the file
panes uses monospace, including names, metadata, headers, paths, tabs, and status
labels in List, Grid, and Column views. Source previews and terminals also use
monospace text. File and terminal tabs use compact rounded pills, fine outlines,
and a soft active fill. An accent line identifies the active pane. An outline
shows keyboard focus, a tinted background shows selection, and a check marks
files in a batch.

Ordinary single selection follows keyboard focus in all three views.
Ctrl/Shift-click, Shift+arrows, Insert/Shift+Space, Select All, and glob selection
mark files for batch operations. Marks stay in place as focus moves, even when
only one marked file remains. A plain click returns to ordinary selection.
Drag files to move or copy them. Dragging across rows or tiles in a file pane
or across search results does not draw a selection rectangle.

Hold dragged files still over a folder, tab, breadcrumb, or sidebar place for
0.8 seconds to open it, then continue to a folder inside or drop them there. Move
the pointer a little before the next folder can open. The dragged folders
themselves never open. A sidebar place opens in the active pane. Cancelling the
drag leaves the pane in the folder that opened. Only the place that would
receive the files is highlighted.

Each pane's status bar shows its item count, the number selected or marked,
and their total size. Click the summary to review the selection in display order.
Choose a file to focus it without opening it or changing the marks. The previous
and next arrows wrap around the marked items. In narrow panes the footer gives
the selection priority over the folder count, and the arrows are inside the
review menu. The × button clears the selection in that pane. With no selection,
**Focus on** names the item that file commands will use in the active pane.

Light and dark appearances share the same layout. Automatic color themes continue
to follow the desktop palette; the built-in palette uses neutral surfaces and a
restrained blue accent.

List and Column views use faint alternating row backgrounds that follow the text
palette in light and dark themes. Hover, selection, and keyboard focus take
precedence. Grid keeps a uniform background. Long filenames shorten in the
middle so you can still see the extension. Hover over a name for the full path.

If a folder fails to load, choose **Try Again** in the affected pane or open
**Details** to read or copy the error. A filter with no matches offers **Clear
filter** in all three views.

Controls use bundled Lucide outline icons. List, Grid, Columns, search, and preview
fallbacks share distinct folder, source, document, image, audio/video, archive,
spreadsheet, and other file-type symbols with muted theme-aware accents. Icons are
embedded in the executable and cached by GTK; file classification uses names only,
with no additional metadata reads. The bundled licenses and pinned source are in
`crates/app/assets/icons/`. Building the app requires `glib-compile-resources`
from the GLib development tools alongside the GTK/libadwaita development packages.

Each file panel's status bar has a terminal button on the right. It opens a new
terminal tab in that panel's current folder, reveals the terminal panel, and
focuses the new session.

The terminal supports Unicode and color emoji through the system's font fallback.
Install a color emoji font such as Noto Color Emoji to display them. Skin tones,
flags, keycaps, and joined emoji stay together in two terminal columns, including
when output arrives in separate chunks. Selecting either half copies the whole
emoji. Text presentation and ordinary combining accents are also preserved.

In Git working trees, each panel's status bar also shows a muted branch indicator
for its current folder, following tab changes and the last column. `*` marks
uncommitted changes, or `!` marks merge conflicts; nonzero `↑` and `↓` counts show
commits ahead of and behind the locally known upstream, without fetching. Hover
for the full branch name, working-tree status, and tracking details. The indicator
stays hidden outside repositories, when Git is unavailable, or when a query is
unsupported or fails. Narrow panes hide the free-space label first, then the
branch name. Hover over the Git icon to see the branch in either layout.

Looking at a folder or file never runs programs that the repository's own settings
name, such as hooks, filters, or a file system monitor, and never contacts a remote.
Filters from your own Git settings still apply. Uncommitted changes inside a submodule
are not counted, and items inside archives show no Git information.

Dead keys, the Compose key, and input methods work as in other text fields. A paste
types text, tabs, and line breaks only; other control characters are left out. When a
program prints faster than the window can show, the terminal slows the program down
instead of collecting its output in memory.

Full-screen programs such as `btop`, `tmux`, `less`, and those built on ncurses draw
as they do in xterm, including line-drawing characters, scroll regions, and repeated
characters. The terminal answers when a program asks for the cursor position, the
size, the terminal's name and version, supported modes, or the text and background
colors, so programs can match a light or dark theme. It never reports titles or
clipboard contents. Mouse clicks and scrolling are not passed on to programs yet.

Terminal tabs retain visible close buttons. New and selected tabs scroll into
view; arrows and mouse-wheel scrolling keep additional tabs reachable. Tabs with
the same folder name show a session
number. Hover over a tab to see its folder. Hiding the panel keeps its sessions
running. The terminal options menu includes **Close all terminals**.

Closing a terminal, all terminals, or the window asks first when that would stop a
command, and names it. On Linux this covers the command in front as well as stopped
and background jobs. A shell that waits for input closes right away. An SSH tab
always asks, because Commander can't tell what runs at the other end.

With the terminal focused, press **Ctrl+Shift+F** or click the magnifying glass to
search the current screen and up to 10,000 rows of scrollback. The search ignores
case and follows text across soft wraps. It highlights the newest match first.
Use **Shift+Enter** for the previous match, **Enter** for the next, and **Esc** to
return to the terminal. Changing tabs closes the search.

Local terminal tabs support these shortcuts and actions.

- **Ctrl+click** a path to open a folder or select a file in the active pane.
  Relative paths use the shell folder. Quoted paths, escaped spaces, `~/` and
  locations such as `src/main.rs:42:8` are supported.
- Drop files onto the terminal to insert shell-quoted paths. The terminal options
  menu also offers **Insert cd to active folder**. Both leave the command line
  ready to review. Press **Enter** to run it. Paths with control characters or
  invalid UTF-8 cannot be inserted.
- On Linux, **Follow shell folder in active pane** synchronizes the pane with the
  shell folder immediately and as you change directories. The setting is per tab
  and starts off. Only the visible active tab can move the pane. Tracking reads
  the local shell's working directory through `/proc` and requires no shell setup.
  SSH tabs opened from SFTP locations support scrollback search only.
Closing a terminal tab shuts down and reaps its shell in the background, including
shells that ignore the initial hangup signal, without blocking the window.

## Notifications

Errors, information, and completion feedback appear as dismissible toasts above
the main window or active dialog. Errors stay for 10 seconds; information and
success for 5 seconds. Action toasts stay for 10 seconds. An error first says what
did not work, then why and what to try. **Details** appears when a toast leaves
something out: it opens the original message, with **Copy Details** for bug reports.
**Undo** restores a removed custom action, and **Options** opens remote connection
recovery choices. Long text wraps and has a full-message tooltip. Jobs, folders that
can't be opened, and dialogs describe errors the same way.

The shared queue retains at most four toasts and protects errors from information
traffic. Repeated messages and unchanged model state do not flood the screen.
Field validation waits briefly while typing; its tooltip and accessible description
retain the current error after the toast closes. Counts, progress, metadata, static
instructions, durable reports, and safety confirmations remain in the interface.
See the [notification design](notifications/DESIGN.md) for behavior and appearance
rules; the implementation lives in `crates/app/src/app/notifications.rs`.

## Toolbar navigation

The top bar provides Back, Forward, Parent folder, and Refresh controls. Back and
Forward are disabled when no history is available. Refresh shows a spinner while
the active pane loads or filters files. The folder title follows the active pane,
including the last Miller column.

To edit the location of a pane, click the pencil after the path above its files. For
the active pane you can also click the folder title or press **Ctrl+L**.

Drag the empty space beside the folder title or the sidebar's window controls to
move the window. These areas also support the desktop's standard titlebar gestures,
including double-click to maximize or restore and right-click for the window menu.

New groups folder, file, archive, and tab creation. The current view menu selects
List, Grid, or Columns and toggles hidden files for the active pane. Its density
setting applies to both panes and is saved between sessions. **Comfortable** is
the default. **Compact** fits more rows or grid cards into the same height.

Layout controls the locations sidebar, second file pane, inspector, terminal,
and panel orientation.
**More** starts with the command palette and file tools, including Batch rename,
Find duplicate files, and both comparison tools. File operations, Recovery, and
Settings follow.
Toolbar menus show the primary shortcut from the current keymap. Hover over
a command to see all its bindings.

The sort button beside the breadcrumbs offers Name, Size, Modified, Type, and
a Descending toggle. In List view, click a column header to sort or click it
again to reverse the order. The sort menu keeps Type available even when its
column is hidden, and groups files by the type that column shows. Sorting by Size or Modified reads the details of every file in
the folder first, so large remote folders take longer to open in these orders.

Dates show the time where it tells files apart: **Today, 14:32** for today, day
and time for about the last half year, and day and year for anything older.
Hover over a date in the list to see it in full.

The docked inspector narrows automatically to leave room for file panes.
Widening the window restores your preferred divider position. Drag the divider
to set a new preference.

Drag the sidebar divider to resize it, or double-click it to restore the
250-pixel default. Commander saves the width between launches and with saved
workspaces. On a smaller window, the sidebar temporarily narrows to leave room
for the file panes.

As you browse, the sidebar highlights the closest matching location in Places,
Favorites, Devices or Remote Storage. A collapsed group stays closed and marks
its heading instead. Recent shows the parent path when folder names repeat.

Drag an ungrouped favorite above or below another to reorder the shortcuts.
The insertion line shows where it will land. Dropping files onto a favorite
targets the folder itself. Hover over a favorite or focus it with the keyboard
to reveal removal controls. The menu also offers Move Up and Move Down.

Sidebar locations support right-click, the Menu key, and Shift+F10. Places,
favorites (including grouped favorites), recent folders, devices, connected
mounts, saved remotes, workspaces, favorite groups, and Trash use the same menu
surface, icon rows, focus styling, and separators as file menus. Arrow keys move
between available actions; Escape dismisses the menu.

Click a sidebar group heading to collapse or expand its contents. This works for
Places, Favorites, Devices, Remote Storage, Workspaces, Recent, and custom favorite
groups. Space or Enter toggles the focused heading; Left collapses and Right
expands it. Commander remembers these choices between launches. Header add buttons
remain available when collapsed and reveal the section when used. Empty sections
take up one heading row. Trash stays pinned below the groups. Its menu includes
folder actions and **Empty Trash**, which asks for confirmation.

Folder menus open the clicked location in the active pane, a new tab, the other
pane, or a new terminal, and copy its path. Favorites retain their rename,
reorder, and removal controls; groups offer adding the current folder and group
removal. Recent menus can add a favorite, remove an entry, or clear the list.
Device menus show mount and safe removal actions when supported. Saved remotes
offer connect, edit, forget, and copy address; mounted remotes offer disconnect.
Workspace menus open, update, rename, or remove the saved setup. Removing a
sidebar shortcut or history entry does not delete the folder it points to.

The toolbar, file and tab menus, command palette, keyboard commands, and file
drops share action availability rules. Archive actions use the same wording at
each entry point, including **Remove from archive…**. Unsupported archive commands
are omitted from context menus and the palette; disabled controls provide an
explanation in their tooltip. File changes remain unavailable while undo, redo,
or archive recovery is running.

File context menus put opening, copying, renaming, and Trash first. **More actions**
contains specialist tools, archives, tags, permanent deletion, and **Secure delete…**. Start typing to
search every available action, including those under More actions. Arrow keys move
between actions, Enter runs the focused action or first search result, and Escape
closes the menu without clearing the file selection. Menus adapt to the clicked
item or selection; **Paste into folder** uses the clicked folder as its destination.
**Open in terminal** on a folder, a file tab, or empty space opens a new terminal tab
there and keeps the terminals that are already open. The command palette offers the
same as **Open folder in new terminal** and **New terminal in the active folder**.
**Open with…** works on a single file or folder; folders list applications that open
folders, such as file managers, regardless of the folder's name. **Show all
applications** adds, by name, every other installed application that accepts files
or locations, such as a code editor that did not register for folders.

In Settings, **Manage Context Menu Tools…** opens a list of custom actions with
enable switches, editing, and removal with Undo. Add or edit an action using named
fields, a placeholder picker, a command preview, and file-type rules. Saved actions
and list changes apply immediately; unfinished edits can be cancelled.

**Filter** (**Ctrl+F**) narrows names in the active pane. The centered field
names the pane, using Top and Bottom for stacked panes. Each pane keeps its
own filter. Escape clears the focused filter and returns focus to the files.
**Search** (**Ctrl+P**) opens a separate search of the active folder and its
subfolders. Opening Search leaves the pane filter intact.

At narrow widths, the three-line Filter button opens the field on its own row.
It stays visible while focused or filtering. Resizing preserves the query and
text selection. Menu labels fold into icons as space runs out. In the most
compact layout, use the view menu for **Show hidden files**.

Opening a folder normally or in a new tab starts with no selected files, even if
files were selected on a previous visit. Back and Forward restore the selection
from the folder you left. Search results still select the specific file being revealed.

A link to a folder opens like the folder itself, and the location bar keeps the path
of the link. If the target of a link no longer exists, Commander says so.

Breadcrumbs open the exact folder you click, including in Columns. Clicking the
current folder keeps its selection and history intact. The parent-folder menu
keeps every ancestor reachable on deep paths and narrow panes. Location edits
survive background updates; Escape cancels the edit without clearing file selection.

Right-click a Favorite and choose **Rename…** to give the shortcut a custom label.
This also works inside favorite groups. Clearing the label restores the folder name;
the shortcut continues to open its original location.

Right-click a saved Remote Storage entry, or press Shift+F10 while it is focused, for
**Connect**, **Edit connection…**,
and **Forget connection**. Set an optional **Name** when creating or editing a
connection to label it in the sidebar, recent connections, and command palette.
The full address remains in the sidebar tooltip. Clearing Name restores the address
label; changing the address keeps the name. The editor restores the saved name,
protocol, server, port, folder, and username. **Save** updates the entry without
connecting; **Save and connect** also connects and can use a new password. Existing keyring passwords are
kept, and passwords never appear in the saved address. **Cancel** leaves the entry
unchanged.

Remote Storage shows the connection state beneath each saved name, including
connection attempts and disconnections. A saved connection and its active mount
share one sidebar row. The row keeps the
saved name, opens the saved folder, and stays highlighted within its subfolders.
Connected entries offer folder actions and **Disconnect**. Disconnecting keeps the
saved connection; **Forget connection** removes the shortcut while leaving the
mount connected. Other accounts, ports, and shares remain separate.

The sidebar updates automatically when devices connect, mount, or disconnect.
Mounted local drives show free space and a bar indicating used capacity when
the file system provides these values. The bar changes color at 90% usage.
Use the eject button beside a device to safely remove it, or unmount it when
hardware ejection is unavailable. Removing a drive includes its other mounted
volumes; the button's tooltip identifies this. Busy devices stay connected and
show a retry message. Tabs on a removed device return to Home.

## Column browsing

In Column (Miller) view, drag a column's right divider to resize it, or double-click
the divider to reset its width. Folder headers show item counts; ancestor selections
stay visible as you browse deeper. Single-click a file to preview it and double-click
or press Enter to open it. Ctrl/Shift-click supports multiple selections, and failed
folder loads include a Try Again action. The last column is the current folder for
paste, creation, cross-pane transfers, search, and terminals. The location bar shows
that folder; drops on a column target that column's folder.

Hovering over ancestor rows leaves the open columns and selection unchanged.
A single click opens a folder; clicking an already-open ancestor keeps its nested
branch in place.
Arrow keys, Enter, Home/End, range selection, Select All, and filename type-ahead
use the column with keyboard focus. Right enters its open child; Left returns to
its parent (or folds the branch when the first column has focus). The Up button
folds the deepest column. Repeating a filename's first letter cycles matches.

Refresh reloads the whole visible branch, retaining valid selections by name. Sorting
and hidden-file changes update the columns; filtering narrows the last column while
keeping ancestor folders visible. Missing branches are removed after refresh.
Column widths, expanded paths, selections, and scroll offsets survive restarts and
navigation between tabs/folders, including selections in ancestor columns and the
focused column. Sort and hidden-file preferences are restored when
returning to a folder. The chosen List, Grid, or Columns mode stays with the pane
across directory and tab navigation and is saved for the next launch.

When Commander renames a folder, tabs in both panes that show it or anything inside
it move to the new path with their cursor, selection, and Back and Forward history.
Tags inside the folder move too. Batch rename, undo, and redo do the same.

## Live folder updates

List, Grid, and every open Miller column update when files are created, edited,
renamed, or deleted by another application. The focused preview and Quick Look
reload after external edits. Updates retain surviving selections and scroll positions.
The keyboard cursor stays on its file here and when you sort, refresh, or show hidden
files; if the file is gone, it moves to the neighboring row. Typing a filter moves it
to the best match.

Native notifications are shared when panes show the same folder and batched for
200 ms. Snapshot updates, metadata reads, sorting, and filtering run on background
workers; ordinary changes read metadata only for the affected names. Content-only
updates reuse row storage and refresh only changed visible rows. Each pane has at
most one update worker, and event overflow requests a single fresh listing.

Only visible folders are monitored; reopening a hidden pane or tab refreshes its
contents. Remote folders and folders without native monitoring are checked every
five seconds while visible, without repeatedly retrying unsupported monitoring.
A check that finds no changes leaves the view alone, and one that does keeps
expanded folders, the selection, and the scroll position. Idle native watches do
not poll.

Folder listings that make no progress for 30 seconds stop with a message to refresh
or reconnect. Navigating away cancels the listing without waiting for a stalled
filesystem request; late results cannot replace the newly opened folder.

## Inspector and Quick Look

Use **Ctrl+I** to toggle the Inspector. It follows the cursor, even when other
items are marked for a batch operation. The marked count and total size stay
visible below the file actions. A marked folder's individual size comes from
the same scan as the pane footer. Expand or collapse General, Content,
Permissions and Git independently.

Copy path, Open with, Quick Edit and Properties apply to the displayed item.
Available actions depend on the file type and location. If loading fails,
use **Try Again** to reload the preview.

Press **Space** in a file pane to open Quick Look. With marks, Quick Look
starts on the focused mark or the first mark in display order. **←** and **→**
cycle through the marks without changing the batch. Without marks they move
one item at a time through the current list, grid or column. **Home** and
**End** jump to the first and last item in that set. **Enter** opens the
displayed item and **Esc** closes Quick Look. **Space** also closes it,
except during media previews where it toggles playback.

## PDF previews

The inspector and Quick Look display PDFs as a continuously scrolling document.
Fit-to-width follows the available space. Use the page field or previous/next
buttons to jump, and the bookmarks button to open the document's table of contents
when one is present. Zoom keeps your vertical reading position.

When the PDF is focused, use Ctrl+L to enter a page number, Ctrl++/Ctrl+− to zoom,
Ctrl+0 to fit the width, Alt+↑/Alt+↓ for adjacent pages, and Home/End for the first
or last page. Arrow keys and Page Up/Page Down scroll the document. Click the file
panel or use the configured Focus files shortcut to return to file navigation.

Rendering stays on a background worker with nearby pages cached and offscreen
page widgets released. PDF previews accept files up to 128 MiB and 10,000 pages;
each page raster is limited to four million pixels and a 4096-pixel edge. Text
selection, text search, OCR, and password-protected PDF previews are not supported.

## Spreadsheet previews

Excel (`.xlsx`, `.xlsm`, `.xlsb`, `.xls`), CSV, and TSV files open as read-only
tables in the inspector and Quick Look. Scroll in either direction, resize
columns, select and copy cell text, and choose a worksheet in Excel workbooks.
Column letters and row numbers preserve spreadsheet coordinates. CSV's first row
remains visible as data, so files without headers do not lose a record.

CSV detects commas, semicolons, tabs, and pipes and supports quoted fields,
multiline values, UTF-8, and UTF-16 with a byte-order mark. Excel displays cell
values, dates, and saved formula results; formulas and macros are not executed.
Workbook formatting, charts, and merged-cell layouts are not reproduced.

Preview parsing runs on a worker. Each table shows up to 500 rows and 50 columns,
with up to 20 worksheets, 2 KiB per cell, and 4 MiB of retained cell text. A notice
identifies limited previews. CSV reads up to 4 MiB; Excel accepts up to 32 MiB with
bounded archive expansion. Legacy XLS files also have a one-million-cell combined
worksheet-area limit. Empty, unreadable, encrypted, or oversized files show a
preview message. External file changes refresh the preview.

## SVG previews

SVG files render as images in the inspector and Quick Look, with transparent
backgrounds, system fonts, and sharp scaling up to a 1600-pixel preview edge.
Rendering runs on the preview worker and accepts SVG text up to 8 MiB. Embedded
raster images are bounded; referenced local/remote images and nested SVG images
are omitted. Invalid SVGs show a preview error. Other source files retain their
text previews.

## Text previews

Markdown files (`.md`, `.markdown`, `.mdown`, `.mkd`, and `.mkdn`) render as formatted
documents in the inspector and Quick Look. Headings, emphasis, nested lists, task
lists, quotations, fenced code, tables, and footnotes use native GTK widgets.
Text and code remain selectable. Heading links scroll within the preview; relative
file links resolve beside the document, and supported external links open on click.
The layout and colors follow the current appearance.

Local Markdown images load on the preview worker. Up to eight local image references
are attempted, with a 2 MiB encoded-size limit per image and bounded decoding. Remote,
missing, or oversized images show their descriptions. Previewing does not fetch
remote resources, and embedded HTML is displayed literally. Markdown shares the
512 KiB text limit and also bounds structure, nesting, and widget count; a notice
appears when the document is truncated.

The inspector and Quick Look highlight source files using bundled grammars and a
native Rust parser, with colors matched to the current light or dark appearance.
Supported formats include Rust, C/C++, Python, Ruby, Go, Java, JavaScript (including
JSX, MJS, and CJS), PHP/PHTML, TypeScript (including TSX, MTS, and CTS), Vue, Svelte,
HTML/CSS, JSON, YAML, TOML, INI, SQL, and shell scripts, plus other formats in the
bundled language registry. No external highlighting program is needed.

Detection also recognizes Dockerfile (including Dockerfile.dev), Makefile,
CMakeLists.txt, Cargo.lock, PKGBUILD, .env files, .gitignore, and common shell dotfiles.
TXT, logs, CSV, generic .conf files, and extensionless README/license files remain
plain text. Text previews read at most 512 KiB, reject NUL-containing binary samples,
and limit highlighting work; any uncolored remainder stays readable.

Saved tabs, folder view state, cursor positions, selections, favorites, recent
folders, workspaces, and tags preserve native Unix filename bytes. Names that
cannot be displayed as UTF-8 remain addressable through file context menus and
after restarting Commander. Existing UTF-8 session values remain compatible.

## File-operation guarantees and limits

Trash uses the local filesystem's XDG trash. Items on the disk of your home folder
go to the home trash, which the Trash location shows and **Empty Trash** clears.
Items on another disk go to a trash folder at the top of that disk, which Commander
does not show. The item's real place decides, even if you reached it through a link.
A folder goes to Trash as a whole, even if parts of it can't be read. **Empty Trash**
goes on after an item it can't delete and reports how many stay.

On GVfs remote connections, including
SFTP, choosing Trash offers permanent deletion instead, with the selected paths
and an explicit confirmation. Cancel leaves the items untouched. Shift+Delete
opens permanent deletion directly. The confirmation keeps the reviewed paths even
if the active pane or selection changes before it is accepted.

Copy, move, trash, and delete jobs appear in the activity strip below the file
panes, even when the inspector is hidden. The strip shows progress and controls
for pausing, resuming, and cancelling. When space permits, it also shows the
transfer speed and estimated time remaining. Hover over the status for details.

A finished copy, move, Trash, or archive job offers **Undo** in the strip and on
its card in Jobs, for as long as it is the newest change that can be undone and no
other job is running. The job then reads **Undone**. Renaming shows a message with
**Undo** instead. Both do the same as the Undo command.

While no Commander window is in front, the desktop shows a notification when a job
fails, when it needs a decision about a name conflict or low disk space, and when a
job of at least five seconds finishes. Click it to return to Commander. Returning
removes the notifications. Cancelled jobs send none. The desktop's own settings
control whether notifications appear.

Open **Jobs** (labeled **Recent** when nothing is active) or the inspector's
**Work** tab to see active operations above finished ones. Each transfer shows
the source and destination on separate lines. Hover over a shortened path to
see it in full. **Details** on a failed job opens the original error message, where you
can copy it.

Commander keeps the latest 20 completed, cancelled, or failed jobs. Dismiss
one with its close button or choose **Clear finished** to dismiss the finished
jobs shown in both views, including their retry controls. Active jobs, the
operation log, and undo history are unaffected.

Eligible failed and cancelled jobs can be retried there once their final result is
recorded. Copy/move retries rescan the sources and verify recorded destinations before
reusing completed files, including nested files and names chosen with Keep Both.
Changed files still use the normal conflict choices. A completed move whose source
is already gone is skipped only when its recorded destination still matches.
Trash and delete retries only take the items that are still there.
The previous attempt and its error remain in Jobs until dismissed or aged out.
Progress reaching 100% can be followed by a finishing phase while the
engine verifies and synchronizes writes. Copying, verification, and finishing have
distinct labels. Pause and cancellation are checked between range-copy chunks and
verification reads; a kernel I/O call already in progress must return first. The job
details show the destination as well as the current file.

ZIP, 7Z, TAR, TAR.GZ, and TGZ archives can be browsed like folders in List, Grid,
and Columns. The Workflow setting for archive browsing controls the default Open
action; **Browse archive** in the context menu works regardless of that setting.
Breadcrumbs and tabs show archive names and icons, with Parent, Back, and Forward
navigation, nested archives, opening in a new tab or the other pane, and restoration
of saved archive locations. Opening extracts the archive to temporary storage in
the background; each pane shows a loading state with Escape to cancel. The footer
identifies archive locations and marks read-only archives explicitly. Copy, paste,
or drag files and folders into writable archives; rename, create folders or empty
files, and remove entries directly in the panels. See **Editing archives** below.

**Create Archive → Protect with a password** encrypts ZIP file contents with AES-256.
7Z uses AES-256 for both contents and file names; ZIP names remain visible.
TAR and TAR.GZ do not support passwords. Enter and confirm the password before
creating a protected archive. Opening or extracting an encrypted ZIP or 7Z prompts
for its password, with retry and cancellation. Existing ZipCrypto ZIPs can also be
opened. Encrypted streams are verified before extraction writes destination files.
Passwords remain in memory for the session and are never written to settings,
history, journals, or logs. Browsing uses a private temporary directory containing
the unlocked files, removed when the application exits normally.

Archive creation and extraction also appear in the activity strip and Jobs list,
including when the inspector is hidden. A small spinner indicates work when the total
is unknown. Processed bytes/items, the current file, and the destination appear in
the tooltip and Jobs list; pause and cancel are checked between reads.
Creation stays visible while the archive is finalized and synchronized. Completed,
cancelled, and failed archive jobs remain available for inspection. New archives are
published only after successful completion; cancellation removes their temporary output.
Extraction can leave already extracted files in the destination if interrupted.
Archives are saved beside the selected items. In Column view, opening a folder keeps
that folder selected for archiving until an item in another column is selected.
Archive creation rejects destinations inside a source folder to avoid including its
own temporary output.

Creating and extracting keep modification times, permissions, and symbolic links;
TAR also keeps hard links. Special permission bits such as setuid are not restored.
Items that the archive or its format cannot hold are left out, and so are links that
lead out of the extracted folder. The finished job says how many and why.

Copies started in the app verify regular-file contents before publishing and
synchronize writes. Cross-filesystem moves use the same verified copy path. Moving into the same directory is a no-op; moving or copying
a directory into itself (including through a symbolic-link alias) is rejected.
Skipped items and source files changed during a move are retained. Directory cleanup
removes only scanned, successfully copied entries and never recursively deletes
unscanned or newly created children. If a destination cannot create hard links,
each name receives a separately verified copy of its contents. A failed multi-file
move can leave completed entries at the destination and failed entries at the source;
its job record identifies what completed.

Merging into an existing folder leaves that folder's own permissions and tags as
they are; only folders created by the copy take over those of the source.
A folder replaces a file only once it has been copied completely. A copied program
loses its set-user-ID and set-group-ID permissions if the copy belongs to another
user or group. If a move can't keep all attributes, such as tags or permissions, a
message says how many items are affected.

On servers, a link to a folder stays a link: copying, moving or deleting it leaves
the folder it leads to alone, and search and folder sizes do not enter it. Opening
it shows that folder. A link to a file counts as the file, so a copy has its contents;
moving or deleting it still removes only the link. If GVfs cannot tell a folder from a
link, the operation stops with an error.

Recursive permission changes skip symbolic links, also on servers, and finish children before
changing each directory, so removing directory access does not strand its children.
Selecting a symbolic link itself for a permission change is rejected; select its
target explicitly instead. The dialog also changes the owner and group, by name or
number. A field you don't edit stays as it is, so applying a mode to a whole folder
never changes who owns its contents. A recursive owner change includes the links
themselves, never the files they lead to.

When a name is already taken, the dialog shows both items side by side with their
size and time. **Keep Both**, **Replace** and **Skip** answer directly; **More** also
offers **Replace if Newer** and **Replace if Contents Differ**, which compares
checksums and always answers for that one file only.

A folder copied to where it already is, and items of the same name from different
folders, ask the same way.

Keep Both selects a distinct name for every conflict, shortening a very long name
to make room for the addition. Batch rename, undo, and redo
stage overlapping names and refuse unexpected destination collisions. Failed
operations are reported as failed and remain available for inspection/retry.

When a destination reports insufficient free space before a transfer, Jobs shows
bytes needed and available. **Recheck space** checks again in the background and
continues automatically when enough space is available. Failed or unsupported
checks keep the job paused with an explanation. **Resume anyway** overrides the
estimate. **Cancel** stops the job without starting the pending copy.

Folder sync runs its copies inside the sync dialog. If space runs short, sync
stops and reports the required and available bytes. Completed changes remain
in place. Free up space and compare again before retrying. Mirror also checks
that each destination-only item is still absent from the source immediately
before moving the destination item to Trash.

Undo uses the actual transfer outputs, including Keep Both, local overwrites, and directory
merges. Undoing a merging move also brings back the permissions and times of the
folders it removed. On local storage, original overwritten items are retained beside their destinations
under hidden `.commander-undo-…` names. Undo checks identity, size, and modification times
and refuses outputs with unexpected edits or new children. Copy redo restores the copied
data from Trash, even if its source changed. On remote storage (GVfs, including SFTP),
which has no Trash, undoing a non-overwriting copy or folder merge deletes its verified,
unchanged copies instead; redo is then unavailable, also for operations undone before it.
The copies are first renamed aside and deleted entry by entry, so files that appear in them
meanwhile are kept. Remote overwrites use temporary `.commander-undo-…` backups
so failed or interrupted jobs remain recoverable in Recovery. After success,
Commander cleans up verified remote backups and omits the overwrite from Undo
history. Remote file checks compare type, size and modification time because
GVfs assigns new inode numbers when it remounts.

Commander cleans up local backups when their entry leaves history (after 100
newer operations or when a transfer without undo clears it). For completed
transfers without an undo entry, cleanup runs immediately. A transfer that
skipped everything leaves history intact. Cleanup only deletes a backup if it
is unchanged and its original path is occupied. This protects the only copy
left by an interrupted undo.

Commander scans the names and metadata inside directories before moving them
or retaining them as backups. Undo and redo compare that snapshot with the
current tree. Cleanup keeps a directory backup if the snapshot is missing,
incomplete, or no longer matches.

Undo and redo history survives restarts. Rename, batch rename, and Trash history
check that the files still match the recorded originals before replaying changes.
Older entries without the required information remain readable but cannot be replayed.
Emptying Trash or removing retained backups can also make an entry unavailable.
Archive undo and redo verify whole-file SHA-256 digests and retain both versions
outside Trash.

**Secure delete…** in the file context menu's **More actions** performs a best-effort
overwrite of selected regular local files on Linux. It is also in the command palette
and can be assigned a shortcut; it has no default shortcut. Review checks the selection
without changing files and requires the acknowledgement checkbox before **Overwrite
and delete**; **Cancel** is the default. Folders, archive contents, symbolic links
(including links in the path), hard-linked files, and unsupported filesystems are rejected.
Commander rechecks the reviewed files, overwrites once with zeros, synchronizes writes,
reads back to verify the overwrite, then deletes them without Trash or Undo.
This does not guarantee unrecoverability on SSDs, flash storage, or filesystems with
snapshots or copy-on-write; backups and other copies are not erased.

Jobs shows secure-delete progress and verification, with pause and cancel controls.
Cancellation or failure cannot restore overwritten bytes: completed deletions remain
deleted, and remaining files may be partially overwritten. If an original filename
cannot be restored, the error reports the retained hidden path. Starting again requires
a new selection and review; secure-delete jobs do not offer Retry.

More → Recovery and saved operations opens durable operation records. A journal is synchronized
before publication, source removal, and other transfer mutations. If it cannot be
created, the operation fails before changing files. Interrupted jobs are surfaced on
startup; live jobs owned by another Commander instance are excluded. Recovery shows
completed destinations, uncertain steps, and retained originals; **Full record** lists
every step. **Restore originals** fills only absent paths and refuses changed backups. Existing destinations
are never overwritten by that recovery action. Archive operation details also offer
**Restore archive**, which restores the retained version only when the current
archive still matches that saved operation. It keeps the current version as another
recovery copy and adds an Undo entry. Retained originals and temporary outputs
are not automatically deleted. Inspect the listed locations before removing them.
Interrupted, failed, or cancelled copy and move records offer **Retry remaining…**.
Review the original sources and destination, reconnect remote locations
if needed, then confirm. Commander rereads and locks the record before starting,
rescans sources, and verifies saved destinations before reusing completed files.
Cross-filesystem moves save content fingerprints before removing sources. After
an SFTP reconnect changes filesystem IDs, Recovery can use these fingerprints to
recognize completed files and folder contents. Older records without fingerprints
remain conservative when those IDs change.
Changed files use the usual conflict choices. Partial files are copied again from
the beginning; unfinished journal steps are never replayed directly. A new durable
record carries the completed-file checkpoints forward and links from the previous
attempt. Further retries use the newest attempt. Retries started from Recovery do
not create a new Undo entry; retained originals remain available in Recovery.

An interrupted undo/redo is archived for review and its history is not automatically
replayed. Records live in the application's XDG state directory (`dualpane/jobs` and
`dualpane/history.json`).

Cut files look faded in every view until they are pasted or something else is
copied, here or in another application.

File copy/cut/paste uses the desktop clipboard, including URI lists and GNOME/KDE cut
markers. Local files from other applications can be pasted into the visible folder.
The destination is captured before reading clipboard data, so navigation during an
asynchronous read cannot redirect the paste. Unavailable remote URI lists are rejected
as a whole; connect the remote location before copying its files.

Operations are not one transaction across an entire selection. Cancellation or a
failure can leave completed items in place. Batch-rename rollback reports any files
it could not restore, including their recovery paths; it never overwrites a new
occupant while recovering. A process or machine crash during a directory/type
replacement or batch rename can leave recovery items containing `.dualpane-tmp-`
or `.omacommander-rename-` in their names. Keep those items until their contents
have been inspected. These checks do not provide a
filesystem-wide lock against other programs changing files at the same time.
Some filesystems, such as NTFS through ntfs-3g and NFS, can't refuse to replace an
item while renaming. There Commander looks for an existing item itself first.

Regression coverage includes skipped moves, renamed destinations, conditional
conflicts, overlapping renames, rollback failures, directory aliases, cancellation,
and undo/redo preservation. Run `cargo test --workspace --locked` and
`cargo clippy --workspace --all-targets --locked -- -D warnings` before release.

## Working with protected files

Commander always tries with your own rights first. If the system refuses, it shows
what it was about to do and offers **Continue as Administrator**. The system then
asks for confirmation in its own prompt; Commander never sees a password. This
covers copying, moving, creating files, folders and symbolic links, templates,
renaming (batch rename included), deleting, permissions, owner and group, undo and
redo, and saving in Quick Edit. A failed job keeps the offer on its card in the
Inspector.

Each approval covers one action, and only the steps your account can't do itself
run as administrator. A folder you can't open offers **Open as Administrator…**.
It is then readable, but every change in it asks again. PolicyKit normally remembers
a confirmation for about five minutes. After that a folder may close when it is
refreshed, and a long job may ask once more. Dismissing that prompt stops the job
and leaves the finished items in place.

- New files belong to the owner of the folder they are created in and never gain
  set-user-ID or set-group-ID rights. Files copied into your own folders are yours.
- Replaced and edited files keep their owner, mode, access list and security label.
  A copy that replaces a file drops set-user-ID, set-group-ID and capabilities.
  Moved files keep everything, special rights included.
- Protected items can't go to your trash. Commander asks before deleting them
  permanently instead.
- Files replaced as administrator can't be restored by undo, because Commander
  leaves no hidden originals in protected folders. Undoing a copy deletes it.
- Hard links, archive editing and secure deletion are not available as administrator.
- Copied symbolic links get a new modification time.
- Work as administrator uses paths. In a folder that other people can change, someone
  could swap an item for a link in the moment before a step. Check such folders first.

This needs GVfs with its `admin` backend and a PolicyKit agent, which desktops
normally include. Without them, inside Flatpak, and for files on servers, refused
actions only explain why they failed.

## Native application

Commander needs GTK 4.14+ and libadwaita 1.5+ development packages. On Arch/Omarchy,
install `gtk4` and `libadwaita`; on Ubuntu 24.04, install `libgtk-4-dev` and
`libadwaita-1-dev`.

Launch two chosen directories with:

```console
cargo run --release --package dualpane-app -- --left /path/one --right /path/two
```

The shell is keyboard-operable: `Tab` switches panes, arrows move the cursor in the
current view, and `Home`/`End`/`Page Up`/`Page Down` handle longer listings. `Insert` or
`Shift+Space` toggles selection, `Ctrl+A` selects all, `Ctrl+Shift+A` clears, `*`
inverts, and `+`/`-` open glob selection. Printable typing starts fuzzy filtering;
`Esc` clears the topmost panel, then the filter, then selection. `Ctrl+Shift+P`, the
Menu key, or `Shift+F10` opens the command palette (sidebar entries use Menu and
`Shift+F10` for their context menus); the palette supports type-to-filter,
arrow/page navigation, and Enter-to-run without an input focus delay. `F9` toggles the
sidebar, `Ctrl+Shift+B` focuses it, `Ctrl+Alt+I` focuses the inspector, and `Ctrl+F6`
returns focus to the active file view. While a sidebar entry, tab, or button has the
focus, arrows, Enter, Space, and typing belong to it. `Ctrl` and `Alt` shortcuts and
function keys still act on the file pane, except those that trash or delete. Clicking
a button with the mouse leaves the focus with the files.

State is written atomically by a background worker. Windows share it: each adds only
what it changed, so favorites, tags, tools, and settings saved by another window stay,
and a new window has them all. Tabs and folders come from the window that saved last.
If the settings cannot be read, Commander starts with the standard ones, keeps the
file next to them as `session-unreadable-….toml`, and tells you where it is.

Press **Ctrl+K** in either keyboard profile to jump to a recent folder. Type part
of a folder name or several path components in any order, use the arrows to choose
a result and press **Enter**. The current folder is omitted. Text relevance comes
first, then visit frequency and recency. Visit counts follow the recent-location
limit in Settings. Clearing history or disabling recent locations clears the
counts too. The shortcut is configurable as **Jump to folder**.

Classic bindings are the default. Switch to the modern profile from the command
palette. The palette also exposes favorites, recent paths, workspaces, remotes, custom
tools, sorting, inspector pages, and background-task controls. Both bundled profiles
live in `crates/app/assets/keymaps.toml`; override only
the commands you want in `$XDG_CONFIG_HOME/dualpane/keymaps.toml`, for example:

```toml
[classic]
switch-pane = ["<Control>Tab"]

[modern]
refresh = ["F5"]
```

Profile both panes against the flat 100k fixture with:

```console
target/release/commander --benchmark target/fixtures/flat-100k/bucket-000000
target/release/commander --benchmark target/fixtures/flat-100k/bucket-000000 \
  --benchmark-filter entry-09999
```

The benchmark prints `DUALPANE_STARTUP` and `DUALPANE_SCROLL` records containing
paint cadence, dropped-frame count, maximum bind/render/scroll callback time,
realized-cell count, and RSS. Keep the window visible on Wayland; compositors throttle
frame clocks for obscured windows. Add `--quit-after-first-paint` for a startup-only
smoke test, or `--profile-startup` to enable tracing without automatic scrolling.
The filter variant waits for the active pane's reusable matcher to be warm, then prints
a `DUALPANE_FILTER` response/worker/queue breakdown and exits.


## Power-user file tools

Open **More → File tools**, use the command palette, or assign shortcuts in Settings.

### Quick Edit

Select a regular UTF-8 text file up to 4 MiB and choose **Quick edit file…**.
Line numbers follow the original lines even when **Wrap** is on. Commander
highlights supported languages as you type. Highlighting covers up to the first
128 KiB or 2,000 lines, with additional bounds on long lines and complex files.

Use **Ctrl+F** to find text and **Ctrl+H** to show replacement controls.
Find matches literal text without regard to case. **Replace next** replaces
the current match or advances to the next one. **Replace all** makes one
undoable edit. Leave the replacement empty to remove matches. **Ctrl+Z**
undoes the change and **Ctrl+S** saves the file.

Closing with unsaved edits offers **Save**, **Discard**, and **Cancel**.
Commander watches for changes to the file's identity, size, and modification
time and checks again on save. If another program has changed the file,
copy any edits you want to keep before reloading. Reloading a modified draft
requires confirmation.

Commander writes a complete copy next to the file and swaps it in, so the file is
never half written. The copy keeps the file's owner, permissions, access lists, and
extended attributes. A file with hard links, or with an owner or attributes a new
file cannot get, is written in place while its old content is kept next to it. On
network folders, Commander reads the file back before it reports the save.

Protected files can be opened and saved [as administrator](#working-with-protected-files).
The window title then says **Administrator** until you close the editor. This also
applies to files that are write-protected themselves. Files with hard links cannot be
saved as administrator.

### Actionable search results

**Ctrl+P** searches names and paths below the active folder; the location of that
folder itself does not count. A regular expression with `^` can start at a name or
at the path below the folder. **Ctrl+Shift+F** also searches inside files. Matches appear in batches. The final list sorts by
path and preserves selected items. **Stop** keeps the results already displayed.

The line above the results shows the submitted query, applied filters, and
folder. Hover over it for the full text. Editing a field leaves the list and
selection in place and shows **Previous results**. Press Enter in the search
field or choose **Update results** to apply your changes. The refresh button
repeats the last submitted search and leaves your edits intact.

Choose **Wildcards** for whole names or path components. `*` matches zero or more
characters and `?` matches one. For example, `report-??.pdf` matches `report-03.pdf`,
and `src/**/*.rs` includes Rust files directly under `src` and in any subfolder.
Turning on **Regex** or **Contents** turns off **Wildcards**. **Match case** works
in each mode. Literal content searches use ripgrep's Rust libraries, so no extra
command-line program is required.

Each file appears once. Commander highlights matching names and paths.
With **Contents** on, a match inside the file adds a highlighted excerpt
from the first match and its line and column. Open that result to jump to the
selected text in Quick Edit. Archive entries and files above the 4 MiB edit
limit open in a read-only excerpt. **Open With** still opens the file in
another application.

Use the history button beside **Search** to name and save the current query
and filters, remove saved searches, or rerun a recent search. Each runs in
the active folder. Relative date filters use the day you run the search.
**Clear search history** keeps named searches. The **Remember recent locations**
setting and its limit apply to recent searches as well. Turning that setting
off clears both histories and stops recording new entries.

Click to select a result. Use Ctrl-click or Shift-click to select several, including
items from different folders. Double-click or Enter opens the focused result. **Show in
folder** (Alt+Enter) closes Search and selects the result in its containing folder.

Right-click a result, press Shift+F10/Menu, or use **Actions** for file operations.
Right-clicking an unselected result selects it; clicking an already selected result
keeps the multi-selection. Menus show the item name or selection count, and capture
the paths and transfer destination when opened.

- Copy/cut files and copy their paths; paste into a selected folder.
- Copy or move the selection to the other pane using its existing job/conflict UI.
- Rename one item or open batch rename for multiple items.
- Move to Trash, or confirm permanent deletion of the captured selection.
- Open, choose an application, open a folder/archive in a new tab, or show it in the
  other pane. Available actions follow the same archive restrictions as file panels.

With the results focused, the configured keymap applies to clipboard actions,
selection, rename, cross-pane transfers, delete, undo, and redo. Ctrl+A selects all;
Enter and Alt+Enter retain the native open/reveal behavior. Menu arrows, Home, and
End move focus between actions. Keys typed in the query and filter fields stay in
those fields.

Changes made through Commander refresh the original search root and options while
Search is open. Unchanged selected paths stay selected when results reorder;
removed results disappear. Use the refresh button for changes made outside
Commander. Archive edits refresh after the replacement archive snapshot is ready.
A selected folder already covers its matching children for transfers, deletion,
and batch rename, so those children are not processed twice. File jobs and undo
reuse the normal operation engine; search actions leave unrelated pane selections
intact. Missing or inaccessible targets report errors through toasts.

### Batch rename preview

Select items in a pane or in search results and choose **Batch rename**. Review
the current name, new name, and status of each item. When the selection spans
folders, the first column shows the full path.

Start with **Replace**, **Add Text**, **Number & Fields**, or **Change Case**.
**Replace** supports case matching and regular expressions with `$1` or
`${name}` capture groups. Choose **Add step** to apply another transformation
to the result. The step selector switches editors. Its arrows change the order
of the steps, and the trash icon removes the selected step.

Under **Number & Fields**, use **Insert field** to build a template. For example,
`{date}-{n}-{name}` with Start 1 and Digits 3 can produce
`2026-03-15-001-beach.jpg`. Use `{{` and `}}` for literal braces.

| Field | Value |
| --- | --- |
| `{name}` | Name after the preceding steps |
| `{original}` | Name at the start of the chain |
| `{stem}`, `{ext}` | Original name without the extension, and extension without its dot |
| `{n}` | Sequence number in preview order, padded to the chosen number of digits |
| `{parent}` | Name of the containing folder |
| `{size}` | Size in bytes |
| `{date}`, `{time}` | Local modification date and time as `YYYY-MM-DD` and `HH-MM-SS` |

**Keep file extensions unchanged** sets aside the final extension before the
first step and restores it once at the end. Folders and names beginning with
a dot stay whole. Turn this option off to place an extension yourself with a
template like `{stem}-{n}.{ext}`. Metadata comes from the initial scan.

Select a preview row and use **Move up** or **Move down** (Alt+Up or Alt+Down)
to change numbering. **Reset order** restores the initial order. **Presets**
saves a named chain and its extension setting for reuse across sessions. Loading
a preset keeps the files and order in the current preview.

**Rename items** is disabled if a step is invalid, requested metadata is missing,
a destination is invalid or conflicts, or the plan changes nothing. The engine
checks destinations again before writing. Undo and Redo cover the whole batch.
Here and in **Rename**, a name can change only its upper and lower case, even in a
folder that ignores case, as on exFAT drives and SMB shares.
Tags follow each file, including when two files exchange names, and tag-filtered
results refresh after the tags have moved.

### Duplicate finder

**Find duplicate files** scans the active folder recursively, or a file tab's folder
when chosen from that tab's menu. Matching sizes are compared using SHA-256
contents; names do not need to match. Hidden items are optional. Symbolic links are not followed, and multiple hard links to the same
file are counted once. Results show groups, full paths, and redundant bytes.
Double-click a file or choose **Preview** to inspect it without leaving the
list. **Show folder** reveals a single selected file in its pane.

The **Action** column shows **Keep** for each unselected copy and **Move to
Trash** for each selected copy. Use Ctrl-click or Shift-click to select files
across groups. **Clear** returns every row to **Keep**. To select all
but one copy in each group, choose **Keep newest** or **Keep oldest**, then
**Select extras**. **Prefer folder…** gives priority to copies in that folder
and its subfolders. Modification time breaks ties within that set, followed
by path order. The running total compares the selected file sizes with the
maximum reclaimable size. Files in Trash can still take up disk space until
you empty it.

**Move to Trash** stays unavailable if any group would lose every copy.
The confirmation lists the copies being kept and moved in each affected group,
using the same group numbers as the scan. After confirmation, Commander checks
the metadata and SHA-256 contents of
the selected files and the remaining copies in each affected group.
A changed or missing file stops the operation. Scan again to review the
new contents. Completed moves use the usual Trash and Undo workflow.

Scans run in the background and can be stopped. Unreadable or changed files are
skipped and counted; warning details appear in the summary tooltip. A scan is
limited to 500,000 regular files; choose a smaller root if that limit is reached.

### Compare and sync folders

Open the two folders in the file panes and press **Ctrl+Shift+D**. Choose
**Left → Right** or **Right → Left**. The arrow points to the destination.
Commander compares file sizes and modification times by default. Turn on
**Compare file contents** to check SHA-256 hashes, including files with
matching sizes and timestamps. Symbolic links are compared by their targets.
Drives such as FAT and many servers store times less precisely. With matching
sizes, a time that was only cut off to such a step counts as equal.

In **Exclude**, enter patterns such as `*.log, .git, node_modules` and press
**Enter**. Patterns are case-sensitive and use the same wildcards as Search.
A folder match skips its entire subtree on both sides. Changing exclusions
disables Apply until you compare again.

The **Changes** menu also offers **All items**, **New**, **Modified**,
**Identical**, **Conflicts**, and **Destination only**. For a regular file
present on both sides, choose **Compare files** or double-click the row to
open a [side-by-side comparison](#visual-file-comparison).

- Check a folder to select its eligible children. A dash means some children
  are checked. Selecting a nested file includes any folders needed to copy it.
- **Select shown** changes selection within the filter. Switching filters
  preserves earlier selections. **Apply** includes checked changes hidden
  by the current filter. Use **Clear all** to start with an empty selection.
- Uncheck conflicts to sync unrelated changes, or resolve the conflicts and
  compare again. Changing direction or starting a new comparison resets the
  selection. Review the new plan before applying.
- **Mirror destination** adds destination-only items to the plan for Trash.
  An unchecked or excluded descendant keeps its parent folder in place.
  A fully selected folder can move to Trash as a single operation.

The totals count operations across all filters. Required space includes the
full incoming size of each selected regular file, including replacements.
Available space is sampled during comparison. The transfer engine checks
space again during copying. Completed actions remain in place if you stop a
sync or an operation fails. Compare again before retrying.

A sync enters the Undo history like the copy and Trash jobs it consists of, also
when it stopped early. **Undo** first restores what Mirror moved to Trash, a second
**Undo** the replaced and added items. Replaced originals follow the
[usual rules](#file-operation-guarantees-and-limits) for retained files. If a
folder that Mirror removes still holds originals from completed operations, they
go to Trash with it. Files left by an interrupted operation stop Mirror instead.

Use **Profiles** to save both folder paths, direction, verification mode,
mirror mode, and exclusions under a name. Opening a profile starts a fresh
comparison without changing the file panes. File selections are never saved.
Review the results and choose **Apply** to make changes.

### Visual file comparison

Select two files in one pane, or focus one file in each pane, then choose
**Compare files**. Editable path fields also let you choose another pair. Text
appears side by side with line numbers and highlighted additions/removals. Use
**Previous difference** and **Next difference** to move between changed groups.
Optional case and whitespace matching apply to text; binary files use hexadecimal
bytes with offsets. The current comparison view is read-only.

Each file is limited to 8 MiB and 100,000 text lines or hex rows. For very large
changed regions the comparison marks the differing middle as a group, keeping
matching prefixes and suffixes without an expensive full line alignment.

### Editing archives

Browse a ZIP, 7Z, TAR, TAR.GZ, or TGZ archive in either pane and use the normal
file commands. **F5 / Copy**, clipboard paste, and copy drops import files and
whole folder trees, including empty folders. Existing folders merge; name
conflicts use the normal Replace, Replace if Newer, Keep Both, and Skip dialog.
**F2 / Rename**, **F7 / New folder**, and **New file** operate within the current
archive folder. **Delete** asks to remove selected entries from the archive;
removing a directory includes its descendants. Copying entries out works as usual.

Each operation saves in the background and appears in Jobs with progress, pause,
and cancellation. There is no separate archive editor or Save step. The writer
builds a replacement beside the archive, checks that the original has not changed,
synchronizes the completed output, and publishes it by renaming. Cancellation or
a failure before publication keeps the original intact. A
`.commander-archive-backup-*` recovery file retains the original bytes beside the
archive; the activity log records its exact path. Keep it until you have checked
the updated archive, then remove it manually when no longer needed. Archive
updates are included in the normal Undo/Redo history, including after a restart.
Undo, redo, and recovery verify both the current archive and the retained copy by
SHA-256 before publishing a replacement. They refuse archives or backups whose
contents have changed. Each restore retains the version it replaces.

Open panels and tabs refresh to the new contents and retain existing folders where
possible. A removed folder falls back to the archive root. Updating an outer
archive invalidates nested archive views, which return to that outer archive.

Unchanged unencrypted ZIP entries retain their compressed data, permissions, and
archive comment; their dates stay exact to two seconds. Encrypted ZIP entries are re-encrypted with AES-256 using the same
password; new files are encrypted too. Edited encrypted 7Z archives retain password
protection and hide file names. Undo, redo, and recovery restore the encrypted
archive bytes without storing the password. TAR headers, symbolic links and hard
links are retained; sparse or extended-metadata TARs, and TARs followed by more
data, are rejected instead of silently losing something. Archives with ambiguous duplicate entry paths and archives above
100,000 entries are not editable. Nested archives and files without write permission are shown as
read-only; copy a nested archive out to edit it. Imports accept regular files and
folders, not symbolic links or special files. Cut/move across archive boundaries,
batch rename, permissions changes, and automatic external-editor write-back are
not supported; use Copy and then Remove when moving entries.

## Connection attempts and closing

Each remote connection attempt shows a Connecting status and Cancel button. It
returns to the tab and pane that started it, even after you switch tabs or panes.
Closing that tab cancels the attempt; cancelled and superseded results are ignored.
An attempt that has not finished within 60 seconds stops and offers connection
options through the error notification. Retry and password-reset retry retain the
original tab. Already mounted connections are not unmounted by cancelling an attempt.
Before reporting a connection ready, Commander checks its native filesystem path
on a worker and briefly retries transient reconnect errors. This prevents browsing
or Recovery from starting against a GVfs view that is still being replaced.

Hosts from `~/.ssh/config` connect to their `HostName`. If an entry, or a `Host` pattern
that fits its alias, sets more than the host, user and port, such as a key or a jump
host, the alias is used as the address so that `ssh` applies those settings. This needs
an alias in small letters, because GVfs does not keep capitals.

**S3 / Object Storage** lists up to 10,000 items of a folder and says when there are
more. If a name is already taken, downloads and uploads ask whether to **Replace** it or
**Keep Both**. Interrupted transfers leave nothing behind. Closing the window stops a
running transfer. Actions use the connection of the listing, even if the fields have
been edited since.

Closing Commander during a file operation, history operation, tool, or connection
asks whether to **Keep working** (the default) or **Cancel operations and quit**.
Shutdown cancels background work, waits for workers and the final session write,
and stops waiting after five seconds if a filesystem does not respond. Transfer
journals retain committed destinations and unresolved intents for Recovery; cancellation
does not roll back completed transfers. Worker cleanup never joins unfinished threads
on the UI thread.
