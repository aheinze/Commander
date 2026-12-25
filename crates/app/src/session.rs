use dualpane_core::tr;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::commands::{KeymapOverrides, KeymapProfile};

mod shared;
use shared::{Shared, SharedHistory};

pub(crate) fn stored_name(name: &std::ffi::OsStr) -> String {
    dualpane_core::VPath::from(Path::new(name)).to_storage_string()
}

pub(crate) fn restored_name(name: &str) -> std::ffi::OsString {
    dualpane_core::VPath::from_storage_string(name)
        .into_path_buf()
        .into_os_string()
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorTheme {
    #[default]
    #[serde(alias = "carelo")]
    Automatic,
    #[serde(rename = "carelo-graphite")]
    Carelo,
    Midnight,
    Forest,
    Aubergine,
}

/// Visible optional columns, custom order/widths, and inline folder sizing for List view.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct ListColumnSettings {
    pub size: bool,
    pub modified: bool,
    pub kind: bool,
    pub permissions: bool,
    pub owner: bool,
    pub symlink_target: bool,
    pub inline_folder_sizes: bool,
    pub order: Vec<String>,
    pub widths: BTreeMap<String, i32>,
}

impl Default for ListColumnSettings {
    fn default() -> Self {
        Self {
            size: true,
            modified: true,
            kind: false,
            permissions: false,
            owner: false,
            symlink_target: false,
            inline_folder_sizes: false,
            order: Vec::new(),
            widths: BTreeMap::new(),
        }
    }
}

/// Persisted presentation mode for a file pane.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PaneViewMode {
    #[default]
    List,
    Grid,
    Columns,
}

/// Persisted sort field kept independent from the domain crate's serialization.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PaneSortKey {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

/// Presentation remembered for a particular folder. Names are restored only if still present.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct FolderViewSession {
    pub view_mode: PaneViewMode,
    pub sort_key: PaneSortKey,
    pub sort_descending: bool,
    pub show_hidden: bool,
    pub column_width: i32,
    pub scroll_y: u32,
    pub cursor_name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct NavigationSession {
    pub selection_marked: bool,
    pub columns: Vec<String>,
    pub selected_names: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub selected_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focused_column: Option<String>,
    pub horizontal_scroll: u32,
}

/// Persisted state for one pane.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct PaneSession {
    #[serde(default)]
    pub folders: BTreeMap<String, FolderViewSession>,
    #[serde(default)]
    pub locations: BTreeMap<String, NavigationSession>,
    pub tabs: Vec<String>,
    pub active_tab: usize,
    #[serde(default)]
    pub view_mode: PaneViewMode,
    #[serde(default)]
    pub sort_key: PaneSortKey,
    #[serde(default)]
    pub sort_descending: bool,
    #[serde(default)]
    pub show_hidden: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkspaceSession {
    pub name: String,
    pub left: String,
    pub right: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_pane: Option<PaneSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_pane: Option<PaneSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_pane: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dual_pane: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_split: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_position: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_width: Option<i32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FavoriteGroupSession {
    pub name: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CustomToolSession {
    pub name: String,
    pub command: String,
    #[serde(default = "default_tool_target")]
    pub applies_to: String,
    #[serde(default)]
    pub extensions: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Global workflow choices, with backwards-compatible defaults for existing sessions.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct WorkflowPreferences {
    pub restore_tabs: bool,
    pub browse_archives: bool,
    pub directories_first: bool,
    pub inspector_folder_sizes: bool,
    pub inspector_git: bool,
    pub remember_recent: bool,
    pub recent_limit: u32,
}

impl Default for WorkflowPreferences {
    fn default() -> Self {
        Self {
            restore_tabs: true,
            browse_archives: true,
            directories_first: true,
            inspector_folder_sizes: true,
            inspector_git: true,
            remember_recent: true,
            recent_limit: 12,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Searches {
    pub saved: BTreeMap<String, crate::features::SearchOptions>,
    pub recent: Vec<crate::features::SearchOptions>,
}

/// A named pair of locations and comparison options. Never persist reviewed
/// changes or file selections: a profile always produces a fresh comparison.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SyncProfile {
    pub left: String,
    pub right: String,
    pub reverse: bool,
    pub mirror: bool,
    pub verify: bool,
    pub exclusions: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionState {
    #[serde(default)]
    pub searches: Searches,
    #[serde(default)]
    pub sync_profiles: BTreeMap<String, SyncProfile>,
    #[serde(default)]
    pub rename_presets: BTreeMap<String, crate::features::rename_preview::Preset>,
    #[serde(default)]
    pub workflow: WorkflowPreferences,
    #[serde(default)]
    pub vertical_split: bool,
    #[serde(default = "default_dual_pane")]
    pub dual_pane: bool,
    #[serde(default = "default_split_position")]
    pub split_position: i32,
    #[serde(default)]
    pub left: PaneSession,
    #[serde(default)]
    pub right: PaneSession,
    #[serde(default)]
    pub keymap_profile: KeymapProfile,
    #[serde(default = "default_sidebar_visible")]
    pub sidebar_visible: bool,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: i32,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub collapsed_sidebar_groups: BTreeSet<String>,
    #[serde(default = "default_preview_visible")]
    pub preview_visible: bool,
    #[serde(default = "default_preview_floating")]
    pub preview_floating: bool,
    #[serde(default = "default_preview_width")]
    pub preview_width: i32,
    #[serde(default)]
    pub bookmarks: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bookmark_labels: BTreeMap<String, String>,
    #[serde(default)]
    pub favorite_groups: Vec<FavoriteGroupSession>,
    #[serde(default)]
    pub recent: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub folder_visits: BTreeMap<String, u32>,
    #[serde(default = "default_window_width")]
    pub window_width: i32,
    #[serde(default = "default_window_height")]
    pub window_height: i32,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceSession>,
    #[serde(default)]
    pub remote_uris: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remote_names: BTreeMap<String, String>,
    /// Saved remote address → the local folder GVfs last mounted it at.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remote_mounts: BTreeMap<String, String>,
    /// The language chosen in Settings, or nothing to follow the desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default)]
    pub appearance: AppearanceMode,
    #[serde(default)]
    pub color_theme: ColorTheme,
    /// Percent of the designed size.
    #[serde(default = "default_text_size")]
    pub text_size: u16,
    #[serde(default = "default_parallel_transfers")]
    pub parallel_transfers: bool,
    #[serde(default)]
    pub custom_tools: Vec<CustomToolSession>,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
    #[serde(default)]
    pub list_columns: ListColumnSettings,
    #[serde(default)]
    pub compact_rows: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            workflow: WorkflowPreferences::default(),
            vertical_split: false,
            dual_pane: true,
            split_position: 600,
            left: PaneSession::default(),
            right: PaneSession::default(),
            keymap_profile: KeymapProfile::default(),
            sidebar_visible: true,
            sidebar_width: default_sidebar_width(),
            collapsed_sidebar_groups: BTreeSet::new(),
            preview_visible: true,
            preview_floating: default_preview_floating(),
            preview_width: default_preview_width(),
            bookmarks: Vec::new(),
            bookmark_labels: BTreeMap::new(),
            favorite_groups: Vec::new(),
            searches: Searches::default(),
            sync_profiles: BTreeMap::new(),
            rename_presets: BTreeMap::new(),
            recent: Vec::new(),
            folder_visits: BTreeMap::new(),
            window_width: default_window_width(),
            window_height: default_window_height(),
            workspaces: Vec::new(),
            remote_uris: Vec::new(),
            remote_names: BTreeMap::new(),
            remote_mounts: BTreeMap::new(),
            language: None,
            appearance: AppearanceMode::default(),
            color_theme: ColorTheme::default(),
            text_size: default_text_size(),
            parallel_transfers: default_parallel_transfers(),
            custom_tools: Vec::new(),
            tags: BTreeMap::new(),
            list_columns: ListColumnSettings::default(),
            compact_rows: false,
        }
    }
}

const fn default_text_size() -> u16 {
    100
}

const fn default_split_position() -> i32 {
    600
}

const fn default_dual_pane() -> bool {
    true
}

pub(crate) const fn default_sidebar_width() -> i32 {
    250
}

const fn default_sidebar_visible() -> bool {
    true
}

const fn default_preview_visible() -> bool {
    true
}

const fn default_preview_floating() -> bool {
    true
}

const fn default_preview_width() -> i32 {
    340
}

const fn default_parallel_transfers() -> bool {
    true
}

fn default_tool_target() -> String {
    "both".to_owned()
}

const fn default_true() -> bool {
    true
}

const fn default_window_width() -> i32 {
    1_520
}

const fn default_window_height() -> i32 {
    900
}

/// Files loaded before GTK starts. Disk access happens on the session worker.
#[derive(Debug, Default)]
pub struct StartupState {
    pub(crate) history: crate::history_store::HistoryState,
    /// What to tell the user about a history or settings file that could not be read.
    pub(crate) history_warning: Option<String>,
    pub session: Option<SessionState>,
    pub keymap_overrides: KeymapOverrides,
}

/// Session-worker setup failures.
#[derive(Debug, Error)]
pub enum SessionError {
    #[error("failed to spawn session worker: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("session worker stopped during startup")]
    StartupDisconnected,
}

/// Dedicated session I/O worker. UI code only sends immutable values through a channel.
pub struct SessionWorker {
    sender: Sender<SessionCommand>,
    worker: Option<JoinHandle<()>>,
}

impl SessionWorker {
    /// Starts the worker and returns any saved state loaded on that thread.
    ///
    /// # Errors
    ///
    /// Returns thread setup or startup-channel failures.
    pub fn start() -> Result<(Self, StartupState), SessionError> {
        let (sender, receiver) = mpsc::channel();
        let (initial_sender, initial_receiver) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("dualpane-session".to_owned())
            .spawn(move || session_loop(receiver, initial_sender))
            .map_err(SessionError::Spawn)?;
        let initial = initial_receiver
            .recv()
            .map_err(|_| SessionError::StartupDisconnected)?;
        Ok((
            Self {
                sender,
                worker: Some(worker),
            },
            initial,
        ))
    }

    pub(crate) fn history_writer(&self) -> HistoryWriter {
        HistoryWriter(self.sender.clone())
    }

    pub(crate) fn request_shutdown(&self) {
        let _ = self.sender.send(SessionCommand::Shutdown);
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Queues a complete state snapshot for an atomic worker-thread write.
    pub fn save(&self, state: SessionState) {
        let _ = self.sender.send(SessionCommand::Save(Box::new(state)));
    }

    pub fn save_keymap(
        &self,
        overrides: KeymapOverrides,
        reply: impl FnOnce(Result<(), String>) + Send + 'static,
    ) {
        if let Err(error) = self
            .sender
            .send(SessionCommand::Keymap(overrides, Box::new(reply)))
            && let SessionCommand::Keymap(_, reply) = error.0
        {
            reply(Err(tr("The settings worker has stopped").to_owned()));
        }
    }
}

impl Drop for SessionWorker {
    fn drop(&mut self) {
        let _ = self.sender.send(SessionCommand::Shutdown);
        if let Some(worker) = self.worker.take().filter(JoinHandle::is_finished) {
            let _ = worker.join();
        }
    }
}

#[derive(Clone)]
pub(crate) struct HistoryWriter(Sender<SessionCommand>);
impl HistoryWriter {
    pub(crate) fn save(&self, state: crate::history_store::HistoryState) {
        let _ = self.0.send(SessionCommand::History(Box::new(state), None));
    }
    pub(crate) fn save_confirmed(
        &self,
        state: crate::history_store::HistoryState,
    ) -> Result<(), String> {
        let (send, receive) = mpsc::sync_channel(1);
        self.0
            .send(SessionCommand::History(Box::new(state), Some(send)))
            .map_err(|_| tr("History worker stopped").to_owned())?;
        receive
            .recv()
            .map_err(|_| tr("History worker stopped").to_owned())?
    }
}

enum SessionCommand {
    Keymap(KeymapOverrides, Box<dyn FnOnce(Result<(), String>) + Send>),
    History(
        Box<crate::history_store::HistoryState>,
        Option<mpsc::SyncSender<Result<(), String>>>,
    ),
    Save(Box<SessionState>),
    Shutdown,
}

fn session_loop(
    receiver: Receiver<SessionCommand>,
    initial_sender: mpsc::SyncSender<StartupState>,
) {
    let mut warnings = Vec::new();
    let session = saved_file(session_path(), legacy_session_path()).and_then(|path| {
        shared::read_toml::<SessionState>(&path).unwrap_or_else(|error| {
            warnings.push(match shared::set_aside(&path) {
                Ok(kept) => tr!(
                    "The saved settings could not be read: {error}. They were moved to {path}, and Commander starts with its standard settings.",
                    error,
                    path = kept.display()
                ),
                Err(_) => tr!(
                    "The saved settings in {path} could not be read: {error}. Commander starts with its standard settings.",
                    path = path.display(),
                    error
                ),
            });
            None
        })
    });
    // Before anything here puts a message for the user into words.
    if let Some(language) = session.as_ref().and_then(|state| state.language.as_deref()) {
        dualpane_core::i18n::use_language(language);
    }
    let mut history_file = crate::history_store::path().map(SharedHistory::open);
    let legacy_history = legacy_state_directory().map(|directory| directory.join("history.json"));
    let (history, warning) = saved_file(crate::history_store::path(), legacy_history)
        .map(|path| crate::history_store::load(&path))
        .unwrap_or_default();
    warnings.extend(warning);
    let keymap_overrides = saved_file(keymap_path(), legacy_keymap_path())
        .and_then(|path| {
            // People write this file by hand, so it stays where it is until shortcuts are saved.
            shared::read_toml::<KeymapOverrides>(&path).unwrap_or_else(|error| {
                warnings.push(tr!(
                    "The keyboard shortcuts in {path} could not be read: {error}. Commander uses its standard shortcuts.",
                    path = path.display(),
                    error
                ));
                None
            })
        })
        .unwrap_or_default();
    let mut session_file = session_path().map(|path| {
        let own = session.clone().unwrap_or_default();
        Shared::new(path, own, shared::merge_session)
    });
    let mut keymap_file =
        keymap_path().map(|path| Shared::new(path, keymap_overrides.clone(), shared::merge_keymap));
    let _ = initial_sender.send(StartupState {
        history,
        history_warning: (!warnings.is_empty()).then(|| warnings.join("\n")),
        session,
        keymap_overrides,
    });

    while let Ok(command) = receiver.recv() {
        match command {
            SessionCommand::Keymap(overrides, reply) => {
                reply(
                    keymap_file
                        .as_mut()
                        .ok_or_else(|| tr("No configuration directory is available").to_owned())
                        .and_then(|file| file.save(overrides)),
                );
            }
            SessionCommand::Save(state) => {
                if let Some(file) = &mut session_file
                    && let Err(error) = file.save(*state)
                {
                    tracing::warn!(%error, "failed to persist session");
                }
            }
            SessionCommand::History(state, acknowledgement) => {
                let result = history_file
                    .as_mut()
                    .ok_or_else(|| tr("No history state directory is available").to_owned())
                    .and_then(|file| file.save(*state));
                if let Err(error) = &result {
                    tracing::error!(%error, "failed to persist undo history");
                }
                if let Some(acknowledgement) = acknowledgement {
                    let _ = acknowledgement.send(result);
                }
            }
            SessionCommand::Shutdown => return,
        }
    }
}

pub(crate) fn state_directory() -> Option<PathBuf> {
    let project = ProjectDirs::from("com", "agentejo", "Commander")?;
    Some(
        project
            .state_dir()
            .unwrap_or_else(|| project.data_local_dir())
            .to_owned(),
    )
}

fn legacy_state_directory() -> Option<PathBuf> {
    let project = ProjectDirs::from("org", "example", "Dualpane")?;
    Some(
        project
            .state_dir()
            .unwrap_or_else(|| project.data_local_dir())
            .to_owned(),
    )
}

fn session_path() -> Option<PathBuf> {
    Some(state_directory()?.join("session.toml"))
}

fn legacy_session_path() -> Option<PathBuf> {
    Some(legacy_state_directory()?.join("session.toml"))
}

fn keymap_path() -> Option<PathBuf> {
    let project = ProjectDirs::from("com", "agentejo", "Commander")?;
    Some(project.config_dir().join("keymaps.toml"))
}

fn legacy_keymap_path() -> Option<PathBuf> {
    let project = ProjectDirs::from("org", "example", "Dualpane")?;
    Some(project.config_dir().join("keymaps.toml"))
}

/// The file to read at startup: the one in use, or the one an earlier version left.
fn saved_file(path: Option<PathBuf>, legacy: Option<PathBuf>) -> Option<PathBuf> {
    path.filter(|path| path.exists()).or(legacy)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{
        AppearanceMode, ColorTheme, CustomToolSession, FavoriteGroupSession, PaneSession, Searches,
        SessionState, WorkspaceSession,
    };

    #[test]
    fn session_round_trips_through_toml_edit() {
        let options = crate::features::SearchOptions {
            query: "project.*".into(),
            search_content: true,
            regex: true,
            modified_days: Some(7),
            tag: Some("red".into()),
            max_depth: Some(3),
            extension: Some("rs".into()),
            kind: Some(dualpane_core::EntryKind::File),
            ..Default::default()
        };
        let state = SessionState {
            workflow: super::WorkflowPreferences::default(),
            vertical_split: true,
            dual_pane: false,
            split_position: 420,
            left: PaneSession {
                tabs: vec!["/home".to_owned(), "/tmp".to_owned()],
                active_tab: 1,
                view_mode: Default::default(),
                sort_key: Default::default(),
                sort_descending: false,
                show_hidden: false,
                ..PaneSession::default()
            },
            right: PaneSession {
                tabs: vec!["/".to_owned()],
                active_tab: 0,
                view_mode: Default::default(),
                sort_key: Default::default(),
                sort_descending: false,
                show_hidden: false,
                ..PaneSession::default()
            },
            keymap_profile: Default::default(),
            sidebar_visible: true,
            sidebar_width: 285,
            collapsed_sidebar_groups: BTreeSet::from([
                "devices".to_owned(),
                "favorite:Projects".to_owned(),
            ]),
            preview_visible: true,
            preview_floating: false,
            preview_width: 412,
            bookmarks: vec!["/home".to_owned()],
            bookmark_labels: BTreeMap::from([("/home".to_owned(), "Personal".to_owned())]),
            favorite_groups: vec![FavoriteGroupSession {
                name: "Projects".to_owned(),
                paths: vec!["/home/project".to_owned()],
                labels: BTreeMap::from([("/home/project".to_owned(), "Work / API".to_owned())]),
            }],
            rename_presets: BTreeMap::from([(
                "Photos v1.2".into(),
                crate::features::rename_preview::Preset {
                    keep_extensions: true,
                    steps: vec![
                        crate::features::rename_preview::Step::Replace {
                            find: "IMG_".into(),
                            replacement: String::new(),
                            match_case: false,
                            regex: false,
                        },
                        crate::features::rename_preview::Step::Number {
                            template: "{parent}-{n}-{name}".into(),
                            start: 5,
                            padding: 3,
                        },
                    ],
                },
            )]),
            sync_profiles: BTreeMap::from([(
                "Work v1.2".into(),
                super::SyncProfile {
                    left: "/work".into(),
                    right: "/backup".into(),
                    reverse: true,
                    mirror: false,
                    verify: true,
                    exclusions: "*.log, .git".into(),
                },
            )]),
            searches: Searches {
                saved: BTreeMap::from([("Source v1.2".to_owned(), options.clone())]),
                recent: vec![options],
            },
            recent: vec!["/tmp".to_owned()],
            folder_visits: BTreeMap::from([("/tmp".to_owned(), 3)]),
            window_width: 1_440,
            window_height: 880,
            workspaces: vec![WorkspaceSession {
                name: "Code".to_owned(),
                left: "/home".to_owned(),
                right: "/tmp".to_owned(),
                left_pane: Some(PaneSession {
                    tabs: vec!["/home".to_owned(), "/home/project".to_owned()],
                    active_tab: 1,
                    ..PaneSession::default()
                }),
                right_pane: Some(PaneSession {
                    tabs: vec!["/tmp".to_owned()],
                    active_tab: 0,
                    ..PaneSession::default()
                }),
                active_pane: Some(1),
                dual_pane: Some(true),
                vertical_split: Some(false),
                split_position: Some(560),
                sidebar_visible: Some(true),
                sidebar_width: Some(308),
                preview_visible: Some(false),
                preview_width: Some(340),
            }],
            remote_uris: vec!["sftp://example.com".to_owned()],
            remote_names: BTreeMap::from([(
                "sftp://example.com".to_owned(),
                "Work server".to_owned(),
            )]),
            remote_mounts: BTreeMap::from([(
                "sftp://example.com".to_owned(),
                "/run/user/1000/gvfs/sftp:host=example.com".to_owned(),
            )]),
            language: Some("de".to_owned()),
            appearance: AppearanceMode::System,
            color_theme: ColorTheme::Forest,
            text_size: 125,
            parallel_transfers: false,
            custom_tools: vec![CustomToolSession {
                name: "Inspect".to_owned(),
                command: "file %path%".to_owned(),
                applies_to: "files".to_owned(),
                extensions: String::new(),
                enabled: true,
            }],
            tags: BTreeMap::from([("/tmp".to_owned(), "blue".to_owned())]),
            compact_rows: true,
            list_columns: super::ListColumnSettings {
                permissions: true,
                owner: true,
                order: vec![
                    "name".to_owned(),
                    "permissions".to_owned(),
                    "size".to_owned(),
                ],
                widths: BTreeMap::from([("size".to_owned(), 110), ("owner".to_owned(), 96)]),
                ..super::ListColumnSettings::default()
            },
        };

        let encoded = toml_edit::ser::to_string_pretty(&state).expect("encode");
        let decoded: SessionState = toml_edit::de::from_str(&encoded).expect("decode");

        assert_eq!(decoded, state);
    }

    #[test]
    fn favorites_without_custom_labels_remain_loadable() {
        let decoded: SessionState = toml_edit::de::from_str(
            r#"
                bookmarks = ["/home/project"]
                [[favorite_groups]]
                name = "Work"
                paths = ["/home/project"]
            "#,
        )
        .unwrap();
        assert_eq!(decoded.bookmarks, ["/home/project"]);
        assert!(decoded.bookmark_labels.is_empty());
        assert_eq!(decoded.favorite_groups[0].paths, ["/home/project"]);
        assert!(decoded.favorite_groups[0].labels.is_empty());
    }

    #[test]
    fn m2_session_uses_defaults_for_m3_fields() {
        let decoded: SessionState = toml_edit::de::from_str(
            r#"
                vertical_split = false
                split_position = 600
                remote_uris = ["sftp://example.com"]
                [left]
                tabs = ["/tmp"]
                active_tab = 0
                [right]
                tabs = ["/"]
                active_tab = 0
            "#,
        )
        .expect("legacy session");

        assert!(decoded.rename_presets.is_empty());
        assert!(decoded.sidebar_visible);
        assert_eq!(decoded.sidebar_width, 250);
        assert!(decoded.collapsed_sidebar_groups.is_empty());
        assert!(decoded.dual_pane);
        assert!(decoded.preview_visible);
        assert_eq!(decoded.preview_width, 340);
        assert!(decoded.bookmarks.is_empty());
        assert!(decoded.recent.is_empty());
        assert_eq!(decoded.window_width, 1_520);
        assert_eq!(decoded.window_height, 900);
        assert!(decoded.workspaces.is_empty());
        assert_eq!(decoded.remote_uris, ["sftp://example.com"]);
        assert!(decoded.remote_names.is_empty());
        assert!(decoded.remote_mounts.is_empty());
        assert_eq!(decoded.appearance, AppearanceMode::Dark);
        assert!(decoded.tags.is_empty());
        assert_eq!(decoded.keymap_profile, Default::default());
        assert_eq!(decoded.left.sort_key, Default::default());
        assert!(!decoded.left.sort_descending);
        assert!(!decoded.left.show_hidden);
    }

    #[test]
    fn legacy_workspaces_remain_loadable_as_location_pairs() {
        let decoded: SessionState = toml_edit::de::from_str(
            r#"
                [[workspaces]]
                name = "Legacy"
                left = "/home"
                right = "/tmp"
            "#,
        )
        .expect("legacy workspace session");

        let workspace = &decoded.workspaces[0];
        assert_eq!(workspace.name, "Legacy");
        assert_eq!(workspace.left, "/home");
        assert_eq!(workspace.right, "/tmp");
        assert!(workspace.left_pane.is_none());
        assert!(workspace.right_pane.is_none());
        assert!(workspace.dual_pane.is_none());
    }

    #[test]
    fn legacy_carelo_theme_migrates_to_automatic() {
        let decoded: SessionState = toml_edit::de::from_str(
            r#"
                color_theme = "carelo"
                [left]
                tabs = []
                active_tab = 0
                [right]
                tabs = []
                active_tab = 0
            "#,
        )
        .expect("legacy Carelo theme");

        assert_eq!(decoded.color_theme, ColorTheme::Automatic);
        assert_eq!(decoded.text_size, 100);
        let encoded = toml_edit::ser::to_string_pretty(&decoded).expect("encode");
        assert!(encoded.contains("color_theme = \"automatic\""));
    }
}
