//! Note preparation: ticket keys, @mentions and chat-line speakers.

use crate::dates::chat_timestamp_prefix;
use crate::inbox::Note;
use crate::text::nfc;
use chrono::NaiveDateTime;
use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct ChatLine {
    pub at: Option<NaiveDateTime>,
    pub speaker: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub note: Note,
    pub ticket_keys: Vec<String>,
    pub mentions: Vec<String>,
    /// Mentions in the owner's own text: lines with no chat speaker.
    pub owner_mentions: Vec<String>,
    pub lines: Vec<ChatLine>,
}

fn dedup_push(v: &mut Vec<String>, s: String) {
    if !v.contains(&s) {
        v.push(s);
    }
}

fn ticket_keys(text: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\b[A-Z][A-Z0-9]{1,9}-\d+\b").unwrap());
    let mut out = Vec::new();
    for m in re.find_iter(text) {
        dedup_push(&mut out, m.as_str().to_string());
    }
    out
}

fn mentions(text: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?:^|[^\p{L}\p{M}\p{N}_.@])@(\p{Lu}[\p{L}\p{M}0-9_]*(?:[ \t]+\p{Lu}[\p{L}\p{M}0-9_]*){0,2})").unwrap()
    });
    let mut out = Vec::new();
    for c in re.captures_iter(text) {
        let name = c[1].split_whitespace().collect::<Vec<_>>().join(" ");
        dedup_push(&mut out, name);
    }
    out
}

/// Speaker name (1-4 words of letters/dots) then `:` and a space or end of line.
fn speaker_split(rest: &str) -> Option<(String, String)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^\s*([\p{L}\p{M}.]+(?:[ \t]+[\p{L}\p{M}.]+){0,3}):(?:[ \t]+(.*)|\s*)$").unwrap()
    });
    let c = re.captures(rest)?;
    Some((c[1].to_string(), c.get(2).map_or("", |m| m.as_str()).to_string()))
}

fn chat_lines(text: &str, day_first: bool) -> Vec<ChatLine> {
    let mut lines: Vec<ChatLine> = Vec::new();
    let mut preamble: Vec<&str> = Vec::new();
    for raw in text.lines() {
        let spoken = chat_timestamp_prefix(raw, day_first)
            .and_then(|(at, n)| speaker_split(&raw[n..]).map(|(who, t)| (at, who, t)));
        match spoken {
            Some((at, who, t)) => {
                if lines.is_empty() && !preamble.is_empty() {
                    lines.push(plain(&preamble));
                }
                lines.push(ChatLine { at: Some(at), speaker: Some(who), text: t });
            }
            None => match lines.last_mut() {
                Some(l) => {
                    l.text.push('\n');
                    l.text.push_str(raw);
                }
                None => preamble.push(raw),
            },
        }
    }
    if lines.is_empty() {
        lines.push(plain(&preamble));
    }
    lines.retain(|l| l.speaker.is_some() || !l.text.trim().is_empty());
    lines
}

fn plain(raw: &[&str]) -> ChatLine {
    ChatLine { at: None, speaker: None, text: raw.join("\n").trim_end().to_string() }
}

pub fn prepare(note: &Note, day_first: bool) -> Prepared {
    let text = nfc(&note.text);
    let lines = chat_lines(&text, day_first);
    let mut owner_mentions = Vec::new();
    for l in lines.iter().filter(|l| l.speaker.is_none()) {
        for m in mentions(&l.text) {
            dedup_push(&mut owner_mentions, m);
        }
    }
    Prepared {
        owner_mentions,
        ticket_keys: ticket_keys(&text),
        mentions: mentions(&text),
        lines,
        note: note.clone(),
    }
}
