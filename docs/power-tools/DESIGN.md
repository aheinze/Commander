# Commander file-tool dialogs

This record covers Batch Rename, Find Duplicate Files, Compare Files, and archive
operations in the file panels. They extend the existing native utility dialogs and file panels;
they do not introduce a separate visual identity.

The implementation authority is `app/power_tools.rs`, `app/batch_rename_view.rs`,
`app/archive_actions.rs`, and the shared dialog rules in `assets/style.css`.

- Use `dialogs::utility_dialog` for the floating sheet, title, notification overlay,
  and shared main-window close control. Escape and the header close button retain
  the app’s native behavior.
- Use the shared `dialog-body` inset and a separate `dialog-actions` footer. The
  footer is a sibling of the body, so its padding and separator are applied once.
- Toolbar actions use `dialog-button`, which shares the existing footer button
  styling: 34px minimum height, 7px corners, 13px semibold text, and a 90ms hover
  transition. Sentence-case verbs identify actions. Suggested actions use the
  existing settings contrast treatment across light, dark, and custom palettes.
- Form rows use 12.5px labels and the shared native entries, dropdowns, spin buttons,
  and checkboxes. Fields have accessible labels; text entries can activate the
  dialog’s default action where one is assigned.
- Tables use the panel’s foreground, zebra, hover, selection, and focus tokens.
  Numeric columns remain narrow and paths receive the spare width. Column dividers
  are omitted. Comparison contents use monospace; other copy uses the app font.
- Counts, progress, instructions, and durable recovery paths stay in the content
  area as 12px muted text. Transient errors and completion notices use the existing
  `notifications::Feedback` toast surface. Validation also marks the relevant field
  and retains its diagnostic in the accessible description and tooltip.
- Stop is visible while work is running. Controls stay available at compact widths;
  labels wrap and file paths truncate with full-path tooltips.

The existing native power-tool workflow test checks the shared shell, footer
placement, validation, and action behavior. It captures the three tool dialogs at their
normal dark size and at 620px width in light mode, checking control bounds.

Batch Rename separates the step order above the editor from the file order
below the preview. The selected step edits one transformation. The table shows
the final output of the entire chain. For selections spanning folders it shows
source paths to distinguish identical names. Presets store steps and the
extension setting, and loading one leaves the current selection and order intact.

Archive operations use the existing panel menus, rename/create sheets, conflict
sheet, and Jobs controls. There is no separate archive editor. Removal uses the
shared alert sheet and main-window close control, with Cancel as the default and
a destructive Remove action. Writable archive menus say “Remove from archive…”;
read-only archives omit mutations. Unsupported actions are omitted in either case.
The archive panel workflow test covers all three views, two panes and inactive
tabs, import conflicts, captured removal targets, and recovery copies. It also
captures the conflict and removal sheets in dark and light appearances.

Action availability and contextual labels live in `app/action_policy.rs`. Menus,
command dispatch, the toolbar, palette, and transfer/drop checks consume that
policy; backend checks still validate the actual files before mutation. Use the
same contextual wording for archive removal and the same disabled reason across
surfaces. Tab menus use their clicked folder's location and current operation state.

Archive undo, redo, and manual recovery share the verified archive transaction.
Recovery uses the operation-details alert with a destructive “Restore
archive” action and the shared window close control. Its copy explains which
version will be restored, the unchanged-file requirement, and that the restore
can be undone. Recovery paths remain available in the operation details.

Archive creation and unlock sheets use `utility_dialog`, the shared window close
control, native password entries with a reveal control, and the standard footer.
Creation requires matching nonempty passwords when protection is enabled. ZIP and
7Z explain whether names are visible; TAR formats disable protection explicitly.
Unlock requests are tied to the original worker and pane generation. Cancellation
closes the sheet and cannot navigate a different tab after a late password reply.

## Alert sheets and messages in dialogs

`app/alert.rs` lays out every question. The sheet is as wide as its content, between
400 and 540px, with the close control in the corner. The heading and buttons stay in
view; a small window scrolls what is between them.

- The heading names the item or asks the question, and the body adds only what the
  heading does not say. Say once that something can't be undone.
- Up to three answers share one row, with the suggested one last. Put rare answers in
  **More** through `add_menu_response` instead of adding a fourth button.
- A banner is a tinted area with an icon, without a colored edge. Use one for a risk
  or a failure that affects the decision. Use `dialog-status` for a finished check.
- Section labels are 12px semibold muted text in sentence case.
- `problem::folded_details` keeps technical text closed until someone wants it.

`gtk_dialogs_share_one_layout_and_explain_errors` opens the shared sheets in dark,
light and small windows. It checks their width, the close control and that nothing is
cut off, and captures each one.

## Components

### Folder comparison and synchronization

The endpoint card keeps the left and right folder paths in pane order. The
arrow indicates which side receives changes. Profiles recall the paths and
comparison options. Loading one always opens a fresh review.

The virtualized list binds each checkbox to a row in the comparison snapshot.
Partially selected folders show a dash and a selected count. Filters preserve
the selection, and the summary calls out checked items outside the current
filter. Counts and space estimates stay visible above the action footer.
Side-by-side file comparison opens over the review without modifying it.

### Duplicate review

Keep the scan location and options above the selection rules. **Select extras**
applies the date and folder preferences to the selection. Show the selected byte
count separately from the scan total and explain when a selection leaves no
copy in a group. Preview opens Quick Look over the results and preserves both
pane selections. Confirm the captured selection before rechecking contents
and submitting the Trash job.

### Search results

Search extends the same native utility-dialog language with an actionable,
virtualized result list. Its implementation authority is `app/search_view.rs`,
`app/search_view/actions.rs`, `app/search_actions.rs`, and the shared stylesheet.

- Keep the query, wrapping filter controls, result summary, scrolling list, and
  separate action footer in their established order. The footer places a muted
  selection count before “Show in folder”, “Copy”, and “Actions”. “Show in folder”
  and “Copy” explain unavailable states in their tooltips.
- Result names lead with medium-weight text (13px); paths and file details use
  smaller muted text (11px). Names and paths truncate in the middle, with the full
  path available on the row tooltip. Selection uses the file panels' selected
  background and foreground; a distinct accent outline identifies keyboard focus.
- Preserve GTK multi-selection, range selection, and keyboard row activation.
  Enter opens the focused result, Alt+Enter shows its folder, and Shift+F10 opens
  the same menu as right-click or “Actions”. Right-click retains an existing
  selection when the clicked result already belongs to it.
- The history button beside Search groups saved and recent queries. Content
  hits show a third line with a highlighted excerpt and use the detail column
  for the line and character position. Opening a match preserves the results
  underneath the editor or read-only excerpt.
- Menus use the shared file-menu groups, icons, contextual labels, and shortcut
  column. A filename or selected-result count identifies the targets. Focus begins
  at the first available action; arrow keys, Home, and End navigate available
  actions with a visible focus outline. Destructive labels use the current theme's
  destructive color, and permanent deletion retains the shared confirmation sheet.
- **The Captured Selection Rule.** Actions carry the selected result paths and
  transfer destination captured when the menu opens. A refreshed search preserves
  selection by path, so reordering or removed rows cannot select another file.
- Successful result counts remain in the summary. Search warnings, errors, limits,
  and cancellation use the existing notification surface above the footer, keeping
  result actions accessible. Mutations and undo use the existing operation engine
  and refresh the result snapshot, including archive results.

The search workflow tests cover action targets, selection, shared operation and
refresh behavior, and revealing results in every panel view. The reviewed captures
cover selected rows and menus in dark mode, the compact light layout, and keyboard
menu focus in light mode.
