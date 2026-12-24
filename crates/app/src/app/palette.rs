//! Command-palette matching and relevance ranking.

use super::*;

pub(super) fn folder_items(
    query: &str,
    current: &VPath,
    recent: &[VPath],
    visits: &BTreeMap<String, u32>,
) -> Vec<PaletteItem> {
    let mut ranked = Vec::new();
    for (age, path) in recent.iter().enumerate() {
        if path == current {
            continue;
        }
        let label = path.to_string();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let Some(score) = palette_match_score(query, &[&name, &label]) else {
            continue;
        };
        // Prioritize text relevance. Decay the weight of repeat visits as
        // other folders move ahead of this one in the most-recent list.
        let count = visits.get(&path.to_storage_string()).copied().unwrap_or(1);
        let weight = (1 + count.max(1).ilog2()) * 100 / (age as u32 + 3);
        ranked.push((
            score,
            weight,
            PaletteItem {
                action: PaletteAction::Navigate(path.clone()),
                label: format!("{name} · {label}"),
                binding: String::new(),
                recent: false,
            },
        ));
    }
    ranked.sort_by_key(|(score, weight, _)| std::cmp::Reverse((*score, *weight)));
    ranked.into_iter().map(|(_, _, item)| item).collect()
}

#[test]
fn folder_ranking_balances_frequency_recency_and_relevance() {
    let recent: Vec<_> = ["/other", "/work/docs", "/work/demo", "/demo"]
        .map(|p| VPath::from(std::path::Path::new(p)))
        .into();
    let visits = BTreeMap::from([(recent[2].to_storage_string(), 6)]);
    let choices = |q| {
        folder_items(q, &recent[0], &recent, &visits)
            .into_iter()
            .map(|item| item.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        choices(""),
        ["demo · /work/demo", "docs · /work/docs", "demo · /demo"]
    );
    assert_eq!(choices("DOCS work"), ["docs · /work/docs"]);
    assert_eq!(choices("demo").len(), 2);
    assert!(choices("absent").is_empty());
}

#[test]
#[ignore = "requires an isolated GTK session; run in the native suite"]
fn gtk_folder_jumper_navigates_and_forgets_visits() {
    use super::ux_tests::{launch, wait};
    use relm4::ComponentController;
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("Jump target");
    std::fs::create_dir(&folder).unwrap();
    let app = launch(fixture.path());
    {
        let mut state = app.state().get_mut();
        state.model.record_recent(folder.clone().into());
        assert_eq!(
            state
                .model
                .keymap
                .command_for(gdk::Key::k, gdk::ModifierType::CONTROL_MASK),
            Some(CommandId::JumpFolder)
        );
    }
    app.emit(AppMsg::ExecuteCommand(CommandId::JumpFolder));
    wait(|| app.model().palette_open && app.model().folder_jumper);
    app.widgets().palette_entry.set_text("target");
    wait(|| app.model().palette_query == "target");
    app.emit(AppMsg::ActivatePaletteSelection);
    wait(|| {
        !app.model().palette_open
            && app.model().pane(PaneId::Left).current_directory().as_path() == folder
    });
    assert_eq!(app.model().folder_visits.values().next(), Some(&2));
    app.emit(AppMsg::RemoveRecent(folder.clone().into()));
    wait(|| app.model().recent.is_empty());
    assert!(app.model().folder_visits.is_empty());
    app.emit(AppMsg::NavigateActive(fixture.path().into()));
    wait(|| !app.model().folder_visits.is_empty());
    app.emit(AppMsg::ClearRecent);
    wait(|| app.model().recent.is_empty());
    assert!(app.model().folder_visits.is_empty());
    app.widget().close();
}

pub(super) fn matching_commands(query: &str) -> Vec<&'static CommandDefinition> {
    let mut scored: Vec<(i32, usize, &'static CommandDefinition)> = COMMANDS
        .iter()
        .enumerate()
        .filter_map(|(index, definition)| {
            if !definition.available {
                return None;
            }
            let score = palette_match_score(
                query,
                &[definition.label(), definition.label, definition.id.as_str()],
            )?;
            Some((score, index, definition))
        })
        .collect();
    if !query.trim().is_empty() {
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    }
    scored.into_iter().map(|(_, _, def)| def).collect()
}

pub(super) fn palette_query_matches(query: &str, candidates: &[&str]) -> bool {
    palette_match_score(query, candidates).is_some()
}

/// Scores how well `query` matches `candidates`, returning `None` if any query
/// token fails to match. Higher scores rank exact, prefix, word-boundary,
/// substring, and acronym/fuzzy matches in that order.
pub(super) fn palette_match_score(query: &str, candidates: &[&str]) -> Option<i32> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    let lowered: Vec<String> = candidates.iter().map(|c| c.to_lowercase()).collect();
    let terms: Vec<String> = trimmed
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let mut total = 0_i32;
    for term in &terms {
        let mut best: Option<i32> = None;
        for (cand_idx, candidate) in lowered.iter().enumerate() {
            if let Some(mut score) = score_term(term, candidate, terms.len() == 1) {
                // Favor primary label matches (index 0) over secondary keywords/IDs.
                if cand_idx == 0 {
                    score += 80;
                }
                best = Some(best.map_or(score, |prev| prev.max(score)));
            }
        }
        total += best?;
    }
    // Bonus when the full query matches a candidate directly as a prefix/substring.
    let full = trimmed.to_lowercase();
    if let Some(primary) = lowered.first() {
        if *primary == full {
            total += 400;
        } else if primary.starts_with(&full) {
            total += 220;
        } else if primary.contains(&full) {
            total += 90;
        }
        // Gentle tie-breaker favoring concise labels.
        total -= (primary.chars().count().min(60) as i32) / 2;
    }
    Some(total)
}

fn is_word_boundary(prev: Option<char>) -> bool {
    matches!(prev, None | Some(' ' | '-' | '_' | '/' | '·' | ':' | '.'))
}

fn score_term(term: &str, candidate: &str, allow_fuzzy: bool) -> Option<i32> {
    if candidate == term {
        return Some(1000);
    }
    if candidate.starts_with(term) {
        return Some(750);
    }
    if let Some(pos) = candidate.find(term) {
        let prev = candidate[..pos].chars().next_back();
        if is_word_boundary(prev) {
            return Some(560 - (pos.min(80) as i32));
        }
        return Some(340 - (pos.min(80) as i32));
    }
    if !allow_fuzzy || term.chars().count() < 2 {
        return None;
    }
    score_acronym_or_fuzzy(term, candidate)
}

/// Matches either word-initial acronyms (e.g. `"br"` -> `"batch rename"`) or
/// tight ordered character subsequences.
fn score_acronym_or_fuzzy(term: &str, candidate: &str) -> Option<i32> {
    let term_chars: Vec<char> = term.chars().collect();
    let cand_chars: Vec<char> = candidate.chars().collect();

    // First try pure word-initial acronym matching.
    let initials: Vec<char> = cand_chars
        .iter()
        .enumerate()
        .filter_map(|(i, &ch)| {
            let prev = i.checked_sub(1).map(|p| cand_chars[p]);
            is_word_boundary(prev).then_some(ch)
        })
        .collect();
    if initials.len() >= term_chars.len() {
        let mut t = 0;
        for &init in &initials {
            if init == term_chars[t] {
                t += 1;
                if t == term_chars.len() {
                    return Some(280);
                }
            }
        }
    }

    // Fallback: tight ordered subsequence where matched span is compact.
    let mut t = 0;
    let mut first_idx = None;
    let mut boundary_hits = 0_i32;
    let mut consecutive_hits = 0_i32;
    let mut prev_match: Option<usize> = None;
    for (i, &ch) in cand_chars.iter().enumerate() {
        if ch == term_chars[t] {
            if first_idx.is_none() {
                first_idx = Some(i);
            }
            let prev = i.checked_sub(1).map(|p| cand_chars[p]);
            if is_word_boundary(prev) {
                boundary_hits += 1;
            }
            if prev_match.is_some_and(|p| p + 1 == i) {
                consecutive_hits += 1;
            }
            prev_match = Some(i);
            t += 1;
            if t == term_chars.len() {
                let span = i - first_idx.unwrap() + 1;
                if span <= term_chars.len().saturating_mul(2) + 2 {
                    return Some(160 + boundary_hits * 20 + consecutive_hits * 15 - (span as i32));
                }
                return None;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_palette_matches_multiple_keyboard_friendly_terms() {
        let commands = matching_commands("sort modified");
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].id, CommandId::SortByModified);

        let commands = matching_commands("focus pane");
        assert!(
            commands
                .iter()
                .any(|command| command.id == CommandId::FocusFiles)
        );
    }

    #[test]
    fn command_palette_ranks_prefix_and_supports_acronym_fuzzy_matches() {
        let commands = matching_commands("ren");
        assert_eq!(commands.first().map(|c| c.id), Some(CommandId::Rename));

        let fuzzy = matching_commands("br");
        assert!(
            fuzzy.iter().any(|c| c.id == CommandId::BatchRename),
            "Acronym 'br' should match Batch Rename"
        );
    }
}
