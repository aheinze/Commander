use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use dualpane_core::{mark, tr, tr_c};
use relm4::gtk;
use relm4::gtk::gdk;
use serde::{Deserialize, Serialize};

const DEFAULT_KEYMAPS: &str = include_str!("../assets/keymaps.toml");

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum KeymapProfile {
    #[default]
    Classic,
    Modern,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
pub struct KeymapOverrides {
    #[serde(default)]
    pub classic: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub modern: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CommandId {
    SwitchPane,
    Open,
    Parent,
    Back,
    Forward,
    CursorUp,
    CursorDown,
    CursorLeft,
    CursorRight,
    CursorFirst,
    CursorLast,
    CursorPageUp,
    CursorPageDown,
    ToggleSelection,
    SelectAll,
    ClearSelection,
    InvertSelection,
    SelectGlob,
    DeselectGlob,
    FocusFilter,
    FocusLocation,
    ClearLayered,
    NewWindow,
    NewTab,
    CloseTab,
    PreviousTab,
    NextTab,
    Bookmark,
    NewFavoriteGroup,
    Refresh,
    MatchOtherPane,
    SwapPanes,
    ToggleOrientation,
    ToggleDualPane,
    ToggleSidebar,
    FocusSidebar,
    TogglePreview,
    ToggleInspectorFloat,
    FocusInspector,
    QuickLook,
    ToggleHidden,
    FocusFiles,
    CommandPalette,
    JumpFolder,
    ClassicKeymap,
    ModernKeymap,
    ViewFile,
    EditFile,
    QuickEdit,
    Rename,
    BatchRename,
    OpenWith,
    OpenInNewTab,
    OpenOtherPane,
    Reveal,
    CopyPath,
    CopyDirectoryPath,
    CopyClipboard,
    Cut,
    Paste,
    Copy,
    Move,
    NewFile,
    NewFromTemplate,
    NewDirectory,
    CreateSymlink,
    CreateHardlink,
    EditSymlinkTarget,
    Trash,
    OpenTrash,
    RestoreFromTrash,
    EmptyTrash,
    DeletePermanent,
    SecureDelete,
    Undo,
    Redo,
    RecursiveSearch,
    UnifiedSearch,
    Checksum,
    GenerateChecksumManifest,
    VerifyChecksumManifest,
    AnalyzeDiskUsage,
    Permissions,
    CreateArchive,
    ExtractArchive,
    BrowseArchive,
    ConvertImage,
    PdfTools,
    UnlockPreviewPdf,
    ToggleTerminal,
    NewTerminal,
    OpenInTerminal,
    TogglePauseFirstOperation,
    CancelFirstOperation,
    InspectorInfo,
    InspectorWork,
    InspectorLog,
    SaveWorkspace,
    ConnectRemote,
    ConnectS3,
    Settings,
    ShortcutReference,
    TagRed,
    TagOrange,
    TagYellow,
    TagGreen,
    TagBlue,
    TagPurple,
    ClearTag,
    DetailsView,
    CompactView,
    IconsView,
    ConfigureColumns,
    ToggleExpandFolder,
    ToggleInlineFolderSizes,
    SortByName,
    SortBySize,
    SortByModified,
    SortByType,
    ToggleSortDirection,
    CompareDirectories,
    FindDuplicates,
    CompareFiles,
    IncreaseTextSize,
    DecreaseTextSize,
    ResetTextSize,
}

impl CommandId {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SwitchPane => "switch-pane",
            Self::Open => "open",
            Self::Parent => "parent",
            Self::Back => "back",
            Self::Forward => "forward",
            Self::CursorUp => "cursor-up",
            Self::CursorDown => "cursor-down",
            Self::CursorLeft => "cursor-left",
            Self::CursorRight => "cursor-right",
            Self::CursorFirst => "cursor-first",
            Self::CursorLast => "cursor-last",
            Self::CursorPageUp => "cursor-page-up",
            Self::CursorPageDown => "cursor-page-down",
            Self::ToggleSelection => "toggle-selection",
            Self::SelectAll => "select-all",
            Self::ClearSelection => "clear-selection",
            Self::InvertSelection => "invert-selection",
            Self::SelectGlob => "select-glob",
            Self::DeselectGlob => "deselect-glob",
            Self::FocusFilter => "focus-filter",
            Self::FocusLocation => "focus-location",
            Self::ClearLayered => "clear-layered",
            Self::NewWindow => "new-window",
            Self::NewTab => "new-tab",
            Self::CloseTab => "close-tab",
            Self::PreviousTab => "previous-tab",
            Self::NextTab => "next-tab",
            Self::Bookmark => "bookmark",
            Self::NewFavoriteGroup => "new-favorite-group",
            Self::Refresh => "refresh",
            Self::MatchOtherPane => "match-other-pane",
            Self::SwapPanes => "swap-panes",
            Self::ToggleOrientation => "toggle-orientation",
            Self::ToggleDualPane => "toggle-dual-pane",
            Self::ToggleSidebar => "toggle-sidebar",
            Self::FocusSidebar => "focus-sidebar",
            Self::TogglePreview => "toggle-preview",
            Self::ToggleInspectorFloat => "toggle-inspector-float",
            Self::FocusInspector => "focus-inspector",
            Self::QuickLook => "quick-look",
            Self::ToggleHidden => "toggle-hidden",
            Self::FocusFiles => "focus-files",
            Self::CommandPalette => "command-palette",
            Self::JumpFolder => "jump-folder",
            Self::ClassicKeymap => "classic-keymap",
            Self::ModernKeymap => "modern-keymap",
            Self::ViewFile => "view-file",
            Self::EditFile => "edit-file",
            Self::QuickEdit => "quick-edit",
            Self::Rename => "rename",
            Self::BatchRename => "batch-rename",
            Self::OpenWith => "open-with",
            Self::OpenInNewTab => "open-in-new-tab",
            Self::OpenOtherPane => "open-other-pane",
            Self::Reveal => "reveal",
            Self::CopyPath => "copy-path",
            Self::CopyDirectoryPath => "copy-directory-path",
            Self::CopyClipboard => "copy-clipboard",
            Self::Cut => "cut",
            Self::Paste => "paste",
            Self::Copy => "copy",
            Self::Move => "move",
            Self::NewFile => "new-file",
            Self::NewFromTemplate => "new-from-template",
            Self::NewDirectory => "new-directory",
            Self::CreateSymlink => "create-symlink",
            Self::CreateHardlink => "create-hardlink",
            Self::EditSymlinkTarget => "edit-symlink-target",
            Self::Trash => "trash",
            Self::OpenTrash => "open-trash",
            Self::RestoreFromTrash => "restore-from-trash",
            Self::EmptyTrash => "empty-trash",
            Self::DeletePermanent => "delete-permanent",
            Self::SecureDelete => "secure-delete",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::RecursiveSearch => "recursive-search",
            Self::UnifiedSearch => "unified-search",
            Self::Checksum => "checksum",
            Self::GenerateChecksumManifest => "generate-checksum-manifest",
            Self::VerifyChecksumManifest => "verify-checksum-manifest",
            Self::AnalyzeDiskUsage => "analyze-disk-usage",
            Self::Permissions => "permissions",
            Self::CreateArchive => "create-archive",
            Self::ExtractArchive => "extract-archive",
            Self::BrowseArchive => "browse-archive",
            Self::ConvertImage => "convert-image",
            Self::PdfTools => "pdf-tools",
            Self::UnlockPreviewPdf => "unlock-preview-pdf",
            Self::ToggleTerminal => "toggle-terminal",
            Self::NewTerminal => "new-terminal",
            Self::OpenInTerminal => "open-in-terminal",
            Self::TogglePauseFirstOperation => "toggle-pause-first-operation",
            Self::CancelFirstOperation => "cancel-first-operation",
            Self::InspectorInfo => "inspector-info",
            Self::InspectorWork => "inspector-work",
            Self::InspectorLog => "inspector-log",
            Self::SaveWorkspace => "save-workspace",
            Self::ConnectRemote => "connect-remote",
            Self::ConnectS3 => "connect-s3",
            Self::Settings => "settings",
            Self::ShortcutReference => "shortcut-reference",
            Self::TagRed => "tag-red",
            Self::TagOrange => "tag-orange",
            Self::TagYellow => "tag-yellow",
            Self::TagGreen => "tag-green",
            Self::TagBlue => "tag-blue",
            Self::TagPurple => "tag-purple",
            Self::ClearTag => "clear-tag",
            Self::DetailsView => "details-view",
            Self::CompactView => "compact-view",
            Self::IconsView => "icons-view",
            Self::ConfigureColumns => "configure-columns",
            Self::ToggleExpandFolder => "toggle-expand-folder",
            Self::ToggleInlineFolderSizes => "toggle-inline-folder-sizes",
            Self::SortByName => "sort-by-name",
            Self::SortBySize => "sort-by-size",
            Self::SortByModified => "sort-by-modified",
            Self::SortByType => "sort-by-type",
            Self::ToggleSortDirection => "toggle-sort-direction",
            Self::FindDuplicates => "find-duplicates",
            Self::CompareFiles => "compare-files",
            Self::IncreaseTextSize => "increase-text-size",
            Self::DecreaseTextSize => "decrease-text-size",
            Self::ResetTextSize => "reset-text-size",
            Self::CompareDirectories => "compare-directories",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CommandDefinition {
    pub id: CommandId,
    /// The English name, which the palette also finds in other languages.
    pub label: &'static str,
    pub available: bool,
}

impl CommandDefinition {
    pub fn label(&self) -> &'static str {
        tr(self.label)
    }
}

pub const COMMANDS: &[CommandDefinition] = &[
    command(CommandId::SwitchPane, mark("Switch active pane"), true),
    command(CommandId::Open, mark("Open or descend"), true),
    command(CommandId::Parent, mark("Parent directory"), true),
    command(CommandId::Back, mark("History back"), true),
    command(CommandId::Forward, mark("History forward"), true),
    command(CommandId::CursorUp, mark("Move cursor up"), true),
    command(CommandId::CursorDown, mark("Move cursor down"), true),
    command(CommandId::CursorLeft, mark("Move cursor left"), true),
    command(CommandId::CursorRight, mark("Move cursor right"), true),
    command(
        CommandId::CursorFirst,
        mark("Move cursor to first item"),
        true,
    ),
    command(
        CommandId::CursorLast,
        mark("Move cursor to last item"),
        true,
    ),
    command(
        CommandId::CursorPageUp,
        mark("Move cursor one page up"),
        true,
    ),
    command(
        CommandId::CursorPageDown,
        mark("Move cursor one page down"),
        true,
    ),
    command(CommandId::ToggleSelection, mark("Toggle selection"), true),
    command(CommandId::SelectAll, mark("Select all"), true),
    command(CommandId::ClearSelection, mark("Clear selection"), true),
    command(CommandId::InvertSelection, mark("Invert selection"), true),
    command(CommandId::SelectGlob, mark("Select by glob"), true),
    command(CommandId::DeselectGlob, mark("Deselect by glob"), true),
    command(CommandId::FocusFilter, mark("Focus fuzzy filter"), true),
    command(CommandId::FocusLocation, mark("Edit location"), true),
    command(
        CommandId::ClearLayered,
        mark("Clear filter, selection, or panel"),
        true,
    ),
    command(CommandId::NewWindow, mark("New window"), true),
    command(CommandId::NewTab, mark("New tab"), true),
    command(CommandId::CloseTab, mark("Close tab"), true),
    command(CommandId::PreviousTab, mark("Previous tab"), true),
    command(CommandId::NextTab, mark("Next tab"), true),
    command(
        CommandId::Bookmark,
        mark("Bookmark current directory"),
        true,
    ),
    command(
        CommandId::NewFavoriteGroup,
        mark("New favorite group"),
        true,
    ),
    command(CommandId::Refresh, mark("Force refresh"), true),
    command(
        CommandId::MatchOtherPane,
        mark("Match other pane directory"),
        true,
    ),
    command(CommandId::SwapPanes, mark("Swap panes"), true),
    command(
        CommandId::ToggleOrientation,
        mark("Toggle split orientation"),
        true,
    ),
    command(
        CommandId::ToggleDualPane,
        mark("Toggle one or two file panels"),
        true,
    ),
    command(CommandId::ToggleSidebar, mark("Toggle sidebar"), true),
    command(
        CommandId::FocusSidebar,
        mark("Focus locations sidebar"),
        true,
    ),
    command(CommandId::TogglePreview, mark("Toggle inspector"), true),
    command(
        CommandId::ToggleInspectorFloat,
        mark("Toggle floating or docked inspector"),
        true,
    ),
    command(CommandId::FocusInspector, mark("Focus inspector"), true),
    command(CommandId::QuickLook, mark("Quick Look"), true),
    command(CommandId::ToggleHidden, mark("Toggle hidden files"), true),
    command(CommandId::FocusFiles, mark("Focus active file pane"), true),
    command(CommandId::JumpFolder, mark("Jump to folder"), true),
    command(CommandId::CommandPalette, mark("Command palette"), true),
    command(CommandId::ClassicKeymap, mark("Use classic keymap"), true),
    command(CommandId::ModernKeymap, mark("Use modern keymap"), true),
    command(CommandId::ViewFile, mark("View file"), true),
    command(CommandId::EditFile, mark("Edit file"), true),
    command(CommandId::QuickEdit, mark("Quick edit file…"), true),
    command(CommandId::Rename, mark("Rename"), true),
    command(CommandId::BatchRename, mark("Batch rename selection"), true),
    command(CommandId::OpenWith, mark("Open with application"), true),
    command(
        CommandId::OpenInNewTab,
        mark("Open folder in new tab"),
        true,
    ),
    command(CommandId::OpenOtherPane, mark("Open in other pane"), true),
    command(
        CommandId::Reveal,
        mark("Reveal in system file manager"),
        true,
    ),
    command(CommandId::CopyPath, mark("Copy path"), true),
    command(
        CommandId::CopyDirectoryPath,
        mark("Copy current folder path"),
        true,
    ),
    command(
        CommandId::CopyClipboard,
        mark("Copy to file clipboard"),
        true,
    ),
    command(CommandId::Cut, mark("Cut to file clipboard"), true),
    command(CommandId::Paste, mark("Paste file clipboard"), true),
    command(CommandId::Copy, mark("Copy to other pane"), true),
    command(CommandId::Move, mark("Move or rename"), true),
    command(CommandId::NewFile, mark("New file"), true),
    command(CommandId::NewFromTemplate, mark("New from template…"), true),
    command(CommandId::NewDirectory, mark("New directory"), true),
    command(
        CommandId::CreateSymlink,
        mark("Create symbolic link…"),
        true,
    ),
    command(CommandId::CreateHardlink, mark("Create hard link…"), true),
    command(
        CommandId::EditSymlinkTarget,
        mark("Edit symlink target…"),
        true,
    ),
    command(CommandId::Trash, mark("Move to trash"), true),
    command(CommandId::OpenTrash, mark("Open Trash"), true),
    command(
        CommandId::RestoreFromTrash,
        mark("Restore from Trash"),
        true,
    ),
    command(CommandId::EmptyTrash, mark("Empty Trash…"), true),
    command(CommandId::DeletePermanent, mark("Delete permanently"), true),
    command(CommandId::SecureDelete, mark("Secure delete files…"), true),
    command(CommandId::Undo, mark("Undo last file operation"), true),
    command(CommandId::Redo, mark("Redo last file operation"), true),
    command(
        CommandId::RecursiveSearch,
        mark("Search file contents"),
        true,
    ),
    command(
        CommandId::UnifiedSearch,
        mark("Search names and paths"),
        true,
    ),
    command(CommandId::Checksum, mark("Compute SHA-256 checksum"), true),
    command(
        CommandId::GenerateChecksumManifest,
        mark("Generate SHA256SUMS manifest"),
        true,
    ),
    command(
        CommandId::VerifyChecksumManifest,
        mark("Verify checksum manifest…"),
        true,
    ),
    command(
        CommandId::AnalyzeDiskUsage,
        mark("Analyze disk usage…"),
        true,
    ),
    command(CommandId::Permissions, mark("Edit permissions"), true),
    command(CommandId::CreateArchive, mark("Create archive"), true),
    command(CommandId::ExtractArchive, mark("Extract archive"), true),
    command(CommandId::BrowseArchive, mark("Browse archive"), true),
    command(CommandId::ConvertImage, mark("Convert image"), true),
    command(CommandId::PdfTools, mark("PDF tools"), true),
    command(
        CommandId::UnlockPreviewPdf,
        mark("Unlock password-protected PDF preview…"),
        true,
    ),
    command(CommandId::ToggleTerminal, mark("Toggle terminal"), true),
    command(
        CommandId::NewTerminal,
        mark("New terminal in the active folder"),
        true,
    ),
    command(
        CommandId::OpenInTerminal,
        mark("Open folder in new terminal"),
        true,
    ),
    command(
        CommandId::TogglePauseFirstOperation,
        mark("Pause or resume first background task"),
        true,
    ),
    command(
        CommandId::CancelFirstOperation,
        mark("Cancel first background task"),
        true,
    ),
    command(
        CommandId::InspectorInfo,
        mark("Show inspector information"),
        true,
    ),
    command(
        CommandId::InspectorWork,
        mark("Show background tasks"),
        true,
    ),
    command(CommandId::InspectorLog, mark("Show activity log"), true),
    command(
        CommandId::SaveWorkspace,
        mark("Save current workspace"),
        true,
    ),
    command(
        CommandId::ConnectRemote,
        mark("Connect to remote storage"),
        true,
    ),
    command(
        CommandId::ConnectS3,
        mark("Browse S3 / object storage…"),
        true,
    ),
    command(CommandId::Settings, mark("Settings"), true),
    command(
        CommandId::ShortcutReference,
        mark("Keyboard shortcuts"),
        true,
    ),
    command(CommandId::TagRed, mark("Tag selected items red"), true),
    command(
        CommandId::TagOrange,
        mark("Tag selected items orange"),
        true,
    ),
    command(
        CommandId::TagYellow,
        mark("Tag selected items yellow"),
        true,
    ),
    command(CommandId::TagGreen, mark("Tag selected items green"), true),
    command(CommandId::TagBlue, mark("Tag selected items blue"), true),
    command(
        CommandId::TagPurple,
        mark("Tag selected items purple"),
        true,
    ),
    command(CommandId::ClearTag, mark("Clear selected item tags"), true),
    command(CommandId::DetailsView, mark("Details view"), true),
    command(CommandId::CompactView, mark("Column view"), true),
    command(CommandId::IconsView, mark("Grid view"), true),
    command(
        CommandId::ConfigureColumns,
        mark("Configure list columns…"),
        true,
    ),
    command(
        CommandId::ToggleExpandFolder,
        mark("Expand or collapse folder"),
        true,
    ),
    command(
        CommandId::ToggleInlineFolderSizes,
        mark("Toggle inline folder sizes"),
        true,
    ),
    command(CommandId::SortByName, mark("Sort by name"), true),
    command(CommandId::SortBySize, mark("Sort by size"), true),
    command(
        CommandId::SortByModified,
        mark("Sort by modified date"),
        true,
    ),
    command(CommandId::SortByType, mark("Sort by type"), true),
    command(
        CommandId::ToggleSortDirection,
        mark("Reverse sort direction"),
        true,
    ),
    command(
        CommandId::FindDuplicates,
        mark("Find duplicate files"),
        true,
    ),
    command(
        CommandId::CompareFiles,
        mark("Compare files by contents"),
        true,
    ),
    command(
        CommandId::CompareDirectories,
        mark("Compare directories"),
        true,
    ),
    // Last, so that keys someone gave to another command before stay with it.
    command(
        CommandId::IncreaseTextSize,
        mark("Increase text size"),
        true,
    ),
    command(
        CommandId::DecreaseTextSize,
        mark("Decrease text size"),
        true,
    ),
    command(CommandId::ResetTextSize, mark("Reset text size"), true),
];

const fn command(id: CommandId, label: &'static str, available: bool) -> CommandDefinition {
    CommandDefinition {
        id,
        label,
        available,
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct KeyStroke {
    key: gdk::Key,
    modifiers: gdk::ModifierType,
}

#[derive(Clone)]
pub struct Keymap {
    inner: Rc<RefCell<KeymapState>>,
}

struct KeymapState {
    profile: KeymapProfile,
    overrides: KeymapOverrides,
    source: KeymapOverrides,
    bindings: HashMap<CommandId, Vec<(KeyStroke, String)>>,
}

impl Keymap {
    #[must_use]
    pub fn new(profile: KeymapProfile, overrides: KeymapOverrides) -> Self {
        let mut source: KeymapOverrides =
            toml_edit::de::from_str(DEFAULT_KEYMAPS).expect("bundled keymaps.toml must be valid");
        source.classic.extend(overrides.classic.clone());
        source.modern.extend(overrides.modern.clone());
        let state = KeymapState {
            profile,
            overrides,
            source,
            bindings: HashMap::new(),
        };
        let keymap = Self {
            inner: Rc::new(RefCell::new(state)),
        };
        keymap.rebuild();
        keymap
    }

    #[must_use]
    pub fn profile(&self) -> KeymapProfile {
        self.inner.borrow().profile
    }

    pub fn set_profile(&self, profile: KeymapProfile) {
        if self.profile() != profile {
            self.inner.borrow_mut().profile = profile;
            self.rebuild();
        }
    }

    #[must_use]
    pub fn command_for(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> Option<CommandId> {
        let stroke = normalized_stroke(key, modifiers);
        let state = self.inner.borrow();
        COMMANDS.iter().find_map(|definition| {
            state
                .bindings
                .get(&definition.id)
                .into_iter()
                .flatten()
                .any(|(binding, _)| *binding == stroke)
                .then_some(definition.id)
        })
    }

    #[must_use]
    pub fn binding_label(&self, command: CommandId) -> String {
        self.inner
            .borrow()
            .bindings
            .get(&command)
            .map(|bindings| {
                bindings
                    .iter()
                    .map(|(_, label)| label.as_str())
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_default()
    }

    fn rebuild(&self) {
        let mut state = self.inner.borrow_mut();
        let source = match state.profile {
            KeymapProfile::Classic => &state.source.classic,
            KeymapProfile::Modern => &state.source.modern,
        };
        let mut bindings = HashMap::new();
        for definition in COMMANDS {
            let parsed = source
                .get(definition.id.as_str())
                .into_iter()
                .flatten()
                .filter_map(|accelerator| {
                    let Some((key, modifiers)) = gtk::accelerator_parse(accelerator) else {
                        tracing::warn!(command = definition.id.as_str(), %accelerator, "ignoring invalid key binding");
                        return None;
                    };
                    Some((
                        normalized_stroke(key, modifiers),
                        shortcut_label(key, modifiers),
                    ))
                })
                .collect();
            bindings.insert(definition.id, parsed);
        }
        state.bindings = bindings;
    }

    pub fn overrides(&self) -> KeymapOverrides {
        self.inner.borrow().overrides.clone()
    }

    pub fn configure(&self, profile: KeymapProfile, overrides: KeymapOverrides) {
        let replacement = Self::new(profile, overrides);
        std::mem::swap(
            &mut *self.inner.borrow_mut(),
            &mut *replacement.inner.borrow_mut(),
        );
    }

    pub fn accelerators(&self, command: CommandId) -> Vec<String> {
        let state = self.inner.borrow();
        let source = match state.profile {
            KeymapProfile::Classic => &state.source.classic,
            KeymapProfile::Modern => &state.source.modern,
        };
        source.get(command.as_str()).cloned().unwrap_or_default()
    }

    /// Assign a shortcut and remove only that stroke from conflicting commands.
    pub fn assign(&self, command: CommandId, accelerator: Option<&str>) {
        let mut overrides = self.overrides();
        let source = match self.profile() {
            KeymapProfile::Classic => &mut overrides.classic,
            KeymapProfile::Modern => &mut overrides.modern,
        };
        if let Some((key, modifiers)) = accelerator.and_then(gtk::accelerator_parse) {
            let stroke = normalized_stroke(key, modifiers);
            for definition in COMMANDS {
                if definition.id == command {
                    continue;
                }
                let previous = self.accelerators(definition.id);
                let retained: Vec<_> = previous
                    .iter()
                    .filter(|value| {
                        gtk::accelerator_parse(*value).is_none_or(|(key, modifiers)| {
                            normalized_stroke(key, modifiers) != stroke
                        })
                    })
                    .cloned()
                    .collect();
                if retained != previous {
                    source.insert(definition.id.as_str().to_owned(), retained);
                }
            }
        }
        source.insert(
            command.as_str().to_owned(),
            accelerator.into_iter().map(str::to_owned).collect(),
        );
        self.configure(self.profile(), overrides);
    }
}

fn normalized_modifiers(modifiers: gdk::ModifierType) -> gdk::ModifierType {
    modifiers
        & (gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK
            | gdk::ModifierType::META_MASK)
}

fn normalized_stroke(key: gdk::Key, modifiers: gdk::ModifierType) -> KeyStroke {
    let key = key.to_lower();
    let mut modifiers = normalized_modifiers(modifiers);
    if matches!(key, gdk::Key::plus | gdk::Key::asterisk) {
        modifiers.remove(gdk::ModifierType::SHIFT_MASK);
    }
    KeyStroke { key, modifiers }
}

/// The keys of a shortcut as they are printed on a keyboard. GTK names them in
/// the language of the desktop, which may be English while Commander is not.
#[must_use]
pub fn shortcut_label(key: gdk::Key, modifiers: gdk::ModifierType) -> String {
    let label = gtk::accelerator_get_label(key, modifiers);
    let label = label.split('+').map(key_name).collect::<Vec<_>>().join("+");
    if !(gdk::Key::KP_Space..=gdk::Key::KP_Equal).contains(&key) {
        return label;
    }
    // GTK puts "KP" and a space, which can be a thin one, before a key of the number pad.
    label
        .split_once(char::is_whitespace)
        .map_or(label.clone(), |(before, key)| {
            let modifiers = before.rfind('+').map_or("", |end| &before[..=end]);
            format!("{modifiers}{} {key}", tr_c("Key on the keyboard", "Num"))
        })
}

fn key_name(name: &str) -> &str {
    match name {
        "Ctrl" => tr_c("Key on the keyboard", "Ctrl"),
        "Shift" => tr_c("Key on the keyboard", "Shift"),
        "Space" => tr_c("Key on the keyboard", "Space"),
        "Return" => tr_c("Key on the keyboard", "Return"),
        "Escape" => tr_c("Key on the keyboard", "Escape"),
        "Backspace" => tr_c("Key on the keyboard", "Backspace"),
        "Delete" => tr_c("Key on the keyboard", "Delete"),
        "Insert" => tr_c("Key on the keyboard", "Insert"),
        "Home" => tr_c("Key on the keyboard", "Home"),
        "End" => tr_c("Key on the keyboard", "End"),
        "Page Up" => tr_c("Key on the keyboard", "Page Up"),
        "Page Down" => tr_c("Key on the keyboard", "Page Down"),
        "Up" => tr_c("Key on the keyboard", "Up"),
        "Down" => tr_c("Key on the keyboard", "Down"),
        "Left" => tr_c("Key on the keyboard", "Left"),
        "Right" => tr_c("Key on the keyboard", "Right"),
        "Menu" => tr_c("Key on the keyboard", "Menu"),
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use relm4::gtk::gdk;

    use super::{CommandId, DEFAULT_KEYMAPS, KeymapOverrides, KeymapProfile, normalized_stroke};

    #[test]
    fn user_override_toml_is_deserializable() {
        let overrides: KeymapOverrides = toml_edit::de::from_str(
            r#"
                [classic]
                switch-pane = ["<Control>Tab"]
                [modern]
                refresh = ["F5"]
            "#,
        )
        .expect("override");

        assert_eq!(
            overrides.classic[CommandId::SwitchPane.as_str()][0],
            "<Control>Tab"
        );
        assert_eq!(overrides.modern[CommandId::Refresh.as_str()][0], "F5");
        assert_eq!(KeymapProfile::default(), KeymapProfile::Classic);
    }

    #[test]
    fn shifted_symbols_do_not_require_a_duplicate_binding() {
        let stroke = normalized_stroke(gdk::Key::plus, gdk::ModifierType::SHIFT_MASK);
        assert_eq!(stroke.key, gdk::Key::plus);
        assert!(stroke.modifiers.is_empty());
    }

    #[test]
    fn bundled_profiles_have_no_ambiguous_shortcuts() {
        let keymaps: KeymapOverrides =
            toml_edit::de::from_str(DEFAULT_KEYMAPS).expect("bundled keymaps");
        for (profile, bindings) in [
            (KeymapProfile::Classic, keymaps.classic),
            (KeymapProfile::Modern, keymaps.modern),
        ] {
            let mut owners = HashMap::new();
            for (command, shortcuts) in bindings {
                for shortcut in shortcuts {
                    let normalized = shortcut.to_ascii_lowercase();
                    assert_eq!(
                        owners.insert(normalized, command.clone()),
                        None,
                        "{shortcut} is assigned to more than one command in {profile:?}"
                    );
                }
            }
        }
    }
}
