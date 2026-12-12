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
