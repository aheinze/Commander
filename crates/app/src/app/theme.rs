//! Appearance modes, colour themes, and Omarchy palette integration.

use super::*;

mod compatibility;

thread_local! {
    static STYLESHEET: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    static APPEARANCE_CSS: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    static THEME_CSS: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
}

pub(crate) fn load_stylesheet(provider: &gtk::CssProvider) {
    let css = text_size::scale_stylesheet(include_str!("../../assets/style.css"));
    if gtk::minor_version() < 16 {
        provider.load_from_string(&compatibility::legacy_stylesheet(&css));
    } else {
        provider.load_from_string(&css);
    }
}

pub(super) fn reload_stylesheet() {
    STYLESHEET.with_borrow(|provider| {
        if let Some(provider) = provider {
            load_stylesheet(provider);
        }
    });
}

pub(super) fn install_styles(appearance: AppearanceMode) {
    apply_appearance(appearance);
    let provider = gtk::CssProvider::new();
    load_stylesheet(&provider);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    STYLESHEET.set(Some(provider));
}

pub(super) fn apply_appearance(appearance: AppearanceMode) {
    apply_appearance_with_palette(appearance, None);
}

pub(super) fn apply_appearance_with_palette(
    appearance: AppearanceMode,
    omarchy_light: Option<bool>,
) {
    let style_manager = adw::StyleManager::default();
    style_manager.set_color_scheme(match appearance {
        AppearanceMode::System => match omarchy_light {
            Some(true) => adw::ColorScheme::ForceLight,
            Some(false) => adw::ColorScheme::ForceDark,
            None => adw::ColorScheme::Default,
        },
        AppearanceMode::Light => adw::ColorScheme::ForceLight,
        AppearanceMode::Dark => adw::ColorScheme::ForceDark,
    });
    let light = appearance == AppearanceMode::Light
        || (appearance == AppearanceMode::System
            && omarchy_light.unwrap_or_else(|| !style_manager.is_dark()));
    // A light Omarchy palette already carries light tokens; only a dark palette
    // shown in light mode needs the built-in light set on top.
    let palette_is_light = omarchy_light == Some(true);
    APPEARANCE_CSS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let provider = slot.get_or_insert_with(|| {
            let provider = gtk::CssProvider::new();
            if let Some(display) = gdk::Display::default() {
                // Above the colour-theme provider so light tokens win over a dark palette.
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3,
                );
            }
            provider
        });
        let mut css = String::new();
        if light && !palette_is_light {
            css.push_str(LIGHT_TOKENS);
        }
        if light {
            css.push_str(LIGHT_FIXES);
        }
        provider.load_from_string(&css);
    });
}

/// The built-in light palette. Every surface in `style.css` is expressed in
/// these tokens, so redefining them re-themes the whole shell, dialogs included.
const LIGHT_TOKENS: &str = r#"
@define-color carelo_void #edf0f3;
@define-color carelo_sidebar #f5f6f8;
@define-color carelo_toolbar #ffffff;
@define-color carelo_pane #ffffff;
@define-color carelo_footer #ffffff;
@define-color carelo_control #f0f2f5;
@define-color carelo_hairline rgba(25, 35, 50, 0.09);
@define-color carelo_text #252a33;
@define-color carelo_muted #59616d;
@define-color carelo_faint #6b7380;
@define-color carelo_icon #737d8c;
@define-color carelo_hover rgba(0, 0, 0, 0.045);
@define-color carelo_selected alpha(@carelo_accent, 0.16);
@define-color carelo_selected_text @carelo_text;
@define-color carelo_menu #ffffff;
@define-color carelo_menu_control #f1f3f4;
@define-color carelo_menu_border rgba(0, 0, 0, 0.12);
@define-color carelo_menu_text #1c1f24;
@define-color carelo_menu_muted #5f646b;
@define-color carelo_menu_faint rgba(28, 31, 36, 0.50);
@define-color carelo_menu_icon rgba(28, 31, 36, 0.60);
"#;

/// Semantic status colours and soft light-mode elevation cues.
const LIGHT_FIXES: &str = r#"
dialog-host > dimming { background: rgba(15, 23, 42, 0.24); }
dialog.floating > sheet {
  border: 1px solid rgba(15, 23, 42, 0.09);
  background: #f4f6f9;
  box-shadow: 0 22px 54px rgba(15, 23, 42, 0.18), 0 4px 14px rgba(15, 23, 42, 0.08);
}
.settings-navigation {
  background: #eef1f5;
  border-right: 1px solid rgba(15, 23, 42, 0.06);
}
.utility-dialog headerbar {
  box-shadow: inset 0 -1px 0 rgba(15, 23, 42, 0.06);
}
.utility-dialog .dialog-actions {
  background: rgba(15, 23, 42, 0.03);
  box-shadow: inset 0 1px 0 rgba(15, 23, 42, 0.06);
}
.dialog-card,
.dialog-card-list,
.settings-card,
.search-filters-card,
.batch-rename-card,
.compare-route-card,
.disk-usage-chart-card,
.power-tools-table-card,
.tools-dialog .tool-list {
  background: #ffffff;
  box-shadow: 0 1px 3px rgba(15, 23, 42, 0.06), 0 0 0 1px rgba(15, 23, 42, 0.045);
}
dialog entry,
dialog passwordentry,
dialog spinbutton,
.dialog-form entry,
.dialog-form passwordentry {
  background: #f1f3f7;
  box-shadow: inset 0 1px 2px rgba(15, 23, 42, 0.07);
}
dialog entry:hover,
dialog passwordentry:hover,
dialog spinbutton:hover,
.dialog-form entry:hover,
.dialog-form passwordentry:hover {
  background: #ebeff5;
}
dialog entry:focus-within,
dialog passwordentry:focus-within,
dialog spinbutton:focus-within,
.dialog-form entry:focus-within,
.dialog-form passwordentry:focus-within {
  background: #ffffff;
  box-shadow: inset 0 0 0 1.5px @carelo_accent, 0 0 0 3px alpha(@carelo_accent, 0.16);
}
dialog dropdown > button,
.dialog-actions button:not(.context-menu-item):not(.suggested-action):not(.destructive-action),
.utility-dialog .dialog-button:not(.suggested-action):not(.destructive-action),
.tools-dialog .tool-button:not(.suggested-action):not(.destructive-action),
.settings-row-action:not(.suggested-action):not(.destructive-action),
.settings-secondary-button:not(.suggested-action):not(.destructive-action) {
  background: linear-gradient(to bottom, #ffffff, #f5f7fa);
  box-shadow: 0 1px 2px rgba(15, 23, 42, 0.07), inset 0 0 0 1px rgba(15, 23, 42, 0.08);
}
dialog dropdown > button:hover,
.dialog-actions button:not(.context-menu-item):not(.suggested-action):not(.destructive-action):hover:not(:disabled),
.utility-dialog .dialog-button:not(.suggested-action):not(.destructive-action):hover:not(:disabled),
.tools-dialog .tool-button:not(.suggested-action):not(.destructive-action):hover:not(:disabled),
.settings-row-action:not(.suggested-action):not(.destructive-action):hover,
.settings-secondary-button:not(.suggested-action):not(.destructive-action):hover {
  background: linear-gradient(to bottom, #ffffff, #edf0f5);
}
.dialog-actions menubutton.alert-more > button:not(.context-menu-item):not(.suggested-action):not(.destructive-action):not(:hover) {
  background: transparent;
  box-shadow: none;
}
.segmented-control {
  background: rgba(15, 23, 42, 0.06);
  box-shadow: inset 0 1px 2px rgba(15, 23, 42, 0.07);
}
.segmented-button:checked {
  background: #ffffff;
  box-shadow: 0 1px 2px rgba(15, 23, 42, 0.10);
}
.shortcut-recorder {
  background: #ffffff;
  box-shadow: inset 0 1px 2px rgba(15, 23, 42, 0.06), 0 0 0 1px rgba(15, 23, 42, 0.06);
}
.remote-empty,
.remote-error-address {
  background: rgba(15, 23, 42, 0.045);
  box-shadow: none;
}
.git-pill-modified { color: #995300; }
.git-pill-untracked { color: #1f7546; }
.git-pill-conflict { color: #bc3030; }
.compare-pill-replace, .quick-edit-modified-pill, .dialog-pill-warning { color: #995300; }
.compare-pill-trash, .power-tools-conflict, .dialog-pill-differ { color: #bc3030; }
.dialog-pill-match { color: #1f7546; }
.dialog-banner-warning image { color: #995300; }
.dialog-banner-error image, .notification-error > image { color: #bc3030; }
.diff-cell-added { color: #165c37; }
.diff-cell-removed { color: #9e2626; }
.diff-cell-changed { color: #8c4d00; }
"#;

pub(super) fn apply_color_theme(theme: ColorTheme, appearance: AppearanceMode) {
    let mut omarchy_palette = None;
    let css = match theme {
        ColorTheme::Automatic => match omarchy::load_current_palette() {
            Ok(Some(palette)) => {
                let css = palette.gtk_css();
                omarchy_palette = Some(palette);
                css
            }
            Ok(None) => String::new(),
            Err(error) => {
                tracing::warn!(%error, "ignoring invalid Omarchy color palette");
                String::new()
            }
        },
        ColorTheme::Carelo => String::new(),
        ColorTheme::Midnight => r#"
            @define-color carelo_void #11151f;
            @define-color carelo_sidebar #171d2a;
            @define-color carelo_toolbar #222b3b;
            @define-color carelo_pane #1c2432;
            @define-color carelo_footer #192130;
            @define-color carelo_control #2c374a;
            @define-color carelo_accent #6ca9ff;
            @define-color carelo_on_accent #101214;
            "#
        .to_owned(),
        ColorTheme::Forest => r#"
            @define-color carelo_void #111814;
            @define-color carelo_sidebar #17211b;
            @define-color carelo_toolbar #243029;
            @define-color carelo_pane #1e2923;
            @define-color carelo_footer #1b251f;
            @define-color carelo_control #303d35;
            @define-color carelo_accent #54c98a;
            @define-color carelo_on_accent #101214;
            "#
        .to_owned(),
        ColorTheme::Aubergine => r#"
            @define-color carelo_void #181219;
            @define-color carelo_sidebar #231a24;
            @define-color carelo_toolbar #312534;
            @define-color carelo_pane #2a202c;
            @define-color carelo_footer #261d28;
            @define-color carelo_control #403244;
            @define-color carelo_accent #c082e8;
            @define-color carelo_on_accent #101214;
            "#
        .to_owned(),
    };
    apply_appearance_with_palette(
        appearance,
        omarchy_palette.as_ref().map(OmarchyPalette::is_light),
    );
    THEME_CSS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let provider = slot.get_or_insert_with(|| {
            let provider = gtk::CssProvider::new();
            if let Some(display) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
                );
            }
            provider
        });
        provider.load_from_string(&css);
    });
}

pub(super) fn install_omarchy_theme_monitor(
    sender: &ComponentSender<AppModel>,
) -> Option<gio::FileMonitor> {
    let directory = omarchy::current_theme_directory()?;
    let file = gio::File::for_path(&directory);
    let monitor = match file
        .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
    {
        Ok(monitor) => monitor,
        Err(error) => {
            tracing::warn!(%error, path = %directory.display(), "could not watch the Omarchy theme");
            return None;
        }
    };
    let input = sender.input_sender().clone();
    let reload_pending = Rc::new(Cell::new(false));
    monitor.connect_changed(move |_, _, _, _| {
        if reload_pending.replace(true) {
            return;
        }
        let input = input.clone();
        let reload_pending = Rc::clone(&reload_pending);
        glib::timeout_add_local_once(Duration::from_millis(120), move || {
            reload_pending.set(false);
            let _ = input.send(AppMsg::OmarchyThemeChanged);
        });
    });
    Some(monitor)
}
