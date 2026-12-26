//! Text normalisation. Diacritics are never stripped ("Lộc" != "Lọc").

use unicode_normalization::UnicodeNormalization;

pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// NFC, lowercase, whitespace runs collapsed to one space, trimmed.
pub fn fold(s: &str) -> String {
    let lowered = nfc(s).to_lowercase();
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when the folded quote occurs in the folded note. An empty quote never matches.
pub fn quote_in(note: &str, quote: &str) -> bool {
    let q = fold(quote);
    !q.is_empty() && fold(note).contains(&q)
}

fn abbreviation_period(before: &str) -> bool {
    let word = before.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
    matches!(word, "dr" | "mr" | "mrs" | "ms" | "prof" | "st" | "jr" | "sr" | "vs" | "etc" | "mt" | "ft")
        || word.chars().count() == 1
}

fn split_clauses(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    for (i, (idx, ch)) in chars.iter().enumerate() {
        let boundary = match ch {
            ';' | '!' | '?' | '\n' => true,
            '.' => {
                if abbreviation_period(&line[start..*idx]) {
                    false
                } else {
                    chars.get(i + 1).map(|(_, next)| next.is_whitespace()).unwrap_or(true)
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
