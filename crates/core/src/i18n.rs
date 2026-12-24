//! Texts in the user's language.
//!
//! English is written in the code and doubles as the key of a translation. The
//! translations in `po/*.po` are compiled into the program by `build.rs`, so they
//! work without installed language packs and in every package format.
//!
//! - `tr("Copy")` for a fixed text.
//! - `tr!("Renamed to {name}", name)` for a text with values.
//! - `tr_n!(count, "{count} item", "{count} items")` where a number decides.
//! - `tr_c("menu", "Open")` where one English word needs several translations.
//! - `mark("Copy")` for constants, which are passed to `tr` when shown.
//!
//! `cargo xtask i18n` collects these calls. English applies until the program
//! chooses a language, which keeps tests independent of the desktop.
use std::fmt::Display;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

mod plural;
pub mod po;

pub struct Language {
    /// Like `de` or `pt_BR`.
    pub code: &'static str,
    /// What its speakers call it.
    pub name: &'static str,
    plural: &'static str,
    /// Sorted by key.
    messages: &'static [(&'static str, &'static [&'static str])],
}

// `static LANGUAGES: &[Language]`
include!(concat!(env!("OUT_DIR"), "/languages.rs"));

pub const ENGLISH: &str = "en";
/// Zero is English, others are one more than their place in `LANGUAGES`.
static CURRENT: AtomicUsize = AtomicUsize::new(0);

fn current() -> Option<&'static Language> {
    LANGUAGES.get(CURRENT.load(Ordering::Relaxed).checked_sub(1)?)
}

/// Every language the program speaks, as code and name.
pub fn languages() -> impl Iterator<Item = (&'static str, &'static str)> {
    std::iter::once((ENGLISH, "English")).chain(
        LANGUAGES
            .iter()
            .map(|language| (language.code, language.name)),
    )
}

/// The code of the language in use.
#[must_use]
pub fn language() -> &'static str {
    current().map_or(ENGLISH, |language| language.code)
}

/// Finds a language for a locale such as `de_AT.UTF-8`.
fn find(locale: &str) -> Option<usize> {
    let locale = locale.split(['.', '@']).next()?.replace('-', "_");
    let base = locale.split('_').next()?;
    if matches!(base, "en" | "C" | "POSIX") {
        return Some(0);
    }
    [locale.as_str(), base].iter().find_map(|wanted| {
        LANGUAGES
            .iter()
            .position(|language| language.code.eq_ignore_ascii_case(wanted))
            .map(|index| index + 1)
    })
}

/// Switches texts that are looked up from now on. Unknown codes change nothing.
pub fn use_language(code: &str) -> bool {
    let index = find(code);
    if let Some(index) = index {
        CURRENT.store(index, Ordering::Relaxed);
    }
    index.is_some()
}

/// Follows the desktop's language, or stays with English.
pub fn use_system_language() {
    let wanted = system_locales(|name| std::env::var(name).ok());
    let index = wanted.iter().find_map(|locale| find(locale)).unwrap_or(0);
    CURRENT.store(index, Ordering::Relaxed);
}

/// The languages a desktop asks for, best first, by the rules of GNU gettext.
fn system_locales(variable: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| variable(name).filter(|value| !value.is_empty()))
        .unwrap_or_default();
    if locale.is_empty() || locale == "C" || locale == "POSIX" || locale.starts_with("C.") {
        return Vec::new();
    }
    let mut wanted: Vec<_> = variable("LANGUAGE")
        .iter()
        .flat_map(|list| list.split(':'))
        .filter(|code| !code.is_empty())
        .map(str::to_owned)
        .collect();
    wanted.push(locale);
    wanted
}

fn lookup(language: &Language, key: &str) -> Option<&'static [&'static str]> {
    language
        .messages
        .binary_search_by_key(&key, |(message, _)| *message)
        .ok()
        .map(|index| language.messages[index].1)
}

/// The translation of a fixed text.
#[must_use]
pub fn tr(text: &'static str) -> &'static str {
    current()
        .and_then(|language| lookup(language, text))
        .map_or(text, |forms| forms[0])
}

/// The translation of a text whose meaning depends on where it appears.
#[must_use]
pub fn tr_c(context: &str, text: &'static str) -> &'static str {
    current()
        .and_then(|language| lookup(language, &format!("{context}{}{text}", po::CONTEXT)))
        .map_or(text, |forms| forms[0])
}

/// The decimal separator belongs to the region, not to the language.
static COMMA: AtomicBool = AtomicBool::new(false);

pub fn use_decimal_comma(comma: bool) {
    COMMA.store(comma, Ordering::Relaxed);
}

/// A number with one digit after the decimal separator.
#[must_use]
pub fn decimal(value: f64) -> String {
    let text = format!("{value:.1}");
    if COMMA.load(Ordering::Relaxed) {
        text.replace('.', ",")
    } else {
        text
    }
}

/// Collects a constant for translation. Pass it to [`tr`] where it is shown.
#[must_use]
pub const fn mark(text: &'static str) -> &'static str {
    text
}

#[doc(hidden)]
#[must_use]
pub fn is_english() -> bool {
    CURRENT.load(Ordering::Relaxed) == 0
}

/// The form of a text that fits `count`.
#[doc(hidden)]
#[must_use]
pub fn choose(count: u64, one: &'static str, many: &'static str) -> &'static str {
    if let Some(language) = current()
        && let Some(forms) = lookup(language, one)
        && let Some(form) = forms.get(plural::form(language.plural, count))
    {
        return form;
    }
    if count == 1 { one } else { many }
}

/// Puts values in place of their `{names}`.
#[doc(hidden)]
#[must_use]
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    use std::fmt::Write as _;
    let mut filled = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(at) = rest.find(['{', '}']) {
        filled.push_str(&rest[..at]);
        let brace = &rest[at..=at];
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix(brace) {
            filled.push_str(brace);
            rest = after;
            continue;
        }
        let value = rest.split_once('}').and_then(|(name, after)| {
            let (_, value) = values.iter().find(|(known, _)| *known == name)?;
            Some((value, after))
        });
        match value {
            Some((value, after)) if brace == "{" => {
                let _ = write!(filled, "{value}");
                rest = after;
            }
            _ => filled.push_str(brace),
        }
    }
    filled.push_str(rest);
    filled
}

/// Whole numbers that can decide between singular and plural.
pub trait Count: Copy {
    fn count(self) -> u64;
}

macro_rules! counts {
    ($($number:ty),*) => {$(
        impl Count for $number {
            fn count(self) -> u64 {
                u64::try_from(self).unwrap_or(u64::MAX)
            }
        }
    )*};
}
counts!(u8, u16, u32, u64, usize, i32, i64);

impl<T: Count> Count for &T {
    fn count(self) -> u64 {
        (*self).count()
    }
}

/// Translates a text with values: `tr!("Copied {name} to {folder}", name, folder = parent())`.
#[macro_export]
macro_rules! tr {
    (@value $name:ident = $value:expr) => { $value };
    (@value $name:ident) => { $name };
    ($text:literal $(, $name:ident $(= $value:expr)?)* $(,)?) => {
        match ($(&$crate::tr!(@value $name $(= $value)?),)*) {
            ($($name,)*) => {
                if $crate::i18n::is_english() {
                    // The compiler compares the names with the text here.
                    ::std::format!($text, $($name = $name),*)
                } else {
                    $crate::i18n::fill(
                        $crate::i18n::tr($text),
                        &[$((stringify!($name), $name as &dyn ::std::fmt::Display)),*],
                    )
                }
            }
        }
    };
}

/// Translates a text that depends on a number: `tr_n!(count = items.len(), "{count} item",
/// "{count} items")`.
#[macro_export]
macro_rules! tr_n {
    ($count:ident $(= $number:expr)?, $one:literal, $many:literal
     $(, $name:ident $(= $value:expr)?)* $(,)?) => {
        match (&$crate::tr!(@value $count $(= $number)?),
               $(&$crate::tr!(@value $name $(= $value)?),)*) {
            ($count, $($name,)*) => $crate::i18n::fill(
                $crate::i18n::choose($crate::i18n::Count::count($count), $one, $many),
                &[(stringify!($count), $count as &dyn ::std::fmt::Display),
                  $((stringify!($name), $name as &dyn ::std::fmt::Display)),*],
            )
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops_choose_the_language() {
        let wanted = |set: &[(&str, &str)]| {
            system_locales(|name| {
                set.iter()
                    .find(|(known, _)| *known == name)
                    .map(|(_, value)| (*value).to_owned())
            })
        };
        assert_eq!(wanted(&[("LANG", "de_AT.UTF-8")]), ["de_AT.UTF-8"]);
        assert_eq!(
            wanted(&[("LANG", "de_AT.UTF-8"), ("LANGUAGE", "fr:de")]),
            ["fr", "de", "de_AT.UTF-8"]
        );
        assert_eq!(
            wanted(&[
                ("LANG", "de_DE.UTF-8"),
                ("LC_ALL", ""),
                ("LC_MESSAGES", "pl_PL")
            ]),
            ["pl_PL"]
        );
        // Scripts ask for untranslated output this way.
        assert!(wanted(&[("LC_ALL", "C.UTF-8"), ("LANGUAGE", "de")]).is_empty());
        assert!(wanted(&[]).is_empty());
    }

    #[test]
    fn regions_share_a_language_and_english_needs_no_catalog() {
        assert_eq!(find("en_GB.UTF-8"), Some(0));
        assert_eq!(find("xx_XX"), None);
        assert!(find("de").is_some());
        assert_eq!(find("de_CH.UTF-8@euro"), find("de"));
        assert_eq!(find("de-DE"), find("de"));
    }

    #[test]
    fn values_replace_their_names_in_any_order() {
        let name = "a{b}.txt";
        assert_eq!(
            fill(
                "{to} ← {name}, {{raw}} {other}",
                &[("name", &name), ("to", &"x")]
            ),
            "x ← a{b}.txt, {raw} {other}"
        );
        assert_eq!(fill("100 % {", &[]), "100 % {");
        let items = ["a", "b"];
        assert_eq!(
            tr!("{count} of {name}", count = items.len(), name),
            "2 of a{b}.txt"
        );
        assert_eq!(
            tr_n!(count = 1_usize, "One item", "{count} items"),
            "One item"
        );
        assert_eq!(
            tr_n!(count = items.len(), "One item", "{count} items"),
            "2 items"
        );
    }

    #[test]
    fn catalogs_are_sorted_for_lookup() {
        for language in LANGUAGES {
            assert!(language.messages.is_sorted_by(|a, b| a.0 < b.0));
            assert!(!language.name.is_empty());
        }
    }
}
