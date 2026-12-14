use super::*;
use crate::app::ux_tests::{has_text, launch, wait};
use relm4::ComponentController;

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_sidebar_highlights_parents_reorders_shortcuts_and_tracks_connections() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| VPath::from(dir.path().join(name));
    for name in ["Design/Brand/Assets", "Design/Branding", "Archive/Assets"] {
        std::fs::create_dir_all(dir.path().join(name)).unwrap();
    }
    let app = launch(path("Design/Brand/Assets").as_path());
    app.widget().set_default_size(1200, 900);
    apply_appearance(AppearanceMode::Dark);
    let server = "sftp://alex@studio.invalid/projects".to_owned();
    {
        let mut state = app.state().get_mut();
        let model = &mut state.model;
        model.bookmarks = vec![path("Design"), path("Design/Brand"), path("Archive")];
        model.recent = vec![path("Design/Brand/Assets"), path("Archive/Assets")];
        model.remote_uris = vec![server.clone()];
        model
            .remote_names
            .insert(server.clone(), "Studio server".to_owned());
        model.collapsed_sidebar_groups.insert("tags".to_owned());
    }
    app.emit(AppMsg::DevicesChanged);
    wait(|| {
        let widgets = app.widgets();
        // Let the Tags card finish collapsing before measuring drag targets.
        widgets.sidebar_bookmark_rows.len() == 3
            && widgets.sidebar_bookmark_rows[2].1.height() > 0
            && widgets
                .sidebar_groups
                .iter()
                .any(|group| group.key == "tags" && !group.revealer.is_child_revealed())
    });
    {
        let widgets = app.widgets();
        assert!(
            widgets.sidebar_bookmark_rows[1]
                .1
                .has_css_class("sidebar-row-active")
        );
        assert!(
            !widgets.sidebar_bookmark_rows[0]
                .1
                .has_css_class("sidebar-row-active")
        );
        assert!(
            !widgets.sidebar_recent_rows[0]
                .1
                .has_css_class("sidebar-row-active")
        );
        assert!(has_text(&widgets.sidebar_recent_rows[0].1, "Brand"));
        assert!(has_text(&widgets.sidebar_recent_rows[1].1, "Archive"));
        assert!(has_text(&widgets.sidebar_remotes, "Disconnected"));
    }
    let list = app.widgets().sidebar_bookmarks.first_child().unwrap();
    let drop = list
        .observe_controllers()
        .into_iter()
        .filter_map(Result::ok)
        .find_map(|obj| obj.downcast::<gtk::DropTarget>().ok())
        .unwrap();
    let last = list.last_child().unwrap();
    let remove = last.last_child().unwrap();
    assert!(remove.has_css_class("sidebar-remove"));
    assert!(remove.grab_focus());
    let y = f64::from(list.height() - 1);
    let motion = |y: f64| drop.emit_by_name::<gdk::DragAction>("motion", &[&4.0, &y]);
    assert_eq!(motion(1.0), gdk::DragAction::MOVE);
    assert!(list.first_child().unwrap().has_css_class("favorite-before"));
    motion(y);
    assert!(last.has_css_class("favorite-after"));
    assert!(!list.first_child().unwrap().has_css_class("favorite-before"));
    miller_tests::snapshot(app.widget(), "sidebar-reorder-dark");
    drop.emit_by_name::<()>("leave", &[]);
    assert!(!last.has_css_class("favorite-after"));
    motion(y);
    assert!(drop.emit_by_name::<bool>(
        "drop",
        &[
            &glib::BoxedValue(FavoriteDrag(path("Design")).to_value()),
            &4.0,
            &y
        ]
    ));
    wait(|| app.model().bookmarks.last() == Some(&path("Design")));
    assert_eq!(
        app.widgets().sidebar_bookmark_rows[0].0,
        path("Design/Brand")
    );
    assert!(
        app.widgets().sidebar_bookmark_rows[0]
            .1
            .has_css_class("sidebar-row-active")
    );
    assert!(path("Design/Brand/Assets").as_path().is_dir());
    apply_appearance(AppearanceMode::Light);
    // Simulate a pending connection without contacting any server.
    app.state().get_mut().model.begin_mount(
        PaneId::Left,
        server,
        Duration::from_secs(60),
        app.sender(),
        |_| std::future::pending(),
    );
    let id = app.model().remote_requests[0].as_ref().unwrap().id;
    app.emit(AppMsg::DevicesChanged);
    wait(|| has_text(&app.widgets().sidebar_remotes, "Connecting…"));
    miller_tests::snapshot(app.widget(), "sidebar-connecting-light");
    app.emit(AppMsg::CancelRemote {
        pane: PaneId::Left,
        id,
        timed_out: false,
    });
    wait(|| has_text(&app.widgets().sidebar_remotes, "Disconnected"));
    app.emit(AppMsg::NavigateActive(path("Design/Branding")));
    wait(|| {
        app.model().panes[0].current_directory() == &path("Design/Branding")
            && !app.model().panes[0].loading
    });
    assert!(
        !app.widgets().sidebar_bookmark_rows[0]
            .1
            .has_css_class("sidebar-row-active")
    );
    assert!(
        app.widgets().sidebar_bookmark_rows[2]
            .1
            .has_css_class("sidebar-row-active")
    );
    app.widget().close();
}
