//! Saved rules contain no source paths. Only the order passed to plan() determines numbering.
use super::{Snapshot, VPath};
use dualpane_core::tr;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Preset {
    pub keep_extensions: bool,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Step {
    Replace {
        find: String,
        replacement: String,
        match_case: bool,
        regex: bool,
    },
    AddText {
        prefix: String,
        suffix: String,
    },
    Number {
        template: String,
        start: u32,
        padding: u8,
    },
    Case {
        mode: CaseMode,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseMode {
    Lower,
    Upper,
    Title,
}

#[derive(Debug)]
pub struct StepError {
    pub index: usize,
    pub message: String,
}

impl Preset {
    pub fn plan(
        &self,
        sources: &[VPath],
        snapshot: &Snapshot,
    ) -> Result<Vec<(VPath, String)>, StepError> {
        let steps = self
            .steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                Compiled::new(step).map_err(|message| StepError { index, message })
            })
            .collect::<Result<Vec<_>, _>>()?;
        sources
            .iter()
            .enumerate()
            .map(|(position, source)| {
                let name = source
                    .file_name()
                    .and_then(OsStr::to_str)
                    .unwrap_or_default();
                let (stem, extension) = if !snapshot.is_dir(source)
                    && !name.starts_with('.')
                    && let Some(dot) = name.rfind('.')
                {
                    name.split_at(dot)
                } else {
                    (name, "")
                };
                let (original, retained) = if self.keep_extensions {
                    (stem, extension)
                } else {
                    (name, "")
                };
                let item = Item {
                    source,
                    original,
                    stem,
                    extension,
                    position,
                    snapshot,
                };
                let mut current = original.to_owned();
                for (index, step) in steps.iter().enumerate() {
                    current = step.apply(&current, &item).map_err(|message| StepError {
                        index,
                        message: format!("{message} ({source})"),
                    })?;
                }
                current.push_str(retained);
                Ok((source.clone(), current.trim().to_owned()))
            })
            .collect()
    }
}

struct Item<'a> {
    source: &'a VPath,
    original: &'a str,
    stem: &'a str,
    extension: &'a str,
    position: usize,
    snapshot: &'a Snapshot,
}

enum Compiled<'a> {
    Replace {
        pattern: Option<Regex>,
        replacement: &'a str,
        captures: bool,
    },
    AddText(&'a str, &'a str),
    Number(Vec<Part<'a>>, u32, usize),
    Case(CaseMode),
}

// Bound intermediate names too. Repeating {name} or a capture across steps
// would otherwise let a short preset expand exponentially on every keystroke.
const MAX_INTERMEDIATE: usize = 4096;
const TOO_LONG: &str = dualpane_core::mark("This step produces a name longer than 4096 bytes");

impl<'a> Compiled<'a> {
    fn new(step: &'a Step) -> Result<Self, String> {
        Ok(match step {
            Step::Replace {
                find,
                replacement,
                match_case,
                regex,
            } => {
                let pattern = if find.is_empty() {
                    None
                } else {
                    let expression = if *regex {
                        find.clone()
                    } else {
                        regex::escape(find)
                    };
                    Some(
                        RegexBuilder::new(&expression)
                            .case_insensitive(!match_case)
                            .build()
                            .map_err(|err| tr!("Invalid regular expression: {err}", err))?,
                    )
                };
                Self::Replace {
                    pattern,
                    replacement,
                    captures: *regex,
                }
            }
            Step::AddText { prefix, suffix } => Self::AddText(prefix, suffix),
            Step::Number {
                template,
                start,
                padding,
            } => {
                if !(1..=8).contains(padding) || *start > 999_999 {
                    return Err(tr("Check the start number and digits.").into());
                }
                Self::Number(parse(template)?, *start, usize::from(*padding))
            }
            Step::Case { mode } => Self::Case(*mode),
        })
    }

    fn apply(&self, current: &str, item: &Item<'_>) -> Result<String, &'static str> {
        let value = match self {
            Self::Replace { pattern: None, .. } => current.to_owned(),
            Self::Replace {
                pattern: Some(pattern),
                replacement,
                captures,
            } => {
                let mut out = String::new();
                let mut end = 0;
                for hit in pattern.captures_iter(current) {
                    let matched = hit.get(0).unwrap();
                    out.push_str(&current[end..matched.start()]);
                    if *captures {
                        hit.expand(replacement, &mut out);
                    } else {
                        out.push_str(replacement);
                    }
                    if out.len() > MAX_INTERMEDIATE {
                        return Err(tr(TOO_LONG));
                    }
                    end = matched.end();
                }
                out.push_str(&current[end..]);
                out
            }
            Self::AddText(prefix, suffix) => format!("{prefix}{current}{suffix}"),
            Self::Number(parts, start, width) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        Part::Text(text) => out.push_str(text),
                        Part::Name => out.push_str(current),
                        Part::Number => {
                            let n = *start as usize + item.position;
                            out.push_str(&format!("{n:0width$}"));
                        }
                        Part::Original => out.push_str(item.original),
                        Part::Stem => out.push_str(item.stem),
                        Part::Extension => out.push_str(item.extension.trim_start_matches('.')),
                        Part::Parent => {
                            let parent = item
                                .source
                                .as_path()
                                .parent()
                                .and_then(|path| path.file_name())
                                .and_then(OsStr::to_str)
                                .ok_or(tr("Parent folder name is unavailable"))?;
                            out.push_str(parent);
                        }
                        Part::Size => {
                            let info = item
                                .snapshot
                                .metadata
                                .get(item.source)
                                .ok_or(tr("Size is unavailable"))?;
                            out.push_str(&info.size.to_string());
                        }
                        Part::Date | Part::Time => {
                            let (date, time) = item
                                .snapshot
                                .metadata
                                .get(item.source)
                                .and_then(|info| info.modified.as_deref())
                                .and_then(|value| value.split_once(' '))
                                .ok_or(tr("Modification time is unavailable"))?;
                            out.push_str(if matches!(part, Part::Date) {
                                date
                            } else {
                                time
                            });
                        }
                    }
                    if out.len() > MAX_INTERMEDIATE {
                        return Err(tr(TOO_LONG));
                    }
                }
                out
            }
            Self::Case(CaseMode::Lower) => current.to_lowercase(),
            Self::Case(CaseMode::Upper) => current.to_uppercase(),
            Self::Case(CaseMode::Title) => title_case(current),
        };
        if value.len() > MAX_INTERMEDIATE {
            Err(tr(TOO_LONG))
        } else {
            Ok(value)
        }
    }
}

enum Part<'a> {
    Text(&'a str),
    Name,
    Number,
    Original,
    Stem,
    Extension,
    Parent,
    Size,
    Date,
    Time,
}

/// Parse only the template. Braces in a filename or folder are literal data.
fn parse(mut text: &str) -> Result<Vec<Part<'_>>, String> {
    let mut parts = Vec::new();
    while let Some(index) = text.find(['{', '}']) {
        parts.push(Part::Text(&text[..index]));
        text = &text[index..];
        if text.starts_with("{{") || text.starts_with("}}") {
            parts.push(Part::Text(&text[..1]));
            text = &text[2..];
            continue;
        }
        let Some((field, rest)) = text.strip_prefix('{').and_then(|s| s.split_once('}')) else {
            return Err(tr("Unmatched brace. Use {{ or }} for a literal brace.").into());
        };
        parts.push(match field {
            "name" => Part::Name,
            "n" => Part::Number,
            "original" => Part::Original,
            "stem" => Part::Stem,
            "ext" => Part::Extension,
            "parent" => Part::Parent,
            "size" => Part::Size,
            "date" => Part::Date,
            "time" => Part::Time,
            _ => {
                return Err(tr!(
                    "Unknown field {{{field}}}. Choose a field from Insert field.",
                    field
                ));
            }
        });
        text = rest;
    }
    parts.push(Part::Text(text));
    Ok(parts)
}

fn title_case(source: &str) -> String {
    let mut title = String::with_capacity(source.len());
    let mut inside = false;
    for (index, character) in source.char_indices() {
        if !character.is_alphanumeric() {
            // "don't" and "we'll" are one word, "o'brien" has two capitals.
            let ending = source[index + character.len_utf8()..]
                .chars()
                .take_while(|next| next.is_alphanumeric())
                .count();
            inside = inside && matches!(character, '\'' | '’') && (1..=2).contains(&ending);
            title.push(character);
        } else if inside {
            title.extend(character.to_lowercase());
        } else {
            title.extend(character.to_uppercase());
            inside = true;
        }
    }
    title
}
