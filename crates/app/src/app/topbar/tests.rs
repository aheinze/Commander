use super::*;
use crate::app::{
    miller_tests::snapshot,
    ux_tests::{launch, wait},
};
use relm4::ComponentController;

fn window_key(
    app: &relm4::Controller<AppModel>,
    key: gdk::Key,
    modifiers: gdk::ModifierType,
) -> bool {
    let controllers = app.widget().observe_controllers();
    (0..controllers.n_items()).any(|i| {
        controllers
            .item(i)
            .and_downcast::<gtk::EventControllerKey>()
            .is_some_and(|controller| {
                controller.emit_by_name::<bool>("key-pressed", &[&key, &0_u32, &modifiers])
            })
    })
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_topbar_filter_and_recursive_search_have_separate_focus_and_scope() {
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("Projects");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("Report.txt"), "example").unwrap();
    let app = launch(&folder);
    apply_appearance(AppearanceMode::Light);
    app.widget().set_default_size(720, 600);
    let filter = app.widgets().topbar.filter_button.clone();
    let entry = app.widgets().global_search.clone();
    let search = app.widgets().topbar.search_button.clone();
    let editing = || {
        gtk::prelude::GtkWindowExt::focus(app.widget())
            .is_some_and(|widget| widget.is_ancestor(&entry))
    };
    wait(|| app.widget().width() == 720 && filter.is_mapped() && !entry.is_mapped());
    snapshot(app.widget(), "topbar-compact-light");
    assert!(search.is_mapped());
    for (button, command) in [
        (&filter, CommandId::FocusFilter),
        (&search, CommandId::UnifiedSearch),
    ] {
        assert!(
            button
                .tooltip_text()
                .unwrap()
                .contains(&app.model().keymap.binding_label(command))
        );
        assert!(button.grab_focus());
        for key in [gdk::Key::Return, gdk::Key::space] {
            assert!(!window_key(&app, key, gdk::ModifierType::empty()));
        }
    }
    filter.emit_clicked();
    wait(|| entry.is_mapped() && editing());
    entry.set_text("report");
    wait(|| filter.has_css_class("has-filter") && !app.model().pane(PaneId::Left).filtering);
    snapshot(app.widget(), "topbar-filter-light");
    assert!(!app.model().search_open);
    assert!(window_key(
        &app,
        gdk::Key::p,
        gdk::ModifierType::CONTROL_MASK
    ));
    wait(|| app.model().search_open && app.widgets().search.dialog.is_mapped());
    app.emit(AppMsg::CloseSearch);
    wait(|| !app.widgets().search.dialog.is_mapped());
    assert_eq!(entry.text(), "report");

    // A previous FocusFilter on the left must not reopen an empty row on the right.
    app.emit(AppMsg::ExecuteCommand(CommandId::FocusFiles));
    wait(|| !editing());
    app.emit(AppMsg::ActivatePane(PaneId::Right));
    wait(|| app.model().active_pane == PaneId::Right && entry.text().is_empty());
    assert!(!editing() && !entry.is_mapped() && !filter.has_css_class("has-filter"));
    app.emit(AppMsg::ActivatePane(PaneId::Left));
    wait(|| entry.text() == "report" && entry.is_mapped());
    assert!(!editing());
    assert!(window_key(
        &app,
        gdk::Key::f,
        gdk::ModifierType::CONTROL_MASK
    ));
    wait(editing);
    assert!(!window_key(
        &app,
        gdk::Key::Escape,
        gdk::ModifierType::empty()
    ));
    entry.emit_by_name::<()>("stop-search", &[]);
    wait(|| !entry.is_mapped() && !filter.has_css_class("has-filter"));
    search.emit_clicked();
    wait(|| app.model().search_open && app.widgets().search.dialog.is_mapped());
    assert!(!app.model().search_content_preset);
    app.widget().close();
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_topbar_loading_preserves_action_positions_and_edit_location() {
    let fixture = tempfile::tempdir().unwrap();
    let app = launch(fixture.path());
    apply_appearance(AppearanceMode::Light);
    app.widget().set_default_size(1600, 750);
    wait(|| app.widget().width() == 1600 && app.widgets().topbar.search_label.is_mapped());
    let positions = || {
        let widgets = app.widgets();
        let bar = &widgets.topbar;
        [
            bar.refresh_content.upcast_ref::<gtk::Widget>(),
            bar.search.upcast_ref(),
            bar.search_button.upcast_ref(),
            bar.new_menu.upcast_ref(),
            bar.more_menu.upcast_ref(),
        ]
        .map(|w| w.compute_bounds(&bar.root).unwrap())
    };
    snapshot(app.widget(), "topbar-wide-light");
    let idle = positions();
    for (loading, filtering) in [(true, false), (false, true), (false, false)] {
        {
            let mut pane = app.state().get_mut();
            let state = &mut pane.model.panes[0];
            state.loading = loading;
            state.filtering = filtering;
        }
        let busy = loading || filtering;
        wait(|| app.widgets().topbar.spinner.is_spinning() == busy);
        if loading {
            // Let the system spinner finish its initial animation delay.
            let until = Instant::now() + Duration::from_millis(650);
            wait(|| Instant::now() >= until);
            snapshot(app.widget(), "topbar-busy-light");
        }
        assert_eq!(app.widgets().topbar.spinner.is_mapped(), busy);
        assert_eq!(positions(), idle);
    }
    assert!(app.widgets().topbar.edit_icon.is_mapped());
    app.widgets().topbar.location.emit_clicked();
    wait(|| {
        app.widgets().panes[0]
            .breadcrumb_stack
            .visible_child_name()
            .as_deref()
            == Some("location")
    });
    app.widget().close();
}
