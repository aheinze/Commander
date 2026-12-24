//! Pure-Rust `~/.ssh/config` host discovery and GVfs SFTP → SSH target parsing.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use dualpane_core::VPath;
use relm4::gtk::gio::{self, prelude::*};
use relm4::gtk::glib;

/// One concrete host entry discovered from `~/.ssh/config`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SshHostConfig {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// ssh finds some of the settings, such as a key or a jump host, only when
    /// it is given the alias.
    pub needs_alias: bool,
}

impl SshHostConfig {
    /// Returns the effective host to connect to (`HostName` if set, otherwise `alias`).
    pub fn effective_host(&self) -> &str {
        self.hostname.as_deref().unwrap_or(&self.alias)
    }

    /// Returns the host for an address. GVfs and the terminal pass it to ssh,
    /// which then applies the entry's settings if it is the alias.
    pub fn connect_host(&self) -> &str {
        // GVfs turns capitals into small letters, and ssh tells them apart.
        let usable = self
            .alias
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'));
        if self.needs_alias && usable {
            &self.alias
        } else {
            self.effective_host()
        }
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
        let port = self.port.filter(|&port| port != 22).map_or(-1, i32::from);
        glib::Uri::build_with_user(
            glib::UriFlags::NONE,
            "sftp",
            self.user.as_deref(),
            None,
            None,
            Some(self.connect_host()),
            port,
            "/",
            None,
            None,
        )
        .to_str()
        .into()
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
    let mut parser = Parser {
        folder: path.parent().unwrap_or_else(|| Path::new(".")),
        visited: BTreeSet::new(),
        hosts: Vec::new(),
        patterns: Vec::new(),
    };
    parser.parse_file(path, 0);
    let Parser {
        mut hosts,
        patterns,
        ..
    } = parser;
    for host in &mut hosts {
        // `Host web-*` with a jump host does not apply to the address in `HostName`.
        host.needs_alias = host.needs_alias
            || patterns.iter().any(|patterns| {
                matches_host(patterns, &host.alias)
                    && !matches_host(patterns, host.effective_host())
            });
    }
    hosts
}

struct Parser<'a> {
    /// Relative includes start here, also those in included files.
    folder: &'a Path,
    visited: BTreeSet<PathBuf>,
    hosts: Vec<SshHostConfig>,
    /// The `Host` lines with wildcards.
    patterns: Vec<Vec<String>>,
}

impl Parser<'_> {
    fn parse_file(&mut self, path: &Path, depth: usize) {
        if depth > 4 {
            return;
        }
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !self.visited.insert(canonical) {
            return;
        }
        let Ok(contents) = fs::read_to_string(path) else {
            return;
        };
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
                for token in split_tokens(value) {
                    for included in expand_include(self.folder, &token) {
                        self.parse_file(&included, depth + 1);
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
                let tokens = split_tokens(value);
                for alias in &tokens {
                    if alias.starts_with('!') || is_pattern(alias) {
                        continue;
                    }
                    // Like ssh, add later settings for the same alias to the first ones.
                    let known = self.hosts.iter().position(|host| host.alias == *alias);
                    active_indices.push(known.unwrap_or_else(|| {
                        self.hosts.push(SshHostConfig {
                            alias: alias.clone(),
                            hostname: None,
                            user: None,
                            port: None,
                            needs_alias: false,
                        });
                        self.hosts.len() - 1
                    }));
                }
                if tokens.iter().any(|token| is_pattern(token)) {
                    self.patterns.push(tokens);
                }
                continue;
            }
            for &index in &active_indices {
                let entry = &mut self.hosts[index];
                if keyword.eq_ignore_ascii_case("HostName") {
                    if entry.hostname.is_none() {
                        entry.hostname = Some(unquote(value).to_owned());
                        // ssh fills in tokens such as `%h.example.com`.
                        entry.needs_alias |= value.contains('%');
                    }
                } else if keyword.eq_ignore_ascii_case("User") {
                    entry.user.get_or_insert_with(|| unquote(value).to_owned());
                } else if keyword.eq_ignore_ascii_case("Port") {
                    entry.port = entry.port.or_else(|| unquote(value).parse::<u16>().ok());
                } else {
                    entry.needs_alias = true;
                }
            }
        }
    }
}

fn is_pattern(token: &str) -> bool {
    token.contains(['*', '?'])
}

/// Whether a `Host` line applies to `host`.
fn matches_host(patterns: &[String], host: &str) -> bool {
    let mut matched = false;
    for pattern in patterns {
        if let Some(excluded) = pattern.strip_prefix('!') {
            if wildcard_match(excluded, host) {
                return false;
            }
        } else {
            matched |= wildcard_match(pattern, host);
        }
    }
    matched
}

/// Matches `*` and `?`, as ssh does for hosts and includes.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    // Where the last `*` was, and how far its text reaches.
    let mut star = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(&c) if c == '?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((at, reached)) = star else {
                    return false;
                };
                star = Some((at, reached + 1));
                p = at + 1;
                t = reached + 1;
            }
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// Splits a value at spaces outside of quotes.
fn split_tokens(value: &str) -> Vec<String> {
    shlex::split(value).unwrap_or_else(|| value.split_whitespace().map(str::to_owned).collect())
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

fn expand_include(folder: &Path, pattern: &str) -> Vec<PathBuf> {
    let expanded = match pattern.strip_prefix("~/") {
        Some(rest) => match std::env::var_os("HOME") {
            Some(home) => PathBuf::from(home).join(rest),
            None => return Vec::new(),
        },
        // An absolute pattern replaces the folder.
        None => folder.join(pattern),
    };
    let mut paths = vec![PathBuf::new()];
    for part in expanded.components() {
        let name = part.as_os_str();
        let Some(pattern) = name.to_str().filter(|name| is_pattern(name)) else {
            for path in &mut paths {
                path.push(name);
            }
            continue;
        };
        paths = paths
            .iter()
            .filter_map(|path| fs::read_dir(path).ok())
            .flat_map(|entries| entries.flatten())
            .filter(|entry| {
                entry.file_name().to_str().is_some_and(|name| {
                    name.starts_with('.') == pattern.starts_with('.')
                        && wildcard_match(pattern, name)
                })
            })
            .map(|entry| entry.path())
            .collect();
    }
    paths.retain(|path| path.is_file());
    paths.sort();
    paths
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
        Some((user, hp)) if !user.is_empty() => (Some(decoded(user)), hp),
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

/// Undoes the escapes of an address, such as `%40` for an `@` in a user name.
fn decoded(value: &str) -> String {
    glib::Uri::unescape_string(value, None::<&str>).map_or_else(|| value.to_owned(), Into::into)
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
                "host" => host = Some(decoded(v)),
                "user" => user = Some(decoded(v)),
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
    fn includes_are_found_as_ssh_finds_them() {
        let fixture = tempfile::tempdir().unwrap();
        let write = |path: &str, contents: &str| {
            let path = fixture.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        };
        // Relative to the folder of the main file, also from an included one.
        write(
            "config",
            "Include conf.d/first \"my hosts/work\" sets/*/config\nHost last\n",
        );
        write("conf.d/first", "Include conf.d/second\nHost first\n");
        write("conf.d/second", "Host second\n");
        write("my hosts/work", "Host work\n");
        write("sets/a/config", "Host set-a\n");
        write("sets/b/config", "Host set-b\n");
        write("sets/.hidden/config", "Host hidden\n");
        let hosts = discover_hosts_from(&fixture.path().join("config"));
        let aliases: Vec<_> = hosts.iter().map(|host| host.alias.as_str()).collect();
        assert_eq!(
            aliases,
            ["second", "first", "work", "set-a", "set-b", "last"]
        );
    }

    #[test]
    fn hosts_with_settings_for_ssh_are_addressed_by_their_alias() {
        let fixture = tempfile::tempdir().unwrap();
        let config = fixture.path().join("config");
        fs::write(
            &config,
            "Host plain\n  HostName 10.0.0.1\n  User me@corp\n\
             Host key\n  HostName 10.0.0.2\n  User deploy\n  Port 2222\n  IdentityFile ~/.ssh/work\n\
             Host jump\n  HostName 10.0.0.3\n\
             Host inner-web\n  HostName 10.0.0.4\n\
             Host inner-open\n  HostName 10.0.0.5\n\
             Host token\n  HostName %h.example.com\n\
             Host Capital\n  HostName 10.0.0.6\n  IdentityFile ~/.ssh/work\n\
             Host jump\n  HostName ignored\n  ProxyJump gateway\n\
             Host inner-* !inner-open\n  ProxyJump gateway\n\
             Host *\n  ServerAliveInterval 60\n",
        )
        .unwrap();
        let hosts = discover_hosts_from(&config);
        let addresses: Vec<_> = hosts.iter().map(SshHostConfig::to_sftp_uri).collect();
        assert_eq!(
            addresses,
            [
                "sftp://me%40corp@10.0.0.1/",
                "sftp://deploy@key:2222/",
                "sftp://jump/",
                "sftp://inner-web/",
                "sftp://10.0.0.5/",
                "sftp://token/",
                // GVfs would ask ssh for “capital”, which it does not know.
                "sftp://10.0.0.6/",
            ]
        );
        assert_eq!(hosts[1].display_label(), "key (deploy@10.0.0.2:2222)");
        assert_eq!(hosts[2].display_label(), "jump (10.0.0.3)");
    }

    #[test]
    fn wildcards_match_like_in_ssh() {
        for (pattern, text, expected) in [
            ("*", "", true),
            ("*.conf", "a.conf", true),
            ("*.conf", ".conf", true),
            ("a*a", "a", false),
            ("a*b*c", "axxbyybzc", true),
            ("a*b*c", "axxbyybz", false),
            ("web-??", "web-01", true),
            ("web-??", "web-1", false),
            ("10.0.*", "10.0.0.1", true),
            ("", "a", false),
        ] {
            assert_eq!(wildcard_match(pattern, text), expected, "{pattern} {text}");
        }
    }

    #[test]
    fn terminals_use_the_plain_user_name() {
        let parsed = parse_sftp_uri("sftp://me%40corp.example@host/srv").unwrap();
        assert_eq!(parsed.user.as_deref(), Some("me@corp.example"));
        assert_eq!(parsed.host, "host");
        let fuse = parse_gvfs_fuse_sftp_path(Path::new(
            "/run/user/1000/gvfs/sftp:host=host,user=me%40corp.example/srv/100%25",
        ))
        .unwrap();
        assert_eq!(fuse.user.as_deref(), Some("me@corp.example"));
        assert_eq!(fuse.remote_dir, "/srv/100%25");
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
