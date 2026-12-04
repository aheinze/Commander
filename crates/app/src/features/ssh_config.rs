//! Pure-Rust `~/.ssh/config` host discovery and GVfs SFTP → SSH target parsing.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use dualpane_core::VPath;
use relm4::gtk::gio::{self, prelude::*};

/// One concrete host entry discovered from `~/.ssh/config`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SshHostConfig {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
}

impl SshHostConfig {
    /// Returns the effective host to connect to (`HostName` if set, otherwise `alias`).
    pub fn effective_host(&self) -> &str {
        self.hostname.as_deref().unwrap_or(&self.alias)
    }

    /// Formats a display label for dropdowns and the command palette.
    pub fn display_label(&self) -> String {
        let mut detail = String::new();
        if let Some(user) = &self.user {
            detail.push_str(user);
            detail.push('@');
        }
        detail.push_str(self.effective_host());
        if let Some(port) = self.port
            && port != 22
        {
            detail.push(':');
            detail.push_str(&port.to_string());
        }
        if detail == self.alias {
            self.alias.clone()
        } else {
            format!("{} ({detail})", self.alias)
        }
    }

    /// Builds an `sftp://` URI suitable for Commander's remote connection flow.
    pub fn to_sftp_uri(&self) -> String {
        let mut uri = String::from("sftp://");
        if let Some(user) = &self.user {
            uri.push_str(user);
            uri.push('@');
        }
        uri.push_str(self.effective_host());
        if let Some(port) = self.port
            && port != 22
        {
            uri.push(':');
            uri.push_str(&port.to_string());
        }
        uri.push('/');
        uri
    }
}

/// Discovers concrete hosts from `~/.ssh/config` (and included files).
pub fn discover_hosts() -> Vec<SshHostConfig> {
    let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) else {
        return Vec::new();
    };
    let config = PathBuf::from(home).join(".ssh/config");
    discover_hosts_from(&config)
}

/// Parses an OpenSSH config file (following `Include` directives up to depth 4).
pub fn discover_hosts_from(path: &Path) -> Vec<SshHostConfig> {
    let mut visited = BTreeSet::new();
    let mut out = Vec::new();
    parse_file(path, 0, &mut visited, &mut out);
    // Deduplicate by alias keeping first declaration (OpenSSH first-match semantics).
    let mut seen = BTreeSet::new();
    out.retain(|host| seen.insert(host.alias.clone()));
    out
}

fn parse_file(
    path: &Path,
    depth: usize,
    visited: &mut BTreeSet<PathBuf>,
    out: &mut Vec<SshHostConfig>,
) {
    if depth > 4 {
        return;
    }
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canonical) {
        return;
    }
    let Ok(contents) = fs::read_to_string(path) else {
        return;
    };
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut active_indices: Vec<usize> = Vec::new();

    for raw_line in contents.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let Some((keyword, value)) = split_directive(line) else {
            continue;
        };
        if keyword.eq_ignore_ascii_case("Include") {
            for token in value.split_whitespace() {
                for included in expand_include(base_dir, token) {
                    parse_file(&included, depth + 1, visited, out);
                }
            }
            continue;
        }
        if keyword.eq_ignore_ascii_case("Match") {
            active_indices.clear();
            continue;
        }
        if keyword.eq_ignore_ascii_case("Host") {
            active_indices.clear();
            for pattern in value.split_whitespace() {
                if pattern.starts_with('!') || pattern.contains('*') || pattern.contains('?') {
                    continue;
                }
                let index = out.len();
                out.push(SshHostConfig {
                    alias: pattern.to_owned(),
                    hostname: None,
                    user: None,
                    port: None,
                    identity_file: None,
                });
                active_indices.push(index);
            }
            continue;
        }
        for &index in &active_indices {
            let entry = &mut out[index];
            if keyword.eq_ignore_ascii_case("HostName") && entry.hostname.is_none() {
                entry.hostname = Some(unquote(value).to_owned());
            } else if keyword.eq_ignore_ascii_case("User") && entry.user.is_none() {
                entry.user = Some(unquote(value).to_owned());
            } else if keyword.eq_ignore_ascii_case("Port") && entry.port.is_none() {
                entry.port = unquote(value).parse::<u16>().ok();
            } else if keyword.eq_ignore_ascii_case("IdentityFile") && entry.identity_file.is_none()
            {
                entry.identity_file = Some(unquote(value).to_owned());
            }
        }
    }
}

fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let split_at = line.find(|ch: char| ch.is_whitespace() || ch == '=')?;
    let key = line[..split_at].trim();
    let rest = line[split_at..].trim_start_matches([' ', '\t', '=']).trim();
    (!key.is_empty() && !rest.is_empty()).then_some((key, rest))
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

fn expand_include(base_dir: &Path, pattern: &str) -> Vec<PathBuf> {
    let expanded = if let Some(rest) = pattern.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(rest))
            .unwrap_or_else(|| PathBuf::from(pattern))
    } else {
        let p = PathBuf::from(pattern);
        if p.is_absolute() { p } else { base_dir.join(p) }
    };
    if let Some(name) = expanded.file_name().and_then(|n| n.to_str())
        && name.contains('*')
        && let Some(parent) = expanded.parent()
        && let Ok(entries) = fs::read_dir(parent)
    {
        let (prefix, suffix) = name.split_once('*').unwrap_or(("", ""));
        let mut matched: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|candidate| {
                candidate.is_file()
                    && candidate
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(prefix) && n.ends_with(suffix))
            })
            .collect();
        matched.sort();
        return matched;
    }
    if expanded.is_file() {
        vec![expanded]
    } else {
        Vec::new()
    }
}

/// Target connection parameters for launching an SSH terminal from an SFTP pane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SftpTerminalTarget {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub remote_dir: String,
}

impl SftpTerminalTarget {
    /// Builds a POSIX-safe shell command that changes into `remote_dir` and
    /// execs the user's login shell.
    pub fn remote_shell_command(&self) -> String {
        let quoted = posix_single_quote(&self.remote_dir);
        format!("cd {quoted} 2>/dev/null; exec \"${{SHELL:-/bin/sh}}\" -l")
    }
}

/// Extracts SSH connection details and remote directory from a GVfs SFTP path.
pub fn parse_gvfs_sftp_target(path: &VPath) -> Option<SftpTerminalTarget> {
    if !crate::gvfs_fs::under_gvfs(path) {
        return None;
    }
    let file = gio::File::for_path(path.as_path());
    if !file.is_native()
        && file.uri_scheme().as_deref() == Some("sftp")
        && let Some(parsed) = parse_sftp_uri(&file.uri())
    {
        return Some(parsed);
    }
    // Fallback: parse GVfs FUSE folder name `.../gvfs/sftp:host=...,user=...,port=.../<path>`
    parse_gvfs_fuse_sftp_path(path.as_path())
}

fn parse_sftp_uri(uri: &str) -> Option<SftpTerminalTarget> {
    let rest = uri.strip_prefix("sftp://")?;
    let (authority, raw_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (user, host_port) = match authority.rsplit_once('@') {
        Some((user, hp)) if !user.is_empty() => (Some(user.to_owned()), hp),
        _ => (None, authority),
    };
    let (host, port) = if let Some(rest) = host_port.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        (addr.to_owned(), port)
    } else if let Some((h, p)) = host_port.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        (h.to_owned(), Some(port))
    } else {
        (host_port.to_owned(), None)
    };
    if host.is_empty() {
        return None;
    }
    let remote_dir =
        crate::file_manager_dbus::uri_or_path_to_vpath(&format!("file://{raw_path}")).to_string();
    Some(SftpTerminalTarget {
        host,
        user,
        port,
        remote_dir: if remote_dir.is_empty() {
            "/".to_owned()
        } else {
            remote_dir
        },
    })
}

fn parse_gvfs_fuse_sftp_path(path: &Path) -> Option<SftpTerminalTarget> {
    let mut mount_name = None;
    let mut suffix = PathBuf::new();
    for component in path.components() {
        if mount_name.is_some() {
            suffix.push(component);
        } else if let Some(text) = component.as_os_str().to_str()
            && text.starts_with("sftp:")
        {
            mount_name = Some(text.to_owned());
        }
    }
    let spec = mount_name?.strip_prefix("sftp:")?.to_owned();
    let mut host = None;
    let mut user = None;
    let mut port = None;
    for pair in spec.split(',') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "host" => host = Some(v.to_owned()),
                "user" => user = Some(v.to_owned()),
                "port" => port = v.parse::<u16>().ok(),
                _ => {}
            }
        }
    }
    let host = host.filter(|h| !h.is_empty())?;
    let remote_dir = if suffix.as_os_str().is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", suffix.to_string_lossy())
    };
    Some(SftpTerminalTarget {
        host,
        user,
        port,
        remote_dir,
    })
}

fn posix_single_quote(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('\'');
    for ch in input.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_config_with_includes_and_skips_wildcards() {
        let fixture = tempfile::tempdir().unwrap();
        let conf_d = fixture.path().join("config.d");
        fs::create_dir_all(&conf_d).unwrap();
        fs::write(
            conf_d.join("prod.conf"),
            "Host prod\n    HostName 10.0.0.5\n    User deploy\n    Port 2222\n",
        )
        .unwrap();
        let main = fixture.path().join("config");
        fs::write(
            &main,
            "Include config.d/*.conf\n\nHost *\n    ServerAliveInterval 60\n\nHost staging !staging-old\n    HostName staging.example.com # comment\n    User admin\n",
        )
        .unwrap();

        let hosts = discover_hosts_from(&main);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].alias, "prod");
        assert_eq!(hosts[0].to_sftp_uri(), "sftp://deploy@10.0.0.5:2222/");
        assert_eq!(hosts[1].alias, "staging");
        assert_eq!(hosts[1].to_sftp_uri(), "sftp://admin@staging.example.com/");
    }

    #[test]
    fn parses_sftp_uris_and_fuse_paths_for_ssh_terminal() {
        let parsed = parse_sftp_uri("sftp://artur@example.com:2200/var/www/my%20site").unwrap();
        assert_eq!(parsed.host, "example.com");
        assert_eq!(parsed.user.as_deref(), Some("artur"));
        assert_eq!(parsed.port, Some(2200));
        assert_eq!(parsed.remote_dir, "/var/www/my site");
        assert!(
            parsed
                .remote_shell_command()
                .contains("cd '/var/www/my site'")
        );

        let fuse = parse_gvfs_fuse_sftp_path(Path::new(
            "/run/user/1000/gvfs/sftp:host=box.lan,port=2222,user=ops/srv/app",
        ))
        .unwrap();
        assert_eq!(fuse.host, "box.lan");
        assert_eq!(fuse.user.as_deref(), Some("ops"));
        assert_eq!(fuse.port, Some(2222));
        assert_eq!(fuse.remote_dir, "/srv/app");
    }
}
