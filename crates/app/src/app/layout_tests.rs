use super::*;
use relm4::{Component, ComponentController};

fn settle() {
    let deadline = Instant::now() + Duration::from_millis(750);
    let context = glib::MainContext::default();
    while Instant::now() < deadline {
        while context.pending() {
            context.iteration(false);
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn snapshot(app: &relm4::Controller<AppModel>, name: &str) {
    let Some(directory) = std::env::var_os("COMMANDER_TEST_ARTIFACTS") else {
        return;
    };
    let snapshot = gtk::Snapshot::new();
    app.widget().snapshot_child(
        &gtk::prelude::GtkWindowExt::child(app.widget()).unwrap(),
        &snapshot,
    );
    app.widget()
        .renderer()
        .unwrap()
        .render_texture(snapshot.to_node().unwrap(), None)
        .save_to_png(std::path::Path::new(&directory).join(format!("snapshots/{name}.png")))
        .unwrap();
}

fn assert_inspector_width(app: &relm4::Controller<AppModel>, preferred: i32) {
    let widgets = app.widgets();
    let workspace = &widgets.workspace_paned;
    assert_eq!(app.model().preview_width, preferred);
    let actual = workspace.width() - workspace.position();
    assert!(
        widgets.preview.panel.width() <= actual,
        "Inspector content exceeds the divider ({} > {actual})",
        widgets.preview.panel.width()
    );
    let expected = preferred.min((workspace.width() * 3 / 8).clamp(330, 560));
    assert!(
        (actual - expected).abs() <= 1,
        "Inspector width {actual}, expected {expected}"
    );
}

fn assert_two_panels(app: &relm4::Controller<AppModel>) {
    let widgets = app.widgets();
    let horizontal = widgets.paned.orientation() == gtk::Orientation::Horizontal;
    let dimensions: Vec<_> = widgets
        .panes
        .iter()
        .map(|pane| {
            (
                pane.root.is_visible(),
                pane.root.width(),
                pane.root.height(),
            )
        })
        .collect();
    assert!(app.model().dual_pane);
    let minimum = if horizontal { 200 } else { 120 };
    assert!(
        widgets.paned.position() >= minimum
            && widgets.paned.max_position() - widgets.paned.position() >= minimum
            && dimensions.iter().all(|(visible, width, height)| *visible
                && if horizontal {
                    *width >= 200
                } else {
                    *height >= 120
                }),
        "Both enabled file panels must remain usable: {dimensions:?}; orientation={:?}, split={} / {}, workspace={} / {}",
        widgets.paned.orientation(),
        widgets.paned.position(),
        widgets.paned.max_position(),
        widgets.workspace_paned.position(),
        widgets.workspace_paned.width()
    );
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_layout_restores_two_panels_with_inspector_and_constrains_resizes() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let left = fixture.path().join("Left files");
    let right = fixture.path().join("Right files");
    for folder in [&left, &right] {
        std::fs::create_dir(folder).unwrap();
        for name in ["Documents", "Projects", "Pictures"] {
            std::fs::create_dir(folder.join(name)).unwrap();
        }
    }
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(VPath::from(left)),
                right: Some(VPath::from(right)),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(SessionState {
                dual_pane: true,
                vertical_split: false,
                split_position: 905,
                sidebar_visible: true,
                preview_visible: true,
                preview_floating: false,
                preview_width: 560,
                window_width: 1767,
                window_height: 988,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    settle();
    snapshot(&app, "layout-restored");
    assert_inspector_width(&app, 560);
    assert_two_panels(&app);
    // A late allocation or stale restored divider can arrive after the startup
    // timers. Both panels are enabled, so an edge position must remain usable.
    let paned = app.widgets().paned.clone();
    paned.set_position(paned.max_position());
    settle();
    snapshot(&app, "layout-late-divider");
    assert_two_panels(&app);
    // Valid user-chosen proportions survive; resizing cannot collapse a pane.
    let chosen = paned.max_position() * 3 / 5;
    paned.set_position(chosen);
    settle();
    assert_eq!(paned.position(), chosen);
    // Double-clicking the middle divider equalizes both file panels even when
    // GtkPaned's drag gesture cancels the first click and resets n_press to 1.
    let host = app.widgets().workspace_paned.parent().unwrap();
    let divider_in_host = paned
        .compute_point(
            &host,
            &gtk::graphene::Point::new(paned.position() as f32, (paned.height() / 2) as f32),
        )
        .unwrap();
    let controllers = host.observe_controllers();
    let click_controllers: Vec<_> = (0..controllers.n_items())
        .filter_map(|index| controllers.item(index).and_downcast::<gtk::GestureClick>())
        .collect();
    assert!(!click_controllers.is_empty());
    for _ in 0..2 {
        for controller in &click_controllers {
            controller.emit_by_name::<()>(
                "pressed",
                &[
                    &1_i32,
                    &f64::from(divider_in_host.x()),
                    &f64::from(divider_in_host.y()),
                ],
            );
        }
    }
    settle();
    let left_w = app.widgets().panes[0].root.width();
    let right_w = app.widgets().panes[1].root.width();
    assert!(
        (left_w - right_w).abs() <= 1,
        "Double-clicking the divider must equalize pane widths (left={left_w}, right={right_w}, pos={})",
        paned.position()
    );
    app.widget().set_default_size(1280, 860);
    settle();
    assert_two_panels(&app);
    assert_eq!(paned.orientation(), gtk::Orientation::Vertical);
    assert_eq!(
        app.widgets().global_search.placeholder_text().as_deref(),
        Some("Filter Top pane…")
    );
    snapshot(&app, "layout-narrow-inspector");
    assert_inspector_width(&app, 560);
    app.emit(AppMsg::ActivatePane(PaneId::Right));
    settle();
    assert_eq!(
        app.widgets().global_search.placeholder_text().as_deref(),
        Some("Filter Bottom pane…")
    );
    app.emit(AppMsg::ActivatePane(PaneId::Left));
    settle();
    paned.set_position(0);
    settle();
    assert_two_panels(&app);
    app.emit(AppMsg::TogglePreview);
    settle();
    assert_two_panels(&app);
    app.emit(AppMsg::TogglePreview);
    settle();
    assert_two_panels(&app);
    app.emit(AppMsg::ToggleDualPane);
    settle();
    assert!(!app.model().dual_pane);
    assert!(!app.widgets().panes[1].root.is_visible());
    app.emit(AppMsg::ToggleDualPane);
    settle();
    assert_two_panels(&app);
    app.emit(AppMsg::ExecuteCommand(CommandId::ToggleSidebar));
    app.widget().set_default_size(1767, 988);
    settle();
    assert_two_panels(&app);
    snapshot(&app, "layout-restored-again");
    assert_inspector_width(&app, 560);
    let workspace = app.widgets().workspace_paned.clone();
    workspace.set_position(workspace.width() - 410);
    settle();
    assert_inspector_width(&app, 410);
    app.emit(AppMsg::ResetPreviewWidth);
    settle();
    assert_inspector_width(&app, PREVIEW_DEFAULT_WIDTH);
    app.widget().close();
}

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_sidebar_divider_fits_restores_and_resets_without_losing_the_workspace_width() {
    let dir = tempfile::tempdir().unwrap();
    let app = ux_tests::launch(dir.path());
    let split = app.widgets().sidebar_paned.clone();
    app.widget().set_default_size(1440, 850);
    settle();
    let check = |preferred: i32| {
        assert_eq!(app.model().sidebar_width, preferred, "saved width");
        let fitted = layout::Panel::Sidebar.width(split.width(), preferred);
        assert!(
            (split.position() - fitted).abs() <= 1,
            "sidebar {} expected {fitted} in {}",
            split.position(),
            split.width()
        );
        assert!((app.widgets().sidebar_revealer.width() - fitted).abs() <= 1);
        assert_two_panels(&app);
    };
    check(SIDEBAR_WIDTH);
    split.set_position(396);
    settle();
    check(396);
    app.emit(AppMsg::SaveWorkspace("Wide sidebar".to_owned()));
    ux_tests::wait(|| {
        app.model()
            .workspaces
            .first()
            .is_some_and(|s| s.sidebar_width == Some(396))
    });
    app.widget().set_default_size(970, 830);
    settle();
    assert!(split.width() < 1188);
    check(396);
    app.widget().set_default_size(1440, 850);
    settle();
    check(396);
    app.emit(AppMsg::ExecuteCommand(CommandId::ToggleSidebar));
    settle();
    assert!(!app.widgets().sidebar_revealer.is_visible());
    app.emit(AppMsg::ExecuteCommand(CommandId::ToggleSidebar));
    settle();
    check(396);
    let host = split.parent().unwrap();
    let controllers = host.observe_controllers();
    for _ in 0..2 {
        for index in 0..controllers.n_items() {
            if let Some(click) = controllers.item(index).and_downcast::<gtk::GestureClick>() {
                click
                    .emit_by_name::<()>("pressed", &[&1_i32, &f64::from(split.position()), &100.0]);
            }
        }
    }
    settle();
    check(SIDEBAR_WIDTH);
    split.set_position(10);
    settle();
    check(SIDEBAR_MIN_WIDTH);
    snapshot(&app, "sidebar-minimum");
    app.emit(AppMsg::OpenWorkspace(0));
    settle();
    check(396);
    let project = directories::ProjectDirs::from("com", "agentejo", "Commander").unwrap();
    let saved_path = project.state_dir().unwrap().join("session.toml");
    ux_tests::wait(|| {
        std::fs::read_to_string(&saved_path)
            .ok()
            .and_then(|text| toml_edit::de::from_str::<SessionState>(&text).ok())
            .is_some_and(|session| {
                session.sidebar_width == 396
                    && session
                        .workspaces
                        .first()
                        .is_some_and(|w| w.sidebar_width == Some(396))
            })
    });
    app.widget().close();
}
