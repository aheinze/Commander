//! Reads and writes the gettext `.po` files that translators edit.
//!
//! `build.rs` and `cargo xtask i18n` share this file.
use std::fmt::Write as _;

/// Separates a context from its text in a key, as in compiled gettext catalogs.
pub const CONTEXT: char = '\u{4}';

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Message {
    /// Comment lines, including their `#`.
    pub comments: Vec<String>,
    pub context: Option<String>,
    pub id: String,
    pub plural: Option<String>,
    /// One translation, or one for each plural form. Empty while untranslated.
    pub translations: Vec<String>,
}

impl Message {
    #[must_use]
    pub fn key(&self) -> String {
        match &self.context {
            Some(context) => format!("{context}{CONTEXT}{}", self.id),
            None => self.id.clone(),
        }
    }

    /// Marked by a tool or person as a guess.
    #[must_use]
    pub fn is_fuzzy(&self) -> bool {
        self.comments
            .iter()
            .any(|line| line.starts_with("#,") && line.contains("fuzzy"))
    }

    #[must_use]
    pub fn is_translated(&self) -> bool {
        !self.is_fuzzy()
            && !self.translations.is_empty()
            && self.translations.iter().all(|text| !text.is_empty())
    }
}

/// A field of the header, the message with an empty text.
#[must_use]
pub fn header<'a>(messages: &'a [Message], field: &str) -> Option<&'a str> {
    messages
        .iter()
        .find(|message| message.id.is_empty() && message.context.is_none())?
        .translations
        .first()?
        .lines()
        .find_map(|line| line.strip_prefix(field)?.strip_prefix(':').map(str::trim))
}

/// The number of plural forms and the expression that chooses one.
#[must_use]
pub fn plural_rule(messages: &[Message]) -> Option<(usize, &str)> {
    let rule = header(messages, "Plural-Forms")?;
    let (count, expression) = rule.split_once(';')?;
    let count = count
        .trim()
        .strip_prefix("nplurals=")?
        .trim()
        .parse()
        .ok()?;
    let expression = expression.trim().strip_prefix("plural=")?;
    Some((count, expression.trim_end_matches(';').trim()))
}

/// Parses a catalog.
///
/// # Errors
///
/// Names the line that is not understood.
pub fn parse(text: &str) -> Result<Vec<Message>, String> {
    enum Part {
        None,
        Context,
        Id,
        Plural,
        Translation,
    }
    let mut messages = Vec::new();
    let mut message = Message::default();
    let mut part = Part::None;
    let finish = |message: &mut Message, messages: &mut Vec<Message>| {
        let done = std::mem::take(message);
        if !done.translations.is_empty() {
            messages.push(done);
        }
    };
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        let wrong = || format!("line {}: {line}", number + 1);
        if line.is_empty() || line.starts_with("#~") {
            continue;
        }
        let starts_new = line.starts_with('#')
            || line.starts_with("msgctxt ")
            || (line.starts_with("msgid ") && !matches!(part, Part::Context));
        if starts_new && matches!(part, Part::Translation) {
            finish(&mut message, &mut messages);
            part = Part::None;
        }
        if line.starts_with('#') {
            message.comments.push(line.to_owned());
            continue;
        }
        let quoted = if let Some(rest) = line.strip_prefix("msgctxt ") {
            part = Part::Context;
            message.context = Some(String::new());
            rest
        } else if let Some(rest) = line.strip_prefix("msgid_plural ") {
            part = Part::Plural;
            message.plural = Some(String::new());
            rest
        } else if let Some(rest) = line.strip_prefix("msgid ") {
            part = Part::Id;
            rest
        } else if line.starts_with("msgstr") {
            part = Part::Translation;
            message.translations.push(String::new());
            line.split_once(' ').ok_or_else(wrong)?.1
        } else {
            line
        };
        let text = unquote(quoted.trim()).ok_or_else(wrong)?;
        match part {
            Part::None => return Err(wrong()),
            Part::Context => message.context.get_or_insert_default().push_str(&text),
            Part::Id => message.id.push_str(&text),
            Part::Plural => message.plural.get_or_insert_default().push_str(&text),
            Part::Translation => {
                if let Some(last) = message.translations.last_mut() {
                    last.push_str(&text);
                }
            }
        }
    }
    finish(&mut message, &mut messages);
    Ok(messages)
}

fn unquote(text: &str) -> Option<String> {
    let text = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut plain = String::with_capacity(text.len());
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        plain.push(match letter {
            '\\' => match letters.next()? {
                'n' => '\n',
                't' => '\t',
                other => other,
            },
            '"' => return None,
            other => other,
        });
    }
    Some(plain)
}

#[must_use]
pub fn write(messages: &[Message]) -> String {
    let mut text = String::new();
    for (index, message) in messages.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        for comment in &message.comments {
            let _ = writeln!(text, "{comment}");
        }
        if let Some(context) = &message.context {
            quote(&mut text, "msgctxt", context);
        }
        quote(&mut text, "msgid", &message.id);
        if let Some(plural) = &message.plural {
            quote(&mut text, "msgid_plural", plural);
            for (form, translation) in message.translations.iter().enumerate() {
                quote(&mut text, &format!("msgstr[{form}]"), translation);
            }
        } else {
            quote(
                &mut text,
                "msgstr",
                message.translations.first().map_or("", String::as_str),
            );
        }
    }
    text
}

/// Texts of several lines get one line each, below an empty first one.
fn quote(output: &mut String, keyword: &str, text: &str) {
    let escape = |line: &str| {
        line.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\t', "\\t")
    };
    if text.trim_end_matches('\n').contains('\n') {
        let _ = writeln!(output, "{keyword} \"\"");
        for line in text.split_inclusive('\n') {
            let _ = writeln!(output, "\"{}\"", escape(line));
        }
    } else {
        let _ = writeln!(output, "{keyword} \"{}\"", escape(text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"# German
msgid ""
msgstr ""
"Language: de\n"
"Plural-Forms: nplurals=2; plural=(n != 1);\n"

#: a.rs
msgid "Say \"hi\"\\"
msgstr "Sag „hallo“\\"

msgctxt "menu"
msgid "Open"
msgstr "Öffnen"

#: b.rs
#, fuzzy
msgid "{count} item"
msgid_plural "{count} items"
msgstr[0] "{count} Objekt"
msgstr[1] ""
"##;

    #[test]
    fn catalogs_survive_reading_and_writing() {
        let messages = parse(SAMPLE).unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(header(&messages, "Language"), Some("de"));
        assert_eq!(plural_rule(&messages), Some((2, "(n != 1)")));
        assert_eq!(messages[1].id, "Say \"hi\"\\");
        assert_eq!(messages[2].key(), "menu\u{4}Open");
        assert!(messages[2].is_translated());
        assert_eq!(messages[3].translations.len(), 2);
        assert!(messages[3].is_fuzzy() && !messages[3].is_translated());
        assert_eq!(write(&messages), SAMPLE);
        assert_eq!(parse("\"lost\"").unwrap_err(), "line 1: \"lost\"");
    }
}
