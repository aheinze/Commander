//! Native GTK4 / libadwaita S3 & S3-compatible object storage browser backed
//! by the pure-Rust SigV4 client in `crate::features::s3`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::features::s3::{self, OnExisting, S3Config, S3Entry, S3Listing};

enum S3Reply {
    Listed {
        config: S3Config,
        prefix: String,
        /// Shows the outcome of an action, whose error has to stay visible.
        after_action: bool,
        result: Result<S3Listing, String>,
    },
    /// Names that are taken in `folder`. The worker waits for the answer.
    Exists {
        names: Vec<String>,
        folder: String,
        answer: mpsc::Sender<Option<OnExisting>>,
    },
    Action {
        /// `None` if the user decided against it.
        message: Result<Option<String>, String>,
        refresh_s3: bool,
        refresh_pane: bool,
    },
}

/// Asks from a worker what to do with names that are taken already. `None`
/// if the user changed their mind or closed the dialog.
fn ask(
    replies: &mpsc::Sender<S3Reply>,
    names: &[String],
    folder: &str,
    cancel: &CancelToken,
) -> Option<OnExisting> {
    let (answer, answers) = mpsc::channel();
    replies
        .send(S3Reply::Exists {
            names: names.to_vec(),
            folder: folder.to_owned(),
            answer,
        })
        .ok()?;
    loop {
        match answers.recv_timeout(Duration::from_millis(200)) {
            Ok(choice) => return choice,
            Err(mpsc::RecvTimeoutError::Timeout) if !cancel.is_cancelled() => {}
            Err(_) => return None,
        }
    }
}

fn existing_sheet(
    names: &[String],
    folder: &str,
    answer: mpsc::Sender<Option<OnExisting>>,
) -> AlertSheet {
    let (heading, body) = match names {
        [name] => (
            tr!("“{name}” already exists", name),
            tr!(
                "{folder} already has an item with this name. Choose which one to keep.",
                folder
            ),
        ),
        _ => (
            tr_n!(
                count = names.len(),
                "{count} file already exists",
                "{count} files already exist"
            ),
            tr!(
                "{folder} already has items with these names. Choose which ones to keep.",
                folder
            ),
        ),
    };
    let sheet = AlertSheet::new(Some(&heading), Some(&body));
    if names.len() > 1 {
        sheet.set_extra_child(Some(&dialogs::build_item_list_card(names, 5)));
    }
    sheet.add_response("cancel", tr("Cancel"));
    sheet.add_response("replace", tr("Replace"));
    sheet.add_response("keep", tr("Keep Both"));
    sheet.set_close_response("cancel");
    sheet.set_default_response(Some("keep"));
    sheet.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    sheet.set_response_appearance("keep", adw::ResponseAppearance::Suggested);
    sheet.connect_response(None, move |_, response| {
        let _ = answer.send(match response {
            "replace" => Some(OnExisting::Replace),
            "keep" => Some(OnExisting::KeepBoth),
            _ => None,
        });
    });
    sheet
}

/// Opens the native S3 / S3-compatible object browser dialog.
pub(super) fn show(
    active_dir: VPath,
    selected_local_files: Vec<VPath>,
    sender: &ComponentSender<AppModel>,
) {
    let Some(window) = relm4::main_application()
        .active_window()
        .or_else(|| relm4::main_application().windows().first().cloned())
    else {
        return;
    };

    let (dialog, view) = dialogs::utility_dialog(tr("S3 / Object Storage"), 820, 620, "s3-dialog");
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root.add_css_class("dialog-body");
    root.set_vexpand(true);

    let defaults = S3Config::from_defaults();

    // Connection settings card
    let conn_card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    conn_card.add_css_class("dialog-card");

    let conn_grid = gtk::Grid::new();
    conn_grid.set_row_spacing(8);
    conn_grid.set_column_spacing(10);

    let endpoint = gtk::Entry::new();
    endpoint.set_placeholder_text(Some(tr("Blank for AWS S3, or https://…")));
    endpoint.set_text(&defaults.endpoint);
    endpoint.set_hexpand(true);
    endpoint.set_activates_default(true);

    let bucket = gtk::Entry::new();
    bucket.set_placeholder_text(Some("my-bucket"));
    bucket.set_hexpand(true);
    bucket.set_activates_default(true);

    let region = gtk::Entry::new();
    region.set_placeholder_text(Some("us-east-1"));
    region.set_text(&defaults.region);
    region.set_width_chars(12);
    region.set_activates_default(true);

    let access_key = gtk::Entry::new();
    access_key.set_placeholder_text(Some(tr("Access Key ID")));
    access_key.set_text(&defaults.access_key);
    access_key.set_hexpand(true);
    access_key.set_activates_default(true);

    let secret_key = gtk::PasswordEntry::new();
    secret_key.set_placeholder_text(Some(tr("Secret Access Key")));
    secret_key.set_show_peek_icon(true);
    secret_key.set_text(&defaults.secret_key);
    secret_key.set_hexpand(true);
    secret_key.set_activates_default(true);

    let connect_btn = gtk::Button::with_label(tr("Browse"));
    connect_btn.add_css_class("dialog-button");
    connect_btn.add_css_class("suggested-action");
    connect_btn.set_valign(gtk::Align::End);

    fn make_field(title: &str, widget: &impl IsA<gtk::Widget>) -> gtk::Box {
        let field = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let label = gtk::Label::new(Some(title));
        label.set_xalign(0.0);
        label.add_css_class("remote-field-label");
        label.set_mnemonic_widget(Some(widget));
        widget
            .as_ref()
            .update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
        field.append(&label);
        field.append(widget);
        field
    }

    let endpoint_field = make_field(tr("Endpoint"), &endpoint);
    endpoint_field.set_hexpand(true);
    let bucket_field = make_field(tr("Bucket"), &bucket);
    bucket_field.set_hexpand(true);
    let region_field = make_field(tr("Region"), &region);
    let access_field = make_field(tr("Access Key ID"), &access_key);
    access_field.set_hexpand(true);
    let secret_field = make_field(tr("Secret Access Key"), &secret_key);
    secret_field.set_hexpand(true);

    conn_grid.attach(&endpoint_field, 0, 0, 2, 1);
    conn_grid.attach(&bucket_field, 2, 0, 1, 1);
    conn_grid.attach(&region_field, 3, 0, 1, 1);
    conn_grid.attach(&access_field, 0, 1, 2, 1);
    conn_grid.attach(&secret_field, 2, 1, 1, 1);
    conn_grid.attach(&connect_btn, 3, 1, 1, 1);
    conn_card.append(&conn_grid);
    root.append(&conn_card);

    // Navigation & status row
    let nav = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let up_btn = gtk::Button::from_icon_name("commander-arrow-up-symbolic");
    up_btn.add_css_class("flat");
    up_btn.add_css_class("disk-usage-up");
    up_btn.set_tooltip_text(Some(tr("Parent prefix")));
    up_btn.set_sensitive(false);
    let refresh_btn = gtk::Button::from_icon_name("commander-refresh-cw-symbolic");
    refresh_btn.add_css_class("flat");
    refresh_btn.add_css_class("disk-usage-up");
    refresh_btn.set_tooltip_text(Some(tr("Refresh prefix")));
    refresh_btn.set_sensitive(false);

    let breadcrumbs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    breadcrumbs.set_hexpand(true);
    let root_crumb = gtk::Label::new(Some("/"));
    root_crumb.set_xalign(0.0);
    root_crumb.add_css_class("compare-endpoint-path");
    breadcrumbs.append(&root_crumb);

    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    let count_label = gtk::Label::new(Some(tr("Not connected")));
    count_label.add_css_class("dialog-hint");

    nav.append(&up_btn);
    nav.append(&refresh_btn);
    nav.append(&breadcrumbs);
    nav.append(&spinner);
    nav.append(&count_label);
    root.append(&nav);

    // Inline error banner
    let error_banner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    error_banner.add_css_class("dialog-banner");
    error_banner.add_css_class("dialog-banner-error");
    error_banner.set_visible(false);
    let error_icon = gtk::Image::from_icon_name("commander-triangle-alert-symbolic");
    error_icon.set_pixel_size(15);
    error_icon.set_valign(gtk::Align::Start);
    error_icon.set_margin_top(1);
    let error_label = gtk::Label::new(None);
    error_label.set_xalign(0.0);
    error_label.set_hexpand(true);
    error_label.set_wrap(true);
    error_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    error_label.set_selectable(true);
    error_banner.append(&error_icon);
    error_banner.append(&error_label);
    root.append(&error_banner);

    // Carded object list + empty state stack
    let list_stack = gtk::Stack::new();
    list_stack.set_vexpand(true);
    list_stack.set_hexpand(true);

    let empty_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    empty_box.set_halign(gtk::Align::Center);
    empty_box.set_valign(gtk::Align::Center);
    let empty_icon = gtk::Image::from_icon_name("commander-cloud-symbolic");
    empty_icon.set_pixel_size(32);
    empty_icon.add_css_class("dim-label");
    let empty_title = gtk::Label::new(Some(tr("Enter bucket details and click Browse")));
    empty_title.add_css_class("dim-label");
    empty_box.append(&empty_icon);
    empty_box.append(&empty_title);

    let list_box = gtk::ListBox::new();
    list_box.set_selection_mode(gtk::SelectionMode::Single);
    list_box.add_css_class("dialog-card-list");
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    scroller.add_css_class("power-tools-table-card");

    let empty_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    empty_card.add_css_class("power-tools-table-card");
    empty_card.set_vexpand(true);
    empty_card.set_hexpand(true);
    empty_box.set_vexpand(true);
    empty_card.append(&empty_box);

    list_stack.add_named(&empty_card, Some("empty"));
    list_stack.add_named(&scroller, Some("list"));
    list_stack.set_visible_child_name("empty");
    root.append(&list_stack);
    outer.append(&root);

    // Standard footer actions
    let uploadable_files: Vec<VPath> = selected_local_files
        .into_iter()
        .filter(|p| p.as_path().is_file())
        .collect();
    let upload_label = if uploadable_files.is_empty() {
        tr("Upload Selected").to_owned()
    } else {
        tr_n!(
            count = uploadable_files.len(),
            "Upload {count} File",
            "Upload {count} Files"
        )
    };
    let actions = dialogs::dialog_actions();
    let upload_btn = gtk::Button::with_label(&upload_label);
    upload_btn.add_css_class("dialog-button");
    upload_btn.set_sensitive(false);
    let download_btn = gtk::Button::with_label(tr("Download"));
    download_btn.add_css_class("dialog-button");
    download_btn.set_sensitive(false);
    let delete_btn = gtk::Button::with_label(tr("Delete"));
    delete_btn.add_css_class("dialog-button");
    delete_btn.add_css_class("destructive-action");
    delete_btn.set_sensitive(false);
    let close_btn = gtk::Button::with_label(tr("Close"));
    close_btn.add_css_class("dialog-button");
    actions.prepend(&delete_btn);
    actions.prepend(&download_btn);
    actions.prepend(&upload_btn);
    actions.append(&close_btn);
    outer.append(&actions);

    view.set_content(Some(&outer));
    dialog.set_default_widget(Some(&connect_btn));

    let current_prefix = Rc::new(RefCell::new(String::new()));
    let entries_state: Rc<RefCell<Vec<S3Entry>>> = Rc::new(RefCell::new(Vec::new()));
    let active_cancel: Rc<RefCell<Option<CancelToken>>> = Rc::new(RefCell::new(None));
    // The connection behind the listing. Actions belong to what is shown, not
    // to what was typed since.
    let shown_config: Rc<RefCell<Option<S3Config>>> = Rc::new(RefCell::new(None));
    let busy = Rc::new(Cell::new(false));
    let (tx, rx) = mpsc::channel::<S3Reply>();

    let default_access = defaults.access_key;
    let default_secret = defaults.secret_key;
    let default_token = defaults.session_token;
    let read_config = {
        let endpoint = endpoint.clone();
        let region = region.clone();
        let bucket = bucket.clone();
        let access_key = access_key.clone();
        let secret_key = secret_key.clone();
        move || {
            let ak = access_key.text().to_string();
            let sk = secret_key.text().to_string();
            // Only keep the inherited AWS_SESSION_TOKEN when credentials were
            // not overridden by the user.
            let session_token = if ak == default_access && sk == default_secret {
                default_token.clone()
            } else {
                None
            };
            S3Config {
                endpoint: endpoint.text().to_string(),
                region: region.text().to_string(),
                bucket: bucket.text().to_string(),
                access_key: ak,
                secret_key: sk,
                session_token,
            }
        }
    };

    let has_uploadable = !uploadable_files.is_empty();
    let sync_sensitivity = Rc::new({
        let busy = Rc::clone(&busy);
        let shown_config = Rc::clone(&shown_config);
        let current_prefix = Rc::clone(&current_prefix);
        let entries_state = Rc::clone(&entries_state);
        let list_box = list_box.clone();
        let connect_btn = connect_btn.clone();
        let up_btn = up_btn.clone();
        let refresh_btn = refresh_btn.clone();
        let breadcrumbs = breadcrumbs.clone();
        let upload_btn = upload_btn.clone();
        let download_btn = download_btn.clone();
        let delete_btn = delete_btn.clone();
        let spinner = spinner.clone();
        move || {
            let is_busy = busy.get();
            let is_connected = shown_config.borrow().is_some();
            spinner.set_visible(is_busy);
            if is_busy {
                spinner.start();
            } else {
                spinner.stop();
            }
            connect_btn.set_sensitive(!is_busy);
            refresh_btn.set_sensitive(!is_busy && is_connected);
            breadcrumbs.set_sensitive(!is_busy);
            up_btn.set_sensitive(!is_busy && is_connected && !current_prefix.borrow().is_empty());
            upload_btn.set_sensitive(!is_busy && is_connected && has_uploadable);
            let is_object = list_box
                .selected_row()
                .and_then(|r| usize::try_from(r.index()).ok())
                .and_then(|idx| entries_state.borrow().get(idx).cloned())
                .is_some_and(|e| !e.is_folder);
            download_btn.set_sensitive(!is_busy && is_object);
            delete_btn.set_sensitive(!is_busy && is_object);
        }
    });

    let trigger_list: Rc<dyn Fn(S3Config, String, bool)> = Rc::new({
        let tx = tx.clone();
        let active_cancel = Rc::clone(&active_cancel);
        let busy = Rc::clone(&busy);
        let sync_sensitivity = Rc::clone(&sync_sensitivity);
        let count_label = count_label.clone();
        let error_banner = error_banner.clone();
        let error_label = error_label.clone();
        move |cfg, prefix, after_action| {
            if busy.get() {
                return;
            }
            if cfg.bucket.trim().is_empty() {
                error_label.set_label(tr("Enter a bucket name before browsing."));
                error_banner.set_visible(true);
                return;
            }
            if !after_action {
                error_banner.set_visible(false);
            }
            let cancel = CancelToken::new();
            *active_cancel.borrow_mut() = Some(cancel.clone());
            busy.set(true);
            sync_sensitivity();
            count_label.set_label(tr("Loading…"));
            let tx = tx.clone();
            let _ = thread::Builder::new()
                .name("commander-s3-list".to_owned())
                .spawn(move || {
                    let result = s3::list_objects(&cfg, &prefix, &cancel);
                    let _ = tx.send(S3Reply::Listed {
                        config: cfg,
                        prefix,
                        after_action,
                        result,
                    });
                });
        }
    });
    // Opens another folder of the bucket that is shown.
    let open_prefix: Rc<dyn Fn(String)> = Rc::new({
        let trigger = Rc::clone(&trigger_list);
        let shown_config = Rc::clone(&shown_config);
        move |prefix| {
            let config = shown_config.borrow().clone();
            if let Some(config) = config {
                trigger(config, prefix, false);
            }
        }
    });

    {
        let trigger = Rc::clone(&trigger_list);
        let prefix = Rc::clone(&current_prefix);
        let shown_config = Rc::clone(&shown_config);
        connect_btn.connect_clicked(move |_| {
            let config = read_config();
            // Another bucket has other folders, so it opens at its top.
            let same_bucket = shown_config.borrow().as_ref().is_some_and(|shown| {
                shown.endpoint == config.endpoint && shown.bucket == config.bucket
            });
            let prefix = if same_bucket {
                prefix.borrow().clone()
            } else {
                String::new()
            };
            trigger(config, prefix, false);
        });
    }
    {
        let trigger = Rc::clone(&open_prefix);
        let prefix = Rc::clone(&current_prefix);
        refresh_btn.connect_clicked(move |_| {
            trigger(prefix.borrow().clone());
        });
    }
    {
        let trigger = Rc::clone(&open_prefix);
        let prefix = Rc::clone(&current_prefix);
        up_btn.connect_clicked(move |_| {
            let cur = prefix.borrow().clone();
            let trimmed = cur.trim_end_matches('/');
            let parent = match trimmed.rfind('/') {
                Some(idx) => format!("{}/", &trimmed[..idx]),
                None => String::new(),
            };
            trigger(parent);
        });
    }
    {
        let sync_sensitivity = Rc::clone(&sync_sensitivity);
        list_box.connect_row_selected(move |_, _| {
            sync_sensitivity();
        });
    }
    {
        let entries_state = Rc::clone(&entries_state);
        let trigger = Rc::clone(&open_prefix);
        let busy = Rc::clone(&busy);
        list_box.connect_row_activated(move |_, row| {
            if busy.get() {
                return;
            }
            let entry = usize::try_from(row.index())
                .ok()
                .and_then(|idx| entries_state.borrow().get(idx).cloned());
            if let Some(entry) = entry
                && entry.is_folder
            {
                trigger(entry.key);
            }
        });
    }
    {
        let list_box = list_box.clone();
        let entries_state = Rc::clone(&entries_state);
        let shown_config = Rc::clone(&shown_config);
        let tx = tx.clone();
        let count_label = count_label.clone();
        let error_banner = error_banner.clone();
        let active_dir = active_dir.clone();
        let active_cancel = Rc::clone(&active_cancel);
        let busy = Rc::clone(&busy);
        let sync_sensitivity = Rc::clone(&sync_sensitivity);
        download_btn.connect_clicked(move |_| {
            if busy.get() {
                return;
            }
            let Some(row) = list_box.selected_row() else {
                return;
            };
            let Some(entry) = usize::try_from(row.index())
                .ok()
                .and_then(|idx| entries_state.borrow().get(idx).cloned())
            else {
                return;
            };
            if entry.is_folder {
                return;
            }
            let Some(cfg) = shown_config.borrow().clone() else {
                return;
            };
            let folder = dialogs::quoted_name(&active_dir);
            let destination = active_dir.join_name(OsStr::new(&entry.name));
            error_banner.set_visible(false);
            let cancel = CancelToken::new();
            *active_cancel.borrow_mut() = Some(cancel.clone());
            busy.set(true);
            sync_sensitivity();
            count_label.set_label(&tr!("Downloading {name}…", name = entry.name));
            let tx = tx.clone();
            let _ = thread::Builder::new()
                .name("commander-s3-download".to_owned())
                .spawn(move || {
                    let message =
                        s3::download_file(&cfg, &entry.key, &destination, &cancel, |names| {
                            ask(&tx, names, &folder, &cancel)
                        })
                        .map(|downloaded| {
                            let (path, bytes) = downloaded?;
                            Some(tr!(
                                "Downloaded {name} ({size})",
                                name = path
                                    .file_name()
                                    .map_or_else(|| entry.name.clone(), display_name),
                                size = format_size(bytes, EntryKind::File)
                            ))
                        });
                    let _ = tx.send(S3Reply::Action {
                        message,
                        refresh_s3: false,
                        refresh_pane: true,
                    });
                });
        });
    }
    {
        let shown_config = Rc::clone(&shown_config);
        let tx = tx.clone();
        let count_label = count_label.clone();
        let error_banner = error_banner.clone();
        let prefix = Rc::clone(&current_prefix);
        let active_cancel = Rc::clone(&active_cancel);
        let busy = Rc::clone(&busy);
        let sync_sensitivity = Rc::clone(&sync_sensitivity);
        upload_btn.connect_clicked(move |_| {
            if busy.get() || uploadable_files.is_empty() {
                return;
            }
            let Some(cfg) = shown_config.borrow().clone() else {
                return;
            };
            let prefix_now = prefix.borrow().clone();
            let files = uploadable_files.clone();
            error_banner.set_visible(false);
            let cancel = CancelToken::new();
            *active_cancel.borrow_mut() = Some(cancel.clone());
            busy.set(true);
            sync_sensitivity();
            count_label.set_label(&tr_n!(
                count = files.len(),
                "Uploading {count} file…",
                "Uploading {count} files…"
            ));
            let tx = tx.clone();
            let _ = thread::Builder::new()
                .name("commander-s3-upload".to_owned())
                .spawn(move || {
                    let folder = format!("s3://{}/{prefix_now}", cfg.bucket.trim());
                    let message = s3::upload_files(&cfg, &files, &prefix_now, &cancel, |names| {
                        ask(&tx, names, &folder, &cancel)
                    })
                    .map(|uploaded| {
                        Some(tr_n!(
                            count = uploaded?,
                            "Uploaded {count} file to S3",
                            "Uploaded {count} files to S3"
                        ))
                    });
                    let _ = tx.send(S3Reply::Action {
                        message,
                        refresh_s3: true,
                        refresh_pane: false,
                    });
                });
        });
    }
    {
        let list_box = list_box.clone();
        let entries_state = Rc::clone(&entries_state);
        let shown_config = Rc::clone(&shown_config);
        let tx = tx;
        let count_label = count_label.clone();
        let error_banner = error_banner.clone();
        let active_cancel = Rc::clone(&active_cancel);
        let busy = Rc::clone(&busy);
        let sync_sensitivity = Rc::clone(&sync_sensitivity);
        let dialog_weak = dialog.downgrade();
        delete_btn.connect_clicked(move |_| {
            if busy.get() {
                return;
            }
            let Some(row) = list_box.selected_row() else {
                return;
            };
            let Some(entry) = usize::try_from(row.index())
                .ok()
                .and_then(|idx| entries_state.borrow().get(idx).cloned())
            else {
                return;
            };
            if entry.is_folder {
                return;
            }
            let Some(cfg) = shown_config.borrow().clone() else {
                return;
            };
            let confirm = AlertSheet::new(
                Some(tr("Delete Object from S3?")),
                Some(tr(
                    "Permanently delete this remote object from the bucket? This cannot be undone.",
                )),
            );
            confirm.set_extra_child(Some(&dialogs::build_item_list_card(
                &[format!("s3://{}/{}", cfg.bucket.trim(), entry.key)],
                1,
            )));
            confirm.add_response("cancel", tr("Cancel"));
            confirm.add_response("delete", tr("Delete"));
            confirm.set_close_response("cancel");
            confirm.set_default_response(Some("cancel"));
            confirm.set_response_appearance("delete", adw::ResponseAppearance::Destructive);

            let tx = tx.clone();
            let count_label = count_label.clone();
            let error_banner = error_banner.clone();
            let active_cancel = Rc::clone(&active_cancel);
            let busy = Rc::clone(&busy);
            let sync_sensitivity = Rc::clone(&sync_sensitivity);
            confirm.connect_response(Some("delete"), move |_, _| {
                error_banner.set_visible(false);
                let cancel = CancelToken::new();
                *active_cancel.borrow_mut() = Some(cancel.clone());
                busy.set(true);
                sync_sensitivity();
                count_label.set_label(&tr!("Deleting {name}…", name = entry.name));
                let tx = tx.clone();
                let cfg = cfg.clone();
                let entry = entry.clone();
                let _ = thread::Builder::new()
                    .name("commander-s3-delete".to_owned())
                    .spawn(move || {
                        let message = s3::delete_object(&cfg, &entry.key, &cancel)
                            .map(|()| Some(tr!("Deleted {name}", name = entry.name)));
                        let _ = tx.send(S3Reply::Action {
                            message,
                            refresh_s3: true,
                            refresh_pane: false,
                        });
                    });
            });
            confirm.present(dialog_weak.upgrade().as_ref());
        });
    }

    close_btn.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    dialog.connect_closed(move |_| {
        if let Some(cancel) = active_cancel.borrow_mut().take() {
            cancel.cancel();
        }
    });

    let app_input = sender.input_sender().clone();
    let weak_dialog = dialog.downgrade();
    let mut listing_text = String::new();
    glib::timeout_add_local(Duration::from_millis(40), move || {
        let Some(dialog) = weak_dialog.upgrade() else {
            return glib::ControlFlow::Break;
        };
        while let Ok(reply) = rx.try_recv() {
            let reply = match reply {
                S3Reply::Exists {
                    names,
                    folder,
                    answer,
                } => {
                    existing_sheet(&names, &folder, answer).present(Some(&dialog));
                    continue;
                }
                reply => reply,
            };
            busy.set(false);
            match reply {
                S3Reply::Exists { .. } => {}
                S3Reply::Listed {
                    config,
                    prefix,
                    after_action,
                    result,
                } => match result {
                    Ok(S3Listing {
                        entries: items,
                        truncated,
                    }) => {
                        *shown_config.borrow_mut() = Some(config);
                        if !after_action {
                            error_banner.set_visible(false);
                        }
                        *current_prefix.borrow_mut() = prefix.clone();

                        // Rebuild clickable prefix breadcrumbs
                        while let Some(child) = breadcrumbs.first_child() {
                            breadcrumbs.remove(&child);
                        }
                        let root_btn = gtk::Button::with_label("/");
                        root_btn.add_css_class("flat");
                        root_btn.add_css_class("quick-look-action");
                        {
                            let trigger = Rc::clone(&open_prefix);
                            root_btn.connect_clicked(move |_| trigger(String::new()));
                        }
                        breadcrumbs.append(&root_btn);
                        let mut acc = String::new();
                        for part in prefix.split('/').filter(|p| !p.is_empty()) {
                            acc.push_str(part);
                            acc.push('/');
                            let sep = gtk::Label::new(Some("›"));
                            sep.add_css_class("dim-label");
                            breadcrumbs.append(&sep);
                            let crumb = gtk::Button::with_label(part);
                            crumb.add_css_class("flat");
                            crumb.add_css_class("quick-look-action");
                            let target = acc.clone();
                            let trigger = Rc::clone(&open_prefix);
                            crumb.connect_clicked(move |_| trigger(target.clone()));
                            breadcrumbs.append(&crumb);
                        }

                        while let Some(child) = list_box.first_child() {
                            list_box.remove(&child);
                        }
                        listing_text = if truncated {
                            tr!(
                                "Only the first {count} items are shown",
                                count = items.len()
                            )
                        } else {
                            item_count(items.len())
                        };
                        count_label.set_label(&listing_text);
                        if items.is_empty() {
                            empty_title.set_label(tr("This prefix is empty."));
                            list_stack.set_visible_child_name("empty");
                        } else {
                            for entry in &items {
                                let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                                row_box.set_margin_start(10);
                                row_box.set_margin_end(10);
                                row_box.set_margin_top(6);
                                row_box.set_margin_bottom(6);
                                let icon = gtk::Image::from_icon_name(if entry.is_folder {
                                    "commander-folder-symbolic"
                                } else {
                                    "commander-file-symbolic"
                                });
                                icon.set_pixel_size(16);
                                let name = gtk::Label::new(Some(&entry.name));
                                name.set_xalign(0.0);
                                name.set_hexpand(true);
                                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                                let meta_text = if entry.is_folder {
                                    tr("Folder").to_owned()
                                } else if entry.last_modified.is_empty() {
                                    format_size(entry.size, EntryKind::File)
                                } else {
                                    let date = entry
                                        .last_modified
                                        .split('T')
                                        .next()
                                        .unwrap_or(&entry.last_modified);
                                    format!("{} · {date}", format_size(entry.size, EntryKind::File))
                                };
                                let meta = gtk::Label::new(Some(&meta_text));
                                meta.add_css_class("dialog-hint");
                                row_box.append(&icon);
                                row_box.append(&name);
                                row_box.append(&meta);
                                list_box.append(&row_box);
                            }
                            list_stack.set_visible_child_name("list");
                        }
                        *entries_state.borrow_mut() = items;
                    }
                    Err(error) => {
                        count_label.set_label(tr("Connection error"));
                        if !(after_action && error_banner.is_visible()) {
                            problem::explain(&error).show_in(&error_label);
                            error_banner.set_visible(true);
                        }
                    }
                },
                S3Reply::Action {
                    message,
                    refresh_s3,
                    refresh_pane,
                } => {
                    match message {
                        Ok(None) => count_label.set_label(&listing_text),
                        Ok(Some(text)) => {
                            error_banner.set_visible(false);
                            count_label.set_label(&text);
                            notifications::success(&text);
                        }
                        Err(error) => {
                            count_label.set_label(&listing_text);
                            problem::explain(&error).show_in(&error_label);
                            error_banner.set_visible(true);
                        }
                    }
                    let config = shown_config.borrow().clone();
                    if refresh_s3 && let Some(config) = config {
                        trigger_list(config, current_prefix.borrow().clone(), true);
                    }
                    if refresh_pane {
                        let _ = app_input.send(AppMsg::RefreshActive);
                    }
                }
            }
            sync_sensitivity();
        }
        glib::ControlFlow::Continue
    });

    dialogs::focus_dialog_entry(&bucket, None);
    dialog.present(Some(&window));
}

#[cfg(test)]
mod tests;
