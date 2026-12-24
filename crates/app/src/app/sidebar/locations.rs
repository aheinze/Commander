//! Compact secondary information for locations with ambiguous names or live state.
use super::*;

fn caption(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class("sidebar-caption");
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_single_line_mode(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_max_width_chars(SIDEBAR_LABEL_WIDTH_CHARS);
    label
}

/// Show only as much of the parent path as is needed to tell repeats apart.
pub(in crate::app) fn recent_labels(paths: &[VPath]) -> Vec<(String, Option<String>)> {
    let mut groups = BTreeMap::<String, Vec<usize>>::new();
    let mut labels: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let name = path
                .file_name()
                .map_or_else(|| path.to_string(), display_name);
            groups.entry(name.clone()).or_default().push(index);
            (name, None)
        })
        .collect();
    for group in groups.values().filter(|indices| indices.len() > 1) {
        for &index in group {
            let Some(parent) = paths[index].as_path().parent() else {
                continue;
            };
            let mut suffix = parent;
            for ancestor in parent.ancestors().skip(1) {
                let Ok(tail) = parent.strip_prefix(ancestor) else {
                    continue;
                };
                if group.iter().all(|&other| {
                    index == other
                        || !paths[other]
                            .as_path()
                            .parent()
                            .is_some_and(|p| p.ends_with(tail))
                }) {
                    suffix = tail;
                    break;
                }
            }
            labels[index].1 = Some(suffix.to_string_lossy().into_owned());
        }
    }
    labels
}

pub(in crate::app) fn recent_button(label: &str, parent: Option<&str>) -> gtk::Button {
    let icon = "commander-rotate-ccw-clock-symbolic";
    let Some(parent) = parent else {
        return sidebar_button(label, icon);
    };
    let button = location_button(label, icon, Some(caption(parent).upcast_ref()));
    button.update_property(&[gtk::accessible::Property::Description(parent)]);
    button
}

#[derive(Clone, Copy)]
pub(in crate::app) enum Connection {
    Connected,
    Connecting,
    Disconnecting,
    Disconnected,
}

pub(in crate::app) fn remote_button(name: &str, state: Connection) -> gtk::Button {
    let status = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    let text = match state {
        Connection::Connecting | Connection::Disconnecting => {
            let spinner = gtk::Spinner::new();
            spinner.add_css_class("sidebar-connecting");
            spinner.set_spinning(true);
            status.append(&spinner);
            if matches!(state, Connection::Connecting) {
                tr("Connecting…")
            } else {
                tr("Disconnecting…")
            }
        }
        Connection::Connected | Connection::Disconnected => {
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.set_valign(gtk::Align::Center);
            dot.add_css_class("sidebar-connection");
            status.append(&dot);
            if matches!(state, Connection::Connected) {
                dot.add_css_class("connected");
                tr("Connected")
            } else {
                tr("Disconnected")
            }
        }
    };
    status.append(&caption(text));
    let button = location_button(name, "commander-server-symbolic", Some(status.upcast_ref()));
    if matches!(state, Connection::Connecting | Connection::Disconnecting) {
        button.add_css_class("sidebar-remote-pending");
    }
    button.update_property(&[gtk::accessible::Property::Description(text)]);
    button
}

fn capacity(info: &gio::FileInfo) -> Option<(u64, u64)> {
    if !info.has_attribute("filesystem::size") || !info.has_attribute("filesystem::free") {
        return None;
    }
    let total = info.attribute_uint64("filesystem::size");
    let free = info.attribute_uint64("filesystem::free");
    (total > 0 && free <= total).then_some((free, total))
}

pub(in crate::app) fn device_button(name: &str, root: Option<&VPath>) -> gtk::Button {
    let icon = "commander-hard-drive-symbolic";
    let Some(root) = root else {
        return location_button(name, icon, Some(caption(tr("Mount and open")).upcast_ref()));
    };
    let detail = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let space = caption(tr("Checking space…"));
    space.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let bar = gtk::ProgressBar::new();
    bar.add_css_class("sidebar-capacity");
    bar.set_visible(false);
    detail.append(&space);
    detail.append(&bar);
    let button = location_button(name, icon, Some(detail.upcast_ref()));
    // A row owns at most one asynchronous GIO request. Hidden groups, unmounts
    // and device list replacements all unmap the row and cancel the poll.
    let task = Rc::new(RefCell::new(None::<glib::JoinHandle<()>>));
    let pending = Rc::clone(&task);
    let file = gio::File::for_path(root.as_path());
    button.connect_map(move |button| {
        let file = file.clone();
        let button = button.downgrade();
        let space = space.clone();
        let bar = bar.clone();
        let worker = glib::spawn_future_local(async move {
            loop {
                let info = file
                    .query_filesystem_info_future(
                        "filesystem::size,filesystem::free",
                        glib::Priority::LOW,
                    )
                    .await;
                if let Some((free, total)) = info.ok().as_ref().and_then(capacity) {
                    let free_label = format_size(free, EntryKind::File);
                    let total_label = format_size(total, EntryKind::File);
                    let fraction = (total - free) as f64 / total as f64;
                    space.set_label(&tr!(
                        "{free_label} free of {total_label}",
                        free_label,
                        total_label
                    ));
                    bar.set_fraction(fraction);
                    bar.set_visible(true);
                    if fraction >= 0.9 {
                        bar.add_css_class("low-space");
                    } else {
                        bar.remove_css_class("low-space");
                    }
                } else {
                    space.set_label(tr("Space unavailable"));
                    bar.set_visible(false);
                }
                if let Some(button) = button.upgrade() {
                    button
                        .update_property(&[gtk::accessible::Property::Description(&space.text())]);
                } else {
                    break;
                }
                glib::timeout_future(Duration::from_secs(30)).await;
            }
        });
        *pending.borrow_mut() = Some(worker);
    });
    button.connect_unmap(move |_| {
        if let Some(task) = task.borrow_mut().take() {
            task.abort();
        }
    });
    button
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_names_use_the_shortest_unique_parent_suffix() {
        let labels = recent_labels(
            &[
                "/work/design/assets",
                "/play/design/assets",
                "/photos/assets",
                "/work/notes",
            ]
            .map(VPath::from),
        );
        assert_eq!(labels[0].1.as_deref(), Some("work/design"));
        assert_eq!(labels[1].1.as_deref(), Some("play/design"));
        assert_eq!(labels[2].1.as_deref(), Some("photos"));
        assert_eq!(labels[3].1, None);
    }

    #[test]
    fn capacity_requires_valid_totals_and_recognizes_full_drives() {
        let info = gio::FileInfo::new();
        assert_eq!(capacity(&info), None);
        info.set_attribute_uint64("filesystem::size", 100);
        assert_eq!(capacity(&info), None);
        for (free, expected) in [(0, Some((0, 100))), (60, Some((60, 100))), (101, None)] {
            info.set_attribute_uint64("filesystem::free", free);
            assert_eq!(capacity(&info), expected);
        }
        info.set_attribute_uint64("filesystem::size", 0);
        info.set_attribute_uint64("filesystem::free", 0);
        assert_eq!(capacity(&info), None);
    }
}
