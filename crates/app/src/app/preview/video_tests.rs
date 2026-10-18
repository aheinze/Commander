use super::*;
use relm4::{Component, ComponentController};

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_video_previews_play_only_while_visible() {
    assert_eq!(std::env::var("COMMANDER_ISOLATED_TEST").as_deref(), Ok("1"));
    adw::init().unwrap();
    relm4::main_adw_application()
        .register(gio::Cancellable::NONE)
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    std::fs::write(
        fixture.path().join("clip.webm"),
        include_bytes!("clip.webm"),
    )
    .unwrap();
    let (session_worker, startup) = SessionWorker::start().unwrap();
    let app = AppModel::builder()
        .launch(AppInit {
            options: AppOptions {
                left: Some(VPath::from(fixture.path())),
                right: Some(VPath::from(fixture.path())),
                ..AppOptions::default()
            },
            session_worker,
            session: Some(SessionState {
                dual_pane: false,
                sidebar_visible: false,
                preview_visible: false,
                window_width: 1120,
                window_height: 860,
                ..SessionState::default()
            }),
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started: Instant::now(),
        })
        .detach();
    app.widget().present();
    // Nothing shows a preview, so nothing loads.
    settle();
    assert!(app.model().preview_state.path.is_none());
    assert!(app.widgets().preview.video.media_stream().is_none());

    app.emit(AppMsg::TogglePreview);
    wait_until(|| {
        app.widgets()
            .preview
            .content_stack
            .visible_child_name()
            .as_deref()
            == Some("media")
    });
    // Local media streams from disk instead of being read into memory.
    assert!(
        app.model()
            .preview_state
            .content
            .as_ref()
            .is_some_and(|preview| matches!(
                preview.payload,
                PreviewPayload::Media {
                    source: MediaSource::File(_),
                    ..
                }
            ))
    );
    let inspector = app.widgets().preview.video.media_stream().unwrap();
    wait_until(|| inspector.is_prepared() || inspector.error().is_some());
    // Hosts without a GTK media backend cannot play; visibility still applies.
    let playable = inspector.error().is_none();
    if playable {
        wait_until(|| inspector.is_playing());
    }
    app.emit(AppMsg::TogglePreview);
    wait_until(|| !app.widgets().preview.video.is_mapped());
    assert!(!inspector.is_playing(), "hiding the inspector kept playing");
    // Hiding releases the loaded preview and its media.
    wait_until(|| {
        app.model().preview_state.content.is_none()
            && app.widgets().preview.video.media_stream().is_none()
    });

    app.emit(AppMsg::ToggleQuickLook);
    wait_until(|| {
        app.widgets()
            .quick_look
            .stack
            .visible_child_name()
            .as_deref()
            == Some("media")
            && app.widgets().quick_look.video.media_stream().is_some()
    });
    let quick_look = app.widgets().quick_look.video.media_stream().unwrap();
    if playable {
        wait_until(|| quick_look.is_playing());
    }
    assert!(
        app.widgets()
            .preview
            .video
            .media_stream()
            .is_none_or(|stream| !stream.is_playing()),
        "the hidden inspector played alongside Quick Look"
    );
    app.emit(AppMsg::ToggleQuickLook);
    wait_until(|| !app.model().quick_look_open && !app.widgets().quick_look.video.is_mapped());
    assert!(!quick_look.is_playing(), "closing Quick Look kept playing");
    wait_until(|| app.widgets().quick_look.video.media_stream().is_none());

    // With the inspector open, Quick Look takes over playback and hands it back.
    app.emit(AppMsg::TogglePreview);
    wait_until(|| {
        app.widgets()
            .preview
            .content_stack
            .visible_child_name()
            .as_deref()
            == Some("media")
    });
    let inspector = app.widgets().preview.video.media_stream().unwrap();
    if playable {
        wait_until(|| inspector.is_playing());
    }
    app.emit(AppMsg::ToggleQuickLook);
    wait_until(|| {
        app.widgets()
            .quick_look
            .stack
            .visible_child_name()
            .as_deref()
            == Some("media")
            && app.widgets().quick_look.video.media_stream().is_some()
    });
    let quick_look = app.widgets().quick_look.video.media_stream().unwrap();
    if playable {
        wait_until(|| quick_look.is_playing());
    }
    assert!(app.widgets().preview.video.is_mapped());
    assert!(
        !inspector.is_playing(),
        "the inspector played alongside Quick Look"
    );
    app.emit(AppMsg::ToggleQuickLook);
    wait_until(|| !app.model().quick_look_open);
    if playable {
        wait_until(|| inspector.is_playing());
    }
    app.emit(AppMsg::TogglePreview);
    wait_until(|| app.model().preview_state.content.is_none());

    // Without a loaded preview, permissions come from the file, not a default.
    std::fs::set_permissions(
        fixture.path().join("clip.webm"),
        std::os::unix::fs::PermissionsExt::from_mode(0o640),
    )
    .unwrap();
    app.emit(AppMsg::ExecuteCommand(CommandId::Permissions));
    let mode = format_mode(0o640);
    wait_until(|| has_label(app.widget().upcast_ref(), &mode));
    app.widget().destroy();
}

fn has_label(widget: &gtk::Widget, text: &str) -> bool {
    if widget
        .downcast_ref::<gtk::Label>()
        .is_some_and(|label| label.text() == text)
    {
        return true;
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if has_label(&widget, text) {
            return true;
        }
        child = widget.next_sibling();
    }
    false
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(Instant::now() < deadline, "video preview timed out");
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(2));
    }
}

fn settle() {
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        glib::MainContext::default().iteration(false);
        thread::sleep(Duration::from_millis(2));
    }
}
