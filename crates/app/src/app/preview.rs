//! The inspector preview pane and the Quick Look window.

use super::*;

mod actions;
mod audio;
mod feedback;
#[cfg(test)]
mod interaction_tests;
pub use actions::{Action, Step};
mod markdown;
mod pdf;
#[cfg(test)]
mod svg_tests;
mod table;
pub(super) mod text;
#[cfg(test)]
mod video_tests;

pub(super) struct QuickLookWidgets {
    pub(super) dialog: adw::Dialog,
    standalone: bool,
    pub(super) parent: adw::ApplicationWindow,
    pub(super) stack: gtk::Stack,
    pub(super) icon: gtk::Image,
    pub(super) picture: gtk::Picture,
    pub(super) video: gtk::Video,
    audio_visualizer: audio::AudioVisualizer,
    pub(super) text_view: gtk::TextView,
    markdown_view: markdown::MarkdownView,
    table_view: table::TableView,
    pdf_view: pdf::PdfView,
    loading: LoadingPage,
    feedback: feedback::Feedback,
    generation: Rc<Cell<u64>>,
    navigation: gtk::Box,
    position: gtk::Label,
    previous: gtk::Button,
    next: gtk::Button,
    open_button: gtk::Button,
    rendered_navigation: Cell<Option<(PaneId, [u64; 5])>>,
    edit_button: gtk::Button,
    pub(super) title: gtk::Label,
    pub(super) detail: gtk::Label,
    pub(super) rendered_preview: Cell<(u64, bool)>,
    pub(super) rendered_open: Rc<Cell<bool>>,
}

impl QuickLookWidgets {
    pub(super) fn new(parent: &adw::ApplicationWindow, sender: &ComponentSender<AppModel>) -> Self {
        Self::build(parent, sender.input_sender(), false)
    }

    /// Show a captured result without changing the focus, selection or
    /// inspector of either pane. Only this sheet owns the preview worker.
    pub(super) fn preview_path(vfs: Arc<dyn Vfs>, path: VPath, input: &relm4::Sender<AppMsg>) {
        let Some(window) = relm4::main_application()
            .active_window()
            .and_downcast::<adw::ApplicationWindow>()
        else {
            return;
        };
        let ui = Rc::new(Self::build(&window, input, true));
        let token = CancelToken::new();
        let stop = token.clone();
        let weak = Rc::downgrade(&ui);
        let retry = {
            let path = path.clone();
            let vfs = Arc::clone(&vfs);
            let token = token.clone();
            move |_: &gtk::Button| {
                if let Some(ui) = weak.upgrade() {
                    ui.load_captured(Arc::clone(&vfs), path.clone(), token.clone());
                }
            }
        };
        ui.feedback.retry.connect_clicked(retry);
        let keep = RefCell::new(Some(Rc::clone(&ui)));
        ui.dialog.connect_closed(move |_| {
            stop.cancel();
            if let Some(ui) = keep.take() {
                clear_video(&ui.video);
                ui.audio_visualizer.deactivate();
                ui.pdf_view.clear();
                ui.loading.cancel();
            }
        });
        ui.load_captured(vfs, path, token);
        ui.dialog.present(Some(&window));
    }

    fn load_captured(self: &Rc<Self>, vfs: Arc<dyn Vfs>, path: VPath, token: CancelToken) {
        let mut state = PreviewState::new();
        state.path = Some(path.clone());
        state.loading = true;
        self.render_state(&state, false);
        let ui = Rc::clone(self);
        let check = token.clone();
        power_tools::background(
            token.clone(),
            move || {
                dualpane_thumbs::load_preview(vfs.as_ref(), path, &token).map_err(|e| e.to_string())
            },
            move |result| {
                if check.is_cancelled() {
                    return;
                }
                state.loading = false;
                match result {
                    Ok(content) => state.content = Some(content),
                    Err(message) => state.error = Some(message),
                }
                ui.render_state(&state, false);
            },
        );
    }

    fn build(
        parent: &adw::ApplicationWindow,
        sender: &relm4::Sender<AppMsg>,
        standalone: bool,
    ) -> Self {
        let dialog = adw::Dialog::builder()
            .title(tr("Quick Look"))
            .content_width(980)
            .content_height(720)
            .presentation_mode(adw::DialogPresentationMode::Floating)
            .build();
        dialog.add_css_class("utility-dialog");
        dialog.add_css_class("quick-look-dialog");

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("quick-look-root");
        let heading = gtk::Box::new(gtk::Orientation::Vertical, 1);
        heading.add_css_class("quick-look-heading");
        heading.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(Some(tr("Quick Look")));
        title.add_css_class("quick-look-title");
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        title.set_max_width_chars(56);
        let detail = gtk::Label::new(Some(tr("Space to close · ←/→ to browse")));
        detail.add_css_class("quick-look-detail");
        detail.set_ellipsize(gtk::pango::EllipsizeMode::End);
        heading.append(&title);
        heading.append(&detail);
        let header = chrome::dialog_header(&dialog);
        header.set_title_widget(Some(&heading));

        let generation = Rc::new(Cell::new(0));
        let previous = icon_button("commander-chevron-left-symbolic", tr("Previous item (←)"));
        let next = icon_button("commander-chevron-right-symbolic", tr("Next item (→)"));
        let position = gtk::Label::new(None);
        position.add_css_class("preview-position");
        position.set_tooltip_text(Some(tr("First or last item · Home / End")));
        let edit_button = icon_button("commander-file-pen-line-symbolic", tr("Quick Edit"));
        let open_button = icon_button("commander-app-window-symbolic", tr("Open (Enter)"));
        for button in [&previous, &next, &edit_button, &open_button] {
            button.add_css_class("flat");
            button.add_css_class("quick-look-action");
            button.set_focus_on_click(false);
        }
        let navigation = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        if !standalone {
            for (button, step) in [(&previous, Step::Previous), (&next, Step::Next)] {
                let input = sender.clone();
                button.connect_clicked(move |_| {
                    let _ = input.send(AppMsg::BrowsePreview(step));
                });
                navigation.append(button);
            }
            navigation.append(&position);
            header.pack_start(&navigation);
            header.pack_end(&open_button);
            header.pack_end(&edit_button);
            actions::connect(&edit_button, sender, &generation, Action::Edit);
            actions::connect(&open_button, sender, &generation, Action::Open);
        }

        let stack = gtk::Stack::new();
        stack.set_focusable(true);
        dialog.set_focus(Some(&stack));
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(140);
        let icon = gtk::Image::from_icon_name("commander-file-symbolic");
        icon.set_pixel_size(160);
        stack.add_named(&icon, Some("icon"));
        let picture = gtk::Picture::new();
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk::ContentFit::Contain);
        picture.set_margin_start(16);
        picture.set_margin_end(16);
        picture.set_margin_top(16);
        picture.set_margin_bottom(16);
        stack.add_named(&picture, Some("image"));
        let pdf_view = pdf::PdfView::new();
        stack.add_named(&pdf_view.root, Some("pdf"));
        let video = preview_video();
        let audio_visualizer = audio::AudioVisualizer::new(&video, false);
        stack.add_named(&audio_visualizer.overlay, Some("media"));
        let text_view = text::new_view("quick-look-text");
        // Inset the text, not the viewport, so its surface fills the preview.
        text_view.set_left_margin(16);
        text_view.set_right_margin(16);
        text_view.set_top_margin(12);
        text_view.set_bottom_margin(12);
        let text_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&text_view)
            .build();
        stack.add_named(&text_scroll, Some("text"));
        let markdown_view = markdown::MarkdownView::new();
        stack.add_named(&markdown_view.root, Some("markdown"));
        let table_view = table::TableView::new();
        stack.add_named(&table_view.root, Some("table"));
        let loading = LoadingPage::new();
        stack.add_named(&loading.root, Some("loading"));

        let feedback = feedback::Feedback::new(sender, (!standalone).then_some(&generation));
        stack.add_named(&feedback.root, Some("status"));
        root.append(&stack);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&root));
        dialog.set_child(Some(&notifications::wrap(&view)));

        let rendered_open = Rc::new(Cell::new(false));
        {
            // Escape and the close button are handled by the sheet itself; the
            // model only needs to hear about it when the sheet closed on its own.
            let input = sender.clone();
            let rendered_open = Rc::clone(&rendered_open);
            dialog.connect_closed(move |_| {
                if rendered_open.replace(false) {
                    let _ = input.send(AppMsg::ToggleQuickLook);
                }
            });
        }
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let input = sender.clone();
            let stack_for_keys = stack.clone();
            let video_for_keys = video.clone();
            let dialog_for_keys = dialog.downgrade();
            let generation = Rc::clone(&generation);
            keys.connect_key_pressed(move |_, key, _, modifiers| {
                if modifiers.intersects(
                    gdk::ModifierType::CONTROL_MASK
                        | gdk::ModifierType::ALT_MASK
                        | gdk::ModifierType::SHIFT_MASK
                        | gdk::ModifierType::SUPER_MASK,
                ) {
                    return glib::Propagation::Proceed;
                }
                // Never steal keys when typing in an inline entry (e.g. PDF page jump).
                let focus = dialog_for_keys
                    .upgrade()
                    .and_then(|d| d.root())
                    .and_then(|r| r.focus());
                if focus.as_ref().is_some_and(|w| {
                    w.is::<gtk::Editable>()
                        || w.is::<gtk::Range>()
                        || (w.is::<gtk::Button>()
                            && matches!(
                                key,
                                gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter
                            ))
                }) {
                    return glib::Propagation::Proceed;
                }
                let page = stack_for_keys.visible_child_name();
                let page_name = page.as_deref().unwrap_or("");
                let scrollable_vertical =
                    matches!(page_name, "text" | "markdown" | "pdf" | "table");
                if standalone && key != gdk::Key::space {
                    return glib::Propagation::Proceed;
                }
                if key == gdk::Key::space {
                    if page_name == "media"
                        && let Some(stream) = video_for_keys.media_stream()
                    {
                        if stream.is_playing() {
                            stream.pause();
                        } else {
                            stream.play();
                        }
                        return glib::Propagation::Stop;
                    }
                    if standalone {
                        if let Some(dialog) = dialog_for_keys.upgrade() {
                            dialog.close();
                        }
                    } else {
                        let _ = input.send(AppMsg::ToggleQuickLook);
                    }
                    return glib::Propagation::Stop;
                }
                if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                    let _ = input.send(AppMsg::PreviewAction(generation.get(), Action::Open));
                    return glib::Propagation::Stop;
                }
                if scrollable_vertical && matches!(key, gdk::Key::Up | gdk::Key::Down) {
                    return glib::Propagation::Proceed;
                }
                let step = match key {
                    gdk::Key::Left | gdk::Key::KP_Left | gdk::Key::Up => Step::Previous,
                    gdk::Key::Right | gdk::Key::KP_Right | gdk::Key::Down => Step::Next,
                    gdk::Key::Home | gdk::Key::KP_Home => Step::First,
                    gdk::Key::End | gdk::Key::KP_End => Step::Last,
                    _ => return glib::Propagation::Proceed,
                };
                let _ = input.send(AppMsg::BrowsePreview(step));
                glib::Propagation::Stop
            });
        }
        dialog.add_controller(keys);

        Self {
            dialog,
            standalone,
            parent: parent.clone(),
            stack,
            icon,
            picture,
            video,
            audio_visualizer,
            text_view,
            markdown_view,
            table_view,
            pdf_view,
            loading,
            feedback,
            generation,
            previous,
            next,
            navigation,
            position,
            open_button,
            rendered_navigation: Cell::new(None),
            edit_button,
            title,
            detail,
            rendered_preview: Cell::new((u64::MAX, false)),
            rendered_open,
        }
    }

    pub(super) fn render(&self, model: &AppModel) {
        if self.rendered_open.replace(model.quick_look_open) != model.quick_look_open {
            if model.quick_look_open {
                // Older AdwDialog versions forget the focus widget on close.
                // Keep Space and Enter on the preview when it is reopened.
                self.dialog.set_focus(Some(&self.stack));
                self.dialog.present(Some(&self.parent));
            } else {
                self.dialog.close();
            }
        }
        if !model.quick_look_open {
            self.pdf_view.clear();
            clear_video(&self.video);
            self.audio_visualizer.deactivate();
            self.loading.cancel();
            self.rendered_preview.set((u64::MAX, false));
            return;
        }
        let state = &model.preview_state;
        self.generation.set(state.generation);
        self.navigation
            .set_visible(model.quick_look_folder.is_none());
        self.render_state(state, model.preview_allows(Action::OpenWith));
        self.open_button
            .set_sensitive(model.preview_allows(Action::Open));
        self.edit_button
            .set_visible(model.preview_allows(Action::Edit));
        if model.quick_look_folder.is_some() {
            self.rendered_navigation.set(None);
            return;
        }
        let pane = model.pane(model.active_pane);
        let stamp = (
            model.active_pane,
            [
                state.generation,
                pane.selection_revision,
                pane.revision,
                pane.tree_revision,
                pane.miller_revision,
            ],
        );
        if self.rendered_navigation.replace(Some(stamp)) != Some(stamp) {
            self.update_position(pane, state.path.as_ref());
        }
    }

    fn update_position(&self, pane: &PaneState, path: Option<&VPath>) {
        let marked = pane.selection.is_marked();
        let (index, count) = if marked {
            let index = pane
                .selected_rows()
                .position(|(_, _, item)| Some(&item) == path);
            (index, pane.selection.len())
        } else if pane.view_mode == PaneViewMode::Columns {
            pane.active_miller_column().map_or((None, 0), |i| {
                let col = &pane.miller_columns[i];
                (
                    col.selected_row.map(|row| row as usize),
                    col.listing.as_ref().map_or(0, |l| l.len()),
                )
            })
        } else {
            (Some(pane.cursor_row as usize), pane.display_row_count())
        };
        let current = index.filter(|&i| i < count && path.is_some());
        self.position.set_visible(current.is_some());
        if let Some(index) = current {
            let number = index + 1;
            self.position.set_label(&if marked {
                tr!("{number} of {count} marked", number, count)
            } else {
                tr!("{number} of {count}", number, count)
            });
        }
        self.previous
            .set_sensitive(count > 1 && (marked || current.is_some_and(|i| i > 0)));
        self.next
            .set_sensitive(count > 1 && (marked || current.is_some_and(|i| i + 1 < count)));
    }

    fn render_state(&self, state: &PreviewState, can_open: bool) {
        let key = (state.generation, state.loading);
        if self.rendered_preview.get() == key {
            return;
        }
        self.rendered_preview.set(key);
        clear_video(&self.video);
        self.audio_visualizer.deactivate();
        self.loading.cancel();
        self.table_view.clear();
        self.pdf_view.clear();
        self.edit_button.set_visible(false);
        self.title.set_label(
            state
                .path
                .as_ref()
                .and_then(|path| path.file_name())
                .map(display_name)
                .as_deref()
                .unwrap_or(tr("Quick Look")),
        );
        if state.loading {
            self.detail.set_label(tr("Loading preview…"));
            self.loading.show(&self.stack);
            return;
        }
        if let Some(error) = &state.error {
            self.feedback.error(error, true);
            self.detail
                .set_label(tr("Preview unavailable · Space or Esc to close"));
            self.stack.set_visible_child_name("status");
            return;
        }
        let Some(preview) = &state.content else {
            self.feedback.empty();
            self.detail.set_label(tr("Space or Esc to close"));
            self.stack.set_visible_child_name("status");
            return;
        };
        let size_label = format_size(preview.metadata.size, preview.metadata.kind);
        let shortcuts = if self.standalone || !self.navigation.is_visible() {
            tr("Space to close")
        } else {
            tr("←/→ to browse · Space to close")
        };
        match &preview.payload {
            PreviewPayload::Table(document) => {
                self.table_view.render(document);
                self.detail.set_label(&tr!(
                    "{size_label} · Table · {shortcuts}",
                    size_label,
                    shortcuts
                ));
                self.stack.set_visible_child_name("table");
            }
            PreviewPayload::Markdown {
                document,
                truncated,
            } => {
                self.markdown_view
                    .render(document, &preview.path, *truncated);
                self.detail.set_label(&tr!(
                    "{size_label} · Markdown{truncated} · {shortcuts}",
                    size_label,
                    truncated = if *truncated { tr(" · truncated") } else { "" },
                    shortcuts
                ));
                self.stack.set_visible_child_name("markdown");
            }
            PreviewPayload::Directory => {
                crate::icons::set_file_icon(
                    &self.icon,
                    preview.metadata.kind,
                    preview.path.file_name().unwrap_or_default(),
                );
                let kind = if self.standalone {
                    tr("Folder")
                } else {
                    tr("Folder · Enter to open")
                };
                self.detail.set_label(&format!("{kind} · {shortcuts}"));
                self.stack.set_visible_child_name("icon");
            }
            PreviewPayload::Image {
                rgba,
                width,
                height,
            } => {
                let (Ok(width), Ok(height)) = (i32::try_from(*width), i32::try_from(*height))
                else {
                    self.feedback
                        .error(tr("Image dimensions are too large to preview."), false);
                    self.stack.set_visible_child_name("status");
                    return;
                };
                let bytes = glib::Bytes::from_owned(Arc::clone(rgba));
                let texture = gdk::MemoryTexture::new(
                    width,
                    height,
                    gdk::MemoryFormat::R8g8b8a8,
                    &bytes,
                    usize::try_from(width).unwrap_or(0).saturating_mul(4),
                );
                self.picture.set_paintable(Some(&texture));
                self.detail
                    .set_label(&format!("{size_label} · {width} × {height} · {shortcuts}"));
                self.stack.set_visible_child_name("image");
            }
            PreviewPayload::Pdf(document) => {
                self.pdf_view.render(document);
                self.detail.set_label(&tr_n!(
                    count = document.pages.len(),
                    "{size_label} · PDF · {count} page · Ctrl+L to go to a page",
                    "{size_label} · PDF · {count} pages · Ctrl+L to go to a page",
                    size_label
                ));
                self.stack.set_visible_child_name("pdf");
            }
            PreviewPayload::Text {
                content,
                language,
                truncated,
                highlights,
            } => {
                text::render(&self.text_view, content, highlights);
                self.detail.set_label(&format!(
                    "{size_label} · {language}{} · {shortcuts}",
                    if *truncated { tr(" · truncated") } else { "" }
                ));
                self.stack.set_visible_child_name("text");
            }
            PreviewPayload::Media { source, kind } => {
                set_video(&self.video, source);
                if *kind == "Audio" {
                    self.audio_visualizer.activate(&preview.path);
                } else {
                    self.audio_visualizer.deactivate();
                }
                self.detail.set_label(&tr!(
                    "{size_label} · {kind} · Space to play/pause · Esc to close",
                    size_label,
                    kind = tr(kind)
                ));
                self.stack.set_visible_child_name("media");
            }
            PreviewPayload::Unsupported => {
                self.detail
                    .set_label(&format!("{size_label} · {shortcuts}"));
                self.feedback.unsupported(preview, can_open);
                self.stack.set_visible_child_name("status");
            }
        }
    }
}

pub(super) struct PreviewWidgets {
    pub(super) root: gtk::Revealer,
    pub(super) panel: gtk::Box,
    pub(super) float_toggle: gtk::Button,
    pub(super) stack: gtk::Stack,
    pub(super) tab_title: gtk::Label,
    pub(super) tabs: [gtk::ToggleButton; 3],
    pub(super) content_stack: gtk::Stack,
    pub(super) icon: gtk::Image,
    pub(super) picture: gtk::Picture,
    pub(super) video: gtk::Video,
    audio_visualizer: audio::AudioVisualizer,
    pub(super) text_view: gtk::TextView,
    markdown_view: markdown::MarkdownView,
    table_view: table::TableView,
    pdf_view: pdf::PdfView,
    feedback: feedback::Feedback,
    actions: actions::Toolbar,
    marked: gtk::Box,
    marked_total: gtk::Label,
    marked_kinds: gtk::Label,
    permission_edit: gtk::Button,
    detail_caption: gtk::Label,
    loading: LoadingPage,
    pub(super) rendered_preview: Cell<(u64, bool)>,
    pub(super) identity: gtk::Box,
    pub(super) name: gtk::Label,
    pub(super) meta: gtk::Label,
    pub(super) details_section: gtk::Expander,
    pub(super) detail_type_value: gtk::Label,
    pub(super) detail_dimensions_value: gtk::Label,
    pub(super) path_value: gtk::Label,
    pub(super) size_value: gtk::Label,
    pub(super) modified_value: gtk::Label,
    pub(super) created_value: gtk::Label,
    pub(super) accessed_value: gtk::Label,
    pub(super) extension_value: gtk::Label,
    pub(super) hidden_value: gtk::Label,
    pub(super) read_only_value: gtk::Label,
    pub(super) general_section: gtk::Expander,
    pub(super) permissions_section: gtk::Expander,
    pub(super) permission_owner_value: gtk::Label,
    pub(super) permission_group_value: gtk::Label,
    pub(super) permission_others_value: gtk::Label,
    pub(super) permission_mode_value: gtk::Label,
    pub(super) permission_octal_value: gtk::Label,
    pub(super) permission_identity_value: gtk::Label,
    pub(super) git_section: gtk::Expander,
    pub(super) git_state_pill: gtk::Label,
    pub(super) git_branch_value: gtk::Label,
    pub(super) git_upstream_value: gtk::Label,
    pub(super) git_item_value: gtk::Label,
    pub(super) git_tree_value: gtk::Label,
    pub(super) git_commit_row: gtk::Box,
    pub(super) git_commit_subject: gtk::Label,
    pub(super) git_commit_hash: gtk::Label,
    pub(super) git_commit_meta: gtk::Label,
    pub(super) git_root_value: gtk::Label,
    pub(super) work_empty: gtk::Box,
    pub(super) work_scroll: gtk::ScrolledWindow,
    pub(super) work_list: job_view::JobListWidgets,
    pub(super) log_list: gtk::Box,
    pub(super) log_controls: gtk::Box,
    pub(super) log_empty: gtk::Box,
    pub(super) log_scroll: gtk::ScrolledWindow,
    pub(super) log_clear: gtk::Button,
    pub(super) rendered_log_revision: Cell<u64>,
}

impl PreviewWidgets {
    pub(super) fn new(sender: &ComponentSender<AppModel>) -> Self {
        let root = gtk::Revealer::new();
        root.set_transition_type(gtk::RevealerTransitionType::Crossfade);
        root.set_transition_duration(160);
        root.set_vexpand(true);

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.add_css_class("preview-panel");
        panel.set_width_request(PREVIEW_MIN_WIDTH);

        let tab_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        tab_bar.add_css_class("inspector-tabs");
        tab_bar.set_halign(gtk::Align::Fill);
        tab_bar.set_hexpand(true);
        let tab_title = gtk::Label::new(Some(tr("Inspector")));
        tab_title.set_xalign(0.0);
        tab_title.set_hexpand(true);
        tab_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        tab_title.add_css_class("inspector-tabs-title");
        tab_bar.append(&tab_title);
        let info_tab = view_toggle_button("commander-info-symbolic", tr("Info"));
        let work_tab = view_toggle_button("commander-refresh-cw-symbolic", tr("Current work"));
        let log_tab = view_toggle_button("commander-file-symbolic", tr("Activity log"));
        work_tab.set_group(Some(&info_tab));
        log_tab.set_group(Some(&info_tab));
        for (button, page) in [
            (&info_tab, InspectorPage::Info),
            (&work_tab, InspectorPage::Work),
            (&log_tab, InspectorPage::Log),
        ] {
            button.add_css_class("flat");
            button.add_css_class("inspector-tab");
            let input = sender.input_sender().clone();
            button.connect_clicked(move |_| {
                let _ = input.send(AppMsg::SetInspectorPage(page));
            });
            tab_bar.append(button);
        }
        let float_toggle = gtk::Button::from_icon_name("commander-panel-right-symbolic");
        float_toggle.add_css_class("flat");
        float_toggle.add_css_class("inspector-tab");
        float_toggle.set_tooltip_text(Some(tr("Dock inspector side-by-side")));
        {
            let input = sender.input_sender().clone();
            float_toggle.connect_clicked(move |_| {
                let _ = input.send(AppMsg::ToggleInspectorFloat);
            });
        }
        tab_bar.append(&float_toggle);
        let close_button = gtk::Button::from_icon_name("commander-x-symbolic");
        close_button.add_css_class("flat");
        close_button.add_css_class("inspector-tab");
        close_button.set_tooltip_text(Some(tr("Hide inspector (Ctrl+I)")));
        {
            let input = sender.input_sender().clone();
            close_button.connect_clicked(move |_| {
                let _ = input.send(AppMsg::TogglePreview);
            });
        }
        tab_bar.append(&close_button);
        panel.append(&tab_bar);

        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(120);
        // An inactive page must not force a wider inspector than its divider.
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);

        let info_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        info_box.add_css_class("inspector-content");
        let hero = gtk::Box::new(gtk::Orientation::Vertical, 0);
        hero.add_css_class("preview-hero");
        let content_stack = gtk::Stack::new();
        content_stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        content_stack.set_transition_duration(120);
        content_stack.set_height_request(220);
        let icon = gtk::Image::from_icon_name("commander-folder-symbolic");
        icon.set_pixel_size(82);
        content_stack.add_named(&icon, Some("icon"));
        let picture = gtk::Picture::new();
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk::ContentFit::Contain);
        content_stack.add_named(&picture, Some("image"));
        let pdf_view = pdf::PdfView::new();
        content_stack.set_hhomogeneous(false);
        content_stack.set_vhomogeneous(false);
        content_stack.add_named(&pdf_view.root, Some("pdf"));
        let video = preview_video();
        let audio_visualizer = audio::AudioVisualizer::new(&video, true);
        content_stack.add_named(&audio_visualizer.overlay, Some("media"));
        let text_view = text::new_view("preview-text");
        let text_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&text_view)
            .build();
        content_stack.add_named(&text_scroll, Some("text"));
        let markdown_view = markdown::MarkdownView::new();
        content_stack.add_named(&markdown_view.root, Some("markdown"));
        let table_view = table::TableView::new();
        content_stack.add_named(&table_view.root, Some("table"));
        let loading = LoadingPage::new();
        content_stack.add_named(&loading.root, Some("loading"));
        let actions = actions::Toolbar::new(sender.input_sender());
        let feedback = feedback::Feedback::new(sender.input_sender(), Some(&actions.generation));
        content_stack.add_named(&feedback.root, Some("status"));
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 8);
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        empty.add_css_class("inspector-selection-empty");
        let empty_icon = gtk::Image::from_icon_name("commander-file-symbolic");
        empty_icon.set_pixel_size(42);
        let empty_title = gtk::Label::new(Some(tr("Nothing selected")));
        empty_title.add_css_class("inspector-empty-title");
        let empty_copy = gtk::Label::new(Some(tr("Select a file or folder to inspect")));
        empty_copy.add_css_class("inspector-empty-copy");
        empty.append(&empty_icon);
        empty.append(&empty_title);
        empty.append(&empty_copy);
        content_stack.add_named(&empty, Some("empty"));
        hero.append(&content_stack);
        info_box.append(&hero);

        let identity = gtk::Box::new(gtk::Orientation::Vertical, 3);
        identity.add_css_class("file-identity");
        let name = gtk::Label::new(Some(tr("Home")));
        name.add_css_class("preview-name");
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let meta = gtk::Label::new(Some(tr("Folder")));
        meta.add_css_class("preview-meta");
        meta.set_wrap(true);
        meta.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        name.set_selectable(true);
        name.set_focusable(false);
        name.set_xalign(0.0);
        meta.set_xalign(0.0);
        identity.append(&name);
        identity.append(&meta);
        info_box.append(&identity);
        info_box.append(&actions.root);

        let marked = gtk::Box::new(gtk::Orientation::Vertical, 3);
        marked.add_css_class("inspector-marks");
        let marked_total = gtk::Label::new(None);
        let marked_kinds = gtk::Label::new(None);
        for label in [&marked_total, &marked_kinds] {
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            marked.append(label);
        }
        marked_total.add_css_class("inspector-total");
        marked_kinds.add_css_class("inspector-key");
        info_box.append(&marked);

        let (details_section, details) = inspector_section(tr("Content"), true);
        let (detail_type_row, detail_type_value) = inspector_row(tr("Kind"));
        let (detail_dimensions_row, detail_dimensions_value) = inspector_row(tr("Dimensions"));
        let detail_caption = detail_dimensions_row
            .first_child()
            .and_downcast::<gtk::Label>()
            .unwrap();
        details.append(&detail_type_row);
        details.append(&detail_dimensions_row);
        details_section.set_visible(false);

        let (general_section, general) = inspector_section(tr("General"), true);
        let (path_row, path_value) = inspector_row(tr("Location"));
        path_row.add_css_class("inspector-path-row");
        path_row.set_orientation(gtk::Orientation::Vertical);
        path_row.set_spacing(4);
        path_value.set_xalign(0.0);
        path_value.set_selectable(true);
        let (size_row, size_value) = inspector_row(tr("Size"));
        let (modified_row, modified_value) = inspector_row(tr("Modified"));
        let (created_row, created_value) = inspector_row(tr("Created"));
        let (accessed_row, accessed_value) = inspector_row(tr("Accessed"));
        let (extension_row, extension_value) = inspector_row(tr("Extension"));
        let (hidden_row, hidden_value) = inspector_row(tr("Hidden"));
        let (read_only_row, read_only_value) = inspector_row(tr("Read only"));
        for row in [
            &path_row,
            &size_row,
            &modified_row,
            &created_row,
            &accessed_row,
            &extension_row,
            &hidden_row,
            &read_only_row,
        ] {
            general.append(row);
        }
        info_box.append(&general_section);
        info_box.append(&details_section);

        let (permissions_section, permissions) = inspector_section(tr("Permissions"), false);
        let (permission_owner_row, permission_owner_value) = inspector_row(tr("Owner"));
        let (permission_group_row, permission_group_value) = inspector_row(tr("Group"));
        let (permission_others_row, permission_others_value) = inspector_row(tr("Others"));
        let (permission_mode_row, permission_mode_value) = inspector_row(tr("Mode"));
        let (permission_octal_row, permission_octal_value) = inspector_row(tr("Octal"));
        let (permission_identity_row, permission_identity_value) =
            inspector_row(tr("Owner / group"));
        for value in [
            &permission_owner_value,
            &permission_group_value,
            &permission_others_value,
            &permission_mode_value,
            &permission_octal_value,
        ] {
            value.add_css_class("inspector-code-value");
        }
        for row in [
            &permission_owner_row,
            &permission_group_row,
            &permission_others_row,
            &permission_mode_row,
            &permission_octal_row,
            &permission_identity_row,
        ] {
            permissions.append(row);
        }
        let permission_edit = gtk::Button::with_label(tr("Edit Permissions…"));
        permission_edit.add_css_class("permission-edit-button");
        permission_edit.set_halign(gtk::Align::Start);
        actions::connect(
            &permission_edit,
            sender.input_sender(),
            &actions.generation,
            Action::Permissions,
        );
        permissions.append(&permission_edit);
        info_box.append(&permissions_section);

        let (git_section, git) = inspector_section(tr("Git"), false);
        let git_header = git_section
            .label_widget()
            .and_downcast::<gtk::Box>()
            .unwrap();
        let git_state_pill = gtk::Label::new(None);
        git_state_pill.add_css_class("inspector-section-pill");
        git_state_pill.add_css_class("git-pill");
        git_state_pill.set_valign(gtk::Align::Center);
        git_header.append(&git_state_pill);
        let (git_branch_row, git_branch_value) = inspector_row(tr("Branch"));
        let (git_upstream_row, git_upstream_value) = inspector_row(tr("Upstream"));
        let (git_item_row, git_item_value) = inspector_row(tr("This item"));
        let (git_tree_row, git_tree_value) = inspector_row(tr("Working tree"));
        let git_commit_row = gtk::Box::new(gtk::Orientation::Vertical, 2);
        git_commit_row.add_css_class("inspector-row");
        git_commit_row.add_css_class("git-commit-row");
        let git_commit_key = gtk::Label::new(Some(tr("Last commit")));
        git_commit_key.add_css_class("inspector-key");
        git_commit_key.set_xalign(0.0);
        let git_commit_subject = gtk::Label::new(None);
        git_commit_subject.add_css_class("git-commit-subject");
        git_commit_subject.set_xalign(0.0);
        git_commit_subject.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let git_commit_line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let git_commit_hash = gtk::Label::new(None);
        git_commit_hash.add_css_class("git-commit-hash");
        git_commit_hash.set_valign(gtk::Align::Center);
        let git_commit_meta = gtk::Label::new(None);
        git_commit_meta.add_css_class("git-commit-meta");
        git_commit_meta.set_xalign(0.0);
        git_commit_meta.set_hexpand(true);
        git_commit_meta.set_ellipsize(gtk::pango::EllipsizeMode::End);
        git_commit_line.append(&git_commit_hash);
        git_commit_line.append(&git_commit_meta);
        git_commit_row.append(&git_commit_key);
        git_commit_row.append(&git_commit_subject);
        git_commit_row.append(&git_commit_line);
        let (git_root_row, git_root_value) = inspector_row(tr("Repository"));
        for row in [
            &git_branch_row,
            &git_upstream_row,
            &git_item_row,
            &git_tree_row,
            &git_commit_row,
            &git_root_row,
        ] {
            git.append(row);
        }
        git_section.set_visible(false);
        info_box.append(&git_section);

        let info_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&info_box)
            .build();
        stack.add_named(&info_scroll, Some("info"));

        let work_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        work_box.add_css_class("inspector-page");
        let work_empty = inspector_panel_empty(
            "commander-refresh-cw-symbolic",
            tr("No file operations are running."),
        );
        work_box.append(&work_empty);
        let work_list = job_view::JobListWidgets::new(sender.input_sender());
        let work_scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .min_content_height(220)
            .child(&work_list.root)
            .build();
        work_box.append(&work_scroll);
        stack.add_named(&work_box, Some("work"));

        let log_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        log_box.add_css_class("inspector-page");
        let log_header = inspector_page_actions();
        let log_clear = gtk::Button::with_label(tr("Clear"));
        log_clear.add_css_class("inspector-section-action");
        log_clear.set_valign(gtk::Align::Center);
        connect_button(&log_clear, sender, || AppMsg::ClearOperationLog);
        log_header.append(&log_clear);
        log_box.append(&log_header);
        let log_empty =
            inspector_panel_empty("commander-file-symbolic", tr("No operation log entries."));
        log_box.append(&log_empty);
        let log_list = gtk::Box::new(gtk::Orientation::Vertical, 8);
        log_list.add_css_class("inspector-log-list");
        let log_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&log_list)
            .build();
        log_box.append(&log_scroll);
        stack.add_named(&log_box, Some("log"));
        panel.append(&stack);
        root.set_child(Some(&panel));

        Self {
            root,
            panel,
            float_toggle,
            stack,
            tab_title,
            tabs: [info_tab, work_tab, log_tab],
            content_stack,
            icon,
            picture,
            video,
            audio_visualizer,
            text_view,
            markdown_view,
            table_view,
            pdf_view,
            feedback,
            actions,
            marked,
            marked_total,
            marked_kinds,
            permission_edit,
            detail_caption,
            loading,
            rendered_preview: Cell::new((u64::MAX, false)),
            identity,
            name,
            meta,
            details_section,
            detail_type_value,
            detail_dimensions_value,
            path_value,
            size_value,
            modified_value,
            created_value,
            accessed_value,
            extension_value,
            hidden_value,
            read_only_value,
            general_section,
            permissions_section,
            permission_owner_value,
            permission_group_value,
            permission_others_value,
            permission_mode_value,
            permission_octal_value,
            permission_identity_value,
            git_section,
            git_state_pill,
            git_branch_value,
            git_upstream_value,
            git_item_value,
            git_tree_value,
            git_commit_row,
            git_commit_subject,
            git_commit_hash,
            git_commit_meta,
            git_root_value,
            work_empty,
            work_scroll,
            work_list,
            log_list,
            log_controls: log_header,
            log_empty,
            log_scroll,
            log_clear,
            rendered_log_revision: Cell::new(u64::MAX),
        }
    }

    pub(super) fn focus_page(&self, page: InspectorPage) {
        self.tabs[match page {
            InspectorPage::Info => 0,
            InspectorPage::Work => 1,
            InspectorPage::Log => 2,
        }]
        .grab_focus();
    }

    pub(super) fn render(&self, model: &AppModel) {
        self.tab_title.set_label(model.inspector_page.title());
        self.float_toggle
            .set_tooltip_text(Some(if model.preview_floating {
                tr("Dock inspector side-by-side")
            } else {
                tr("Float inspector over file panes")
            }));
        self.float_toggle.set_icon_name(if model.preview_floating {
            "commander-panel-right-symbolic"
        } else {
            "commander-app-window-symbolic"
        });
        self.stack
            .set_visible_child_name(model.inspector_page.name());
        for (button, page) in
            self.tabs
                .iter()
                .zip([InspectorPage::Info, InspectorPage::Work, InspectorPage::Log])
        {
            button.set_active(model.inspector_page == page);
        }
        // Quick Look shows the same item over the inspector; only one of them plays.
        let autoplay = !model.quick_look_open;
        if self.video.is_autoplay() != autoplay {
            self.video.set_autoplay(autoplay);
            if let Some(stream) = self.video.media_stream() {
                if autoplay && self.video.is_mapped() {
                    stream.play();
                } else {
                    stream.pause();
                }
            }
        }
        self.actions.render(model);
        self.permission_edit
            .set_visible(model.preview_allows(Action::Permissions));
        self.render_content(&model.preview_state);
        self.render_operation_list(model);
        self.render_log(model);
        let pane = model.pane(model.active_pane);
        self.render_marks(pane);
        let state = &model.preview_state;
        if let Some(preview) = state.content.as_ref().filter(|_| !state.loading) {
            self.render_preview_metadata(preview, model);
        } else {
            self.identity.set_visible(state.path.is_some());
            self.set_sections_visible(false, false, false, false);
            if let Some(path) = &state.path {
                self.set_name(&model.archive_mounts.display(path));
                self.meta.set_label(if state.loading {
                    tr("Loading preview…")
                } else {
                    tr("Preview unavailable")
                });
            }
        }
    }

    fn set_name(&self, path: &VPath) {
        self.name.set_label(
            &path
                .file_name()
                .map_or_else(|| path.to_string(), display_name),
        );
        self.name.set_tooltip_text(Some(&path.to_string()));
    }

    fn render_marks(&self, pane: &PaneState) {
        let count = pane.selection.len();
        let show = pane.selection.is_marked() || count > 1;
        self.marked.set_visible(show);
        if !show {
            return;
        }
        self.marked_total.set_label(&selection_summary(
            pane.selection.is_marked(),
            count,
            &pane.selection_size_label(),
        ));
        let mut kinds = Vec::new();
        if let Some(total) = &pane.selection_size.result {
            let folders = total.folders.len();
            if total.files > 0 {
                kinds.push(tr_n!(count = total.files, "{count} file", "{count} files"));
            }
            if folders > 0 {
                kinds.push(tr_n!(count = folders, "{count} folder", "{count} folders"));
            }
            let other = count.saturating_sub(total.files + folders);
            if other > 0 {
                kinds.push(tr!("{other} other", other));
            }
            if total.skipped > 0 {
                kinds.push(tr!("{skipped} skipped", skipped = total.skipped));
            }
        }
        self.marked_kinds.set_visible(!kinds.is_empty());
        self.marked_kinds.set_label(&kinds.join(" · "));
    }

    pub(super) fn render_preview_metadata(&self, preview: &Preview, model: &AppModel) {
        let display_path = model.archive_mounts.display(&preview.path);
        self.identity.set_visible(true);
        self.set_sections_visible(true, true, true, true);
        self.set_name(&display_path);
        let mut type_label = preview_type_label(preview);
        if preview.metadata.kind == EntryKind::File {
            type_label.push_str(&format!(
                " · {}",
                format_size(preview.metadata.size, EntryKind::File)
            ));
        }
        if model.pane(model.active_pane).selection.is_marked() {
            type_label.push_str(if model.preview_state.in_selection {
                tr(" · Marked")
            } else {
                tr(" · Not marked")
            });
        }
        self.meta.set_label(&type_label);
        let parent = display_path
            .parent()
            .map_or_else(|| display_path.to_string(), |path| path.to_string());
        self.path_value.set_label(&parent);
        self.path_value
            .set_tooltip_text(Some(&display_path.to_string()));
        self.size_value.set_label(&item_size(model, preview));
        self.modified_value.set_label(
            &preview
                .metadata
                .modified
                .map_or_else(|| "—".to_owned(), |value| format_moment(value.seconds)),
        );
        self.created_value.set_label(
            &preview
                .metadata
                .created
                .map_or_else(|| "—".to_owned(), |value| format_moment(value.seconds)),
        );
        self.accessed_value.set_label(
            &preview
                .metadata
                .accessed
                .map_or_else(|| "—".to_owned(), |value| format_moment(value.seconds)),
        );
        self.extension_value.set_label(
            preview
                .path
                .as_path()
                .extension()
                .and_then(OsStr::to_str)
                .filter(|extension| !extension.is_empty())
                .unwrap_or("—"),
        );
        let hidden = preview
            .path
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
        let read_only = if model.is_archive_browse_path(&preview.path) {
            model
                .archive_mounts
                .read_only_reason(&preview.path)
                .is_some()
        } else {
            preview.metadata.mode.is_some_and(|mode| mode & 0o222 == 0)
        };
        self.hidden_value
            .set_label(if hidden { tr("Yes") } else { tr("No") });
        self.read_only_value
            .set_label(if read_only { tr("Yes") } else { tr("No") });
        if let Some(mode) = preview.metadata.mode {
            self.permissions_section.set_visible(true);
            self.permission_owner_value
                .set_label(&permission_triplet(mode, 6));
            self.permission_group_value
                .set_label(&permission_triplet(mode, 3));
            self.permission_others_value
                .set_label(&permission_triplet(mode, 0));
            self.permission_mode_value.set_label(&format_mode(mode));
            self.permission_octal_value
                .set_label(&format!("{:04o}", mode & 0o7777));
        } else {
            self.permissions_section.set_visible(false);
        }
        self.permission_identity_value.set_label(&match (
            preview.metadata.owner,
            preview.metadata.group,
        ) {
            (Some(owner), Some(group)) => format!("{owner} / {group}"),
            (Some(owner), None) => owner.to_string(),
            (None, Some(group)) => group.to_string(),
            (None, None) => "—".to_owned(),
        });
        self.render_preview_details(preview);
        if let Some(info) = model.inspector_git.info.as_ref() {
            self.git_section.set_visible(true);
            self.render_git(info);
        } else {
            self.git_section.set_visible(false);
        }
    }

    pub(super) fn render_preview_details(&self, preview: &Preview) {
        let details = match &preview.payload {
            PreviewPayload::Table(document) => Some((
                tr!("{format} spreadsheet", format = document.format),
                if document.sheets.len() == 1 {
                    let sheet = &document.sheets[0];
                    tr!(
                        "{count} rows × {columns} columns",
                        count = sheet.rows.len(),
                        columns = sheet.columns
                    )
                } else {
                    tr_n!(
                        count = document.sheets.len(),
                        "{count} worksheet",
                        "{count} worksheets"
                    )
                },
            )),
            PreviewPayload::Markdown { truncated, .. } => Some((
                tr("Markdown document").to_owned(),
                if *truncated {
                    tr("Preview truncated")
                } else {
                    tr("Formatted preview")
                }
                .to_owned(),
            )),
            PreviewPayload::Image { width, height, .. } => {
                Some((tr("Image").to_owned(), format!("{width} × {height}")))
            }
            PreviewPayload::Pdf(document) => Some((
                tr("PDF document").to_owned(),
                tr_n!(
                    count = document.pages.len(),
                    "{count} page",
                    "{count} pages"
                ),
            )),
            PreviewPayload::Text { truncated, .. } => Some((
                preview_type_label(preview),
                if *truncated {
                    tr("Preview truncated").to_owned()
                } else {
                    tr("Complete preview").to_owned()
                },
            )),
            PreviewPayload::Media { kind, .. } => {
                Some((tr(kind).to_owned(), tr("Native media controls").to_owned()))
            }
            _ => None,
        };
        self.detail_caption.set_label(match &preview.payload {
            PreviewPayload::Image { .. } => tr("Dimensions"),
            PreviewPayload::Pdf(_) => tr("Length"),
            PreviewPayload::Table(_) => tr("Contents"),
            _ => tr("Preview"),
        });
        self.details_section.set_visible(details.is_some());
        if let Some((kind, detail)) = details {
            self.detail_type_value.set_label(&kind);
            self.detail_dimensions_value.set_label(&detail);
        }
    }

    fn render_git(&self, info: &GitInfo) {
        let (pill_text, pill_class) = match info.item_state {
            GitItemState::Clean => (tr("Clean"), "git-pill-clean"),
            GitItemState::Modified => (tr("Modified"), "git-pill-modified"),
            GitItemState::Staged => (tr("Staged"), "git-pill-staged"),
            GitItemState::Untracked => (tr("Untracked"), "git-pill-untracked"),
            GitItemState::Ignored => (tr("Ignored"), "git-pill-ignored"),
            GitItemState::Conflict => (tr("Conflict"), "git-pill-conflict"),
        };
        self.git_state_pill.set_label(pill_text);
        for class in [
            "git-pill-clean",
            "git-pill-modified",
            "git-pill-staged",
            "git-pill-untracked",
            "git-pill-ignored",
            "git-pill-conflict",
        ] {
            self.git_state_pill.remove_css_class(class);
        }
        self.git_state_pill.add_css_class(pill_class);
        self.git_branch_value.set_label(&info.branch);
        self.git_branch_value.set_tooltip_text(Some(&info.branch));
        let upstream = match (&info.upstream, info.ahead, info.behind) {
            (None, _, _) => tr("Not set").to_owned(),
            (Some(_), 0, 0) => tr("Up to date").to_owned(),
            (Some(_), ahead, behind) => {
                let mut parts = Vec::new();
                if ahead > 0 {
                    parts.push(tr!("{ahead} ahead", ahead));
                }
                if behind > 0 {
                    parts.push(tr!("{behind} behind", behind));
                }
                parts.join(", ")
            }
        };
        self.git_upstream_value.set_label(&upstream);
        self.git_upstream_value
            .set_tooltip_text(info.upstream.as_deref());
        self.git_item_value.set_label(&info.item_summary);
        self.git_tree_value.set_label(&info.tree_summary);
        if let Some(commit) = &info.last_commit {
            self.git_commit_row.set_visible(true);
            self.git_commit_subject.set_label(&commit.subject);
            self.git_commit_subject
                .set_tooltip_text(Some(&commit.subject));
            self.git_commit_hash.set_label(&commit.hash);
            self.git_commit_meta
                .set_label(&format!("{} · {}", commit.relative_time, commit.author));
        } else {
            self.git_commit_row.set_visible(false);
        }
        let root_name = std::path::Path::new(&info.root)
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or(info.root.as_str());
        self.git_root_value.set_label(root_name);
        self.git_root_value.set_tooltip_text(Some(&info.root));
    }

    pub(super) fn set_sections_visible(
        &self,
        general: bool,
        permissions: bool,
        details: bool,
        git: bool,
    ) {
        self.general_section.set_visible(general);
        self.permissions_section.set_visible(permissions);
        self.details_section.set_visible(details);
        self.git_section.set_visible(git);
    }

    fn render_content(&self, state: &PreviewState) {
        let key = (state.generation, state.loading);
        if self.rendered_preview.get() == key {
            return;
        }
        self.rendered_preview.set(key);
        clear_video(&self.video);
        self.audio_visualizer.deactivate();
        self.loading.cancel();
        self.content_stack.set_height_request(220);
        self.table_view.clear();
        self.pdf_view.clear();
        if state.loading {
            self.loading.show(&self.content_stack);
            return;
        }
        if let Some(error) = &state.error {
            self.feedback.error(error, true);
            self.content_stack.set_visible_child_name("status");
            return;
        }
        let Some(preview) = &state.content else {
            self.content_stack.set_visible_child_name("empty");
            return;
        };
        match &preview.payload {
            PreviewPayload::Table(document) => {
                self.table_view.render(document);
                self.content_stack.set_visible_child_name("table");
            }
            PreviewPayload::Markdown {
                document,
                truncated,
            } => {
                self.markdown_view
                    .render(document, &preview.path, *truncated);
                self.content_stack.set_visible_child_name("markdown");
            }
            PreviewPayload::Directory => {
                crate::icons::set_file_icon(
                    &self.icon,
                    preview.metadata.kind,
                    preview.path.file_name().unwrap_or_default(),
                );
                self.content_stack.set_visible_child_name("icon");
            }
            PreviewPayload::Image {
                rgba,
                width,
                height,
            } => {
                let Ok(width_i32) = i32::try_from(*width) else {
                    self.feedback
                        .error(tr("Image is too wide to preview"), false);
                    self.content_stack.set_visible_child_name("status");
                    return;
                };
                let Ok(height_i32) = i32::try_from(*height) else {
                    self.feedback
                        .error(tr("Image is too tall to preview"), false);
                    self.content_stack.set_visible_child_name("status");
                    return;
                };
                let bytes = glib::Bytes::from_owned(Arc::clone(rgba));
                let texture = gdk::MemoryTexture::new(
                    width_i32,
                    height_i32,
                    gdk::MemoryFormat::R8g8b8a8,
                    &bytes,
                    usize::try_from(*width).unwrap_or(0).saturating_mul(4),
                );
                self.picture.set_paintable(Some(&texture));
                self.content_stack.set_visible_child_name("image");
            }
            PreviewPayload::Pdf(document) => {
                self.pdf_view.render(document);
                self.content_stack.set_height_request(420);
                self.content_stack.set_visible_child_name("pdf");
            }
            PreviewPayload::Text {
                content,
                language,
                truncated,
                highlights,
            } => {
                text::render(&self.text_view, content, highlights);
                self.text_view.set_tooltip_text(Some(&format!(
                    "{language}{}",
                    if *truncated {
                        tr(" · preview truncated")
                    } else {
                        ""
                    }
                )));
                self.content_stack.set_visible_child_name("text");
            }
            PreviewPayload::Media { source, kind } => {
                set_video(&self.video, source);
                if *kind == "Audio" {
                    self.audio_visualizer.activate(&preview.path);
                } else {
                    self.audio_visualizer.deactivate();
                }
                self.video.set_tooltip_text(Some(tr(kind)));
                self.content_stack.set_visible_child_name("media");
            }
            PreviewPayload::Unsupported => {
                // Open With is already in the item's action bar.
                self.feedback.unsupported(preview, false);
                self.content_stack.set_visible_child_name("status");
            }
        }
    }

    pub(super) fn render_log(&self, model: &AppModel) {
        if self.rendered_log_revision.get() == model.operation_log_revision {
            return;
        }
        self.rendered_log_revision.set(model.operation_log_revision);
        while let Some(child) = self.log_list.first_child() {
            self.log_list.remove(&child);
        }
        let empty = model.operation_log.is_empty();
        self.log_empty.set_visible(empty);
        self.log_controls.set_visible(!empty);
        self.log_list.set_visible(!empty);
        self.log_scroll.set_visible(!empty);
        self.log_clear.set_visible(!empty);
        for entry in model.operation_log.iter().rev() {
            let card = gtk::Box::new(gtk::Orientation::Horizontal, 9);
            card.add_css_class("inspector-log-entry");
            card.add_css_class(match entry.status {
                OperationLogStatus::Info => "log-info",
                OperationLogStatus::Success => "log-success",
                OperationLogStatus::Warning => "log-warning",
                OperationLogStatus::Error => "log-error",
            });
            let dot = gtk::Label::new(Some("●"));
            dot.add_css_class("inspector-log-dot");
            let body = gtk::Box::new(gtk::Orientation::Vertical, 3);
            body.set_hexpand(true);
            let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let title = gtk::Label::new(Some(entry.topic.label()));
            title.set_xalign(0.0);
            title.set_hexpand(true);
            title.add_css_class("inspector-log-title");
            let time = gtk::Label::new(Some(&relative_log_time(entry.created_at)));
            time.add_css_class("inspector-log-time");
            header.append(&title);
            header.append(&time);
            let detail = gtk::Label::new(Some(&entry.detail));
            detail.set_xalign(0.0);
            detail.set_wrap(true);
            detail.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            detail.set_selectable(true);
            detail.add_css_class("inspector-log-detail");
            detail.set_tooltip_text(Some(&tr!(
                "Event {id} · {detail}",
                id = entry.id,
                detail = entry.detail
            )));
            body.append(&header);
            body.append(&detail);
            card.append(&dot);
            card.append(&body);
            self.log_list.append(&card);
        }
    }

    fn render_operation_list(&self, model: &AppModel) {
        self.work_empty.set_visible(model.operations.is_empty());
        self.work_scroll.set_visible(!model.operations.is_empty());
        self.work_list.render(&model.operations);
    }
}

pub(super) fn inspector_row(name: &str) -> (gtk::Box, gtk::Label) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.add_css_class("inspector-row");
    let key = gtk::Label::new(Some(name));
    key.add_css_class("inspector-key");
    key.set_xalign(0.0);
    let value = gtk::Label::new(None);
    value.add_css_class("inspector-value");
    value.set_xalign(1.0);
    value.set_hexpand(true);
    value.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    row.append(&key);
    row.append(&value);
    (row, value)
}

fn inspector_section(title: &str, expanded: bool) -> (gtk::Expander, gtk::Box) {
    let section = gtk::Expander::new(None);
    section.add_css_class("inspector-section");
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.add_css_class("inspector-section-header");
    let title = gtk::Label::new(Some(title));
    title.add_css_class("section-title");
    title.set_hexpand(true);
    title.set_xalign(0.0);
    header.append(&title);
    section.set_label_widget(Some(&header));
    section.set_expanded(expanded);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("inspector-fields");
    section.set_child(Some(&body));
    (section, body)
}

fn item_size(model: &AppModel, preview: &Preview) -> String {
    if !preview.metadata.kind.is_directory() {
        return format_size(preview.metadata.size, preview.metadata.kind);
    }
    if !model.workflow.inspector_folder_sizes {
        return "—".to_owned();
    }
    let measure = if model.preview_state.in_selection {
        &model.pane(model.active_pane).selection_size
    } else {
        &model.folder_measure
    };
    if measure.loading {
        return tr("Calculating…").to_owned();
    }
    let Some(total) = measure
        .result
        .as_ref()
        .and_then(|r| r.folders.get(&preview.path))
    else {
        return tr("Size unavailable").to_owned();
    };
    if total.skipped > 0 && total.items == 0 {
        return tr("Size unavailable").to_owned();
    }
    let mut label = format!(
        "{} · {}",
        format_size(total.bytes, EntryKind::File),
        tr_n!(count = total.items, "{count} item", "{count} items")
    );
    if total.skipped > 0 {
        label.push_str(&tr!(" · {skipped} skipped", skipped = total.skipped));
    }
    label
}

pub(super) fn inspector_page_actions() -> gtk::Box {
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.add_css_class("inspector-page-actions");
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    header.append(&spacer);
    header
}

pub(super) fn inspector_panel_empty(icon_name: &str, message: &str) -> gtk::Box {
    let empty = gtk::Box::new(gtk::Orientation::Vertical, 10);
    empty.add_css_class("inspector-panel-empty");
    empty.set_halign(gtk::Align::Fill);
    empty.set_valign(gtk::Align::Fill);
    empty.set_vexpand(true);
    let top_spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    top_spacer.set_vexpand(true);
    let bottom_spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    bottom_spacer.set_vexpand(true);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(28);
    let label = gtk::Label::new(Some(message));
    label.set_wrap(true);
    label.set_justify(gtk::Justification::Center);
    empty.append(&top_spacer);
    empty.append(&icon);
    empty.append(&label);
    empty.append(&bottom_spacer);
    empty
}

pub(super) fn measure_folder_paths(
    vfs: &dyn Vfs,
    mut pending: BTreeSet<VPath>,
    cancel: &CancelToken,
) -> Result<FolderMeasureResult, String> {
    enum Visit {
        Entry(VPath),
        Finish(VPath, FolderSubtotal),
    }
    let mut result = FolderMeasureResult::default();
    let mut visited = HashSet::new();
    let mut stack = Vec::new();
    // Parents sort before their descendants. A mark encountered inside a
    // selected folder gets its own subtotal without adding its bytes twice.
    while let Some(root) = pending.pop_first() {
        stack.push(Visit::Entry(root.clone()));
        while let Some(visit) = stack.pop() {
            cancel
                .check()
                .map_err(|_| tr("Folder size calculation cancelled").to_owned())?;
            let path = match visit {
                Visit::Entry(path) => path,
                Visit::Finish(folder, start) => {
                    result.folders.insert(
                        folder,
                        FolderSubtotal {
                            bytes: result.bytes - start.bytes,
                            items: result.items - start.items,
                            skipped: result.skipped - start.skipped,
                        },
                    );
                    continue;
                }
            };
            let selected = path == root || pending.remove(&path);
            let Ok(metadata) = vfs.stat(&path, false) else {
                result.skipped = result.skipped.saturating_add(1);
                continue;
            };
            if selected && metadata.kind == EntryKind::File {
                result.files += 1;
            }
            if metadata.kind != EntryKind::Directory {
                result.bytes = result.bytes.saturating_add(metadata.size);
                result.items = result.items.saturating_add(1);
                continue;
            }
            if selected {
                stack.push(Visit::Finish(
                    path.clone(),
                    FolderSubtotal {
                        bytes: result.bytes,
                        items: result.items,
                        skipped: result.skipped,
                    },
                ));
            }
            // Avoid directory cycles while summing logical file sizes: two hard links
            // are two selected entries, and each contributes its displayed size.
            if let Some(identity) = metadata.identity
                && !visited.insert(identity)
            {
                continue;
            }
            let Ok(entries) = vfs.read_dir(&path, cancel) else {
                result.skipped = result.skipped.saturating_add(1);
                continue;
            };
            for entry in entries {
                cancel
                    .check()
                    .map_err(|_| tr("Folder size calculation cancelled").to_owned())?;
                match entry {
                    Ok(entry) => {
                        let child = path.join_name(entry.name());
                        if entry.kind() == EntryKind::Directory {
                            result.items = result.items.saturating_add(1);
                        }
                        // stat(false) measures links themselves without following them.
                        stack.push(Visit::Entry(child));
                    }
                    Err(_) => result.skipped = result.skipped.saturating_add(1),
                }
            }
        }
    }
    Ok(result)
}

pub(super) fn git_info_for_path(path: &VPath, cancel: &CancelToken) -> Option<GitInfo> {
    let native = path.as_path();
    let directory = if native.is_dir() {
        native
    } else {
        native.parent()?
    };
    let repository = pane_git::ReadOnlyGit::open(directory, cancel, Duration::from_secs(10))?;
    // A link to a folder shows the repository it leads to, which the path of the
    // link itself may not belong to.
    let item = if native.is_symlink() && native.is_dir() {
        OsStr::new(".")
    } else {
        native.as_os_str()
    };
    let git = |args: &[&str]| repository.text(args);
    let git_item = |args: &[&str]| repository.text(args.iter().map(OsStr::new).chain([item]));
    let root = git(&["rev-parse", "--show-toplevel"])?.trim().to_owned();
    let branch = git(&["branch", "--show-current"])
        .map(|branch| branch.trim().to_owned())
        .filter(|branch| !branch.is_empty())
        .or_else(|| {
            git(&["rev-parse", "--short", "HEAD"])
                .map(|hash| tr!("Detached at {commit}", commit = hash.trim()))
        })
        .unwrap_or_else(|| tr("No commits yet").to_owned());
    let upstream = git(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    let (ahead, behind) = upstream
        .as_ref()
        .and_then(|_| git(&["rev-list", "--left-right", "--count", "HEAD...@{u}"]))
        .and_then(|counts| {
            let mut parts = counts.split_whitespace();
            Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
        })
        .unwrap_or((0, 0));
    let item_entries = parse_porcelain(&git_item(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=dirty",
        "--",
    ])?);
    let ignored = item_entries.is_empty() && git_item(&["check-ignore", "-q", "--"]).is_some();
    let (item_state, item_summary) = if ignored {
        (
            GitItemState::Ignored,
            tr("Ignored by .gitignore").to_owned(),
        )
    } else if native.is_dir() {
        summarize_entries(&item_entries)
    } else {
        describe_file(item_entries.first().map(|(code, _)| code.as_str()))
    };
    let tree_entries = parse_porcelain(&git(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--ignore-submodules=dirty",
    ])?);
    let tree_summary = summarize_entries(&tree_entries).1;
    let last_commit = git_item(&["log", "-1", "--format=%h%x1f%s%x1f%ar%x1f%an", "--"])
        .and_then(|line| {
            let mut fields = line.trim_end().split('\u{1f}');
            Some(GitCommit {
                hash: fields.next()?.to_owned(),
                subject: fields.next()?.to_owned(),
                relative_time: fields.next()?.to_owned(),
                author: fields.next()?.to_owned(),
            })
        })
        .filter(|commit| !commit.hash.is_empty());
    Some(GitInfo {
        branch,
        upstream,
        ahead,
        behind,
        item_state,
        item_summary,
        tree_summary,
        last_commit,
        root,
    })
}

/// Splits `git status --porcelain=v1 -z` output into `(XY, path)` pairs,
/// skipping the extra source-path record that follows a rename.
pub(super) fn parse_porcelain(output: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let mut records = output.split('\0').filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        let Some((code, path)) = record.split_at_checked(2) else {
            continue;
        };
        // Either column can report a rename or copy.
        if code.contains(['R', 'C']) {
            records.next();
        }
        if let Some(path) = path.strip_prefix(' ') {
            entries.push((code.to_owned(), path.to_owned()));
        }
    }
    entries
}

fn is_conflict(code: &str) -> bool {
    matches!(code, "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU")
}

/// Describes a single file from its porcelain status code.
pub(super) fn describe_file(code: Option<&str>) -> (GitItemState, String) {
    let Some(code) = code else {
        return (GitItemState::Clean, tr("Clean").to_owned());
    };
    if is_conflict(code) {
        return (GitItemState::Conflict, tr("Merge conflict").to_owned());
    }
    let (index, worktree) = code.split_at_checked(1).unwrap_or((code, ""));
    match (index, worktree) {
        ("?", "?") => (GitItemState::Untracked, tr("Untracked").to_owned()),
        ("!", "!") => (
            GitItemState::Ignored,
            tr("Ignored by .gitignore").to_owned(),
        ),
        (_, "D") | ("D", _) => (GitItemState::Modified, tr("Deleted").to_owned()),
        ("A", " ") => (GitItemState::Staged, tr("Added, staged").to_owned()),
        ("A", _) => (
            GitItemState::Modified,
            tr("Added, with unstaged changes").to_owned(),
        ),
        ("R", " ") => (GitItemState::Staged, tr("Renamed, staged").to_owned()),
        ("R", _) => (
            GitItemState::Modified,
            tr("Renamed, with unstaged changes").to_owned(),
        ),
        (" ", _) => (
            GitItemState::Modified,
            tr("Modified, not staged").to_owned(),
        ),
        (_, " ") => (GitItemState::Staged, tr("Modified, staged").to_owned()),
        _ => (
            GitItemState::Modified,
            tr("Modified, partly staged").to_owned(),
        ),
    }
}

/// Aggregates porcelain entries for a folder or the whole tree.
pub(super) fn summarize_entries(entries: &[(String, String)]) -> (GitItemState, String) {
    let (mut staged, mut modified, mut untracked, mut conflicts) = (0, 0, 0, 0);
    for (code, _) in entries {
        if is_conflict(code) {
            conflicts += 1;
        } else if code == "??" {
            untracked += 1;
        } else if code == "!!" {
        } else {
            if !code.starts_with(' ') {
                staged += 1;
            }
            if !code.ends_with(' ') {
                modified += 1;
            }
        }
    }
    let mut parts = Vec::new();

    if conflicts > 0 {
        parts.push(tr_n!(
            count = conflicts,
            "{count} conflict",
            "{count} conflicts"
        ));
    }
    if staged > 0 {
        parts.push(tr!("{count} staged", count = staged));
    }
    if modified > 0 {
        parts.push(tr!("{count} modified", count = modified));
    }
    if untracked > 0 {
        parts.push(tr!("{count} untracked", count = untracked));
    }
    if parts.is_empty() {
        return (GitItemState::Clean, tr("Clean").to_owned());
    }
    let state = if conflicts > 0 {
        GitItemState::Conflict
    } else if modified > 0 {
        GitItemState::Modified
    } else if staged > 0 {
        GitItemState::Staged
    } else {
        GitItemState::Untracked
    };
    (state, parts.join(", "))
}

/// The loading page of a preview stack. Fast previews pass through it blank;
/// a small spinner fades in only when loading is slow enough to need feedback.
struct LoadingPage {
    root: gtk::Box,
    epoch: Rc<Cell<u64>>,
}

impl LoadingPage {
    fn new() -> Self {
        let spinner = gtk::Spinner::new();
        spinner.set_spinning(true);
        spinner.set_size_request(16, 16);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("preview-loading");
        root.set_halign(gtk::Align::Center);
        root.set_valign(gtk::Align::Center);
        root.append(&spinner);
        Self {
            root,
            epoch: Rc::new(Cell::new(0)),
        }
    }

    fn show(&self, stack: &gtk::Stack) {
        self.cancel();
        let epoch = self.epoch.get();
        self.root.remove_css_class("slow");
        stack.set_visible_child(&self.root);
        let current = Rc::clone(&self.epoch);
        let root = self.root.clone();
        glib::timeout_add_local_once(PREVIEW_SPINNER_DELAY, move || {
            if current.get() == epoch {
                root.add_css_class("slow");
            }
        });
    }

    /// Drops a pending reveal once anything else replaces the page.
    fn cancel(&self) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
    }
}

/// Media plays only while visible. Autoplay starts a stream once the video is
/// mapped but keeps it running after unmap, so a hidden inspector or closed
/// Quick Look must pause it.
fn preview_video() -> gtk::Video {
    let video = gtk::Video::new();
    video.set_autoplay(true);
    video.set_loop(false);
    video.connect_unmap(pause_video);
    video
}

fn set_video(video: &gtk::Video, source: &MediaSource) {
    let media = match source {
        MediaSource::File(path) => gtk::MediaFile::for_filename(path),
        // Shares the preview's buffer instead of copying it.
        MediaSource::Bytes(bytes) => gtk::MediaFile::for_input_stream(
            &gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(Arc::clone(bytes))),
        ),
    };
    video.set_media_stream(Some(&media));
}

fn pause_video(video: &gtk::Video) {
    if let Some(stream) = video.media_stream() {
        stream.pause();
    }
}

/// Stops and releases the previous item's media before showing anything else.
fn clear_video(video: &gtk::Video) {
    video.set_media_stream(None::<&gtk::MediaStream>);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_folder_measurement_counts_nested_content() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        std::fs::create_dir(temporary.path().join("nested")).expect("nested directory");
        std::fs::write(temporary.path().join("one"), b"1234").expect("first file");
        std::fs::write(temporary.path().join("nested/two"), b"123456").expect("second file");

        let result = measure_folder_paths(
            &LocalFs,
            BTreeSet::from([VPath::from(temporary.path())]),
            &CancelToken::new(),
        )
        .expect("folder measurement");

        assert_eq!(result.bytes, 10);
        assert_eq!(result.items, 3);
        assert_eq!(result.skipped, 0);
        let parent = VPath::from(temporary.path());
        let child = VPath::from(temporary.path().join("nested"));
        let file = VPath::from(temporary.path().join("nested/two"));
        let overlapping = measure_folder_paths(
            &LocalFs,
            BTreeSet::from([parent.clone(), child.clone(), file]),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(overlapping.bytes, 10);
        assert_eq!(overlapping.files, 1);
        assert_eq!(overlapping.folders[&parent].bytes, 10);
        assert_eq!(overlapping.folders[&child].bytes, 6);
        assert_eq!(overlapping.folders[&child].items, 1);
    }
}

#[cfg(test)]
mod git_tests {
    use super::*;

    #[test]
    fn porcelain_records_are_split_and_renames_skip_their_source() {
        let output = " M README.md\0?? new.txt\0R  old.rs\0new.rs\0MM both.rs\0";
        let entries = parse_porcelain(output);
        let codes: Vec<&str> = entries.iter().map(|(code, _)| code.as_str()).collect();
        assert_eq!(codes, vec![" M", "??", "R ", "MM"]);
        assert_eq!(entries[2].1, "old.rs");
    }

    #[test]
    fn worktree_renames_skip_their_source_and_never_split_a_character() {
        let entries = parse_porcelain(" R Maße.txt\0Größe.txt\0 C b.txt\0a.txt\0?? new.txt\0");
        let codes: Vec<&str> = entries.iter().map(|(code, _)| code.as_str()).collect();
        assert_eq!(codes, vec![" R", " C", "??"]);
        assert_eq!(entries[0].1, "Maße.txt");
        for damaged in ["ößä", "é", "a", "Größe.txt", "MM"] {
            assert!(parse_porcelain(damaged).is_empty(), "{damaged}");
        }
        describe_file(Some("ö"));
    }

    #[test]
    fn file_states_read_naturally() {
        assert_eq!(describe_file(None).0, GitItemState::Clean);
        assert_eq!(describe_file(Some("??")).0, GitItemState::Untracked);
        assert_eq!(describe_file(Some(" M")).1, "Modified, not staged");
        assert_eq!(describe_file(Some("M ")).0, GitItemState::Staged);
        assert_eq!(describe_file(Some("UU")).0, GitItemState::Conflict);
    }

    #[test]
    fn folder_summary_counts_each_kind() {
        let entries = vec![
            (" M".to_owned(), "a".to_owned()),
            ("MM".to_owned(), "b".to_owned()),
            ("A ".to_owned(), "c".to_owned()),
            ("??".to_owned(), "d".to_owned()),
        ];
        let (state, summary) = summarize_entries(&entries);
        assert_eq!(state, GitItemState::Modified);
        assert_eq!(summary, "2 staged, 2 modified, 1 untracked");
        assert_eq!(summarize_entries(&[]).1, "Clean");
    }
}
