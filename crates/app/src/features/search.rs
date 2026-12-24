//! Bounded recursive search. Recoverable filesystem errors retain useful results.

use dualpane_core::{tr, tr_n};
use std::collections::BTreeMap;
use std::io::Read;

use dualpane_core::{CancelToken, EntryKind, VPath};
use dualpane_vfs::Vfs;
use regex::Regex;

const MAX_SEARCH_RESULTS: usize = 10_000;
pub const MAX_CONTENT_BYTES: u64 = 64 * 1_024 * 1_024;
const READ_BUFFER_SIZE: usize = 128 * 1_024;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SearchOptions {
    pub query: String,
    pub search_content: bool,
    pub case_sensitive: bool,
    pub include_hidden: bool,
    pub max_depth: Option<usize>,
    pub max_content_bytes: u64,
    pub regex: bool,
    pub wildcards: bool,
    pub extension: Option<String>,
    pub kind: Option<EntryKind>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub modified_days: Option<i64>,
    /// Include link entries; directory links are never followed.
    pub include_symlinks: bool,
    pub include_ignored: bool,
    pub tag: Option<String>,
    #[serde(skip)]
    pub tag_map: BTreeMap<String, String>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            search_content: false,
            case_sensitive: false,
            include_hidden: false,
            max_depth: None,
            max_content_bytes: 8 * 1_024 * 1_024,
            regex: false,
            wildcards: false,
            extension: None,
            kind: None,
            min_size: None,
            max_size: None,
            modified_days: None,
            include_symlinks: true,
            include_ignored: false,
            tag: None,
            tag_map: BTreeMap::new(),
        }
    }
}

/// Zero-based character coordinates, as in GtkTextBuffer, even for
/// multibyte matches. Only the displayed excerpt is retained.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContentMatch {
    pub line: i32,
    pub column: i32,
    pub length: i32,
    pub before: String,
    pub text: String,
    pub after: String,
}

fn excerpt(text: &str, pattern: &Regex, first_line: i32) -> Option<std::sync::Arc<ContentMatch>> {
    let hit = pattern.find(text)?;
    let prefix = &text[..hit.start()];
    let line = first_line + prefix.bytes().filter(|b| *b == b'\n').count() as i32;
    let left = prefix.rsplit_once('\n').map_or(prefix, |(_, end)| end);
    let column = left.chars().count() as i32;
    let start = left.char_indices().rev().nth(47).map_or(0, |(i, _)| i);
    let right = &text[hit.end()..];
    let length = hit.as_str().chars().count() as i32;
    let clean = |s: &str| {
        s.chars()
            .take_while(|c| !matches!(c, '\n' | '\r'))
            .take(100)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
    };
    let mut matched = clean(hit.as_str());
    if matched.chars().count() < length as usize {
        matched.push('…');
    }
    let mut before = clean(&left[start..]);
    if start > 0 {
        before.insert(0, '…');
    }
    Some(std::sync::Arc::new(ContentMatch {
        line,
        column,
        length,
        before,
        text: matched,
        after: clean(right),
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchHit {
    pub path: VPath,
    pub kind: EntryKind,
    pub size: u64,
    /// Byte range within the displayed path. A file can match both ways.
    pub path_match: Option<std::ops::Range<usize>>,
    pub content_match: Option<std::sync::Arc<ContentMatch>>,
}

#[derive(Clone, Debug, Default)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    pub skipped_entries: usize,
    pub first_error: Option<String>,
    pub limit_reached: bool,
}

impl SearchResults {
    fn skip(&mut self, error: impl ToString) {
        self.skipped_entries += 1;
        if self.first_error.is_none() {
            self.first_error = Some(error.to_string());
        }
    }

    pub fn summary(&self) -> String {
        let mut summary = match self.hits.len() {
            0 => tr("No matching files").to_owned(),
            count => tr_n!(count, "{count} result", "{count} results"),
        };
        if self.limit_reached {
            summary.push_str(tr(" · Result limit reached; narrow your search"));
        }
        match self.skipped_entries {
            0 => {}
            count => summary.push_str(&tr_n!(
                count,
                " · {count} item could not be searched",
                " · {count} items could not be searched"
            )),
        }
        summary
    }
}

#[cfg(test)]
pub(super) fn recursive_search(
    vfs: &dyn Vfs,
    root: &VPath,
    options: &SearchOptions,
    cancel: &CancelToken,
) -> Result<SearchResults, String> {
    stream_search(vfs, root, options, cancel, |_| {})
}

pub(super) fn wildcard_pattern(query: &str) -> String {
    // Match whole path components. A pattern without / matches the basename.
    let mut pattern = String::from(r"(?:^|/)");
    let mut chars = query.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.next_if_eq(&'*').is_some() => {
                if chars.next_if_eq(&'/').is_some() {
                    pattern.push_str("(?:.*/)?");
                } else {
                    pattern.push_str(".*");
                }
            }
            '*' => pattern.push_str("[^/]*"),
            '?' => pattern.push_str("[^/]"),
            c => pattern.push_str(&regex::escape(&c.to_string())),
        }
    }
    pattern.push_str(r"\z");
    pattern
}

fn wildcard_matcher(query: &str, case_sensitive: bool) -> Result<Regex, String> {
    regex::RegexBuilder::new(&wildcard_pattern(query))
        .case_insensitive(!case_sensitive)
        .dot_matches_new_line(true)
        .build()
        .map_err(|error| error.to_string())
}

impl SearchOptions {
    pub fn pattern(&self) -> Result<Regex, String> {
        if self.wildcards && (self.regex || self.search_content) {
            return Err(tr("Wildcards apply to file and folder names only").to_owned());
        }
        if self.query.trim().is_empty() && self.tag.is_none() {
            return Err(tr("Enter a name, path, or content query").to_owned());
        }
        if self
            .min_size
            .zip(self.max_size)
            .is_some_and(|(min, max)| min > max)
        {
            return Err(tr("Minimum size must not exceed maximum size").to_owned());
        }
        if self.search_content && !(1..=MAX_CONTENT_BYTES).contains(&self.max_content_bytes) {
            return Err(tr("Content scan limit must be between 1 byte and 64 MiB").to_owned());
        }
        if self.wildcards {
            wildcard_matcher(&self.query, self.case_sensitive)
        } else {
            let pattern = if self.regex {
                self.query.clone()
            } else {
                regex::escape(&self.query)
            };
            regex::RegexBuilder::new(&pattern)
                .case_insensitive(!self.case_sensitive)
                .build()
                .map_err(|error| tr!("Invalid regular expression: {error}", error))
        }
    }
}

/// Matches the name first, then the path below the searched folder, whose own
/// location is not part of the search. The range counts from the start of `shown`.
fn find_in_path(
    pattern: &Regex,
    shown: &str,
    below_root: usize,
    options: &SearchOptions,
) -> Option<std::ops::Range<usize>> {
    let name = shown.rfind('/').map_or(0, |separator| separator + 1);
    [name, below_root].into_iter().find_map(|start| {
        let hit = pattern.find(shown.get(start..)?)?;
        // The wildcard pattern consumes a leading path separator.
        let separator = usize::from(options.wildcards && hit.as_str().starts_with('/'));
        Some(start + hit.start() + separator..start + hit.end())
    })
}

pub fn stream_search(
    vfs: &dyn Vfs,
    root: &VPath,
    options: &SearchOptions,
    cancel: &CancelToken,
    mut publish: impl FnMut(&[SearchHit]),
) -> Result<SearchResults, String> {
    check_cancelled(cancel)?;
    let pattern = options.pattern()?;
    let modified_after = options.modified_days.map(|days| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        now.saturating_sub(days.saturating_mul(86400))
    });
    let mut results = SearchResults::default();
    let mut content = if options.search_content && !options.query.trim().is_empty() {
        Some(ContentSearch::new(options, &pattern)?)
    } else {
        None
    };
    let shown_root = root.to_string();
    let below_root = shown_root.len() + usize::from(!shown_root.ends_with('/'));
    let mut sent = 0;
    let mut last_batch = std::time::Instant::now();
    let mut pending = vec![(root.clone(), 0_usize)];
    'directories: while let Some((directory, depth)) = pending.pop() {
        check_cancelled(cancel)?;
        let entries = match vfs.read_dir(&directory, cancel) {
            Ok(entries) => entries,
            Err(error) => {
                check_cancelled(cancel)?;
                if directory == *root {
                    return Err(tr!(
                        "Could not search {directory}: {error}",
                        directory,
                        error
                    ));
                }
                results.skip(error);
                continue;
            }
        };
        for entry in entries {
            check_cancelled(cancel)?;
            if sent < results.hits.len()
                && (results.hits.len() - sent >= 128 || last_batch.elapsed().as_millis() >= 60)
            {
                publish(&results.hits[sent..]);
                sent = results.hits.len();
                last_batch = std::time::Instant::now();
                check_cancelled(cancel)?;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    results.skip(error);
                    continue;
                }
            };
            if !options.include_hidden && entry.name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            if !options.include_ignored
                && matches!(
                    entry.name().to_str(),
                    Some(".git" | ".hg" | ".svn" | "node_modules" | "target" | ".cache")
                )
            {
                continue;
            }
            if entry.kind() == EntryKind::Symlink && !options.include_symlinks {
                continue;
            }
            let path = directory.join_name(entry.name());
            // Traverse folders regardless of the result filters (e.g. *.rs).
            if entry.kind() == EntryKind::Directory
                && options.max_depth.is_none_or(|limit| depth < limit)
            {
                pending.push((path.clone(), depth + 1));
            }
            if options.kind.is_some_and(|kind| kind != entry.kind()) {
                continue;
            }
            if let Some(expected_tag) = options.tag.as_deref()
                && options
                    .tag_map
                    .get(&path.to_storage_string())
                    .map(String::as_str)
                    != Some(expected_tag)
            {
                continue;
            }
            if options.extension.as_ref().is_some_and(|expected| {
                !path
                    .as_path()
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        extension.eq_ignore_ascii_case(expected.trim_start_matches('.'))
                    })
            }) {
                continue;
            }
            let metadata = match vfs.stat(&path, false) {
                Ok(metadata) => metadata,
                Err(error) => {
                    results.skip(error);
                    continue;
                }
            };
            if options.min_size.is_some_and(|min| metadata.size < min)
                || options.max_size.is_some_and(|max| metadata.size > max)
                || modified_after.is_some_and(|min| {
                    metadata
                        .modified
                        .is_none_or(|modified| modified.seconds < min)
                })
            {
                continue;
            }
            let path_match = find_in_path(&pattern, &path.to_string(), below_root, options);
            // Check contents even if the filename matched. Keep the path hit
            // when reading fails, and never open devices, sockets or symlinks.
            let content_match = if let Some(search) = content.as_mut()
                && metadata.kind == EntryKind::File
                && entry.kind() == EntryKind::File
                && metadata.size <= options.max_content_bytes
            {
                match search.contains(vfs, &path, options.max_content_bytes, cancel) {
                    Ok(found) => found,
                    Err(error) => {
                        check_cancelled(cancel)?;
                        results.skip(tr!("Could not read {path}: {error}", path, error));
                        None
                    }
                }
            } else {
                None
            };
            if path_match.is_some() || content_match.is_some() {
                results.hits.push(SearchHit {
                    path,
                    kind: entry.kind(),
                    size: metadata.size,
                    path_match,
                    content_match,
                });
                if results.hits.len() >= MAX_SEARCH_RESULTS {
                    results.limit_reached = true;
                    break 'directories;
                }
            }
        }
    }
    check_cancelled(cancel)?;
    if sent < results.hits.len() {
        publish(&results.hits[sent..]);
        check_cancelled(cancel)?;
    }
    results
        .hits
        .sort_by(|left, right| left.path.cmp(&right.path));
    Ok(results)
}

/// Lists all existing items across the filesystem that carry `tag_color`.
pub fn search_tagged_files(
    vfs: &dyn Vfs,
    tags: &BTreeMap<String, String>,
    tag_color: &str,
) -> SearchResults {
    let mut results = SearchResults::default();
    for (stored_path, color) in tags {
        if color != tag_color {
            continue;
        }
        let path = VPath::from_storage_string(stored_path);
        match vfs.stat(&path, false) {
            Ok(metadata) => results.hits.push(SearchHit {
                path,
                kind: metadata.kind,
                size: metadata.size,
                path_match: None,
                content_match: None,
            }),
            Err(error) => results.skip(error),
        }
    }
    results
        .hits
        .sort_by(|left, right| left.path.cmp(&right.path));
    results
}

fn check_cancelled(cancel: &CancelToken) -> Result<(), String> {
    cancel
        .check()
        .map_err(|_| tr("Search cancelled").to_owned())
}

// Use ripgrep's streaming engine directly on the VFS reader, including
// remote files. Keep whole-file matching for regex anchors and multiline input.
struct ContentSearch<'a> {
    searcher: grep_searcher::Searcher,
    literal: Option<grep_regex::RegexMatcher>,
    pattern: &'a Regex,
}

impl<'a> ContentSearch<'a> {
    fn new(options: &SearchOptions, pattern: &'a Regex) -> Result<Self, String> {
        let literal = if !options.regex && !options.query.contains('\n') {
            Some(
                grep_regex::RegexMatcherBuilder::new()
                    .case_insensitive(!options.case_sensitive)
                    .fixed_strings(true)
                    .build(&options.query)
                    .map_err(|error| error.to_string())?,
            )
        } else {
            None
        };
        Ok(Self {
            searcher: grep_searcher::SearcherBuilder::new()
                .line_number(true)
                .bom_sniffing(false)
                .build(),
            literal,
            pattern,
        })
    }

    fn contains(
        &mut self,
        vfs: &dyn Vfs,
        path: &VPath,
        max_bytes: u64,
        cancel: &CancelToken,
    ) -> Result<Option<std::sync::Arc<ContentMatch>>, String> {
        check_cancelled(cancel)?;
        let mut reader = CheckedReader {
            inner: vfs
                .open_read(path)
                .map_err(|error| error.to_string())?
                .take(max_bytes),
            cancel,
        };
        // Probe before returning an early match, even on a short network read.
        let mut prefix = Vec::with_capacity(8192);
        reader
            .by_ref()
            .take(8192)
            .read_to_end(&mut prefix)
            .map_err(|e| e.to_string())?;
        if prefix.contains(&0) {
            return Ok(None);
        }
        let found = if let Some(matcher) = &self.literal {
            let mut found = None;
            self.searcher
                .search_reader(
                    matcher,
                    prefix.as_slice().chain(reader),
                    grep_searcher::sinks::Bytes(|line, bytes| {
                        found = excerpt(
                            &String::from_utf8_lossy(bytes),
                            self.pattern,
                            line.saturating_sub(1) as i32,
                        );
                        Ok(false)
                    }),
                )
                .map_err(|e| e.to_string())?;
            found
        } else {
            reader.read_to_end(&mut prefix).map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&prefix);
            excerpt(&text, self.pattern, 0)
        };
        check_cancelled(cancel)?;
        Ok(found)
    }
}

struct CheckedReader<'a, R> {
    inner: R,
    cancel: &'a CancelToken,
}

impl<R: Read> Read for CheckedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::other(tr("Search cancelled")));
        }
        let len = buf.len().min(READ_BUFFER_SIZE);
        self.inner.read(&mut buf[..len])
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
