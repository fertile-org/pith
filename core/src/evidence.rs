//! Shared clause evidence: splitting, project scope, quote clauses, and person clauses.

use crate::entities::{EntityKind, Registry};
use crate::extract::appears;
use crate::ids::EntityId;
use crate::text::{fold, quote_in};

fn last_word(before: &str) -> &str {
    before
        .rsplit(|c: char| !c.is_alphanumeric() && c != '.')
        .next()
        .unwrap_or("")
}

fn next_token(after: &str) -> &str {
    after.split_whitespace().next().unwrap_or("")
}

fn abbreviation_period(before: &str, after: &str) -> bool {
    let word = last_word(before);
    if matches!(
        word,
        "dr" | "mr" | "mrs" | "ms" | "prof" | "st" | "jr" | "sr" | "vs" | "etc" | "mt" | "ft" | "e.g" | "i.e"
    ) {
        return true;
    }
    let next = next_token(after);
    if matches!(
        word,
        "jan" | "feb" | "mar" | "apr" | "jun" | "jul" | "aug" | "sep" | "sept" | "oct" | "nov" | "dec"
    ) {
        return next.chars().next().is_some_and(|c| c.is_ascii_digit());
    }
    if word.chars().count() == 1 && word.chars().all(char::is_alphabetic) {
        return !next.ends_with(':');
    }
    false
}

fn split_clauses(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    for (i, (idx, ch)) in chars.iter().enumerate() {
        let boundary = match ch {
            ';' | '!' | '?' | '\n' => true,
            '.' => {
                if abbreviation_period(&line[start..*idx], &line[idx + ch.len_utf8()..]) {
                    false
                } else {
                    chars
                        .get(i + 1)
                        .map(|(_, next)| {
                            next.is_whitespace() || matches!(next, '"' | '”' | '’' | ')')
                        })
                        .unwrap_or(true)
                }
            }
            _ => false,
        };
        if boundary {
            let part = line[start..*idx].trim();
            if !part.is_empty() {
                parts.push(part.to_string());
            }
            start = idx + ch.len_utf8();
        }
    }
    let tail = line[start..].trim();
    if !tail.is_empty() {
        parts.push(tail.to_string());
    }
    parts
}

/// Split a note or quote into folded clauses, keeping newline boundaries.
pub(crate) fn folded_clauses(text: &str) -> Vec<String> {
    text.lines()
        .flat_map(|line| split_clauses(&fold(line)))
        .filter(|part| !part.is_empty())
        .collect()
}

/// Clauses of `text`, or the folded whole text when splitting yields nothing.
pub(crate) fn clauses_or_whole(text: &str) -> Vec<String> {
    let split = folded_clauses(text);
    if split.is_empty() {
        vec![fold(text)]
    } else {
        split
    }
}

fn project_alias_in_scope<'a>(
    reg: &'a Registry,
    project: &'a crate::entities::Entity,
) -> impl Iterator<Item = &'a str> + 'a {
    reg.aliases_in_scope(project, Some(&project.id))
        .map(String::as_str)
        .chain(reg.scoped_aliases(None, &project.id))
        .chain(reg.scoped_aliases(Some(&project.id), &project.id))
        .filter(|alias| !reg.alias_excluded_in_scope(&project.id, alias, Some(&project.id)))
}

/// Projects named in one clause, including in-scope project aliases.
pub(crate) fn named_projects(reg: &Registry, text: &str) -> Vec<EntityId> {
    reg.all()
        .filter(|e| e.kind == EntityKind::Project)
        .filter(|e| {
            appears(text, &fold(&e.name))
                || project_alias_in_scope(reg, e).any(|alias| appears(text, &fold(alias)))
        })
        .map(|e| e.id.clone())
        .collect()
}

fn clause_quote_matches(part: &str, quote: &str) -> bool {
    if quote_in(part, quote) {
        return true;
    }
    let stripped = fold(quote);
    let stripped = stripped.trim_end_matches(['.', ';', '!', '?', ',']);
    !stripped.is_empty() && fold(part).contains(stripped)
}

/// The one clause that contains `quote`, or empty when the quote is ambiguous.
pub(crate) fn clause_for_quote(line: &str, quote: &str, focus: Option<&str>) -> String {
    let parts = folded_clauses(line);
    let matches: Vec<_> = parts
        .iter()
        .filter(|part| clause_quote_matches(part, quote))
        .cloned()
        .collect();
    if matches.len() == 1 {
        return matches.into_iter().next().expect("one clause");
    }
    if folded_clauses(quote).len() > 1 {
        return String::new();
    }
    if let Some(focus) = focus.filter(|focus| !focus.is_empty()) {
        let focused: Vec<_> = parts
            .iter()
            .filter(|part| appears(part, focus) || fold(part).contains(focus))
            .cloned()
            .collect();
        if focused.len() == 1 {
            return focused.into_iter().next().expect("one focused clause");
        }
        let focused_matches: Vec<_> = matches
            .iter()
            .filter(|part| appears(part, focus) || fold(part).contains(focus))
            .cloned()
            .collect();
        if focused_matches.len() == 1 {
            return focused_matches
                .into_iter()
                .next()
                .expect("one focused match");
        }
    }
    if parts.len() > 1 {
        return String::new();
    }
    parts.into_iter().next().unwrap_or_else(|| fold(line))
}

/// Projects evidenced by a quote. A quote covering several clauses gives none.
pub(crate) fn projects_for_quote(
    reg: &Registry,
    line: &str,
    quote: &str,
    focus: Option<&str>,
) -> Vec<EntityId> {
    let quote_clauses = folded_clauses(quote);
    if quote_clauses.len() == 1 {
        let from_quote = named_projects(reg, &quote_clauses[0]);
        if !from_quote.is_empty() {
            return from_quote;
        }
    } else if quote_clauses.len() > 1 {
        return Vec::new();
    }
    let clause = clause_for_quote(line, quote, focus);
    let from_clause = named_projects(reg, &clause);
    if !from_clause.is_empty() {
        return from_clause;
    }
    if folded_clauses(line).len() == 1 {
        let from_line = named_projects(reg, &fold(line));
        if from_line.len() == 1 {
            return from_line;
        }
    }
    Vec::new()
}

/// Local text used as project evidence for a quote.
pub(crate) fn local_evidence(line: &str, quote: &str, focus: Option<&str>) -> String {
    let clause = clause_for_quote(line, quote, focus);
    if !clause.is_empty() {
        return clause;
    }
    if folded_clauses(quote).len() == 1 {
        fold(quote)
    } else {
        String::new()
    }
}

/// Clauses of `text` that name `person`.
pub(crate) fn clauses_naming(text: &str, person: &str) -> Vec<String> {
    let needle = fold(person);
    if needle.is_empty() {
        return Vec::new();
    }
    clauses_or_whole(text)
        .into_iter()
        .filter(|clause| appears(clause, &needle))
        .collect()
}

/// Evidence used to judge one person: only the quote clauses that name them.
pub(crate) fn person_evidence(quote: &str, person: &str) -> String {
    let named = clauses_naming(quote, person);
    if named.is_empty() {
        fold(quote)
    } else {
        named.join(" ")
    }
}

/// Clauses that contain `needle`, or every clause when none do.
pub(crate) fn clauses_containing(text: &str, needle: &str) -> Vec<String> {
    let clauses = clauses_or_whole(text);
    let folded = fold(needle);
    let hits: Vec<_> = clauses
        .iter()
        .filter(|clause| appears(clause, &folded) || clause.contains(&folded))
        .cloned()
        .collect();
    if hits.is_empty() {
        clauses
    } else {
        hits
    }
}
