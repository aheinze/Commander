//! Freedesktop `org.freedesktop.FileManager1` D-Bus service and URI parsing.
//!
//! Lets external apps (browsers, IDEs, terminals) open folders, reveal files,
//! and show properties inside a running Commander window, and lets secondary
//! `commander <path>` invocations hand off to an existing window unless
//! `--new-window` is requested.

use std::path::PathBuf;

use dualpane_core::VPath;
use relm4::gtk::{gio, gio::prelude::*, glib};

pub(crate) const FILE_MANAGER_BUS_NAME: &str = "org.freedesktop.FileManager1";
pub(crate) const FILE_MANAGER_OBJECT_PATH: &str = "/org/freedesktop/FileManager1";
pub(crate) const FILE_MANAGER_INTERFACE_NAME: &str = "org.freedesktop.FileManager1";

const FILE_MANAGER_INTERFACE_XML: &str = r#"
<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
    <method name="ShowItems">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
    <method name="ShowItemProperties">
      <arg type="as" name="URIs" direction="in"/>
      <arg type="s" name="StartupId" direction="in"/>
    </method>
  </interface>
</node>
"#;

/// Requests received over `org.freedesktop.FileManager1`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExternalRequest {
    Folders(Vec<VPath>),
    Items(Vec<VPath>),
    ItemProperties(Vec<VPath>),
}

/// Active D-Bus registration kept alive for the lifetime of the application.
pub struct FileManagerDbus {
    connection: gio::DBusConnection,
    registration_id: Option<gio::RegistrationId>,
    own_app_name: Option<gio::OwnerId>,
    own_fm_name: Option<gio::OwnerId>,
}

impl Drop for FileManagerDbus {
    fn drop(&mut self) {
        if let Some(id) = self.registration_id.take() {
            let _ = self.connection.unregister_object(id);
        }
        if let Some(owner) = self.own_fm_name.take() {
            gio::bus_unown_name(owner);
        }
        if let Some(owner) = self.own_app_name.take() {
            gio::bus_unown_name(owner);
        }
    }
}

impl FileManagerDbus {
    /// Registers `/org/freedesktop/FileManager1` on the session bus and
    /// forwards incoming method calls through `on_request`. Returns `None`
    /// quietly when no session bus is available (for example in headless tests).
    pub fn register<F>(on_request: F) -> Option<Self>
    where
        F: Fn(ExternalRequest) + Send + Sync + 'static,
    {
        let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let node = gio::DBusNodeInfo::for_xml(FILE_MANAGER_INTERFACE_XML).ok()?;
        let interface = node.lookup_interface(FILE_MANAGER_INTERFACE_NAME)?;
        let registration_id = connection
            .register_object(FILE_MANAGER_OBJECT_PATH, &interface)
            .method_call(
                move |_conn, _sender, _path, _iface, method, params, invocation| {
                    let uris = extract_uris(&params);
                    let paths: Vec<VPath> =
                        uris.iter().map(|uri| uri_or_path_to_vpath(uri)).collect();
                    match method {
                        "ShowFolders" => {
                            on_request(ExternalRequest::Folders(paths));
                            invocation.return_value(None);
                        }
                        "ShowItems" => {
                            on_request(ExternalRequest::Items(paths));
                            invocation.return_value(None);
                        }
                        "ShowItemProperties" => {
                            on_request(ExternalRequest::ItemProperties(paths));
                            invocation.return_value(None);
                        }
                        _ => {
                            invocation.return_error(
                                gio::DBusError::UnknownMethod,
                                &format!("Unknown method {method}"),
                            );
                        }
                    }
                },
            )
            .build()
            .ok()?;

        let own_app_name = gio::bus_own_name_on_connection(
            &connection,
            crate::APP_ID,
            gio::BusNameOwnerFlags::NONE,
            |_conn, _name| {},
            |_conn, _name| {},
        );
        let own_fm_name = gio::bus_own_name_on_connection(
            &connection,
            FILE_MANAGER_BUS_NAME,
            gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
            |_conn, _name| {},
            |_conn, _name| {},
        );

        Some(Self {
            connection,
            registration_id: Some(registration_id),
            own_app_name: Some(own_app_name),
            own_fm_name: Some(own_fm_name),
        })
    }
}

/// Converts a `file://` URI or plain filesystem path into a [`VPath`].
pub(crate) fn uri_or_path_to_vpath(value: &str) -> VPath {
    if let Some(rest) = value
        .strip_prefix("file://localhost")
        .or_else(|| value.strip_prefix("file://"))
    {
        return VPath::from(decode_percent_path(rest));
    }
    VPath::from(PathBuf::from(value))
}

fn decode_percent_path(input: &str) -> PathBuf {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(OsString::from_vec(out))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(&out).into_owned())
    }
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Encodes a [`VPath`] as a `file://` URI for D-Bus calls.
pub(crate) fn vpath_to_file_uri(path: &VPath) -> String {
    gio::File::for_path(path.as_path()).uri().to_string()
}

/// Attempts to forward opened paths/items to an already running Commander
/// instance over the session D-Bus. Returns `true` if a running instance
/// accepted the request.
pub(crate) fn try_forward_to_running_instance(folders: &[VPath], reveal: Option<&VPath>) -> bool {
    let Ok(connection) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    let (method, uris): (&str, Vec<String>) = if let Some(item) = reveal {
        ("ShowItems", vec![vpath_to_file_uri(item)])
    } else if !folders.is_empty() {
        (
            "ShowFolders",
            folders.iter().map(vpath_to_file_uri).collect(),
        )
    } else {
        ("ShowFolders", Vec::new())
    };
    let params = glib::Variant::tuple_from_iter([
        uris.into_iter().collect::<Vec<String>>().to_variant(),
        String::new().to_variant(),
    ]);
    connection
        .call_sync(
            Some(crate::APP_ID),
            FILE_MANAGER_OBJECT_PATH,
            FILE_MANAGER_INTERFACE_NAME,
            method,
            Some(&params),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            1_500,
            gio::Cancellable::NONE,
        )
        .is_ok()
}

fn extract_uris(params: &glib::Variant) -> Vec<String> {
    params
        .try_child_get::<Vec<String>>(0)
        .ok()
        .flatten()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn introspection_xml_declares_file_manager_methods() {
        let node = gio::DBusNodeInfo::for_xml(FILE_MANAGER_INTERFACE_XML).expect("valid xml");
        let iface = node
            .lookup_interface(FILE_MANAGER_INTERFACE_NAME)
            .expect("interface");
        assert!(iface.lookup_method("ShowFolders").is_some());
        assert!(iface.lookup_method("ShowItems").is_some());
        assert!(iface.lookup_method("ShowItemProperties").is_some());
    }

    #[test]
    fn decodes_file_uris_and_preserves_plain_paths() {
        assert_eq!(
            uri_or_path_to_vpath("file:///tmp/my%20folder/a%23b.txt"),
            VPath::from("/tmp/my folder/a#b.txt")
        );
        assert_eq!(
            uri_or_path_to_vpath("file://localhost/var/log"),
            VPath::from("/var/log")
        );
        assert_eq!(
            uri_or_path_to_vpath("/home/user"),
            VPath::from("/home/user")
        );
    }
}
