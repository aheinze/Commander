//! Keyboard-shortcut installation and palette key handling.

use super::*;

pub(super) fn connect_button(
    button: &gtk::Button,
    sender: &ComponentSender<AppModel>,
    message: impl Fn() -> AppMsg + 'static,
) {
    let input = sender.input_sender().clone();
    button.connect_clicked(move |_| {
        let _ = input.send(message());
    });
}

pub(super) fn install_shortcuts(
    window: &adw::ApplicationWindow,
    sender: &ComponentSender<AppModel>,
    keymap: Keymap,
    palette: PaletteKeyboardState,
) {
    let PaletteKeyboardState {
        input_active: palette_input_active,
        pending_open: palette_pending_open,
        presented: palette_presented,
        entry: palette_entry,
        dialog: palette_dialog,
    } = palette;
    let controller = gtk::EventControllerKey::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let input = sender.input_sender().clone();
    let key_window = window.clone();
    controller.connect_key_pressed(move |_, key, _, modifiers| {
        if palette_input_active.get() {
            if let Some(command @ (CommandId::CommandPalette | CommandId::JumpFolder)) =
                keymap.command_for(key, modifiers)
            {
                palette_input_active.set(false);
                palette_pending_open.set(false);
                let _ = input.send(AppMsg::ExecuteCommand(command));
                return glib::Propagation::Stop;
            }
            let entry_focused = palette_entry.has_focus()
                || palette_entry
                    .root()
                    .and_then(|r| r.focus())
                    .is_some_and(|w| w.is_ancestor(&palette_entry));
            let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
            let message = match key {
                gdk::Key::Escape => {
                    palette_input_active.set(false);
                    Some(AppMsg::ClosePalette)
                }
                gdk::Key::Up | gdk::Key::KP_Up => Some(AppMsg::MovePaletteSelection(-1)),
                gdk::Key::Down | gdk::Key::KP_Down => Some(AppMsg::MovePaletteSelection(1)),
                gdk::Key::Page_Up | gdk::Key::KP_Page_Up => Some(AppMsg::MovePaletteSelection(-7)),
                gdk::Key::Page_Down | gdk::Key::KP_Page_Down => {
                    Some(AppMsg::MovePaletteSelection(7))
                }
                gdk::Key::Home | gdk::Key::KP_Home if ctrl || !entry_focused => {
                    Some(AppMsg::MovePaletteSelectionToEnd(false))
                }
                gdk::Key::End | gdk::Key::KP_End if ctrl || !entry_focused => {
                    Some(AppMsg::MovePaletteSelectionToEnd(true))
                }
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    let _ = input.send(AppMsg::SetPaletteQuery(palette_entry.text().to_string()));
                    Some(AppMsg::ActivatePaletteSelection)
                }
                gdk::Key::BackSpace if !entry_focused && !ctrl => {
                    palette_entry.grab_focus();
                    Some(AppMsg::SetPaletteQuery(palette_delete_backward(
                        &palette_entry,
                    )))
                }
                _ if !entry_focused
                    && !modifiers.intersects(
                        gdk::ModifierType::CONTROL_MASK
                            | gdk::ModifierType::ALT_MASK
                            | gdk::ModifierType::SUPER_MASK
                            | gdk::ModifierType::META_MASK,
                    ) =>
                {
                    key.to_unicode().and_then(|character| {
                        if character.is_control() {
                            return None;
                        }
                        palette_entry.grab_focus();
                        Some(AppMsg::SetPaletteQuery(palette_insert_character(
                            &palette_entry,
                            character,
                        )))
                    })
                }
                _ => None,
            };
            if let Some(message) = message {
                let _ = input.send(message);
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        let focused = gtk::prelude::GtkWindowExt::focus(&key_window);
        let message = shortcut_message(&keymap, focused.as_ref(), key, modifiers);
        if let Some(message) = message {
            if matches!(
                message,
                AppMsg::ExecuteCommand(CommandId::CommandPalette | CommandId::JumpFolder)
            ) {
                palette_input_active.set(true);
                palette_pending_open.set(true);
                if !palette_presented.replace(true) {
                    palette_dialog.present(Some(&key_window));
                }
                palette_entry.grab_focus();
            }
            let _ = input.send(message);
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(controller);
    install_click_focus(window);
}

/// A click on a button leaves the keyboard with the files, so that arrows, typing and
/// Delete go on working there. Buttons reached with the keyboard keep their own keys.
fn install_click_focus(window: &adw::ApplicationWindow) {
    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let clicked_window = window.downgrade();
    click.connect_pressed(move |_, _, x, y| {
        let Some(window) = clicked_window.upgrade() else {
            return;
        };
        let button = window
            .pick(x, y, gtk::PickFlags::DEFAULT)
            .and_then(|widget| {
                widget
                    .clone()
                    .downcast::<gtk::Button>()
                    .ok()
                    .or_else(|| widget.ancestor(gtk::Button::static_type()).and_downcast())
            });
        if let Some(button) = button.filter(|button| !in_overlay(button.upcast_ref())) {
            let focused = gtk::prelude::GtkWindowExt::focus(&window);
            button.set_focus_on_click(!files_have_focus(focused.as_ref()));
        }
    });
    window.add_controller(click);
}

fn in_overlay(widget: &gtk::Widget) -> bool {
    widget.ancestor(adw::Dialog::static_type()).is_some()
        || widget.ancestor(gtk::Popover::static_type()).is_some()
}

fn files_have_focus(focused: Option<&gtk::Widget>) -> bool {
    focused.is_none_or(|focus| {
        widget_has_ancestor_css_class(focus, &["pane"])
            && !focus.is::<gtk::Button>()
            && !focus.is::<gtk::Editable>()
    })
}

/// What a key does in the window, unless the focused widget keeps it for itself.
///
/// Dialogs, menus and the terminal own every key, except that the terminal lets go of
/// those for the text size. Selectable text owns all but those and the ways out of it.
/// Buttons, rows and other controls outside the files own the keys without modifiers,
/// and never let a key delete the files selected elsewhere.
pub(super) fn shortcut_message(
    keymap: &Keymap,
    focused: Option<&gtk::Widget>,
    key: gdk::Key,
    modifiers: gdk::ModifierType,
) -> Option<AppMsg> {
    let within = |classes: &[&str]| {
        focused.is_some_and(|focus| widget_has_ancestor_css_class(focus, classes))
    };
    let focus_is = |check: fn(&gtk::Widget) -> bool| focused.is_some_and(check);
    let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
    let command = keymap.command_for(key, modifiers);
    let function_key = (gdk::Key::F1..=gdk::Key::F12).contains(&key);
    let text_size = command
        .filter(|command| text_size::is_command(*command) && (control || alt || function_key));
    // GTK before 4.18 sends the keys of a dialog through the window behind it.
    if focus_is(in_overlay) {
        return None;
    }
    if (key == gdk::Key::Menu
        || (key == gdk::Key::F10 && modifiers == gdk::ModifierType::SHIFT_MASK))
        && within(&["sidebar-row", "favorite-group-heading"])
    {
        // Let the focused sidebar entry open its own context menu.
        return None;
    }
    // Text and the terminal have no use for these keys. A PDF zooms its pages with them.
    if text_size.is_some() && !within(&["pdf-preview"]) {
        return text_size.map(AppMsg::ExecuteCommand);
    }
    if (within(&["markdown-content", "table-preview", "pdf-preview"])
        || focus_is(|focus| focus.is::<gtk::TextView>() || focus.is::<gtk::Label>()))
        && !matches!(
            command,
            Some(
                CommandId::FocusFiles
                    | CommandId::CommandPalette
                    | CommandId::JumpFolder
                    | CommandId::ClearLayered
                    | CommandId::QuickLook
            )
        )
    {
        // Copy and selection keys belong to the document, not the file pane.
        return None;
    }
    if key == gdk::Key::Escape && within(&["path-entry", "toolbar-search"]) {
        return None;
    }
    if within(&["terminal-surface", "terminal-find"]) {
        return (command == Some(CommandId::ToggleTerminal)).then_some(AppMsg::ToggleTerminal);
    }
    if focus_is(|focus| focus.is::<gtk::Editable>()) {
        let command = command.filter(|command| {
            matches!(
                command,
                CommandId::ClearLayered | CommandId::CommandPalette | CommandId::JumpFolder
            ) || (*command == CommandId::UnifiedSearch && within(&["toolbar-search"]))
        });
        return command.map(AppMsg::ExecuteCommand);
    }
    if !files_have_focus(focused) {
        return command
            .filter(|command| match command {
                CommandId::ClearLayered | CommandId::CommandPalette | CommandId::FocusFiles => true,
                CommandId::Trash | CommandId::DeletePermanent | CommandId::SecureDelete => false,
                _ => control || alt || function_key,
            })
            .filter(|command| *command != CommandId::SwitchPane)
            .map(AppMsg::ExecuteCommand);
    }
    if shift && !control && !alt {
        let message = match key {
            gdk::Key::Up | gdk::Key::KP_Up => Some(AppMsg::MoveCursorVertical(-1, true)),
            gdk::Key::Down | gdk::Key::KP_Down => Some(AppMsg::MoveCursorVertical(1, true)),
            gdk::Key::Left | gdk::Key::KP_Left => Some(AppMsg::MoveCursorHorizontal(-1, true)),
            gdk::Key::Right | gdk::Key::KP_Right => Some(AppMsg::MoveCursorHorizontal(1, true)),
            gdk::Key::Home | gdk::Key::KP_Home => {
                Some(AppMsg::MoveCursorTo(CursorTarget::First, true))
            }
            gdk::Key::End | gdk::Key::KP_End => {
                Some(AppMsg::MoveCursorTo(CursorTarget::Last, true))
            }
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => {
                Some(AppMsg::MoveCursorTo(CursorTarget::PageUp, true))
            }
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => {
                Some(AppMsg::MoveCursorTo(CursorTarget::PageDown, true))
            }
            _ => None,
        };
        if message.is_some() {
            return message;
        }
    }
    command.map(AppMsg::ExecuteCommand).or_else(|| {
        key.to_unicode()
            .filter(|character| !character.is_control() && !control && !alt)
            .map(AppMsg::AppendFilter)
    })
}

pub(super) fn palette_insert_character(entry: &gtk::SearchEntry, character: char) -> String {
    let mut position = entry.position();
    if let Some((start, end)) = entry.selection_bounds() {
        entry.delete_text(start, end);
        position = start;
    }
    entry.insert_text(&character.to_string(), &mut position);
    entry.set_position(position);
    entry.text().to_string()
}

pub(super) fn palette_delete_backward(entry: &gtk::SearchEntry) -> String {
    if entry.selection_bounds().is_some() {
        entry.delete_selection();
    } else {
        let position = entry.position();
        if position > 0 {
            entry.delete_text(position - 1, position);
            entry.set_position(position - 1);
        }
    }
    entry.text().to_string()
}

pub(super) fn widget_has_ancestor_css_class(widget: &gtk::Widget, classes: &[&str]) -> bool {
    let mut current = Some(widget.clone());
    while let Some(widget) = current {
        if classes.iter().any(|class| widget.has_css_class(class)) {
            return true;
        }
        current = widget.parent();
    }
    false
}
