//! Live rename plans use the same names and file order for preview and execution.
mod editor;
mod presets;

use super::*;
use crate::features::rename_preview::{self, Preset, Snapshot, Step, StepError};
use editor::Editor;

struct Batch {
    input: relm4::Sender<AppMsg>,
    presets: RefCell<BTreeMap<String, Preset>>,
    steps: RefCell<Vec<Step>>,
    active: Cell<usize>,
    updating: Cell<bool>,
    selector: gtk::DropDown,
    earlier: gtk::Button,
    later: gtk::Button,
    remove: gtk::Button,
    editor: Editor,
    original: Vec<VPath>,
    show_paths: bool,
    sources: RefCell<Vec<VPath>>,
    snapshot: RefCell<Option<Snapshot>>,
    planned: RefCell<Vec<(VPath, String)>>,
    table: gtk::ColumnView,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    up: gtk::Button,
    down: gtk::Button,
    reset: gtk::Button,
    feedback: notifications::Feedback,
    status: gtk::Label,
    apply: gtk::Button,
}

pub(super) fn show(
    sources: Vec<VPath>,
    presets: BTreeMap<String, Preset>,
    sender: &ComponentSender<AppModel>,
) {
    let Some(parent) = relm4::main_application().active_window() else {
        return;
    };
    let (dialog, view) =
        dialogs::utility_dialog(tr("Batch Rename"), 820, 720, "batch-rename-dialog");
    let (root, actions) = power_tools::layout(&view);
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let selector = gtk::DropDown::from_strings(&[]);
    selector.set_widget_name("rename-step");
    selector.update_property(&[gtk::accessible::Property::Label(tr("Edit step"))]);
    selector.set_hexpand(true);
    let earlier = icon_button("go-up-symbolic", tr("Move step earlier"));
    let later = icon_button("go-down-symbolic", tr("Move step later"));
    let remove = icon_button("commander-trash-symbolic", tr("Remove step"));
    let add = power_tools::button(tr("Add step"));
    let menu = gtk::MenuButton::builder().label(tr("Presets")).build();
    toolbar.append(&selector);
    for button in [&earlier, &later, &remove, &add] {
        toolbar.append(button);
    }
    toolbar.append(&menu);
    root.append(&toolbar);
    let editor = Editor::new(&root);
    let first = editor.read();

    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    // Search results can include the same basename from different folders.
    let show_paths = common_parent(&sources).is_err();
    let current = if show_paths {
        tr("Current path")
    } else {
        tr("Current name")
    };
    let table = power_tools::text_table(&store, &[current, mark("New name"), mark("Status")]);
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    table.set_model(Some(&selection));
    root.append(&power_tools::table_scroll(&table, tr("Rename preview")));
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let status = power_tools::summary(Some(tr("Checking the selected items…")));
    status.set_hexpand(true);
    controls.append(&status);
    let up = power_tools::button(tr("Move up"));
    up.set_tooltip_text(Some(tr("Move selected item up (Alt+Up)")));
    let down = power_tools::button(tr("Move down"));
    down.set_tooltip_text(Some(tr("Move selected item down (Alt+Down)")));
    let reset = power_tools::button(tr("Reset order"));
    for button in [&up, &down, &reset] {
        button.set_sensitive(false);
        controls.append(button);
    }
    root.append(&controls);
    let apply = power_tools::button(tr("Rename items"));
    apply.add_css_class("suggested-action");
    apply.set_sensitive(false);
    dialog.set_default_widget(Some(&apply));
    actions.append(&power_tools::cancel_button(&dialog));
    actions.append(&apply);

    let state = Rc::new(Batch {
        input: sender.input_sender().clone(),
        presets: RefCell::new(presets),
        steps: RefCell::new(vec![first]),
        active: Cell::new(0),
        updating: Cell::new(false),
        selector,
        earlier,
        later,
        remove,
        editor,
        original: sources.clone(),
        show_paths,
        sources: RefCell::new(sources.clone()),
        snapshot: RefCell::new(None),
        planned: RefCell::new(Vec::new()),
        table,
        store,
        selection,
        up,
        down,
        reset,
        feedback: notifications::Feedback::default(),
        status,
        apply,
    });
    state.update_step_buttons();
    state.update_selector();
    state.connect(&add, &dialog);
    state.install_presets(&menu);
    let weak = Rc::downgrade(&state);
    glib::spawn_future_local(async move {
        // Read slow or remote folders only once, off the GTK thread.
        let result = gio::spawn_blocking(move || Snapshot::read(&sources)).await;
        let Some(state) = weak.upgrade() else { return };
        match result {
            Ok(snapshot) => {
                state.snapshot.replace(Some(snapshot));
                state.refresh();
            }
            Err(_) => {
                state.status.set_text(tr("Preview unavailable"));
                state
                    .feedback
                    .error(tr("Could not check the selected items."));
            }
        }
    });
    let focus = state.editor.find.clone();
    let owner = RefCell::new(Some(state));
    dialog.connect_closed(move |_| {
        owner.take();
    });
    dialog.present(Some(&parent));
    focus.grab_focus();
}

impl Batch {
    fn connect(self: &Rc<Self>, add: &gtk::Button, dialog: &adw::Dialog) {
        let weak = Rc::downgrade(self);
        self.editor.connect(move || {
            let Some(state) = weak.upgrade().filter(|s| !s.updating.get()) else {
                return;
            };
            let next = state.editor.read();
            let previous =
                std::mem::replace(&mut state.steps.borrow_mut()[state.active.get()], next);
            if editor::method(&previous)
                != editor::method(&state.steps.borrow()[state.active.get()])
            {
                state.update_selector();
            }
            state.refresh();
        });
        let weak = Rc::downgrade(self);
        self.selector.connect_selected_notify(move |selector| {
            let Some(state) = weak.upgrade().filter(|s| !s.updating.get()) else {
                return;
            };
            let index = selector.selected() as usize;
            if index < state.steps.borrow().len() && index != state.active.get() {
                // GTK is still notifying its selection model. Keep that model alive.
                state.edit_step(index);
            }
        });
        let weak = Rc::downgrade(self);
        add.connect_clicked(move |_| {
            let Some(state) = weak.upgrade() else { return };
            let next = state.steps.borrow().len();
            state.steps.borrow_mut().push(Step::Replace {
                find: String::new(),
                replacement: String::new(),
                match_case: false,
                regex: false,
            });
            state.select_step(next);
            state.editor.find.grab_focus();
        });
        let weak = Rc::downgrade(self);
        self.remove.connect_clicked(move |_| {
            let Some(state) = weak.upgrade() else { return };
            let count = state.steps.borrow().len();
            if count > 1 {
                let index = state.active.get();
                state.steps.borrow_mut().remove(index);
                state.select_step(index.min(count - 2));
            }
        });
        for (button, delta) in [(&self.earlier, -1), (&self.later, 1)] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                let Some(state) = weak.upgrade() else { return };
                let index = state.active.get();
                if let Some(next) = index.checked_add_signed(delta)
                    && next < state.steps.borrow().len()
                {
                    state.steps.borrow_mut().swap(index, next);
                    state.select_step(next);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.selection.connect_selected_notify(move |_| {
            if let Some(state) = weak.upgrade() {
                state.update_moves();
            }
        });
        for (button, delta) in [(&self.up, -1), (&self.down, 1)] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(state) = weak.upgrade() {
                    state.move_item(delta);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.reset.connect_clicked(move |_| {
            let Some(state) = weak.upgrade() else { return };
            let selected = state.selection.selected() as usize;
            let position = state
                .sources
                .borrow()
                .get(selected)
                .and_then(|source| state.original.iter().position(|p| p == source));
            state.sources.replace(state.original.clone());
            state.refresh();
            if let Some(index) = position {
                state.reveal(index);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            if mods.contains(gdk::ModifierType::ALT_MASK)
                && matches!(key, gdk::Key::Up | gdk::Key::Down)
                && let Some(state) = weak.upgrade()
            {
                state.move_item(if key == gdk::Key::Up { -1 } else { 1 });
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.table.add_controller(keys);
        let weak = Rc::downgrade(self);
        let close = dialog.downgrade();
        self.apply.connect_clicked(move |apply| {
            if apply.is_sensitive()
                && let Some(state) = weak.upgrade()
            {
                apply.set_sensitive(false);
                let _ = state.input.send(AppMsg::BatchRename(state.planned.take()));
                if let Some(dialog) = close.upgrade() {
                    dialog.close();
                }
            }
        });
    }

    fn select_step(&self, index: usize) {
        self.edit_step(index);
        self.update_selector();
    }

    fn edit_step(&self, index: usize) {
        self.updating.set(true);
        self.active.set(index);
        self.editor.load(&self.steps.borrow()[index]);
        self.updating.set(false);
        self.update_step_buttons();
        self.refresh();
    }

    fn update_selector(&self) {
        let steps = self.steps.borrow();
        let index = self.active.get();
        let list = gtk::StringList::new(&[]);
        for (i, step) in steps.iter().enumerate() {
            let method = tr(editor::METHODS[editor::method(step)]);
            list.append(&tr!(
                "Step {number} of {count} · {method}",
                number = i + 1,
                count = steps.len(),
                method
            ));
        }
        self.updating.set(true);
        self.selector.set_model(Some(&list));
        self.selector.set_selected(index as u32);
        self.updating.set(false);
    }

    fn update_step_buttons(&self) {
        let steps = self.steps.borrow();
        let index = self.active.get();
        self.earlier.set_sensitive(index > 0);
        self.later.set_sensitive(index + 1 < steps.len());
        self.remove.set_sensitive(steps.len() > 1);
    }

    fn update_moves(&self) {
        let position = self.selection.selected();
        let count = self.store.n_items();
        self.up.set_sensitive(position < count && position > 0);
        self.down
            .set_sensitive(position < count && position + 1 < count);
        self.reset
            .set_sensitive(*self.sources.borrow() != self.original);
    }

    fn move_item(&self, delta: isize) {
        let index = self.selection.selected() as usize;
        if let Some(next) = index.checked_add_signed(delta)
            && next < self.store.n_items() as usize
        {
            self.sources.borrow_mut().swap(index, next);
            self.refresh();
            self.reveal(next);
        }
    }

    fn reveal(&self, index: usize) {
        self.selection.set_selected(index as u32);
        self.table.scroll_to(
            index as u32,
            None::<&gtk::ColumnViewColumn>,
            gtk::ListScrollFlags::FOCUS,
            None,
        );
    }

    fn preset(&self) -> Preset {
        Preset {
            keep_extensions: self.editor.keep.is_active(),
            steps: self.steps.borrow().clone(),
        }
    }

    fn invalid(&self, error: StepError) {
        self.store.remove_all();
        self.status.set_text(&tr!(
            "Check step {number} to preview names.",
            number = error.index + 1
        ));
        let field: &gtk::Widget = if error.index != self.active.get() {
            self.selector.upcast_ref()
        } else {
            match self.steps.borrow()[error.index] {
                Step::Replace { .. } => self.editor.find.upcast_ref(),
                Step::Number { .. } => self.editor.template.upcast_ref(),
                _ => self.selector.upcast_ref(),
            }
        };
        field.add_css_class("error");
        self.feedback.validate(Some(&error.message), field);
    }

    fn refresh(&self) {
        self.apply.set_sensitive(false);
        self.planned.borrow_mut().clear();
        for field in [
            self.editor.find.upcast_ref::<gtk::Widget>(),
            self.editor.template.upcast_ref(),
            self.selector.upcast_ref(),
        ] {
            if field.has_css_class("error") {
                field.remove_css_class("error");
                self.feedback.validate(None, field);
            }
        }
        let snapshot = self.snapshot.borrow();
        let Some(snapshot) = snapshot.as_ref() else {
            return;
        };
        let items = match self.preset().plan(&self.sources.borrow(), snapshot) {
            Ok(items) => items,
            Err(error) => return self.invalid(error),
        };
        let errors = rename_preview::validate(&items, snapshot);
        let mut changed = 0;
        let mut rows = Vec::with_capacity(items.len());
        for ((source, name), error) in items.iter().zip(&errors) {
            let original = source
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let differs = original != *name;
            changed += usize::from(differs);
            let label = error.as_deref().unwrap_or(if differs {
                tr("Ready")
            } else {
                tr("Unchanged")
            });
            rows.push(glib::BoxedAnyObject::new(vec![
                if self.show_paths {
                    source.to_string()
                } else {
                    original
                },
                name.clone(),
                label.to_owned(),
            ]));
        }
        let selected = self.selection.selected();
        self.store.splice(0, self.store.n_items(), &rows);
        if selected < self.store.n_items() {
            self.selection.set_selected(selected);
        }
        self.update_moves();
        let problems = errors.iter().filter(|e| e.is_some()).count();
        self.status.set_text(&tr!(
            "Items: {count} · Changes: {changed} · Conflicts: {problems}",
            count = items.len(),
            changed,
            problems
        ));
        *self.planned.borrow_mut() = items;
        self.apply.set_sensitive(changed > 0 && problems == 0);
    }
}
