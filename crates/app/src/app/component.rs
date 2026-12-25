//! The Relm4 `SimpleComponent` implementation: view construction and the message loop.

use super::*;

impl SimpleComponent for AppModel {
    type Init = AppInit;
    type Input = AppMsg;
    type Output = ();
    type Root = adw::ApplicationWindow;
    type Widgets = AppWidgets;

    fn init_root() -> Self::Root {
        adw::ApplicationWindow::builder()
            .application(&relm4::main_adw_application())
            .title(crate::APP_NAME)
            .icon_name(crate::APP_ID)
            .default_width(1_520)
            .default_height(900)
            .build()
    }

    fn init(
        init: Self::Init,
        window: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        #[cfg(test)]
        ux_tests::track_dialog_presentation(&window);
        crate::icons::install(&gtk::prelude::WidgetExt::display(&window));
        let shutdown = shutdown::State::new(&window, sender.input_sender());
        let saved = init.session.unwrap_or_default();
        text_size::apply(saved.text_size);
        install_styles(saved.appearance);
        apply_color_theme(saved.color_theme, saved.appearance);
        window.set_default_size(saved.window_width.max(720), saved.window_height.max(480));
        let compact_layout = gtk::prelude::WidgetExt::display(&window)
            .monitors()
            .item(0)
            .and_downcast::<gdk::Monitor>()
            .is_some_and(|monitor| monitor.geometry().width() < 1_440);
        let home = home_path();
        let left_fallback = init.options.left.clone().unwrap_or_else(|| home.clone());
        let right_fallback = init.options.right.clone().unwrap_or_else(|| home.clone());
        let left_session = settings::startup_pane(
            &saved.left,
            saved.workflow.restore_tabs,
            init.options.left.as_ref(),
        );
        let right_session = settings::startup_pane(
            &saved.right,
            saved.workflow.restore_tabs,
            init.options.right.as_ref(),
        );
        // Moves SFTP file contents through GVfs's pipelined transfers.
        let files: Arc<dyn Vfs> = Arc::new(crate::gvfs_fs::GvfsFs::default());
        // Only looking at files may use administrator access without a new
        // question, and only in folders the user opened that way.
        let vfs: Arc<dyn Vfs> =
            Arc::new(crate::admin_fs::ProtectedFs::browsing(Arc::clone(&files)));
        let operation_engine =
            OperationEngine::new(files).with_journal_directory(recovery::journal_directory());
        let (thumbnail_scheduler, thumbnail_bridge) =
            match ThumbnailScheduler::new(Arc::clone(&vfs)) {
                Ok(scheduler) => {
                    let results = scheduler.results();
                    let input = sender.input_sender().clone();
                    match thread::Builder::new()
                        .name("dualpane-thumbnail-bridge".to_owned())
                        .spawn(move || {
                            while let Ok(response) = results.recv() {
                                if input.send(AppMsg::ThumbnailReady(response)).is_err() {
                                    break;
                                }
                            }
                        }) {
                        Ok(bridge) => (Some(scheduler), Some(bridge)),
                        Err(error) => {
                            tracing::warn!(%error, "could not start thumbnail result bridge");
                            (None, None)
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "could not start thumbnail workers");
                    (None, None)
                }
            };
        let mut model = AppModel {
            remote_reconnected: [None, None],
            remote_requests: [None, None],
            remote_serial: 0,
            folder_action_target: None,
            devices: devices::DeviceState::new(),
            panes: [
                PaneState::from_session(&left_session, left_fallback),
                PaneState::from_session(&right_session, right_fallback),
            ],
            active_pane: PaneId::Left,
            vertical_split: saved.vertical_split,
            dual_pane: saved.dual_pane,
            split_position: saved.split_position.max(120),
            keymap: Keymap::new(saved.keymap_profile, init.keymap_overrides),
            sidebar_visible: saved.sidebar_visible,
            sidebar_width: saved
                .sidebar_width
                .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH),
            collapsed_sidebar_groups: saved.collapsed_sidebar_groups.clone(),
            preview_visible: saved.preview_visible && (saved.preview_floating || !compact_layout),
            preview_floating: saved.preview_floating,
            preview_width: saved
                .preview_width
                .clamp(PREVIEW_MIN_WIDTH, PREVIEW_MAX_WIDTH),
            quick_look_open: false,
            quick_look_folder: None,
            inspector_page: InspectorPage::Info,
            preview_state: PreviewState::new(),
            preview_demand: false,
            folder_measure: FolderMeasureState::new(),
            inspector_git: InspectorGitState::new(),
            bookmarks: saved
                .bookmarks
                .iter()
                .map(|path| VPath::from_storage_string(path))
                .collect(),
            bookmark_labels: saved.bookmark_labels.clone(),
            favorite_groups: saved.favorite_groups.clone(),
            folder_visits: saved.folder_visits.clone(),
            recent: saved
                .recent
                .iter()
                .map(|path| VPath::from_storage_string(path))
                .collect(),
            window_width: saved.window_width.max(720),
            window_height: saved.window_height.max(480),
            workspaces: saved.workspaces.clone(),
            remote_uris: saved
                .remote_uris
                .iter()
                .filter_map(|uri| remote::RemoteConnection::saved_address(uri))
                .collect(),
            remote_names: saved
                .remote_names
                .iter()
                .filter(|(uri, name)| saved.remote_uris.contains(uri) && !name.trim().is_empty())
                .filter_map(|(uri, name)| {
                    remote::RemoteConnection::saved_address(uri)
                        .map(|uri| (uri, name.trim().to_owned()))
                })
                .collect(),
            remote_mounts: saved
                .remote_mounts
                .iter()
                .filter(|(uri, _)| saved.remote_uris.contains(uri))
                .filter_map(|(uri, path)| {
                    Some((
                        remote::RemoteConnection::saved_address(uri)?,
                        VPath::from_storage_string(path),
                    ))
                })
                .collect(),
            appearance: saved.appearance,
            color_theme: saved.color_theme,
            text_size: text_size::supported(saved.text_size),
            language: saved.language.clone(),
            parallel_transfers: saved.parallel_transfers,
            workflow: saved.workflow.clone(),
            custom_tools: saved.custom_tools.clone(),
            custom_tools_revision: 0,
            tags: saved.tags.clone(),
            tags_revision: 0,
            compact_rows: saved.compact_rows,
            list_columns: saved.list_columns,
            folder_sizes: HashMap::new(),
            folder_sizes_revision: 0,
            folder_size_runs: [None, None],
            folder_size_run: 0,
            palette_open: false,
            folder_jumper: false,
            palette_query: String::new(),
            palette_selection: 0,
            recent_palette_commands: Vec::new(),
            focus_location_epoch: 0,
            focus_filter_epoch: 0,
            focus_sidebar_epoch: 0,
            focus_inspector_epoch: 0,
            vfs,
            operation_engine,
            active_operations: 0,
            operations: BTreeMap::new(),
            operation_log: VecDeque::new(),
            operation_log_revision: 0,
            next_operation_log_id: 1,
            pending_history: BTreeMap::new(),
            undo_stack: init.history.undo,
            redo_stack: init.history.redo,
            history_busy: false,
            undo_notice: None,
            job_notices: job_notices::Notices::default(),
            recovery_records: Vec::new(),
            recovery_retry: recovery::retry::State::default(),
            recovery_errors: init.history_warning.into_iter().collect(),
            clipboard_cut_jobs: BTreeMap::new(),
            clipboard_provider: None,
            clipboard_generation: 0,
            cut_files: HashSet::new(),
            cut_revision: 0,
            today: local_day(),
            searches: saved.searches.clone(),
            sync_profiles: saved.sync_profiles.clone(),
            rename_presets: saved.rename_presets.clone(),
            search_open: false,
            search_content_preset: false,
            search_generation: 0,
            remember_search_generation: None,
            search_cancel: None,
            search_loading: false,
            search_results: SearchResults::default(),
            search_error: None,
            search_session: None,
            search_tag: None,
            tool_cancel: None,
            administrator_request: None,
            archive_mounts: archive_browser::ArchiveLocations::default(),
            terminal_visible: false,
            terminal_tabs: Vec::new(),
            active_terminal: None,
            next_terminal_id: 1,
            terminal_revision: 0,
            session_worker: init.session_worker,
            started: init.started,
            profile_startup: init.options.profile_startup,
            benchmark_mode: init.options.benchmark_mode,
            benchmark_filter: init.options.benchmark_filter,
            startup_reported: false,
            filter_benchmark_started: false,
            filter_benchmark_scheduled: false,
            filter_benchmark_started_at: [None, None],
            filter_benchmark_results: [None, None],
            filter_benchmark_worker_results: [None, None],
            quit_after_first_paint: init.options.quit_after_first_paint,
            first_paints: [None, None],
            complete_paints: [None, None],
            scroll_results: [None, None],
            scroll_epoch: 0,
            rss_pending: false,
            thumbnail_scheduler,
            thumbnail_bridge,
            thumbnail_request_id: 0,
            thumbnail_outstanding: HashMap::new(),
            thumbnail_applied: HashMap::new(),
            thumbnail_revision: 0,
            thumbnail_event: None,
            aux_workers: Vec::new(),
            _file_manager_dbus: if cfg!(test) || init.options.benchmark_mode {
                None
            } else {
                let input = sender.input_sender().clone();
                crate::file_manager_dbus::FileManagerDbus::register(move |request| {
                    let _ = input.send(AppMsg::ExternalRequest(request));
                })
            },
            present_window_epoch: 0,
            live_updates: model_watch::LiveUpdates::default(),
            shutdown,
        };
        if let Some(reveal) = init.options.reveal_left.clone() {
            model.panes[PaneId::Left.index()].pending_reveal = Some(reveal);
        }
        for folder in &init.options.extra_folders {
            model.panes[PaneId::Left.index()]
                .tabs
                .push(TabState::new(folder.clone()));
        }
        for pane in &mut model.panes {
            pane.sort.directories_first = model.workflow.directories_first;
        }
        if !model.workflow.remember_recent {
            model.recent.clear();
            model.searches.recent.clear();
        }
        model.workflow.recent_limit = model.workflow.recent_limit.clamp(5, 100);
        model.trim_recent();
        model.panes[PaneId::Left.index()].focus_files_epoch = 1;
        model.refresh_grid_column_estimates();

        let app_shell = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        app_shell.add_css_class("app-shell");
        app_shell.set_hexpand(true);
        app_shell.set_vexpand(true);
        let main_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        main_box.add_css_class("app-main");
        main_box.set_hexpand(true);
        main_box.set_vexpand(true);

        let topbar = topbar::TopBarWidgets::new(&window, &sender);
        #[cfg(test)]
        let global_search = topbar.search.clone();
        main_box.append(&topbar.root);
        let shutdown_status = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        shutdown_status.set_visible(false);
        shutdown_status.set_margin_start(12);
        shutdown_status.set_margin_end(12);
        shutdown_status.set_margin_top(8);
        shutdown_status.set_margin_bottom(8);
        let stopping = gtk::Spinner::new();
        stopping.start();
        shutdown_status.append(&stopping);
        let stopping_label =
            gtk::Label::new(Some(tr("Stopping operations and saving your session…")));
        stopping_label.set_wrap(true);
        shutdown_status.append(&stopping_label);
        main_box.append(&shutdown_status);
        let remote_connecting = [PaneId::Left, PaneId::Right].map(|pane| {
            let status = remote::requests::StatusWidgets::new(pane, sender.input_sender());
            main_box.append(&status.root);
            status
        });

        let palette_dialog = adw::Dialog::builder()
            .content_width(560)
            .content_height(430)
            .presentation_mode(adw::DialogPresentationMode::Floating)
            .build();
        palette_dialog.add_css_class("command-palette-dialog");
        let palette_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        palette_box.add_css_class("command-palette");
        let palette_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        palette_header.add_css_class("command-palette-header");
        let palette_entry = gtk::SearchEntry::new();
        palette_entry.update_property(&[gtk::accessible::Property::Label(tr(
            "Search available commands",
        ))]);
        palette_entry.add_css_class("command-palette-search");
        palette_entry.set_hexpand(true);
        palette_entry.set_placeholder_text(Some(tr("Search commands…")));
        palette_header.append(&palette_entry);
        palette_header.append(&chrome::dialog_close_button(&palette_dialog));
        palette_box.append(&palette_header);
        let palette_scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        palette_scroll.add_css_class("command-palette-scroll");
        let palette_commands = gtk::Box::new(gtk::Orientation::Vertical, 3);
        palette_commands.add_css_class("command-palette-results");
        palette_scroll.set_child(Some(&palette_commands));
        palette_box.append(&palette_scroll);
        let palette_footer = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        palette_footer.add_css_class("command-palette-footer");
        for (keys, text) in [
            (&["↑", "↓"][..], tr("Navigate")),
            (&["↵"][..], tr("Run")),
            (&[tr("Esc")][..], tr("Close")),
        ] {
            palette_footer.append(&palette_hint(keys, text));
        }
        let palette_footer_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        palette_footer_spacer.set_hexpand(true);
        let palette_count = gtk::Label::new(None);
        palette_count.add_css_class("dialog-hint");
        palette_footer.append(&palette_footer_spacer);
        palette_footer.append(&palette_count);
        palette_box.append(&palette_footer);
        palette_dialog.set_child(Some(&palette_box));
        {
            let input = sender.input_sender().clone();
            palette_entry.connect_search_changed(move |entry| {
                let _ = input.send(AppMsg::SetPaletteQuery(entry.text().to_string()));
            });
        }
        {
            let input = sender.input_sender().clone();
            palette_entry.connect_activate(move |_| {
                let _ = input.send(AppMsg::ActivatePaletteSelection);
            });
        }
        let palette_presented = Rc::new(Cell::new(false));
        let palette_input_active = Rc::new(Cell::new(false));
        let palette_pending_open = Rc::new(Cell::new(false));
        let palette_keys = gtk::EventControllerKey::new();
        palette_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let input = sender.input_sender().clone();
            let entry = palette_entry.clone();
            let palette_input_active = Rc::clone(&palette_input_active);
            palette_keys.connect_key_pressed(move |_, key, _, modifiers| {
                if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                    let _ = input.send(AppMsg::SetPaletteQuery(entry.text().to_string()));
                    let _ = input.send(AppMsg::ActivatePaletteSelection);
                    return glib::Propagation::Stop;
                }
                let entry_focused = entry.has_focus()
                    || entry
                        .root()
                        .and_then(|r| r.focus())
                        .is_some_and(|w| w.is_ancestor(&entry));
                let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
                let message = match key {
                    gdk::Key::Escape => {
                        palette_input_active.set(false);
                        Some(AppMsg::ClosePalette)
                    }
                    gdk::Key::Up | gdk::Key::KP_Up => Some(AppMsg::MovePaletteSelection(-1)),
                    gdk::Key::Down | gdk::Key::KP_Down => Some(AppMsg::MovePaletteSelection(1)),
                    gdk::Key::Page_Up | gdk::Key::KP_Page_Up => {
                        Some(AppMsg::MovePaletteSelection(-7))
                    }
                    gdk::Key::Page_Down | gdk::Key::KP_Page_Down => {
                        Some(AppMsg::MovePaletteSelection(7))
                    }
                    gdk::Key::Home | gdk::Key::KP_Home if ctrl || !entry_focused => {
                        Some(AppMsg::MovePaletteSelectionToEnd(false))
                    }
                    gdk::Key::End | gdk::Key::KP_End if ctrl || !entry_focused => {
                        Some(AppMsg::MovePaletteSelectionToEnd(true))
                    }
                    gdk::Key::BackSpace if !entry_focused && !ctrl => {
                        entry.grab_focus();
                        Some(AppMsg::SetPaletteQuery(palette_delete_backward(&entry)))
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
                            (!character.is_control()).then(|| {
                                entry.grab_focus();
                                AppMsg::SetPaletteQuery(palette_insert_character(&entry, character))
                            })
                        })
                    }
                    _ => None,
                };
                if let Some(message) = message {
                    let _ = input.send(message);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }
        palette_dialog.add_controller(palette_keys);
        {
            let input = sender.input_sender().clone();
            let palette_presented = Rc::clone(&palette_presented);
            let palette_input_active = Rc::clone(&palette_input_active);
            let palette_pending_open = Rc::clone(&palette_pending_open);
            palette_dialog.connect_closed(move |_| {
                palette_presented.set(false);
                palette_input_active.set(false);
                palette_pending_open.set(false);
                let _ = input.send(AppMsg::ClosePalette);
            });
        }

        let tag_store = Rc::new(RefCell::new(model.tags.clone()));
        let custom_tool_store = Rc::new(RefCell::new(model.custom_tools.clone()));
        let thumbnail_ui = Rc::new(RefCell::new(ThumbnailUiState::new()));
        let file_drag_ui = Rc::new(FileDragUiState::default());
        job_notices::install(&window, sender.input_sender());
        {
            let input = sender.input_sender().clone();
            gtk::prelude::WidgetExt::display(&window)
                .clipboard()
                .connect_changed(move |_| {
                    let _ = input.send(AppMsg::ClipboardChanged);
                });
            // A timer set for midnight would run late after the computer slept.
            let input = sender.input_sender().clone();
            let shown = Cell::new(model.today);
            glib::timeout_add_seconds_local(60, move || {
                let today = local_day();
                if shown.replace(today) != today && input.send(AppMsg::DayChanged(today)).is_err() {
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            });
        }
        let panes = [
            PaneWidgets::new(
                PaneId::Left,
                &sender,
                model.keymap.clone(),
                Rc::clone(&tag_store),
                Rc::clone(&custom_tool_store),
                Rc::clone(&thumbnail_ui),
                Rc::clone(&file_drag_ui),
            ),
            PaneWidgets::new(
                PaneId::Right,
                &sender,
                model.keymap.clone(),
                Rc::clone(&tag_store),
                Rc::clone(&custom_tool_store),
                Rc::clone(&thumbnail_ui),
                Rc::clone(&file_drag_ui),
            ),
        ];
        let paned = gtk::Paned::new(if model.vertical_split {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        paned.set_widget_name("file-pane-split");
        paned.set_wide_handle(true);
        paned.set_resize_start_child(true);
        paned.set_resize_end_child(true);
        layout::configure_pane_shrinking(&paned);
        paned.set_position(model.split_position);
        paned.set_start_child(Some(&panes[0].root));
        paned.set_end_child(Some(&panes[1].root));
        paned.set_hexpand(true);
        paned.set_vexpand(true);
        let SidebarWidgets {
            revealer: sidebar_revealer,
            focus_target: sidebar_focus_target,
            groups: sidebar_groups,
            bookmarks: sidebar_bookmarks,
            recent: sidebar_recent,
            workspaces: sidebar_workspaces,
            remotes: sidebar_remotes,
            devices: sidebar_devices,
            places: sidebar_places,
        } = build_sidebar(
            &window,
            &sender,
            Rc::clone(&file_drag_ui),
            &model.collapsed_sidebar_groups,
        );
        let preview = PreviewWidgets::new(&sender);
        let quick_look = QuickLookWidgets::new(&window, &sender);
        let search = SearchWidgets::new(&window, &sender, model.keymap.clone());
        let workspace_paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        workspace_paned.set_widget_name("inspector-split");
        workspace_paned.add_css_class("workspace");
        workspace_paned.set_wide_handle(false);
        workspace_paned.set_resize_start_child(true);
        workspace_paned.set_resize_end_child(false);
        workspace_paned.set_shrink_start_child(false);
        workspace_paned.set_shrink_end_child(true);
        workspace_paned.set_start_child(Some(&paned));
        workspace_paned.set_hexpand(true);
        workspace_paned.set_vexpand(true);

        let floating_inspector_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        floating_inspector_slot.set_halign(gtk::Align::End);
        floating_inspector_slot.set_valign(gtk::Align::Fill);
        floating_inspector_slot.set_margin_top(10);
        floating_inspector_slot.set_margin_bottom(10);
        floating_inspector_slot.set_margin_end(10);
        floating_inspector_slot.set_visible(false);

        let resize_handle = gtk::Box::new(gtk::Orientation::Vertical, 0);
        resize_handle.add_css_class("floating-inspector-resize-handle");
        resize_handle.set_cursor(gdk::Cursor::from_name("ew-resize", None).as_ref());
        resize_handle.set_vexpand(true);
        {
            let drag = gtk::GestureDrag::new();
            let panel = preview.panel.clone();
            let workspace_ref = workspace_paned.clone();
            let handle_ref = resize_handle.clone();
            let start_width = Rc::new(Cell::new(model.preview_width));
            let start_workspace_x = Rc::new(Cell::new(0.0_f64));
            let current_width = Rc::new(Cell::new(model.preview_width));
            {
                let panel = panel.clone();
                let workspace_ref = workspace_ref.clone();
                let handle_ref = handle_ref.clone();
                let start_width = Rc::clone(&start_width);
                let start_workspace_x = Rc::clone(&start_workspace_x);
                let current_width = Rc::clone(&current_width);
                drag.connect_drag_begin(move |_, x, y| {
                    let w = panel.width().max(PREVIEW_MIN_WIDTH);
                    start_width.set(w);
                    current_width.set(w);
                    let pt = handle_ref
                        .compute_point(
                            &workspace_ref,
                            &gtk::graphene::Point::new(x as f32, y as f32),
                        )
                        .map(|p| f64::from(p.x()))
                        .unwrap_or(x);
                    start_workspace_x.set(pt);
                });
            }
            {
                let panel = panel.clone();
                let workspace_ref = workspace_ref.clone();
                let handle_ref = handle_ref.clone();
                let start_width = Rc::clone(&start_width);
                let start_workspace_x = Rc::clone(&start_workspace_x);
                let current_width = Rc::clone(&current_width);
                drag.connect_drag_update(move |gesture, dx, dy| {
                    let (sx, sy) = gesture.start_point().unwrap_or((0.0, 0.0));
                    let current_x = handle_ref
                        .compute_point(
                            &workspace_ref,
                            &gtk::graphene::Point::new((sx + dx) as f32, (sy + dy) as f32),
                        )
                        .map(|p| f64::from(p.x()))
                        .unwrap_or(start_workspace_x.get() + dx);
                    let total_dx = current_x - start_workspace_x.get();
                    let max_allowed =
                        (workspace_ref.width() * 3 / 5).clamp(PREVIEW_MIN_WIDTH, PREVIEW_MAX_WIDTH);
                    let next = (start_width.get() - total_dx.round() as i32)
                        .clamp(PREVIEW_MIN_WIDTH, max_allowed);
                    current_width.set(next);
                    panel.set_width_request(next);
                });
            }
            {
                let input = sender.input_sender().clone();
                let current_width = Rc::clone(&current_width);
                drag.connect_drag_end(move |_, _, _| {
                    let _ = input.send(AppMsg::PreviewWidth(current_width.get()));
                });
            }
            resize_handle.add_controller(drag);

            let dbl_click = gtk::GestureClick::new();
            dbl_click.set_button(gdk::BUTTON_PRIMARY);
            let input = sender.input_sender().clone();
            dbl_click.connect_pressed(move |_, presses, _, _| {
                if presses == 2 {
                    let _ = input.send(AppMsg::ResetPreviewWidth);
                }
            });
            resize_handle.add_controller(dbl_click);
        }
        let floating_content_slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        floating_content_slot.set_vexpand(true);
        floating_inspector_slot.append(&resize_handle);
        floating_inspector_slot.append(&floating_content_slot);

        if model.preview_floating {
            preview.panel.add_css_class("preview-floating");
            preview.panel.set_width_request(model.preview_width);
            preview
                .root
                .set_transition_type(gtk::RevealerTransitionType::SlideLeft);
            floating_content_slot.append(&preview.root);
            floating_inspector_slot.set_visible(model.preview_visible);
        } else {
            workspace_paned.set_end_child(Some(&preview.root));
        }

        let workspace_overlay = gtk::Overlay::new();
        workspace_overlay.set_hexpand(true);
        workspace_overlay.set_vexpand(true);
        workspace_overlay.set_child(Some(&workspace_paned));
        workspace_overlay.add_overlay(&floating_inspector_slot);

        let terminal = TerminalWidgets::new(&sender, &workspace_overlay);
        main_box.append(&terminal.root);
        let jobs = job_view::JobActivityWidgets::new(sender.input_sender());
        main_box.append(&jobs.root);
        let sidebar_paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        sidebar_paned.set_widget_name("sidebar-split");
        sidebar_paned.set_hexpand(true);
        sidebar_paned.set_resize_start_child(false);
        sidebar_paned.set_resize_end_child(true);
        sidebar_paned.set_shrink_start_child(false);
        sidebar_paned.set_shrink_end_child(false);
        sidebar_paned.set_start_child(Some(&sidebar_revealer));
        sidebar_paned.set_end_child(Some(&main_box));
        sidebar_paned.set_position(model.sidebar_width);
        app_shell.append(&sidebar_paned);
        let sidebar_split = layout::PanelSplit::install(
            layout::Panel::Sidebar,
            &sidebar_paned,
            model.sidebar_width,
            sender.input_sender().clone(),
        );
        {
            let input = sender.input_sender().clone();
            let split = sidebar_split.clone();
            layout::install_divider_double_click(&app_shell, &sidebar_paned, move |paned| {
                split.restore(paned, SIDEBAR_WIDTH);
                let _ = input.send(AppMsg::SidebarWidth(SIDEBAR_WIDTH));
            });
        }
        window.set_content(Some(&notifications::wrap(&app_shell)));

        let inspector_split = layout::PanelSplit::install(
            layout::Panel::Inspector,
            &workspace_paned,
            model.preview_width,
            sender.input_sender().clone(),
        );
        let inner_panes = paned.clone();
        workspace_paned.connect_map(move |_| {
            let panes = inner_panes.clone();
            glib::timeout_add_local_once(Duration::from_millis(240), move || {
                if let Some(position) = layout::equal_split_position(&panes) {
                    panes.set_position(position);
                }
            });
        });
        {
            let input = sender.input_sender().clone();
            layout::install_divider_double_click(&workspace_overlay, &workspace_paned, move |_| {
                let _ = input.send(AppMsg::ResetPreviewWidth);
            });
        }
        layout::install_pane_constraints(&paned);
        layout::install_divider_double_click(&workspace_overlay, &paned, |paned| {
            if let Some(target) = layout::equal_split_position(paned) {
                paned.set_position(target);
            }
        });

        {
            let input = sender.input_sender().clone();
            let latest = Rc::new(Cell::new(model.split_position));
            let pending = Rc::new(Cell::new(false));
            paned.connect_position_notify(move |paned| {
                latest.set(paned.position());
                if pending.replace(true) {
                    return;
                }
                let input = input.clone();
                let latest = Rc::clone(&latest);
                let pending = Rc::clone(&pending);
                glib::timeout_add_local_once(Duration::from_millis(120), move || {
                    pending.set(false);
                    let _ = input.send(AppMsg::SplitPosition(latest.get()));
                });
            });
        }
        window.connect_realize(connect_text_input);
        {
            let latest = Rc::new(Cell::new((model.window_width, model.window_height)));
            let last_sent = Rc::new(Cell::new((0, 0)));
            let pending = Rc::new(Cell::new(false));
            let connected = Rc::new(Cell::new(false));
            let input = sender.input_sender().clone();
            window.connect_realize(move |window| {
                if connected.replace(true) {
                    return;
                }
                let Some(surface) = window.surface() else {
                    connected.set(false);
                    return;
                };
                let input = input.clone();
                let latest = Rc::clone(&latest);
                let last_sent = Rc::clone(&last_sent);
                let pending = Rc::clone(&pending);
                surface.connect_layout(move |_, width, height| {
                    latest.set((width, height));
                    if pending.replace(true) {
                        return;
                    }
                    let input = input.clone();
                    let latest = Rc::clone(&latest);
                    let last_sent = Rc::clone(&last_sent);
                    let pending = Rc::clone(&pending);
                    glib::timeout_add_local_once(Duration::from_millis(250), move || {
                        pending.set(false);
                        let (width, height) = latest.get();
                        if last_sent.replace((width, height)) != (width, height) {
                            let _ = input.send(AppMsg::WindowSize(width, height));
                        }
                    });
                });
            });
        }
        install_shortcuts(
            &window,
            &sender,
            model.keymap.clone(),
            PaletteKeyboardState {
                input_active: Rc::clone(&palette_input_active),
                pending_open: Rc::clone(&palette_pending_open),
                presented: Rc::clone(&palette_presented),
                entry: palette_entry.clone(),
                dialog: palette_dialog.clone(),
            },
        );
        let omarchy_theme_monitor = install_omarchy_theme_monitor(&sender);

        let widgets = AppWidgets {
            remote_connecting,
            shutdown_status,
            paned,
            workspace_paned,
            inspector_split,
            sidebar_paned,
            sidebar_split,
            rendered_sidebar_width: model.sidebar_width,
            floating_inspector_slot,
            floating_content_slot,
            sidebar_revealer,
            sidebar_focus_target,
            sidebar_groups,
            sidebar_favorite_groups: Vec::new(),
            sidebar_bookmarks,
            sidebar_recent,
            sidebar_workspaces,
            sidebar_remotes,
            sidebar_devices,
            sidebar_places,
            sidebar_bookmark_rows: Vec::new(),
            sidebar_recent_rows: Vec::new(),
            sidebar_remote_rows: Vec::new(),
            rendered_active_location: None,
            rendered_sidebar_visible: !model.sidebar_visible,
            rendered_focus_sidebar_epoch: 0,
            rendered_focus_inspector_epoch: 0,
            rendered_preview_visible: !model.preview_visible,
            rendered_preview_floating: Some(model.preview_floating),
            rendered_preview_width: model.preview_width,
            rendered_bookmarks: None,
            rendered_recent: vec!["\0".to_owned()],
            rendered_workspaces: vec!["\0".to_owned()],
            rendered_remotes: vec!["\0".to_owned()],
            rendered_remote_names: BTreeMap::new(),
            rendered_remote_devices: None,
            rendered_remote_requests: [None; 2],
            palette_dialog,
            palette_parent: window.clone(),
            palette_entry,
            palette_scroll,
            palette_commands,
            palette_count,
            palette_presented,
            palette_input_active,
            palette_pending_open,
            rendered_palette: None,
            topbar,
            #[cfg(test)]
            global_search,
            rendered_dual_pane: !model.dual_pane,
            rendered_focus_filter_epoch: 0,
            rendered_focus_location_epoch: 0,
            rendered_present_window_epoch: 0,
            rendered_cut_revision: 0,
            rendered_today: model.today,
            jobs,
            preview,
            quick_look,
            search,
            terminal,
            tag_store,
            custom_tool_store,
            rendered_tags_revision: u64::MAX,
            rendered_custom_tools_revision: u64::MAX,
            thumbnail_ui,
            rendered_thumbnail_revision: u64::MAX,
            file_drag_ui,
            panes,
            rendered_scroll_epoch: 0,
            _omarchy_theme_monitor: omarchy_theme_monitor,
        };

        model.start_listing(PaneId::Left, &sender);
        model.start_listing(PaneId::Right, &sender);
        pane_git::install_refresh(&window, &sender);
        model.sync_pane_git(&sender);
        model.start_preview(&sender);
        model.persist_session();
        model.scan_recovery(false, &sender);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        self.reap_aux_workers();
        // Finish durable operation/history bookkeeping while closing, but never start new work.
        if self.shutdown.started.is_some()
            && !matches!(
                &message,
                AppMsg::ShutdownTick
                    | AppMsg::RequestClose
                    | AppMsg::CloseDecision(_)
                    | AppMsg::OperationEvent { .. }
                    | AppMsg::OperationFinished(_)
                    | AppMsg::HistoryFinished { .. }
                    | AppMsg::ArchiveReady { .. }
                    | AppMsg::ArchiveUpdateReady { .. }
                    | AppMsg::SecureDeleteReady { .. }
                    | AppMsg::RenameFinished { .. }
                    | AppMsg::BatchRenameFinished(_)
            )
        {
            return;
        }
        match message {
            AppMsg::RequestClose => self.request_close(&sender),
            AppMsg::Restart => {
                self.shutdown.restart.set(true);
                self.request_close(&sender);
            }
            AppMsg::CloseDecision(quit) => {
                self.shutdown.confirming = false;
                if quit {
                    self.begin_shutdown(&sender);
                } else {
                    self.shutdown.restart.set(false);
                }
            }
            AppMsg::ShutdownTick => self.shutdown_tick(&sender),
            AppMsg::RefreshPaneGit => {
                for pane in &mut self.panes {
                    pane.git.invalidate();
                }
            }
            AppMsg::PaneGitReady { pane, path, info } => {
                self.on_pane_git_ready(pane, path, info);
            }
            AppMsg::ShowRecovery => self.scan_recovery(true, &sender),
            AppMsg::RecoveryReady {
                records,
                errors,
                show,
            } => {
                let interrupted = records.iter().any(|record| {
                    record.state.is_none() && !record.reviewed && record.retry.is_none()
                });
                self.recovery_records = records;
                self.recovery_errors.extend(errors);
                if show || interrupted {
                    self.show_recovery(&sender);
                } else if !self.recovery_errors.is_empty() {
                    notifications::error(&self.recovery_errors.join("\n"));
                }
                self.recovery_errors.clear();
            }
            AppMsg::RestoreArchive(path) => self.restore_archive(path, &sender),
            AppMsg::ArchiveRestoreReady { source, result } => {
                self.on_archive_restore_ready(source, result, &sender)
            }
            AppMsg::RestoreMissingOriginals(path) => self.restore_missing_originals(path, &sender),
            AppMsg::ReviewRecovery(path) => self.review_recovery(path, &sender),
            AppMsg::PrepareRecoveryRetry(path) => self.prepare_recovery_retry(path, &sender),
            AppMsg::RecoveryRetryPrepared { id, result } => {
                self.on_recovery_retry_prepared(id, result, &sender)
            }
            AppMsg::RecoveryRetryDecision { id, confirmed } => {
                self.recovery_retry_decision(id, confirmed, &sender)
            }
            AppMsg::RecoveryRetryClaimed { id, result } => {
                self.on_recovery_retry_claimed(id, result, &sender)
            }
            AppMsg::RecoveryFinished(result) => {
                let (status, message) = match result {
                    Ok(message) => {
                        notifications::success(&message);
                        (OperationLogStatus::Success, message)
                    }
                    Err(error) => {
                        notifications::error(&error);
                        (OperationLogStatus::Error, error)
                    }
                };
                self.push_operation_log(OperationLogTopic::Files, status, message);
                self.start_listing(PaneId::Left, &sender);
                self.start_listing(PaneId::Right, &sender);
            }
            AppMsg::ExecuteCommand(command) => self.execute_command(command, &sender),
            AppMsg::UndoOperation(id) => self.undo_operation(id, &sender),
            AppMsg::PresentWindow => {
                self.present_window_epoch = self.present_window_epoch.wrapping_add(1);
            }
            AppMsg::ClipboardChanged => self.on_clipboard_changed(),
            AppMsg::DayChanged(today) => self.today = today,
            AppMsg::OpenForDrop(pane, path) => self.open_for_drop(pane, path, &sender),
            AppMsg::PermissionsInspected { pane, path, result } => match result {
                Ok(current) => show_permissions_dialog(path, current, &sender),
                Err(error) => self.pane_mut(pane).error = Some(error),
            },
            AppMsg::TabFolderAction { target, action } => {
                self.on_tab_folder_action(target, *action, &sender);
            }
            AppMsg::DevicesChanged => self.devices.refresh(),
            AppMsg::DeviceMountRemoved(root) => {
                self.devices.refresh();
                self.leave_device_paths(&[root], &sender);
            }
            AppMsg::OpenDevice(key) => self.start_device_action(&key, false, &sender),
            AppMsg::RemoveDevice(key) => self.start_device_action(&key, true, &sender),
            AppMsg::DeviceFinished(result) => self.finish_device_action(result, &sender),
            AppMsg::NavigateActive(path) => self.navigate(self.active_pane, path, &sender),
            AppMsg::SetPaletteQuery(query) => {
                if self.palette_query != query {
                    self.palette_query = query;
                    self.palette_selection = 0;
                }
            }
            AppMsg::ClosePalette => {
                self.palette_open = false;
                self.palette_query.clear();
                self.palette_selection = 0;
                self.focus_active_files();
            }
            AppMsg::OmarchyThemeChanged => {
                apply_color_theme(self.color_theme, self.appearance);
            }
            AppMsg::MovePaletteSelection(delta) => self.on_move_palette_selection(delta),
            AppMsg::MovePaletteSelectionToEnd(end) => {
                let count = self.palette_items().len();
                self.palette_selection = if end { count.saturating_sub(1) } else { 0 };
            }
            AppMsg::ActivatePaletteSelection => {
                self.activate_palette_selection(&sender);
            }
            AppMsg::ActivatePaletteItem(index) => {
                self.palette_selection = index;
                self.activate_palette_selection(&sender);
            }
            AppMsg::OpenGlob(select) => self.on_open_glob(select),
            AppMsg::SetGlob(pane, query) => self.pane_mut(pane).glob_query = query,
            AppMsg::ApplyGlob(pane) => self.start_glob(pane, &sender),
            AppMsg::ActivatePane(pane) => {
                self.active_pane = pane;
                // Pointer presses already focus their target. Refocusing the
                // file view here jumps from an ancestor to the last Miller column
                // before release, and can scroll the clicked row away.
                self.ensure_filter_worker(pane, &sender);
                self.start_preview(&sender);
            }
            AppMsg::SwitchPane => {
                self.active_pane = self.active_pane.other();
                self.focus_active_files();
                self.ensure_filter_worker(self.active_pane, &sender);
                self.start_preview(&sender);
            }
            AppMsg::BackActive => {
                let _ = sender.input_sender().send(AppMsg::Back(self.active_pane));
            }
            AppMsg::ForwardActive => {
                let _ = sender
                    .input_sender()
                    .send(AppMsg::Forward(self.active_pane));
            }
            AppMsg::UpActive => {
                let _ = sender.input_sender().send(AppMsg::Up(self.active_pane));
            }
            AppMsg::RefreshActive => {
                let _ = sender
                    .input_sender()
                    .send(AppMsg::Refresh(self.active_pane));
            }
            AppMsg::NewTabActive => {
                let _ = sender.input_sender().send(AppMsg::NewTab(self.active_pane));
            }
            AppMsg::CloseTabActive => {
                let _ = sender
                    .input_sender()
                    .send(AppMsg::CloseTab(self.active_pane));
            }
            AppMsg::ToggleOrientation => {
                self.vertical_split = !self.vertical_split;
                self.refresh_grid_column_estimates();
                self.persist_session();
            }
            AppMsg::ToggleDualPane => {
                self.dual_pane = !self.dual_pane;
                self.refresh_grid_column_estimates();
                self.focus_active_files();
                self.persist_session();
            }
            AppMsg::SetPaneFilter(pane, query) => self.set_filter(pane, query, &sender),
            AppMsg::SetCompactRows(compact) => {
                if self.compact_rows != compact {
                    self.compact_rows = compact;
                    self.persist_session();
                }
            }
            AppMsg::SetViewMode(mode) => self.on_set_view_mode(mode, &sender),
            AppMsg::SetSort(pane, key) => self.on_set_sort(pane, key, &sender),
            AppMsg::SortBy(pane, key, direction) => self.on_sort_by(pane, key, direction, &sender),
            AppMsg::ToggleSortDirection(pane) => self.on_toggle_sort_direction(pane, &sender),
            AppMsg::ToggleHiddenActive => self.on_toggle_hidden_active(&sender),
            AppMsg::TogglePreview => self.on_toggle_preview(&sender),
            AppMsg::ToggleInspectorFloat => {
                self.preview_floating = !self.preview_floating;
                self.refresh_grid_column_estimates();
                self.persist_session();
            }
            AppMsg::BrowsePreview(step) => self.browse_preview(step, &sender),
            AppMsg::PreviewAction(generation, action) => {
                self.preview_action(generation, action, &sender)
            }
            AppMsg::ToggleQuickLook => {
                self.quick_look_open = !self.quick_look_open;
                if self.quick_look_open {
                    let pane = self.pane(self.active_pane);
                    if pane.selection.is_marked()
                        && !pane.preview_item().is_some_and(|(_, _, selected)| selected)
                    {
                        self.browse_preview(preview::Step::First, &sender);
                    } else {
                        self.start_preview(&sender);
                    }
                } else {
                    self.focus_active_files();
                }
            }
            AppMsg::OpenSearch(content) => {
                self.search_open = true;
                self.search_content_preset = content;
            }
            AppMsg::SearchAction(request) => self.search_action(request, false, &sender),
            AppMsg::SearchDeleteConfirmed(request) => self.search_action(request, true, &sender),
            AppMsg::RefreshSearch => self.refresh_search(&sender),
            AppMsg::CloseSearch => self.on_close_search(),
            AppMsg::CancelSearch => self.on_cancel_search(),
            AppMsg::RunSearch(options) => {
                self.start_recursive_search(options, &sender);
                // Only completed explicit queries enter history. A refresh,
                // parse error or stopped search must not repopulate it.
                self.remember_search_generation = self
                    .workflow
                    .remember_recent
                    .then_some(self.search_generation);
            }
            AppMsg::SaveSearch(name, options) => {
                self.searches.saved.insert(name, options);
                self.persist_session();
            }
            AppMsg::RemoveSearch(name) => {
                self.searches.saved.remove(&name);
                self.persist_session();
            }
            AppMsg::ClearSearchHistory => {
                self.searches.recent.clear();
                self.remember_search_generation = None;
                self.persist_session();
            }
            AppMsg::SearchBatch { generation, hits } => {
                if self.search_loading && self.search_generation == generation {
                    self.search_results.hits.extend(hits);
                }
            }
            AppMsg::SearchReady { generation, result } => self.on_search_ready(generation, result),
            AppMsg::SetRenamePreset(name, preset) => {
                if let Some(preset) = preset {
                    self.rename_presets.insert(name, preset);
                } else {
                    self.rename_presets.remove(&name);
                }
                self.persist_session();
            }
            AppMsg::SetSyncProfile(name, profile) => {
                if let Some(profile) = profile {
                    self.sync_profiles.insert(name, profile);
                } else {
                    self.sync_profiles.remove(&name);
                }
                self.persist_session();
            }
            AppMsg::SyncReady(result, history) => self.on_sync_ready(result, history, &sender),
            AppMsg::ChecksumReady { path, result } => {
                self.tool_cancel = None;
                show_checksum_result(&path, result);
            }
            AppMsg::ChecksumsReady {
                left,
                right,
                result,
            } => self.on_checksums_ready(left, right, result),
            AppMsg::ApplyPermissions(change) => {
                self.start_permissions(change, Access::User, &sender);
            }
            AppMsg::PermissionsReady(result) => self.on_permissions_ready(result, &sender),
            AppMsg::OfferAdministrator { action, error } => {
                self.on_offer_administrator(*action, error, &sender);
            }
            AppMsg::OfferJobAdministrator(id) => self.offer_job_administrator(id, &sender),
            AppMsg::RunAsAdministrator(action) => self.on_run_as_administrator(action, &sender),
            AppMsg::AdministratorReady { action, result } => {
                self.on_administrator_ready(*action, result, &sender);
            }
            AppMsg::CreateArchive {
                name,
                format,
                password,
            } => {
                self.start_create_archive(name, format, password, &sender);
            }
            AppMsg::ArchivePasswordRequested(request) => self.on_archive_password_request(request),
            AppMsg::ArchiveProgress { id, progress } => self.on_archive_progress(id, progress),
            AppMsg::ArchiveReady {
                id,
                pane,
                result,
                left_out,
            } => self.on_archive_ready(id, pane, result, left_out, &sender),
            AppMsg::ArchiveBrowseReady { pane, id, result } => {
                self.on_archive_browse_ready(pane, id, result, &sender)
            }
            AppMsg::ArchiveReloadReady { source, id, result } => {
                self.on_archive_reload_ready(source, id, result, &sender)
            }
            AppMsg::ConvertImage(format) => self.start_image_conversion(format, &sender),
            AppMsg::ImageConverted(result) => self.on_image_converted(result, &sender),
            AppMsg::RunPdfTool {
                options,
                other_pane,
            } => self.start_pdf_tool(options, other_pane, &sender),
            AppMsg::PdfReady(result) => self.on_pdf_ready(result, &sender),
            AppMsg::ToggleTerminal => {
                self.terminal_visible = !self.terminal_visible;
                if self.terminal_visible && self.terminal_tabs.is_empty() {
                    self.start_terminal(&sender);
                } else {
                    self.follow_terminal_folder(&sender);
                }
            }
            AppMsg::NewTerminal => {
                self.terminal_visible = true;
                self.start_terminal(&sender);
            }
            AppMsg::SelectTerminal(id) => {
                self.on_select_terminal(id);
                self.follow_terminal_folder(&sender);
            }
            AppMsg::CloseTerminal(id) => self.request_close_terminals(Some(id), &sender),
            AppMsg::CloseAllTerminals => self.request_close_terminals(None, &sender),
            AppMsg::EndTerminals(terminal) => self.close_terminals(terminal, &sender),
            AppMsg::TerminalStarted { id, result } => self.on_terminal_started(id, result, &sender),
            AppMsg::TerminalEvent(id, event, shown) => {
                self.on_terminal_event(id, event, shown, &sender);
            }
            AppMsg::TerminalFollow(follow) => self.set_follow_shell(follow, &sender),
            AppMsg::TerminalInsertFolder => self.insert_terminal_folder(),
            AppMsg::TerminalDrop(id, paths) => self.insert_terminal_paths(id, &paths, false),
            AppMsg::TerminalPath(id, text) => self.resolve_terminal_path(id, &text, &sender),
            AppMsg::TerminalPathReady(id, pane, result) => {
                if self.active_terminal == Some(id)
                    && self.terminal_visible
                    && self.active_pane == pane
                {
                    match result {
                        Ok((path, EntryKind::Directory)) => {
                            self.navigate_exact(pane, path, &sender)
                        }
                        Ok((path, _)) => self.reveal_path(pane, path, &sender),
                        Err(error) => notifications::error(&error),
                    }
                }
            }
            AppMsg::TerminalInput(bytes) => self.on_terminal_input(bytes),
            AppMsg::ResizeTerminal { id, rows, cols } => self.on_resize_terminal(id, rows, cols),
            AppMsg::SetInspectorPage(page) => self.inspector_page = page,
            AppMsg::ClearOperationLog => {
                self.operation_log.clear();
                self.operation_log_revision = self.operation_log_revision.wrapping_add(1);
            }
            AppMsg::DismissOperation(id) => self.on_dismiss_operation(id),
            AppMsg::ClearFinishedOperations(ids) => {
                for id in ids {
                    self.on_dismiss_operation(id);
                }
            }
            AppMsg::RetryOperation(id) => self.retry_operation(id, Access::User, &sender),
            AppMsg::CreateDirectory(name) => self.create_directory(name, &sender),
            AppMsg::DirectoryCreated { pane, result } => match result {
                Ok(()) => self.start_listing(pane, &sender),
                Err(error) => self.pane_mut(pane).error = Some(error),
            },
            AppMsg::CreateFile(name) => self.create_file(name, &sender),
            AppMsg::FileCreated { pane, result } => match result {
                Ok(()) => self.start_listing(pane, &sender),
                Err(error) => self.pane_mut(pane).error = Some(error),
            },
            AppMsg::RenamePath(source, name) => self.rename_path(source, name, &sender),
            AppMsg::RenameFinished { pane, result } => {
                self.on_rename_finished(pane, result, &sender)
            }
            AppMsg::UpdateArchive { pane, request } => {
                self.start_archive_update(pane, request, &sender)
            }
            AppMsg::ArchiveUpdateReady {
                id,
                pane,
                source,
                result,
            } => self.on_archive_update_ready(id, pane, source, result, &sender),
            AppMsg::BatchRename(items) => self.start_batch_rename(items, Access::User, &sender),
            AppMsg::BatchRenameFinished(result) => self.on_batch_rename_finished(result, &sender),
            AppMsg::DeletePermanentConfirmed { pane, sources } => {
                self.start_operation_on_paths(
                    CommandId::DeletePermanent,
                    pane,
                    sources,
                    self.pane(pane.other()).current_directory().clone(),
                    &sender,
                );
            }
            AppMsg::SecureDeleteConfirmed { pane, plan } => {
                self.start_secure_delete(pane, plan, &sender)
            }
            AppMsg::SecureDeleteProgress { id, progress } => {
                self.on_secure_delete_progress(id, progress)
            }
            AppMsg::SecureDeleteReady { id, pane, result } => {
                self.on_secure_delete_ready(id, pane, result, &sender)
            }
            AppMsg::LinkFollowed { pane, path, result } => {
                self.on_link_followed(pane, path, result, &sender);
            }
            AppMsg::OpenFailed(pane, error) => self.pane_mut(pane).error = Some(error),
            AppMsg::LoadPreview { generation, path } => {
                self.begin_preview_load(generation, path, &sender);
            }
            AppMsg::PreviewReady {
                generation,
                path,
                result,
            } => self.on_preview_ready(generation, path, result, &sender),
            AppMsg::FolderMeasureReady { generation, result } => {
                self.on_folder_measure_ready(generation, result)
            }
            AppMsg::GitInfoReady { generation, info } => {
                if generation == self.inspector_git.generation {
                    self.inspector_git.loading = false;
                    self.inspector_git.info = info;
                }
            }
            AppMsg::RequestThumbnail {
                pane,
                generation,
                path,
            } => self.on_request_thumbnail(pane, generation, path),
            AppMsg::ThumbnailReady(response) => self.on_thumbnail_ready(response),
            AppMsg::AppendFilter(character) => {
                self.typeahead(character);
                self.start_preview(&sender);
            }
            AppMsg::ClearLayered => self.clear_layered(&sender),
            AppMsg::SelectionChanged(pane, selection, cursor_row) => {
                self.on_selection_changed(pane, selection, cursor_row, &sender)
            }
            AppMsg::ContextTarget(pane, target) => {
                self.focus_context_target(pane, target);
                self.start_preview(&sender);
            }
            AppMsg::PasteInto(pane, destination) => {
                self.paste_file_clipboard_into(pane, destination, &sender);
            }
            #[cfg(test)]
            AppMsg::MoveCursor(delta, extend) => self.on_move_cursor(delta, extend, &sender),
            AppMsg::MoveCursorVertical(delta, extend) => {
                self.move_cursor_vertical(self.active_pane, delta, extend);
                self.start_preview(&sender);
            }
            AppMsg::MoveCursorHorizontal(delta, extend) => {
                self.move_cursor_horizontal(self.active_pane, delta, extend, &sender);
                self.start_preview(&sender);
            }
            AppMsg::MoveCursorTo(target, extend) => {
                self.move_cursor_to(self.active_pane, target, extend);
                self.start_preview(&sender);
            }
            AppMsg::ToggleCursor => {
                self.toggle_cursor(self.active_pane);
                self.start_preview(&sender);
            }
            AppMsg::SelectAllActive => {
                self.select_all(self.active_pane);
                self.start_preview(&sender);
            }
            AppMsg::JumpSelection(pane, jump) => {
                if let Some((column, row)) = self.pane(pane).selection_target(jump) {
                    self.active_pane = pane;
                    if self.pane(pane).view_mode == PaneViewMode::Columns {
                        self.set_miller_cursor(pane, column, row, false);
                    } else {
                        self.set_cursor(pane, row, false);
                    }
                    self.start_preview(&sender);
                }
            }
            AppMsg::ClearPaneSelection(pane) => {
                self.active_pane = pane;
                self.clear_selection(pane);
                self.focus_active_files();
                self.start_preview(&sender);
            }
            AppMsg::ClearSelectionActive => {
                self.clear_selection(self.active_pane);
                self.start_preview(&sender);
            }
            AppMsg::InvertSelectionActive => {
                self.invert_selection(self.active_pane);
                self.start_preview(&sender);
            }
            AppMsg::OpenCursor => self.on_open_cursor(&sender),
            AppMsg::Navigate(pane, path) => self.navigate(pane, path, &sender),
            AppMsg::NavigateExact(pane, path) => self.navigate_exact(pane, path, &sender),
            AppMsg::CancelLocation(pane) => {
                self.active_pane = pane;
                self.focus_active_files();
            }
            AppMsg::Back(pane) => self.on_back(pane, &sender),
            AppMsg::Forward(pane) => self.on_forward(pane, &sender),
            AppMsg::Up(pane) => {
                // In column view, "up" first folds the deepest column back, the same way
                // Left does, so the browsing context is not thrown away in one step.
                if self.pane(pane).view_mode == PaneViewMode::Columns
                    && self.pane(pane).miller_columns.len() > 1
                {
                    let last = self.pane(pane).miller_columns.len() - 1;
                    self.pane_mut(pane).focus_miller_column(last);
                    self.move_miller_left(pane, &sender);
                    if pane == self.active_pane {
                        self.start_preview(&sender);
                    }
                } else if let Some(parent) =
                    self.archive_mounts.parent(&self.pane(pane).active().path)
                {
                    self.navigate_exact(pane, parent, &sender);
                }
            }
            AppMsg::Refresh(pane) => {
                let current = self.pane(pane).current_directory().clone();
                self.invalidate_inline_folder_sizes(Some(&current));
                if self.archive_mounts.contains(&current) {
                    let target = self.archive_mounts.display(&current);
                    self.start_archive_location(pane, target, true, &sender);
                } else {
                    self.start_listing(pane, &sender);
                }
            }
            AppMsg::OpenRow(pane, row) => self.open_row(pane, row, &sender),
            AppMsg::MillerOpen(pane, column, row) => {
                self.open_miller_row(pane, column, row, false, &sender);
            }
            AppMsg::MillerFocusColumn(pane, path) => {
                let state = self.pane_mut(pane);
                if state.view_mode == PaneViewMode::Columns
                    && state.miller_active_column.as_ref() != Some(&path)
                    && let Some(index) = state
                        .miller_columns
                        .iter()
                        .position(|column| column.path == path)
                {
                    state.focus_miller_column(index);
                    state.miller_revision = state.miller_revision.wrapping_add(1);
                }
            }
            AppMsg::MillerSelectionChanged {
                pane,
                column,
                path,
                selection,
                row,
            } => {
                if self
                    .pane_mut(pane)
                    .select_miller_rows(column, &path, selection, row)
                {
                    self.active_pane = pane;
                    self.start_preview(&sender);
                }
            }
            AppMsg::ClipboardFiles {
                pane,
                destination,
                result,
                owner,
            } => match result {
                Ok((sources, cut)) => {
                    self.start_clipboard_transfer(pane, sources, cut, destination, owner, &sender)
                }
                Err(error) => self.pane_mut(pane).error = Some(error),
            },
            AppMsg::NavigationScroll {
                pane,
                path,
                x,
                value,
            } => {
                let state = self.pane_mut(pane);
                if x && state.active().path == path {
                    state.miller_scroll_x = value;
                } else if !x && state.view_mode == PaneViewMode::Columns {
                    if let Some(column) = state
                        .miller_columns
                        .iter_mut()
                        .find(|column| column.path == path)
                    {
                        column.scroll_y = value;
                    }
                } else if !x && state.active().path == path {
                    state.scroll_y = value;
                }
                self.persist_session();
            }
            AppMsg::MillerResize(pane, path, width) => {
                if let Some(column) = self
                    .pane_mut(pane)
                    .miller_columns
                    .iter_mut()
                    .find(|column| column.path == path)
                {
                    column.width = text_size::clamp_miller_width(width);
                    self.pane_mut(pane).miller_revision =
                        self.pane(pane).miller_revision.wrapping_add(1);
                }
                self.persist_session();
            }
            AppMsg::RetryListing(pane, path) => {
                let state = self.pane(pane);
                let failed = if state.view_mode == PaneViewMode::Columns {
                    state
                        .miller_columns
                        .last()
                        .is_some_and(|column| column.error.is_some())
                } else {
                    state.listing_error.is_some()
                };
                if failed && state.current_directory() == &path && !state.loading {
                    self.active_pane = pane;
                    self.start_listing(pane, &sender);
                    self.focus_active_files();
                }
            }
            AppMsg::MillerActivateFile(pane, path, kind) => {
                if !kind.is_directory() {
                    self.open_path(pane, kind, path, &sender);
                }
            }
            AppMsg::MillerRefreshed {
                pane,
                generation,
                snapshots,
            } => self.on_miller_refreshed(pane, generation, snapshots, &sender),
            AppMsg::NewTab(pane) => self.on_new_tab(pane, &sender),
            AppMsg::CloseTab(pane) => {
                let tab = self.pane(pane).active_tab;
                self.close_tab(pane, tab, &sender);
            }
            AppMsg::CloseTabAt(pane, tab) => self.close_tab(pane, tab, &sender),
            AppMsg::SelectTab(pane, tab) => self.on_select_tab(pane, tab, &sender),
            AppMsg::SplitPosition(position) => {
                if position > 0 && position != self.split_position {
                    self.split_position = position;
                    self.refresh_grid_column_estimates();
                    self.persist_session();
                }
            }
            AppMsg::SidebarWidth(width) => {
                let width = width.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
                if width != self.sidebar_width {
                    self.sidebar_width = width;
                    self.refresh_grid_column_estimates();
                    self.persist_session();
                }
            }
            AppMsg::PreviewWidth(width) => self.on_preview_width(width),
            AppMsg::ResetPreviewWidth => {
                if self.preview_width != PREVIEW_DEFAULT_WIDTH {
                    self.preview_width = PREVIEW_DEFAULT_WIDTH;
                    self.refresh_grid_column_estimates();
                    self.persist_session();
                }
            }
            AppMsg::WindowSize(width, height) => self.on_window_size(width, height),
            AppMsg::SaveWorkspace(name) => self.on_save_workspace(name),
            AppMsg::SidebarLocation { path, action } => {
                self.sidebar_location(path, action, &sender)
            }
            AppMsg::RemoveRecent(path) => {
                self.recent.retain(|saved| saved != &path);
                self.folder_visits.remove(&path.to_storage_string());
                self.persist_session();
            }
            AppMsg::ClearRecent => {
                self.recent.clear();
                self.searches.recent.clear();
                self.remember_search_generation = None;
                self.folder_visits.clear();
                self.persist_session();
            }
            AppMsg::UpdateWorkspace(name) => self.on_update_workspace(&name),
            AppMsg::RenameWorkspace { index, name } => self.on_rename_workspace(index, name),
            AppMsg::RemoveWorkspace(name) => {
                self.workspaces.retain(|workspace| workspace.name != name);
                self.persist_session();
            }
            AppMsg::OpenWorkspace(index) => self.on_open_workspace(index, &sender),
            AppMsg::MoveBookmark { from, before } => self.on_move_bookmark(from, before),
            AppMsg::MoveBookmarkToEnd(from) => self.on_move_bookmark_to_end(from),
            AppMsg::RemoveBookmark(index) => {
                if index < self.bookmarks.len() {
                    let path = self.bookmarks.remove(index);
                    self.bookmark_labels.remove(&path.to_storage_string());
                    self.persist_session();
                }
            }
            AppMsg::RenameFavorite { group, path, name } => {
                self.on_rename_favorite(group, &path, &name)
            }
            AppMsg::SetSidebarGroupExpanded { key, expanded } => {
                let changed = if expanded {
                    self.collapsed_sidebar_groups.remove(&key)
                } else {
                    self.collapsed_sidebar_groups.insert(key)
                };
                if changed {
                    self.persist_session();
                }
            }
            AppMsg::CreateFavoriteGroup(name) => self.on_create_favorite_group(name),
            AppMsg::RemoveFavoriteGroup(index) => {
                if index < self.favorite_groups.len() {
                    let group = self.favorite_groups.remove(index);
                    self.collapsed_sidebar_groups
                        .remove(&sidebar::favorite_group_key(&group.name));
                    self.persist_session();
                }
            }
            AppMsg::AddCurrentToFavoriteGroup(index) => {
                self.on_add_current_to_favorite_group(index)
            }
            AppMsg::RemoveGroupedFavorite { group, item } => {
                self.on_remove_grouped_favorite(group, item)
            }
            AppMsg::ConnectRemote(uri) => self.on_connect_remote(uri, &sender),
            AppMsg::RemoveRemote(uri) => {
                self.remote_uris.retain(|saved| saved != &uri);
                self.remote_names.remove(&uri);
                self.remote_mounts.remove(&uri);
                self.persist_session();
            }
            AppMsg::SaveRemote {
                uri,
                replacing,
                name,
            } => {
                self.save_remote(&uri, Some(&replacing), Some(&name));
            }
            AppMsg::RemoteConnected { pane, id, result } => {
                self.on_remote_connected(pane, id, result, &sender)
            }
            AppMsg::CancelRemote {
                pane,
                id,
                timed_out,
            } => self.cancel_remote(pane, id, timed_out, &sender),
            AppMsg::ConnectRemoteInPane { pane, tab, uri } => {
                self.connect_remote_in_pane(pane, tab, uri, &sender)
            }
            AppMsg::EditRemote(uri) => {
                show_remote_dialog(
                    self.remote_uris.clone(),
                    self.remote_names.clone(),
                    Some(uri),
                    &sender,
                );
            }
            AppMsg::ConnectRemoteWithOptions {
                connection,
                replacing,
                name,
            } => {
                self.on_connect_remote_with_options(connection, replacing, name, &sender);
            }
            AppMsg::ForgetRemotePassword { pane, tab, uri } => {
                let input = sender.input_sender().clone();
                let worker = thread::Builder::new()
                    .name("dualpane-forget-password".to_owned())
                    .spawn(move || {
                        let result = forget_remote_password(&uri);
                        let _ = input.send(AppMsg::RemotePasswordForgotten {
                            pane,
                            tab,
                            uri,
                            result,
                        });
                    });
                match worker {
                    Ok(worker) => self.aux_workers.push(worker),
                    Err(error) => self.push_operation_log(
                        OperationLogTopic::Remote,
                        OperationLogStatus::Error,
                        tr!("Could not forget the saved password: {error}", error),
                    ),
                }
            }
            AppMsg::RemotePasswordForgotten {
                pane,
                tab,
                uri,
                result,
            } => match result {
                Ok(forgotten) => {
                    self.push_operation_log(
                        OperationLogTopic::Remote,
                        OperationLogStatus::Success,
                        if forgotten == 0 {
                            tr!("No password was saved for {uri}", uri)
                        } else {
                            tr!("Forgot the saved password for {uri}", uri)
                        },
                    );
                    self.connect_remote_in_pane(pane, tab, uri, &sender);
                }
                Err(error) => self.pane_mut(pane).error = Some(error),
            },
            AppMsg::SetSettings(settings) => self.on_set_settings(*settings, &sender),
            AppMsg::SettingsSaveFailed(error) => {
                notifications::error(&tr!("Could not save keyboard shortcuts: {error}", error));
            }
            AppMsg::ManageCustomTools => {
                dialogs::show_custom_tools_dialog(self.custom_tools.clone(), &sender);
            }
            AppMsg::SetCustomTools(tools) => {
                self.custom_tools = tools;
                self.custom_tools_revision = self.custom_tools_revision.wrapping_add(1);
                self.persist_session();
            }
            AppMsg::RunCustomTool(index) => self.run_custom_tool(index, &sender),
            AppMsg::CustomToolFinished(result) => match result {
                Ok(message) => self.push_operation_log(
                    OperationLogTopic::Activity,
                    OperationLogStatus::Success,
                    message,
                ),
                Err(error) => self.pane_mut(self.active_pane).error = Some(error),
            },
            AppMsg::DropFiles {
                sources,
                destination,
                action,
            } => self.start_drop_transfer(sources, destination, action, &sender),
            AppMsg::Listing {
                pane,
                generation,
                event,
            } => self.handle_listing(pane, generation, event, &sender),
            AppMsg::MetadataVisible(pane, source_index) => {
                self.request_metadata(pane, source_index, &sender);
            }
            AppMsg::MeasureSelection { pane, generation } => {
                self.measure_selection(pane, generation, &sender);
            }
            AppMsg::SelectionSizeReady {
                pane,
                generation,
                result,
            } => {
                self.pane_mut(pane)
                    .finish_selection_size(generation, result);
            }
            AppMsg::FilesystemChanged {
                path,
                watch_id,
                batch,
            } => {
                self.on_filesystem_changed(path, watch_id, batch, &sender);
            }
            AppMsg::FilesystemUpdated(result) => self.on_filesystem_updated(result, &sender),
            AppMsg::MetadataReady {
                pane,
                generation,
                requested,
                result,
            } => self.handle_metadata(pane, generation, requested, result, &sender),
            AppMsg::FilterReady {
                pane,
                generation,
                queue_delay,
                result,
            } => self.handle_filter(pane, generation, queue_delay, result),
            AppMsg::FilterWorkerReady(pane) => {
                self.pane_mut(pane).filter_ready = true;
                self.maybe_start_filter_benchmark(&sender);
            }
            AppMsg::StartFilterBenchmark => self.on_start_filter_benchmark(&sender),
            AppMsg::GlobReady {
                pane,
                generation,
                select,
                keys,
                elapsed,
            } => {
                self.on_glob_ready(pane, generation, select, keys, elapsed);
                if pane == self.active_pane && generation == self.pane(pane).glob_generation {
                    self.start_preview(&sender);
                }
            }
            AppMsg::FramePainted {
                pane,
                complete,
                elapsed,
            } => self.handle_frame_painted(pane, complete, elapsed, &sender),
            AppMsg::ScrollFinished(pane, metrics) => {
                self.on_scroll_finished(pane, metrics, &sender)
            }
            AppMsg::RssMeasured(rss_kib) => {
                self.report_benchmark(rss_kib);
                relm4::main_application().quit();
            }
            AppMsg::OperationEvent { kind, event } => self.on_operation_event(kind, event, &sender),
            AppMsg::ResolveConflict {
                job_id,
                conflict_id,
                choice,
                apply_to_all,
            } => self.on_resolve_conflict(job_id, conflict_id, choice, apply_to_all),
            AppMsg::CompareConflictChecksum {
                pane,
                job_id,
                conflict_id,
                source,
                destination,
            } => self.on_compare_conflict_checksum(
                pane,
                job_id,
                conflict_id,
                source,
                destination,
                &sender,
            ),
            AppMsg::CancelFirstOperation => {
                if let Some(id) = job_view::first_active_operation(&self.operations) {
                    let _ = sender.input_sender().send(AppMsg::CancelOperation(id));
                }
            }
            AppMsg::TogglePauseFirstOperation => self.on_toggle_pause_first_operation(),
            AppMsg::CancelOperation(id) => {
                if let Some(operation) = self.operations.get(&id)
                    && operation.can_control()
                {
                    operation.control.cancel();
                }
            }
            AppMsg::TogglePauseOperation(id) => self.on_toggle_pause_operation(id),
            AppMsg::RecheckOperationSpace(id) => {
                if let Some(operation) = self.operations.get(&id)
                    && operation.can_control()
                {
                    operation.control.recheck_space();
                }
            }
            AppMsg::OperationFinished(finished) => self.on_operation_finished(finished, &sender),
            AppMsg::HistoryFinished {
                entry,
                direction,
                result,
                denied,
            } => self.on_history_finished(entry, direction, result, denied, &sender),
            AppMsg::ExternalRequest(request) => self.on_external_request(request, &sender),
            AppMsg::OpenTrash => self.on_open_trash(&sender),
            AppMsg::RestoreFromTrash(pane) => self.on_restore_from_trash(pane, &sender),
            AppMsg::ConfirmEmptyTrash => dialogs::show_empty_trash_dialog(&sender),
            AppMsg::EmptyTrash => self.on_empty_trash(&sender),
            AppMsg::TrashActionFinished(result) => {
                match result {
                    Ok(message) => {
                        self.push_operation_log(
                            OperationLogTopic::Files,
                            OperationLogStatus::Success,
                            message.clone(),
                        );
                        notifications::show(notifications::Kind::Success, &message);
                    }
                    Err(error) => {
                        self.pane_mut(self.active_pane).error = Some(error);
                    }
                }
                self.start_listing(PaneId::Left, &sender);
                self.start_listing(PaneId::Right, &sender);
            }
            AppMsg::CreateFromTemplate {
                pane,
                template,
                name,
            } => self.on_create_from_template(pane, template, name, &sender),
            AppMsg::TemplateCreated { pane, result } => match result {
                Ok(path) => self.reveal_path(pane, path, &sender),
                Err(error) => self.pane_mut(pane).error = Some(error),
            },
            AppMsg::CreateLink {
                pane,
                target,
                destination,
                name,
                symbolic,
            } => self.on_create_link(pane, target, destination, name, symbolic, &sender),
            AppMsg::RetargetSymlink {
                pane,
                link,
                new_target,
            } => self.on_retarget_symlink(pane, link, new_target, Access::User, &sender),
            AppMsg::LinkActionFinished {
                pane,
                reveal,
                result,
            } => {
                match result {
                    Ok(message) => {
                        self.push_operation_log(
                            OperationLogTopic::Files,
                            OperationLogStatus::Success,
                            message.clone(),
                        );
                        notifications::show(notifications::Kind::Success, &message);
                        if let Some(path) = reveal {
                            self.reveal_path(pane, path, &sender);
                        }
                    }
                    Err(error) => self.pane_mut(pane).error = Some(error),
                }
                self.start_listing(PaneId::Left, &sender);
                self.start_listing(PaneId::Right, &sender);
            }
            AppMsg::UpdateListColumns(columns) => {
                let enable_inline =
                    columns.inline_folder_sizes && !self.list_columns.inline_folder_sizes;
                let disable_inline =
                    !columns.inline_folder_sizes && self.list_columns.inline_folder_sizes;
                self.list_columns = columns;
                self.persist_session();
                if disable_inline {
                    self.cancel_inline_folder_sizes();
                    self.folder_sizes.clear();
                    self.folder_sizes_revision = self.folder_sizes_revision.wrapping_add(1);
                } else if enable_inline {
                    self.schedule_inline_folder_sizes(PaneId::Left, &sender);
                    self.schedule_inline_folder_sizes(PaneId::Right, &sender);
                }
            }
            AppMsg::UpdateListColumnsLayout { order, widths } => {
                if self.list_columns.order != order || self.list_columns.widths != widths {
                    self.list_columns.order = order;
                    self.list_columns.widths = widths;
                    self.persist_session();
                }
            }
            AppMsg::ToggleExpandFolder(pane, path) => {
                self.on_toggle_expand_folder(pane, path, &sender);
            }
            AppMsg::FolderExpanded {
                pane,
                path,
                generation,
                result,
            } => {
                let state = self.pane_mut(pane);
                if state.generation == generation && state.view_mode == PaneViewMode::List {
                    let root_dir = state.active().path.clone();
                    let previous_cursor_key = (!state.selection.is_empty())
                        .then(|| state.display_row_info(state.cursor_row).map(|row| row.key))
                        .flatten();
                    match result {
                        Ok(nodes) => {
                            if state.tree_expansion.set_expanded_if_valid(
                                &root_dir,
                                path.clone(),
                                nodes,
                            ) {
                                if let Some(new_row) = previous_cursor_key
                                    .as_ref()
                                    .and_then(|key| state.find_display_row_by_key(key))
                                    .or_else(|| {
                                        state.find_display_row_by_path(&path).map(|(row, _)| row)
                                    })
                                {
                                    state.cursor_row = new_row;
                                }
                                state.tree_revision = state.tree_revision.wrapping_add(1);
                            }
                        }
                        Err(error) => state.error = Some(error),
                    }
                }
            }
            AppMsg::InlineFolderSizesDone(pane, id) => {
                self.on_inline_folder_sizes_done(pane, id, &sender);
            }
            AppMsg::InlineFolderSizeReady { path, bytes } => {
                if self.list_columns.inline_folder_sizes {
                    self.folder_sizes.insert(path, bytes);
                    self.folder_sizes_revision = self.folder_sizes_revision.wrapping_add(1);
                }
            }
            AppMsg::BrowseTag(color) => self.browse_tag(color, &sender),
            AppMsg::UnlockPdfPreview { path, password } => {
                self.unlock_pdf_preview(path, password, &sender);
            }
            AppMsg::ChecksumManifestFinished(result) => {
                match result {
                    Ok(summary) => {
                        self.push_operation_log(
                            OperationLogTopic::Files,
                            OperationLogStatus::Success,
                            summary.clone(),
                        );
                        notifications::show(notifications::Kind::Success, &summary);
                    }
                    Err(error) => {
                        self.pane_mut(self.active_pane).error = Some(error);
                    }
                }
                self.start_listing(PaneId::Left, &sender);
                self.start_listing(PaneId::Right, &sender);
            }
        }
        if self.shutdown.started.is_some() {
            return;
        }
        self.resume_miller(&sender);
        self.sync_directory_watches(&sender);
        self.flush_filesystem_changes(&sender);
        self.sync_pane_git(&sender);
        for pane in [PaneId::Left, PaneId::Right] {
            self.sync_selection_size(pane, &sender);
        }
        self.sync_preview_demand(&sender);
        self.sync_undo_marks();
        self.notify_jobs();
    }

    fn update_view(&self, widgets: &mut Self::Widgets, sender: ComponentSender<Self>) {
        widgets
            .shutdown_status
            .set_visible(self.shutdown.started.is_some());
        for pane in [PaneId::Left, PaneId::Right] {
            widgets.remote_connecting[pane.index()].render(
                self.remote_requests[pane.index()].as_ref(),
                &self.remote_names,
            );
        }
        for pane in [PaneId::Left, PaneId::Right] {
            let state = self.pane(pane);
            notifications::observe(
                format!("pane-{pane:?}"),
                state.error.as_deref(),
                notifications::Kind::Error,
            );
            for (index, column) in state.miller_columns.iter().enumerate() {
                notifications::observe(
                    format!("column-{pane:?}-{index}"),
                    // A stalled server can leave usable rows on screen. Only
                    // that case needs a toast alongside the existing listing.
                    column
                        .error
                        .as_deref()
                        .filter(|_| column.listing.as_ref().is_some_and(|l| !l.is_empty())),
                    notifications::Kind::Error,
                );
            }
        }
        for (id, operation) in &self.operations {
            notifications::observe(
                format!("operation-{id:?}"),
                // The offer to continue as administrator already shows it.
                operation
                    .error
                    .as_deref()
                    .filter(|_| !operation.recovery.denied),
                if operation.state == JobState::Cancelled {
                    notifications::Kind::Info
                } else {
                    notifications::Kind::Error
                },
            );
        }
        let responsive_vertical = self.file_area_width() < 840;
        let orientation = if self.vertical_split || responsive_vertical {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        widgets.file_drag_ui.history_busy.set(self.history_busy);
        widgets
            .topbar
            .render(self, orientation == gtk::Orientation::Vertical);
        if widgets.paned.orientation() != orientation {
            widgets.paned.set_orientation(orientation);
            layout::configure_pane_shrinking(&widgets.paned);
            // GTK would rescale the old position against the other axis and leave
            // the panes lopsided; split the new direction evenly instead.
            let paned = widgets.paned.clone();
            glib::idle_add_local_once(move || {
                let extent = if paned.orientation() == gtk::Orientation::Horizontal {
                    paned.width()
                } else {
                    paned.height()
                };
                if extent > 0 {
                    paned.set_position(extent / 2);
                }
            });
        }
        let active_index = self.active_pane.index();
        widgets.panes[0]
            .root
            .set_visible(self.dual_pane || active_index == 0);
        widgets.panes[1]
            .root
            .set_visible(self.dual_pane || active_index == 1);
        if widgets.rendered_dual_pane != self.dual_pane {
            widgets.rendered_dual_pane = self.dual_pane;
            if self.dual_pane {
                let paned = widgets.paned.clone();
                glib::idle_add_local_once(move || {
                    let extent = if paned.orientation() == gtk::Orientation::Horizontal {
                        paned.width()
                    } else {
                        paned.height()
                    };
                    if extent > 0 {
                        paned.set_position(extent / 2);
                    }
                });
            }
        }
        if widgets.rendered_sidebar_width != self.sidebar_width
            || widgets.rendered_sidebar_visible != self.sidebar_visible
        {
            widgets.rendered_sidebar_width = self.sidebar_width;
            widgets
                .sidebar_split
                .restore(&widgets.sidebar_paned, self.sidebar_width);
        }
        if widgets.rendered_sidebar_visible != self.sidebar_visible {
            widgets.rendered_sidebar_visible = self.sidebar_visible;
            widgets.sidebar_revealer.set_visible(self.sidebar_visible);
            widgets
                .sidebar_revealer
                .set_reveal_child(self.sidebar_visible);
            let paned = widgets.paned.clone();
            glib::timeout_add_local_once(Duration::from_millis(280), move || {
                let extent = if paned.orientation() == gtk::Orientation::Horizontal {
                    paned.width()
                } else {
                    paned.height()
                };
                if extent > 0 {
                    paned.set_position(extent / 2);
                }
            });
        }
        let mode_changed = widgets.rendered_preview_floating != Some(self.preview_floating);
        if mode_changed {
            widgets.rendered_preview_floating = Some(self.preview_floating);
            if widgets.workspace_paned.end_child().is_some() {
                widgets.workspace_paned.set_end_child(gtk::Widget::NONE);
            }
            if widgets.preview.root.parent().as_ref()
                == Some(widgets.floating_content_slot.upcast_ref::<gtk::Widget>())
            {
                widgets.floating_content_slot.remove(&widgets.preview.root);
            }
            if self.preview_floating {
                widgets.preview.panel.add_css_class("preview-floating");
                widgets
                    .preview
                    .root
                    .set_transition_type(gtk::RevealerTransitionType::SlideLeft);
                widgets.floating_content_slot.append(&widgets.preview.root);
                widgets
                    .floating_inspector_slot
                    .set_visible(self.preview_visible);
                widgets
                    .workspace_paned
                    .set_position(widgets.workspace_paned.width());
            } else {
                widgets.floating_inspector_slot.set_visible(false);
                widgets.preview.panel.remove_css_class("preview-floating");
                widgets.preview.panel.set_width_request(PREVIEW_MIN_WIDTH);
                widgets
                    .preview
                    .root
                    .set_transition_type(gtk::RevealerTransitionType::Crossfade);
                widgets
                    .workspace_paned
                    .set_end_child(Some(&widgets.preview.root));
            }
        }
        let visibility_changed =
            widgets.rendered_preview_visible != self.preview_visible || mode_changed;
        if visibility_changed {
            widgets.rendered_preview_visible = self.preview_visible;
            widgets.preview.root.set_visible(self.preview_visible);
            widgets.preview.root.set_reveal_child(self.preview_visible);
            if self.preview_floating {
                widgets
                    .floating_inspector_slot
                    .set_visible(self.preview_visible);
            } else {
                let panes = widgets.paned.clone();
                let list_adjustments = [
                    widgets.panes[0].list_hadjustment.clone(),
                    widgets.panes[1].list_hadjustment.clone(),
                ];
                glib::timeout_add_local_once(Duration::from_millis(220), move || {
                    if let Some(position) = layout::equal_split_position(&panes) {
                        panes.set_position(position);
                    }
                    for adjustment in list_adjustments {
                        adjustment.set_value(adjustment.lower());
                    }
                });
            }
        }
        if visibility_changed || widgets.rendered_preview_width != self.preview_width {
            widgets.rendered_preview_width = self.preview_width;
            widgets
                .inspector_split
                .restore(&widgets.workspace_paned, self.preview_width);
            if self.preview_floating {
                widgets.preview.panel.set_width_request(self.preview_width);
            }
        }
        widgets.render_sidebar_bookmarks(
            &self.bookmarks,
            &self.bookmark_labels,
            &self.favorite_groups,
            &self.collapsed_sidebar_groups,
            &sender,
        );
        widgets.render_sidebar_recent(&self.recent, &sender);
        widgets.render_sidebar_workspaces(&self.workspaces, &sender);
        widgets.render_sidebar_remotes(self, &sender);
        if widgets.sidebar_devices.render(
            &self.devices,
            &self.remote_uris,
            &sender,
            &widgets.file_drag_ui,
        ) {
            widgets.rendered_active_location = None;
        }
        let active = self.pane(self.active_pane).current_directory();
        widgets.render_sidebar_active(&self.archive_mounts.display(active));
        for group in widgets
            .sidebar_groups
            .iter()
            .chain(&widgets.sidebar_favorite_groups)
        {
            group.set_expanded(!self.collapsed_sidebar_groups.contains(&group.key));
            let empty = match group.key.as_str() {
                "devices" => widgets.sidebar_devices.devices.first_child().is_none(),
                "remotes" => {
                    widgets.sidebar_remotes.first_child().is_none()
                        && widgets.sidebar_devices.mounts.first_child().is_none()
                }
                _ => group.content.first_child().is_none(),
            };
            group.set_empty(empty);
        }
        if widgets.rendered_focus_sidebar_epoch != self.focus_sidebar_epoch {
            widgets.rendered_focus_sidebar_epoch = self.focus_sidebar_epoch;
            let target = widgets.sidebar_focus_target.clone();
            glib::idle_add_local_once(move || {
                target.grab_focus();
            });
        }
        widgets.render_palette(self, &sender);

        if widgets.rendered_focus_filter_epoch != self.focus_filter_epoch {
            widgets.rendered_focus_filter_epoch = self.focus_filter_epoch;
            widgets.topbar.focus_filter();
        }
        if widgets.rendered_focus_location_epoch != self.focus_location_epoch {
            widgets.rendered_focus_location_epoch = self.focus_location_epoch;
            widgets.panes[self.active_pane.index()].focus_location();
        }
        if widgets.rendered_present_window_epoch != self.present_window_epoch {
            widgets.rendered_present_window_epoch = self.present_window_epoch;
            widgets.palette_parent.present();
        }
        if widgets.rendered_tags_revision != self.tags_revision {
            widgets.rendered_tags_revision = self.tags_revision;
            widgets.tag_store.borrow_mut().clone_from(&self.tags);
        }
        if widgets.rendered_custom_tools_revision != self.custom_tools_revision {
            widgets.rendered_custom_tools_revision = self.custom_tools_revision;
            widgets
                .custom_tool_store
                .borrow_mut()
                .clone_from(&self.custom_tools);
        }
        if widgets.rendered_thumbnail_revision != self.thumbnail_revision {
            widgets.rendered_thumbnail_revision = self.thumbnail_revision;
            if let Some(event) = &self.thumbnail_event {
                widgets
                    .thumbnail_ui
                    .borrow_mut()
                    .complete(&event.path, event.thumbnail.as_ref());
            }
        }
        if widgets.rendered_cut_revision != self.cut_revision {
            widgets.rendered_cut_revision = self.cut_revision;
            for pane in &widgets.panes {
                pane.pane_drag.borrow_mut().set_cut(&self.cut_files);
            }
        }
        if widgets.rendered_today != self.today {
            widgets.rendered_today = self.today;
            for pane in &widgets.panes {
                pane.model.refresh_visible();
            }
        }
        for pane in [PaneId::Left, PaneId::Right] {
            let view = &widgets.panes[pane.index()];
            view.pane_drag.borrow_mut().actions = self.action_context(pane);
            if self.compact_rows {
                view.root.add_css_class("compact-files");
            } else {
                view.root.remove_css_class("compact-files");
            }
        }
        widgets.panes[0].render(
            &self.panes[0],
            self.active_pane == PaneId::Left,
            self.started,
            self.tags_revision,
            &self.list_columns,
            &self.folder_sizes,
            self.folder_sizes_revision,
            &self.archive_mounts,
            &sender,
        );
        widgets.panes[1].render(
            &self.panes[1],
            self.active_pane == PaneId::Right,
            self.started,
            self.tags_revision,
            &self.list_columns,
            &self.folder_sizes,
            self.folder_sizes_revision,
            &self.archive_mounts,
            &sender,
        );
        widgets.preview.render(self);
        widgets.jobs.render(&self.operations);
        if widgets.rendered_focus_inspector_epoch != self.focus_inspector_epoch {
            widgets.rendered_focus_inspector_epoch = self.focus_inspector_epoch;
            widgets.preview.focus_page(self.inspector_page);
        }
        widgets.quick_look.render(self);
        widgets.search.render(self, &sender);
        widgets.terminal.render(self, &sender);

        if self.scroll_epoch > widgets.rendered_scroll_epoch {
            widgets.rendered_scroll_epoch = self.scroll_epoch;
            match self.scroll_epoch {
                1 => widgets.panes[0].start_scroll_benchmark(&sender),
                2 => widgets.panes[1].start_scroll_benchmark(&sender),
                _ => {}
            }
        }
    }
}

/// A footer hint made of one or more key caps followed by a short description.
fn palette_hint(keys: &[&str], text: &str) -> gtk::Box {
    let hint = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    hint.add_css_class("command-palette-hint");
    for key in keys {
        let cap = gtk::Label::new(Some(key));
        cap.add_css_class("command-key");
        hint.append(&cap);
    }
    hint.append(&gtk::Label::new(Some(text)));
    hint
}

/// Opens GTK's text-input connection before any text field needs it.
///
/// GTK opens it when a field is first focused. GTK 4.14, which Ubuntu 24.04
/// has, crashes if that field is gone before the Wayland compositor answers,
/// as in a menu whose first item is chosen at once. Leaving focus here opens
/// the connection without registering a field.
fn connect_text_input(window: &adw::ApplicationWindow) {
    let input_method = gtk::IMMulticontext::new();
    input_method.set_client_widget(Some(window));
    input_method.focus_out();
    input_method.set_client_widget(None::<&gtk::Widget>);
}
