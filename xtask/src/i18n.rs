//! Collects the texts of the program into `po/commander.pot` and brings the
//! translations next to it up to date.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use dualpane_core::i18n::po::{self, Message};
use proc_macro2::{Delimiter, TokenStream, TokenTree};

const TEMPLATE_HEADER: &str = "\
Project-Id-Version: Commander
MIME-Version: 1.0
Content-Type: text/plain; charset=UTF-8
Content-Transfer-Encoding: 8bit
Language: \nX-Language-Name: \nPlural-Forms: nplurals=2; plural=(n != 1);
";

/// Writes the template and merges it into every translation.
pub fn update(root: &Path) -> Result<(), String> {
    let texts = collect(root)?;
    write(&root.join("po/commander.pot"), &template(&texts))?;
    println!("{} texts", texts.len());
    for path in translations(root)? {
        let messages = read(&path)?;
        let (merged, removed) = merge(&messages, &texts)?;
        let open = merged
            .iter()
            .skip(1)
            .filter(|message| !message.is_translated())
            .count();
        write(&path, &po::write(&merged))?;
        println!(
            "{}: {open} untranslated, {removed} no longer used",
            path.display()
        );
    }
    let problems = problems(root)?;
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

/// What is wrong with the files in `po`, without changing them.
pub fn problems(root: &Path) -> Result<Vec<String>, String> {
    let texts = collect(root)?;
    let mut problems = Vec::new();
    let current = fs::read_to_string(root.join("po/commander.pot")).unwrap_or_default();
    if current != template(&texts) {
        problems.push("po/commander.pot is out of date. Run `cargo xtask i18n`.".to_owned());
    }
    for path in translations(root)? {
        let messages = read(&path)?;
        let forms = po::plural_rule(&messages).map_or(0, |(forms, _)| forms);
        for message in messages.iter().skip(1) {
            if let Some(problem) = mistake(message, forms) {
                problems.push(format!("{}: {:?}: {problem}", path.display(), message.id));
            }
        }
    }
    Ok(problems)
}

/// Mistakes that would show up in the program. Missing translations are none:
/// those texts stay in English.
fn mistake(message: &Message, forms: usize) -> Option<String> {
    if !message.is_translated() {
        return None;
    }
    let expected = if message.plural.is_some() { forms } else { 1 };
    if message.translations.len() != expected {
        return Some(format!("needs {expected} forms"));
    }
    let mut known = placeholders(&message.id);
    known.extend(
        message
            .plural
            .as_deref()
            .map(placeholders)
            .unwrap_or_default(),
    );
    for translation in &message.translations {
        let used = placeholders(translation);
        if let Some(name) = used.difference(&known).next() {
            return Some(format!("{{{name}}} is unknown"));
        }
        // One form may name its number in words.
        if message.plural.is_none()
            && let Some(name) = known.difference(&used).next()
        {
            return Some(format!("{{{name}}} is missing"));
        }
        for text in [Some(&message.id), message.plural.as_ref()]
            .into_iter()
            .flatten()
        {
            let edges = |text: &str| (text.starts_with([' ', '\n']), text.ends_with([' ', '\n']));
            if edges(text) != edges(translation) {
                return Some("starts or ends with other spaces".to_owned());
            }
        }
    }
    None
}

fn placeholders(text: &str) -> BTreeSet<String> {
    let text = text.replace("{{", "").replace("}}", "");
    text.split('{')
        .skip(1)
        .filter_map(|part| Some(part.split_once('}')?.0.to_owned()))
        .collect()
}

fn template(texts: &[Message]) -> String {
    let mut messages = vec![Message {
        comments: vec![
            "# Texts of Commander, collected by `cargo xtask i18n`.".to_owned(),
            "# See po/README.md for adding a language.".to_owned(),
        ],
        translations: vec![TEMPLATE_HEADER.to_owned()],
        ..Message::default()
    }];
    messages.extend_from_slice(texts);
    po::write(&messages)
}

/// Keeps the header and the translations, in the order of the template.
fn merge(messages: &[Message], texts: &[Message]) -> Result<(Vec<Message>, usize), String> {
    let (header, old) = messages.split_first().ok_or("the header is missing")?;
    let (forms, _) = po::plural_rule(messages).ok_or("Plural-Forms is missing")?;
    let old: BTreeMap<_, _> = old.iter().map(|message| (message.key(), message)).collect();
    let mut kept = 0;
    let mut merged = vec![header.clone()];
    for text in texts {
        let mut message = text.clone();
        let known = old.get(&text.key()).inspect(|_| kept += 1);
        message.translations = known
            .filter(|known| known.plural.is_some() == text.plural.is_some())
            .map_or_else(
                || vec![String::new(); if text.plural.is_some() { forms } else { 1 }],
                |known| known.translations.clone(),
            );
        if let Some(known) = known {
            // Notes and marks of the translator, but not old references.
            let own = known
                .comments
                .iter()
                .filter(|line| !line.starts_with("#:") && !line.starts_with("#."));
            message.comments.splice(0..0, own.cloned());
        }
        merged.push(message);
    }
    Ok((merged, old.len() - kept))
}

fn translations(root: &Path) -> Result<Vec<PathBuf>, String> {
    let folder = root.join("po");
    let mut paths: Vec<_> = fs::read_dir(&folder)
        .map_err(|error| format!("{}: {error}", folder.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "po"))
        .collect();
    paths.sort();
    Ok(paths)
}

fn read(path: &Path) -> Result<Vec<Message>, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    po::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
}

/// Every translatable text, in the order of the source files.
fn collect(root: &Path) -> Result<Vec<Message>, String> {
    let mut files = Vec::new();
    let crates = root.join("crates");
    for entry in fs::read_dir(&crates).map_err(|error| error.to_string())? {
        sources(
            &entry.map_err(|error| error.to_string())?.path().join("src"),
            &mut files,
        );
    }
    files.sort();
    let mut texts = Texts::default();
    for path in files {
        let name = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        // The module itself explains and tests the calls that are collected.
        if name.starts_with("crates/core/src/i18n") {
            continue;
        }
        let code = fs::read_to_string(&path).map_err(|error| format!("{name}: {error}"))?;
        let tokens: TokenStream = code.parse().map_err(|error| format!("{name}: {error}"))?;
        texts.file = name;
        texts.scan(tokens)?;
    }
    Ok(texts.messages)
}

fn sources(folder: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for path in entries.filter_map(|entry| Some(entry.ok()?.path())) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            sources(&path, files);
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            files.push(path);
        }
    }
}

#[derive(Default)]
struct Texts {
    file: String,
    messages: Vec<Message>,
    /// The place of a key in `messages`.
    known: BTreeMap<String, usize>,
}

impl Texts {
    fn scan(&mut self, tokens: TokenStream) -> Result<(), String> {
        let tokens: Vec<_> = tokens.into_iter().collect();
        let mut index = 0;
        while let Some(token) = tokens.get(index) {
            if starts_test(&tokens[index..]) {
                // Skip to the end of the item the attribute belongs to.
                while let Some(token) = tokens.get(index) {
                    index += 1;
                    let body = matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace);
                    if body || is_punct(token, ';') {
                        break;
                    }
                }
                continue;
            }
            if let TokenTree::Ident(ident) = token {
                let called = tokens
                    .get(index + 1)
                    .filter(|next| is_punct(next, '!'))
                    .map_or(index + 1, |_| index + 2);
                if let Some(TokenTree::Group(group)) = tokens.get(called)
                    && group.delimiter() == Delimiter::Parenthesis
                {
                    self.call(&ident.to_string(), called == index + 2, group.stream())?;
                }
            }
            if let TokenTree::Group(group) = token {
                self.scan(group.stream())?;
            }
            index += 1;
        }
        Ok(())
    }

    fn call(&mut self, name: &str, is_macro: bool, arguments: TokenStream) -> Result<(), String> {
        let arguments = split(arguments);
        let text = |index: usize| arguments.get(index).and_then(|tokens| literal(tokens));
        match (name, is_macro) {
            ("tr", _) | ("mark", false) => {
                if let Some(id) = text(0) {
                    self.add(None, id, None)?;
                }
            }
            ("tr_c", false) => {
                let (Some(context), Some(id)) = (text(0), text(1)) else {
                    return Err(format!("{}: tr_c needs two texts", self.file));
                };
                self.add(Some(context), id, None)?;
            }
            ("tr_n", true) => {
                let (Some(one), Some(many)) = (text(1), text(2)) else {
                    return Err(format!("{}: tr_n! needs two texts", self.file));
                };
                self.add(None, one, Some(many))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn add(
        &mut self,
        context: Option<String>,
        id: String,
        plural: Option<String>,
    ) -> Result<(), String> {
        let reference = format!("#: {}", self.file);
        let forms = if plural.is_some() { 2 } else { 1 };
        let message = Message {
            comments: vec![reference.clone()],
            context,
            id,
            plural,
            translations: vec![String::new(); forms],
        };
        if let Some(index) = self.known.get(&message.key()) {
            let known = &mut self.messages[*index];
            if !known.comments.contains(&reference) {
                known.comments.push(reference);
            }
            if message.plural.is_some() && known.plural != message.plural {
                if known.plural.is_some() {
                    return Err(format!("{}: {:?} has two plurals", self.file, message.id));
                }
                known.plural = message.plural;
                known.translations = message.translations;
            }
        } else {
            self.known.insert(message.key(), self.messages.len());
            self.messages.push(message);
        }
        Ok(())
    }
}

fn is_punct(token: &TokenTree, wanted: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == wanted)
}

/// Whether an attribute such as `#[test]` or `#[cfg(test)]` starts here.
fn starts_test(tokens: &[TokenTree]) -> bool {
    let [hash, TokenTree::Group(group), ..] = tokens else {
        return false;
    };
    let attribute = group.stream().to_string().replace(' ', "");
    is_punct(hash, '#')
        && group.delimiter() == Delimiter::Bracket
        && matches!(attribute.as_str(), "test" | "cfg(test)")
}

fn split(tokens: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut parts = vec![Vec::new()];
    for token in tokens {
        if is_punct(&token, ',') {
            parts.push(Vec::new());
        } else if let Some(part) = parts.last_mut() {
            part.push(token);
        }
    }
    parts
}

/// The value of an argument that is nothing but a string.
fn literal(tokens: &[TokenTree]) -> Option<String> {
    let [TokenTree::Literal(literal)] = tokens else {
        return None;
    };
    let source = literal.to_string();
    if let Some(raw) = source.strip_prefix('r') {
        let raw = raw.trim_start_matches('#').trim_end_matches('#');
        return Some(raw.strip_prefix('"')?.strip_suffix('"')?.to_owned());
    }
    unescape(source.strip_prefix('"')?.strip_suffix('"')?)
}

fn unescape(source: &str) -> Option<String> {
    let mut text = String::with_capacity(source.len());
    let mut letters = source.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter != '\\' {
            text.push(letter);
            continue;
        }
        match letters.next()? {
            'n' => text.push('\n'),
            't' => text.push('\t'),
            letter @ ('\\' | '"' | '\'') => text.push(letter),
            'u' => {
                let code: String = letters
                    .by_ref()
                    .take_while(|letter| *letter != '}')
                    .collect();
                let code = u32::from_str_radix(code.trim_start_matches('{'), 16).ok()?;
                text.push(char::from_u32(code)?);
            }
            // The line goes on below, without the indentation.
            '\n' => while letters.next_if(|letter| letter.is_whitespace()).is_some() {},
            _ => return None,
        }
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collected(code: &str) -> Vec<Message> {
        let mut texts = Texts {
            file: "a.rs".to_owned(),
            ..Texts::default()
        };
        texts.scan(code.parse().unwrap()).unwrap();
        texts.messages
    }

    #[test]
    fn calls_are_found_wherever_they_are() {
        let messages = collected(
            r##"
            const A: &str = mark("Mark");
            fn a() {
                tr("Two \
                    lines \u{2026}\n");
                format!("{}", tr!("Copy {name}", name = tr("Nested")));
                tr_n!(count = items.len(), "{count} item", "{count} items", name);
                tr_c("menu", "Open");
                tr("Open");
                tr("Nested");
                tr(A);
            }
            #[cfg(test)]
            mod tests { fn b() { tr("Only in a test"); } }
            #[test]
            fn c() { tr("Only in a test"); }
            fn d() { tr("After") }
            "##,
        );
        let ids: Vec<_> = messages.iter().map(|message| message.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "Mark",
                "Two lines …\n",
                "Copy {name}",
                "Nested",
                "{count} item",
                "Open",
                "Open",
                "After"
            ]
        );
        assert_eq!(messages[4].plural.as_deref(), Some("{count} items"));
        assert_eq!(messages[5].context.as_deref(), Some("menu"));
    }

    #[test]
    fn merging_keeps_work_and_drops_what_is_gone() {
        let old = po::parse(
            "msgid \"\"\nmsgstr \"Plural-Forms: nplurals=3; plural=n;\\n\"\n\n\
             # A note.\n#: old.rs\nmsgid \"Copy\"\nmsgstr \"Kopieren\"\n\n\
             msgid \"Gone\"\nmsgstr \"Weg\"\n",
        )
        .unwrap();
        let texts = collected(r#"fn a() { tr("Copy"); tr_n!(n, "{n} item", "{n} items"); }"#);
        let (merged, removed) = merge(&old, &texts).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[1].comments, ["# A note.", "#: a.rs"]);
        assert_eq!(merged[1].translations, ["Kopieren"]);
        assert_eq!(merged[2].translations, ["", "", ""]);
    }

    #[test]
    fn mistakes_of_translators_are_reported() {
        let message = |id: &str, plural: Option<&str>, translations: &[&str]| Message {
            id: id.to_owned(),
            plural: plural.map(str::to_owned),
            translations: translations.iter().map(|&text| text.to_owned()).collect(),
            ..Message::default()
        };
        let wrong = |message: &Message| mistake(message, 2);
        assert_eq!(wrong(&message("{a} of {b}", None, &["{b}, {a}"])), None);
        assert_eq!(wrong(&message("{a}", None, &[""])), None);
        assert!(wrong(&message("{a}", None, &["{b}"])).is_some());
        assert!(wrong(&message("{a}", None, &["A"])).is_some());
        assert!(wrong(&message(" · A", None, &["· A"])).is_some());
        assert!(wrong(&message("{n} a", Some("{n} b"), &["{n} c"])).is_some());
        assert_eq!(
            wrong(&message("{n} a", Some("{n} b"), &["Eins", "{n} c"])),
            None
        );
    }

    #[test]
    fn the_translations_match_the_program() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let problems = problems(root).unwrap();
        assert!(problems.is_empty(), "{}", problems.join("\n"));
        // Languages may lag behind, but this one comes with the program.
        let german = read(&root.join("po/de.po")).unwrap();
        let open: Vec<_> = german
            .iter()
            .skip(1)
            .filter(|message| !message.is_translated())
            .map(|message| &message.id)
            .collect();
        assert!(open.is_empty(), "{open:#?}");
    }
}
