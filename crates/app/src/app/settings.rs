//! Searchable keyboard configuration and staged application preferences.

use super::dialogs::{dialog_actions, utility_dialog};
use super::*;

#[cfg(test)]
mod tests;
mod updates;

#[derive(Clone, Debug)]
pub(crate) struct SettingsDraft {
    pub appearance: AppearanceMode,
    pub color_theme: ColorTheme,
    pub text_size: u16,
    pub language: Option<String>,
    pub parallel_transfers: bool,
    pub workflow: WorkflowPreferences,
    pub profile: KeymapProfile,
    pub overrides: KeymapOverrides,
    pub clear_recent: bool,
}

impl SettingsDraft {
    fn from_model(model: &AppModel) -> Self {
        Self {
            appearance: model.appearance,
            color_theme: model.color_theme,
            text_size: model.text_size,
            language: model.language.clone(),
            parallel_transfers: model.parallel_transfers,
            workflow: model.workflow.clone(),
            profile: model.keymap.profile(),
            overrides: model.keymap.overrides(),
            clear_recent: false,
        }
    }

    fn keymap(&self) -> Keymap {
        Keymap::new(self.profile, self.overrides.clone())
    }
}

pub(super) fn startup_pane(
    saved: &PaneSession,
    restore: bool,
    path: Option<&VPath>,
) -> PaneSession {
    let mut pane = saved.clone();
    if !restore {
        pane.tabs.clear();
        pane.active_tab = 0;
        pane.locations.clear();
        pane.folders.clear();
    }
    overridden_session(&pane, path)
}

pub(super) fn show(model: &AppModel, sender: &ComponentSender<AppModel>) {
    if let Some(parent) = relm4::main_application().active_window() {
        let (dialog, _) = build(
            SettingsDraft::from_model(model),
            sender.input_sender().clone(),
        );
        dialog.present(Some(&parent));
    }
}

struct SettingsUi {
    draft: Rc<RefCell<SettingsDraft>>,
    stack: gtk::Stack,
    search: gtk::SearchEntry,
    shortcuts: gtk::ListBox,
    apply: gtk::Button,
    cancel: gtk::Button,
}

fn build(draft: SettingsDraft, input: relm4::Sender<AppMsg>) -> (adw::Dialog, Rc<SettingsUi>) {
    let initial = draft.clone();
    let draft = Rc::new(RefCell::new(draft));
    let (dialog, view) = utility_dialog(tr("Settings"), 820, 680, "settings-dialog");
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.set_vexpand(true);
    let stack = gtk::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(110);
    let navigation = build_navigation(&stack);
    body.append(&navigation);
    body.append(&stack);
    root.append(&body);

    let workflow = page(
        &stack,
        "workflow",
        tr("Workflow"),
        tr("Make Commander fit the way you work."),
    );
    section(&workflow, tr("Startup & navigation"));
    let startup_card = card(&workflow);
    toggle(
        &startup_card,
        tr("Restore tabs and folders"),
        tr("Reopen your previous locations on startup. Otherwise, start in Home."),
        initial.workflow.restore_tabs,
        {
            let draft = draft.clone();
            move |value| draft.borrow_mut().workflow.restore_tabs = value
        },
    );
    toggle(
        &startup_card,
        tr("Keep folders first"),
        tr("Group folders before files in both panes, regardless of sort direction."),
        initial.workflow.directories_first,
        {
            let draft = draft.clone();
            move |value| draft.borrow_mut().workflow.directories_first = value
        },
    );
    toggle(
        &startup_card,
        tr("Browse archives in Commander"),
        tr("Open supported archives as folders. Turn off to use the default application."),
        initial.workflow.browse_archives,
        {
            let draft = draft.clone();
            move |value| draft.borrow_mut().workflow.browse_archives = value
        },
    );
    section(&workflow, tr("File transfers"));
    let transfers_card = card(&workflow);
    toggle(
        &transfers_card,
        tr("Parallel transfers"),
        tr(
            "Copy file contents concurrently when the storage supports it. Turn off for sequential transfers.",
        ),
        initial.parallel_transfers,
        {
            let draft = draft.clone();
            move |value| draft.borrow_mut().parallel_transfers = value
        },
    );
    card_note(
        &workflow,
        tr("Copied files are verified automatically. Undo and recovery stay available."),
    );
    section(&workflow, tr("Custom actions"));
    let custom_card = card(&workflow);
    let tools = action(
        &custom_card,
        tr("Context menu tools"),
        tr("Manage commands for your selected files and folders."),
        tr("Manage…"),
    );
    tools.connect_clicked({
        let input = input.clone();
        move |_| {
            let _ = input.send(AppMsg::ManageCustomTools);
        }
    });

    let keyboard = page(
        &stack,
        "keyboard",
        tr("Keyboard"),
        tr("Find an action, then press the shortcut you want to use in the file panes."),
    );
    let profile_card = card(&keyboard);
    let profile = gtk::DropDown::from_strings(&[
        tr("Classic · function keys"),
        tr("Modern · familiar shortcuts"),
    ]);
    profile.add_css_class("settings-dropdown");
    profile.set_selected(u32::from(initial.profile == KeymapProfile::Modern));
    row(
        &profile_card,
        tr("Keyboard profile"),
        tr("Custom shortcuts are saved separately for each profile."),
        &profile,
    );
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(tr("Search actions or shortcuts…")));
    search.update_property(&[gtk::accessible::Property::Label(tr(
        "Search keyboard shortcuts",
    ))]);
    search.add_css_class("settings-search");
    keyboard.append(&search);
    let shortcuts_card = card(&keyboard);
    shortcuts_card.add_css_class("settings-shortcuts-card");
    let shortcuts = gtk::ListBox::new();
    shortcuts.set_selection_mode(gtk::SelectionMode::None);
    shortcuts.add_css_class("settings-shortcuts");
    let empty = gtk::Label::new(Some(tr("No matching actions. Try another search.")));
    empty.add_css_class("settings-description");
    empty.set_margin_top(24);
    empty.set_margin_bottom(24);
    empty.set_wrap(true);
    shortcuts.set_placeholder(Some(&empty));
    shortcuts_card.append(&shortcuts);
    let reset = gtk::Button::with_label(tr("Reset this profile to defaults"));
    reset.add_css_class("settings-secondary-button");
    reset.set_halign(gtk::Align::Start);
    reset.set_margin_top(14);
    keyboard.append(&reset);

    let appearance = page(
        &stack,
        "appearance",
        tr("Appearance"),
        tr("Choose a comfortable palette for your workspace."),
    );
    section(&appearance, tr("Theme & colors"));
    let theme_card = card(&appearance);
    let mode = gtk::DropDown::from_strings(&[tr("Follow system"), tr("Light"), tr("Dark")]);
    mode.add_css_class("settings-dropdown");
    mode.set_selected(match initial.appearance {
        AppearanceMode::System => 0,
        AppearanceMode::Light => 1,
        AppearanceMode::Dark => 2,
    });
    row(
        &theme_card,
        tr("Appearance"),
        tr("Follow the desktop or choose a fixed appearance."),
        &mode,
    );
    mode.connect_selected_notify({
        let draft = draft.clone();
        move |picker| {
            draft.borrow_mut().appearance = match picker.selected() {
                0 => AppearanceMode::System,
                1 => AppearanceMode::Light,
                _ => AppearanceMode::Dark,
            }
        }
    });
    let theme = gtk::DropDown::from_strings(&[
        tr("Automatic (Omarchy)"),
        tr("Carelo Graphite"),
        tr("Midnight Blue"),
        tr("Forest"),
        tr("Aubergine"),
    ]);
    theme.add_css_class("settings-dropdown");
    theme.set_selected(match initial.color_theme {
        ColorTheme::Automatic => 0,
        ColorTheme::Carelo => 1,
        ColorTheme::Midnight => 2,
        ColorTheme::Forest => 3,
        ColorTheme::Aubergine => 4,
    });
    row(
        &theme_card,
        tr("Color theme"),
        tr("Automatic follows Omarchy and falls back to Carelo Graphite."),
        &theme,
    );
    theme.connect_selected_notify({
        let draft = draft.clone();
        move |picker| {
            draft.borrow_mut().color_theme = match picker.selected() {
                1 => ColorTheme::Carelo,
                2 => ColorTheme::Midnight,
                3 => ColorTheme::Forest,
                4 => ColorTheme::Aubergine,
                _ => ColorTheme::Automatic,
            }
        }
    });
    if let Some(name) = omarchy::current_theme_name() {
        card_note(
            &appearance,
            &tr!("Automatic is following the {name} palette.", name),
        );
    }
    section(&appearance, tr("Text"));
    let text_card = card(&appearance);
    let sizes = text_size::TEXT_SIZES.map(|size| match size {
        100 => tr("100% (default)").to_owned(),
        size => format!("{size}%"),
    });
    let size = gtk::DropDown::from_strings(&sizes.each_ref().map(String::as_str));
    size.add_css_class("settings-dropdown");
    size.set_selected(
        text_size::TEXT_SIZES
            .iter()
            .position(|size| *size == initial.text_size)
            .map_or(gtk::INVALID_LIST_POSITION, |index| index as u32),
    );
    row(
        &text_card,
        tr("Text size"),
        tr("Applies to the whole window, including the terminal."),
        &size,
    );
    size.connect_selected_notify({
        let draft = draft.clone();
        move |picker| {
            if let Some(size) = text_size::TEXT_SIZES.get(picker.selected() as usize) {
                draft.borrow_mut().text_size = *size;
            }
        }
    });
    section(&appearance, tr("Language"));
    let language_card = card(&appearance);
    let languages: Vec<_> = i18n::languages().collect();
    let names: Vec<_> = std::iter::once(tr("Follow system"))
        .chain(languages.iter().map(|(_, name)| *name))
        .collect();
    let language = gtk::DropDown::from_strings(&names);
    language.add_css_class("settings-dropdown");
    language.set_selected(
        languages
            .iter()
            .position(|(code, _)| initial.language.as_deref() == Some(code))
            .map_or(0, |index| index as u32 + 1),
    );
    row(
        &language_card,
        tr("Language"),
        tr("Takes effect the next time you start Commander."),
        &language,
    );
    language.connect_selected_notify({
        let draft = draft.clone();
        move |picker| {
            draft.borrow_mut().language = (picker.selected() as usize)
                .checked_sub(1)
                .and_then(|index| languages.get(index))
                .map(|(code, _)| (*code).to_owned());
        }
    });
    section(&appearance, tr("Inspector"));
    let inspector_card = card(&appearance);
    toggle(
        &inspector_card,
        tr("Calculate folder sizes"),
        tr(
            "Scan folder contents for the inspector. Turn off to reduce background work on large or remote folders.",
        ),
        initial.workflow.inspector_folder_sizes,
        {
            let draft = draft.clone();
            move |value| draft.borrow_mut().workflow.inspector_folder_sizes = value
        },
    );
    toggle(
        &inspector_card,
        tr("Show Git information"),
        tr("Look up repository status for the focused item in the inspector."),
        initial.workflow.inspector_git,
        {
            let draft = draft.clone();
            move |value| draft.borrow_mut().workflow.inspector_git = value
        },
    );

    let privacy = page(
        &stack,
        "privacy",
        tr("History"),
        tr("Control the recent locations shown in the sidebar and command palette."),
    );
    section(&privacy, tr("Recent locations"));
    let history_card = card(&privacy);
    let remember = toggle(
        &history_card,
        tr("Remember recent locations"),
        tr(
            "Also remembers search queries and filters. Turning this off clears both histories when you apply.",
        ),
        initial.workflow.remember_recent,
        {
            let draft = draft.clone();
            move |value| draft.borrow_mut().workflow.remember_recent = value
        },
    );
    let limit = gtk::SpinButton::with_range(5.0, 100.0, 1.0);
    limit.set_value(f64::from(initial.workflow.recent_limit.clamp(5, 100)));
    limit.set_sensitive(initial.workflow.remember_recent);
    row(
        &history_card,
        tr("Recent-location limit"),
        tr("Keep 5 to 100 entries in each history."),
        &limit,
    );
    limit.connect_value_changed({
        let draft = draft.clone();
        move |spin| draft.borrow_mut().workflow.recent_limit = spin.value_as_int() as u32
    });
    remember.connect_active_notify({
        let limit = limit.clone();
        move |switch| limit.set_sensitive(switch.is_active())
    });
    let clear = action(
        &history_card,
        tr("Clear recent locations"),
        tr("Also clears recent searches. Named searches and bookmarks are kept."),
        tr("Clear…"),
    );
    clear.connect_clicked({
        let draft = draft.clone();
        move |button| {
            draft.borrow_mut().clear_recent = true;
            button.set_label(tr("Clears on Apply"));
            button.set_sensitive(false);
        }
    });
    card_note(
        &privacy,
        tr(
            "Tabs, per-folder view state, and file-operation recovery records are stored separately.",
        ),
    );

    let about = page(&stack, "about", "", "");
    let hero = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    hero.add_css_class("settings-card");
    hero.add_css_class("settings-about-hero");
    let icon = gtk::Image::from_resource(
        "/com/agentejo/Commander/icons/scalable/apps/com.agentejo.Commander.svg",
    );
    icon.set_pixel_size(64);
    icon.set_valign(gtk::Align::Center);
    hero.append(&icon);
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 4);
    labels.set_valign(gtk::Align::Center);
    labels.set_hexpand(true);
    let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    title_row.set_valign(gtk::Align::Center);
    let name = gtk::Label::new(Some(crate::APP_NAME));
    name.set_xalign(0.0);
    name.add_css_class("title-2");
    title_row.append(&name);
    let version = gtk::Label::new(Some(&tr!(
        "Version {version}",
        version = env!("CARGO_PKG_VERSION")
    )));
    version.set_xalign(0.0);
    version.set_valign(gtk::Align::Center);
    version.set_selectable(true);
    version.set_can_focus(false);
    version.add_css_class("settings-version-badge");
    title_row.append(&version);
    labels.append(&title_row);
    let tagline = gtk::Label::new(Some(tr(
        "A native, keyboard-first, dual-pane file manager.",
    )));
    tagline.set_xalign(0.0);
    tagline.set_wrap(true);
    tagline.add_css_class("settings-description");
    labels.append(&tagline);
    hero.append(&labels);
    about.append(&hero);
    let updates = updates::Panel::new(input.clone());
    about.append(&updates.root);
    dialog.connect_closed(move |_| updates.close());
    section(&about, tr("Details"));
    let details_card = card(&about);
    let creator = gtk::Label::new(None);
    creator.set_markup("<a href=\"https://github.com/aheinze\">Artur Heinze</a>");
    creator.set_xalign(1.0);
    creator.set_tooltip_text(Some(tr("View Artur Heinze’s GitHub profile")));
    row(&details_card, tr("Created by"), "", &creator);
    info(&details_card, tr("License"), env!("CARGO_PKG_LICENSE"));
    info(
        &details_card,
        tr("Built with"),
        tr("Rust · GTK 4 · libadwaita · Relm4"),
    );
    info(
        &details_card,
        tr("Platform"),
        &format!("{} · {}", std::env::consts::OS, std::env::consts::ARCH),
    );
    info(&details_card, tr("Runtime"), &runtime_versions());
    section(&about, tr("Support"));
    let support_card = card(&about);
    let copy = action(
        &support_card,
        tr("Troubleshooting"),
        tr("Copy app and runtime versions. No file paths or personal data are included."),
        tr("Copy details"),
    );
    copy.connect_clicked(|button| {
        button.clipboard().set_text(&diagnostics());
        notifications::show(notifications::Kind::Success, tr("Diagnostics copied"));
    });
    let links = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    links.add_css_class("settings-about-links");
    let source =
        gtk::LinkButton::with_label("https://github.com/aheinze/Commander", tr("Source code"));
    source.add_css_class("settings-link-pill");
    let issues = gtk::LinkButton::with_label(
        "https://github.com/aheinze/Commander/issues",
        tr("Report an issue"),
    );
    issues.add_css_class("settings-link-pill");
    links.append(&source);
    links.append(&issues);
    row(
        &support_card,
        tr("Project links"),
        tr("Browse the repository or open an issue on GitHub."),
        &links,
    );
    card_note(
        &about,
        tr("Lucide icons include ISC and MIT license notices."),
    );

    let actions = dialog_actions();
    let cancel = gtk::Button::with_label(tr("Cancel"));
    let apply = gtk::Button::with_label(tr("Apply"));
    apply.add_css_class("suggested-action");
    actions.append(&cancel);
    actions.append(&apply);
    root.append(&actions);
    view.set_content(Some(&root));
    let ui = Rc::new(SettingsUi {
        draft,
        stack,
        search,
        shortcuts,
        apply,
        cancel,
    });
    populate_shortcuts(&ui);
    ui.stack.connect_visible_child_name_notify({
        let ui = Rc::downgrade(&ui);
        move |stack| {
            if stack.visible_child_name().as_deref() == Some("keyboard")
                && let Some(ui) = ui.upgrade()
            {
                ui.search.grab_focus();
            }
        }
    });
    ui.search.connect_search_changed({
        let ui = Rc::downgrade(&ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                populate_shortcuts(&ui);
            }
        }
    });
    profile.connect_selected_notify({
        let ui = Rc::downgrade(&ui);
        move |picker| {
            if let Some(ui) = ui.upgrade() {
                ui.draft.borrow_mut().profile = if picker.selected() == 1 {
                    KeymapProfile::Modern
                } else {
                    KeymapProfile::Classic
                };
                populate_shortcuts(&ui);
            }
        }
    });
    reset.connect_clicked({
        let ui = Rc::downgrade(&ui);
        move |_| {
            if let Some(ui) = ui.upgrade() {
                let mut draft = ui.draft.borrow_mut();
                match draft.profile {
                    KeymapProfile::Classic => draft.overrides.classic.clear(),
                    KeymapProfile::Modern => draft.overrides.modern.clear(),
                };
                drop(draft);
                populate_shortcuts(&ui);
            }
        }
    });
    ui.cancel.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    });
    ui.apply.connect_clicked({
        let ui = Rc::downgrade(&ui);
        let dialog = dialog.downgrade();
        move |_| {
            if let (Some(ui), Some(dialog)) = (ui.upgrade(), dialog.upgrade()) {
                let _ = input.send(AppMsg::SetSettings(Box::new(ui.draft.borrow().clone())));
                dialog.close();
            }
        }
    });
    // The dialog owns the controller for as long as it is presented; no global state.
    dialog.connect_closed({
        let ui = ui.clone();
        move |_| {
            ui.apply.set_sensitive(false);
        }
    });
    (dialog, ui)
}

fn build_navigation(stack: &gtk::Stack) -> gtk::Box {
    const ITEMS: &[(&str, &str, &str)] = &[
        (
            "workflow",
            mark("Workflow"),
            "commander-settings-2-symbolic",
        ),
        ("keyboard", mark("Keyboard"), "commander-key-round-symbolic"),
        ("appearance", mark("Appearance"), "commander-eye-symbolic"),
        (
            "privacy",
            mark("History"),
            "commander-rotate-ccw-clock-symbolic",
        ),
        ("about", mark("About"), "commander-info-symbolic"),
    ];

    let rail = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rail.add_css_class("settings-navigation");
    rail.set_size_request(176, -1);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.set_vexpand(true);
    list.add_css_class("settings-nav-list");

    let mut rows = Vec::with_capacity(ITEMS.len());
    for &(id, title, icon_name) in ITEMS {
        let title = tr(title);
        let item = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        item.add_css_class("settings-nav-item");
        let icon = gtk::Image::from_icon_name(icon_name);
        icon.set_pixel_size(16);
        icon.add_css_class("settings-nav-icon");
        let label = gtk::Label::new(Some(title));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        item.append(&icon);
        item.append(&label);

        let nav_row = gtk::ListBoxRow::new();
        nav_row.set_widget_name(id);
        nav_row.add_css_class("settings-nav-row");
        nav_row.set_child(Some(&item));
        nav_row.update_property(&[gtk::accessible::Property::Label(title)]);
        list.append(&nav_row);
        rows.push((id, nav_row));
    }

    if let Some((_, first)) = rows.first() {
        list.select_row(Some(first));
    }

    let syncing = Rc::new(Cell::new(false));
    {
        let stack = stack.downgrade();
        let syncing = Rc::clone(&syncing);
        list.connect_row_selected(move |_, selected| {
            if syncing.get() {
                return;
            }
            if let (Some(stack), Some(selected)) = (stack.upgrade(), selected) {
                let id = selected.widget_name();
                if stack.visible_child_name().as_deref() != Some(id.as_str()) {
                    syncing.set(true);
                    stack.set_visible_child_name(id.as_str());
                    syncing.set(false);
                }
            }
        });
    }
    {
        let list = list.downgrade();
        let syncing = Rc::clone(&syncing);
        let rows: Vec<(&'static str, glib::WeakRef<gtk::ListBoxRow>)> = rows
            .into_iter()
            .map(|(id, row)| (id, row.downgrade()))
            .collect();
        stack.connect_visible_child_name_notify(move |stack| {
            if syncing.get() {
                return;
            }
            let Some(name) = stack.visible_child_name() else {
                return;
            };
            if let Some(list) = list.upgrade()
                && let Some((_, row)) = rows.iter().find(|(id, _)| *id == name.as_str())
                && let Some(row) = row.upgrade()
            {
                syncing.set(true);
                list.select_row(Some(&row));
                syncing.set(false);
            }
        });
    }

    rail.append(&list);
    rail
}

fn page(stack: &gtk::Stack, id: &str, title: &str, subtitle: &str) -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("settings-page");
    if !title.is_empty() {
        let header = gtk::Box::new(gtk::Orientation::Vertical, 4);
        header.add_css_class("settings-page-header");
        let heading = gtk::Label::new(Some(title));
        heading.set_xalign(0.0);
        heading.add_css_class("title-2");
        header.append(&heading);
        if !subtitle.is_empty() {
            note(&header, subtitle);
        }
        page.append(&header);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .overlay_scrolling(true)
        .child(&page)
        .build();
    scroll.add_css_class("settings-scroller");
    stack.add_titled(&scroll, Some(id), title);
    page
}

fn card(page: &gtk::Box) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("settings-card");
    page.append(&card);
    card
}

fn section(page: &gtk::Box, title: &str) {
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.add_css_class("settings-section");
    page.append(&label);
}

fn note(page: &gtk::Box, text: &str) {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.add_css_class("settings-description");
    page.append(&label);
}

fn card_note(page: &gtk::Box, text: &str) {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.add_css_class("settings-description");
    label.add_css_class("settings-card-note");
    page.append(&label);
}

fn row(page: &gtk::Box, title: &str, subtitle: &str, control: &impl IsA<gtk::Widget>) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    row.add_css_class("settings-row");
    let labels = gtk::Box::new(gtk::Orientation::Vertical, 4);
    labels.set_hexpand(true);
    let name = gtk::Label::new(Some(title));
    name.set_xalign(0.0);
    name.set_wrap(true);
    name.add_css_class("settings-row-title");
    labels.append(&name);
    if !subtitle.is_empty() {
        note(&labels, subtitle);
    }
    row.append(&labels);
    control.set_valign(gtk::Align::Center);
    if let Some(button) = control.as_ref().downcast_ref::<gtk::Button>() {
        let label = format!("{}: {title}", button.label().unwrap_or_default());
        button.update_property(&[gtk::accessible::Property::Label(&label)]);
    } else if !control.as_ref().is::<gtk::Label>() {
        control
            .as_ref()
            .update_property(&[gtk::accessible::Property::Label(title)]);
    }
    row.append(control);
    page.append(&row);
}

fn toggle(
    page: &gtk::Box,
    title: &str,
    subtitle: &str,
    value: bool,
    changed: impl Fn(bool) + 'static,
) -> gtk::Switch {
    let switch = gtk::Switch::new();
    switch.set_active(value);
    switch.connect_active_notify(move |switch| changed(switch.is_active()));
    row(page, title, subtitle, &switch);
    switch
}

fn action(page: &gtk::Box, title: &str, subtitle: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class("settings-row-action");
    row(page, title, subtitle, &button);
    button
}

fn info(page: &gtk::Box, title: &str, value: &str) {
    let label = gtk::Label::new(Some(value));
    label.set_wrap(true);
    label.set_selectable(true);
    label.set_can_focus(false);
    label.set_xalign(1.0);
    label.add_css_class("settings-info-value");
    row(page, title, "", &label);
}

fn populate_shortcuts(ui: &Rc<SettingsUi>) {
    while let Some(child) = ui.shortcuts.first_child() {
        ui.shortcuts.remove(&child);
    }
    let keymap = ui.draft.borrow().keymap();
    let query = ui.search.text();
    for definition in COMMANDS {
        let binding = keymap.binding_label(definition.id);
        if !palette_query_matches(
            &query,
            &[
                definition.label(),
                definition.label,
                definition.id.as_str(),
                &binding,
            ],
        ) {
            continue;
        }
        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let unassigned = binding.is_empty();
        let button = gtk::Button::with_label(if unassigned {
            tr("Unassigned")
        } else {
            &binding
        });
        button.add_css_class("settings-binding");
        if unassigned {
            button.add_css_class("settings-binding-unassigned");
        }
        button.set_tooltip_text(Some(&tr!(
            "Change shortcut for {name}",
            name = definition.label()
        )));
        row(&container, definition.label(), "", &button);
        ui.shortcuts.append(&container);
        button.connect_clicked({
            let ui = Rc::downgrade(ui);
            let command = definition.id;
            move |button| {
                if let Some(ui) = ui.upgrade() {
                    capture_shortcut(&ui, command, button);
                }
            }
        });
    }
}

fn capture_shortcut(ui: &Rc<SettingsUi>, command: CommandId, parent: &gtk::Button) {
    let title = COMMANDS
        .iter()
        .find(|definition| definition.id == command)
        .unwrap()
        .label();
    let (dialog, view) = utility_dialog(title, 440, 0, "shortcut-capture-dialog");
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.add_css_class("dialog-body");
    note(
        &root,
        tr(
            "Press a key combination below, then Enter to assign. Tab moves between controls; Escape cancels. This replaces the action’s current shortcuts.",
        ),
    );
    let capture = gtk::Button::with_label(tr("Press shortcut…"));
    capture.add_css_class("shortcut-recorder");
    capture.set_hexpand(true);
    root.append(&capture);
    let status = gtk::Label::new(Some(tr(
        "Use modifiers such as Ctrl, Alt, or Shift, or a function key.",
    )));
    status.set_wrap(true);
    status.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    status.set_xalign(0.0);
    status.add_css_class("settings-description");
    status.add_css_class("shortcut-status");
    root.append(&status);
    outer.append(&root);
    let actions = dialog_actions();
    let clear = gtk::Button::with_label(tr("Remove"));
    let cancel = gtk::Button::with_label(tr("Cancel"));
    let assign = gtk::Button::with_label(tr("Assign"));
    assign.add_css_class("suggested-action");
    assign.set_sensitive(false);
    actions.append(&clear);
    actions.append(&cancel);
    actions.append(&assign);
    outer.append(&actions);
    view.set_content(Some(&outer));
    let pending = Rc::new(RefCell::new(None::<String>));
    let keymap = ui.draft.borrow().keymap();
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let pending = pending.clone();
        let capture = capture.downgrade();
        let status = status.downgrade();
        let assign = assign.downgrade();
        let dialog = dialog.downgrade();
        move |_, key, _, modifiers| {
            let (Some(capture), Some(status), Some(assign), Some(dialog)) = (
                capture.upgrade(),
                status.upgrade(),
                assign.upgrade(),
                dialog.upgrade(),
            ) else {
                return glib::Propagation::Proceed;
            };
            if key == gdk::Key::Escape {
                dialog.close();
                return glib::Propagation::Stop;
            }
            if matches!(key, gdk::Key::Tab | gdk::Key::ISO_Left_Tab)
                && !modifiers.intersects(
                    gdk::ModifierType::CONTROL_MASK
                        | gdk::ModifierType::ALT_MASK
                        | gdk::ModifierType::SUPER_MASK,
                )
            {
                return glib::Propagation::Proceed;
            }
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && pending.borrow().is_some() {
                assign.emit_clicked();
                return glib::Propagation::Stop;
            }
            if matches!(
                key,
                gdk::Key::Shift_L
                    | gdk::Key::Shift_R
                    | gdk::Key::Control_L
                    | gdk::Key::Control_R
                    | gdk::Key::Alt_L
                    | gdk::Key::Alt_R
                    | gdk::Key::Super_L
                    | gdk::Key::Super_R
                    | gdk::Key::Meta_L
                    | gdk::Key::Meta_R
            ) {
                return glib::Propagation::Stop;
            }
            let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
            status.remove_css_class("shortcut-status-warning");
            status.remove_css_class("shortcut-status-error");
            status.remove_css_class("shortcut-status-ready");
            if !gtk::accelerator_valid(key, modifiers) {
                status.add_css_class("shortcut-status-error");
                status.set_text(tr(
                    "That key is reserved for navigation. Try adding Ctrl or Alt.",
                ));
                assign.set_sensitive(false);
                *pending.borrow_mut() = None;
                return glib::Propagation::Stop;
            }
            let accelerator = gtk::accelerator_name(key, modifiers).to_string();
            capture.set_label(&crate::commands::shortcut_label(key, modifiers));
            let conflict = keymap
                .command_for(key, modifiers)
                .filter(|other| *other != command)
                .and_then(|other| COMMANDS.iter().find(|definition| definition.id == other));
            if let Some(definition) = conflict {
                status.add_css_class("shortcut-status-warning");
                status.set_text(&tr!(
                    "Used by “{name}”. Assign moves this shortcut to “{title}”.",
                    name = definition.label(),
                    title
                ));
            } else {
                status.add_css_class("shortcut-status-ready");
                status.set_text(tr(
                    "Ready to assign. Changes take effect when you Apply settings.",
                ));
            }
            *pending.borrow_mut() = Some(accelerator);
            assign.set_sensitive(true);
            glib::Propagation::Stop
        }
    });
    capture.add_controller(keys);
    let change = {
        let ui = ui.clone();
        move |accelerator: Option<&str>| {
            let keymap = ui.draft.borrow().keymap();
            keymap.assign(command, accelerator);
            ui.draft.borrow_mut().overrides = keymap.overrides();
            populate_shortcuts(&ui);
        }
    };
    let change = Rc::new(change);
    clear.connect_clicked({
        let change = change.clone();
        let dialog = dialog.downgrade();
        move |_| {
            change(None);
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    });
    assign.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(value) = pending.borrow().as_deref() {
                change(Some(value));
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            }
        }
    });
    cancel.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    });
    dialog.set_focus(Some(&capture));
    dialog.present(Some(parent));
}

fn runtime_versions() -> String {
    format!(
        "GTK {}.{}.{} · libadwaita {}.{}.{}",
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
        adw::major_version(),
        adw::minor_version(),
        adw::micro_version()
    )
}

fn diagnostics() -> String {
    format!(
        "Commander {}\n{} / {}\n{}\nLicense: {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        runtime_versions(),
        env!("CARGO_PKG_LICENSE")
    )
}
