//! Chat timestamps and English/Vietnamese relative dates. Weeks start Monday.

use crate::records::When;
use crate::text::nfc;
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime};
use regex::{Captures, Regex};
use std::sync::OnceLock;

/// Parse a leading `[dd/mm/yyyy HH:MM(:SS)?]` (brackets optional; `mm/dd` when `!day_first`).
pub fn chat_timestamp(line: &str, day_first: bool) -> Option<NaiveDateTime> {
    chat_timestamp_prefix(line, day_first).map(|(t, _)| t)
}

/// Like [`chat_timestamp`], also returning the byte length of the timestamp prefix
/// in the NFC-normalised line (identical to `line` when it is already NFC).
pub fn chat_timestamp_prefix(line: &str, day_first: bool) -> Option<(NaiveDateTime, usize)> {
    static RES: OnceLock<[Regex; 2]> = OnceLock::new();
    let body = r"(\d{1,2})/(\d{1,2})/(\d{4})[ ,]+(\d{1,2}):(\d{2})(?::(\d{2}))?";
    let res = RES.get_or_init(|| {
        [
            Regex::new(&format!(r"^\s*\[\s*{body}\s*\]")).unwrap(),
            Regex::new(&format!(r"^\s*{body}")).unwrap(),
        ]
    });
    let line = nfc(line);
    let c = res.iter().find_map(|re| re.captures(&line))?;
    let n = |i: usize| c.get(i).map(|m| m.as_str().parse::<u32>().unwrap_or(u32::MAX));
    let (a, b) = (n(1)?, n(2)?);
    let (day, month) = if day_first { (a, b) } else { (b, a) };
    let year: i32 = c.get(3)?.as_str().parse().ok()?;
    let t = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(n(4)?, n(5)?, n(6).unwrap_or(0))?;
    Some((t, c.get(0)?.end()))
}

#[derive(Clone, Copy)]
enum Rule {
    Day(i64),
    Week(i64),
    MidWeek(i64),
    PastWeek,
    EnWeekday,
    EnBareWeekday,
    ViWeekday,
}

const EN_DAYS: &str = "monday|tuesday|wednesday|thursday|friday|saturday|sunday";

fn table() -> &'static Vec<(Regex, Rule)> {
    static T: OnceLock<Vec<(Regex, Rule)>> = OnceLock::new();
    T.get_or_init(|| {
        let vi_day = r"(?:thứ\s+(?:2|hai|3|ba|4|tư|5|năm|6|sáu|7|bảy)|chủ\s+nhật)";
        let rows: Vec<(String, Rule)> = vec![
            (r"today|hôm\s+nay".into(), Rule::Day(0)),
            (r"yesterday|hôm\s+qua".into(), Rule::Day(-1)),
            (r"tomorrow|ngày\s+mai".into(), Rule::Day(1)),
            (r"last\s+week|tuần\s+trước".into(), Rule::Week(-1)),
            (r"this\s+week|tuần\s+này".into(), Rule::Week(0)),
            (r"next\s+week|tuần\s+(?:sau|tới)".into(), Rule::Week(1)),
            (r"mid\s+next\s+week|giữa\s+tuần\s+(?:sau|tới)".into(), Rule::MidWeek(1)),
            (r"hổm|hôm\s+trước".into(), Rule::PastWeek),
            (format!(r"(?:next|last|this)\s+(?:{EN_DAYS})"), Rule::EnWeekday),
            (format!(r"(?:{EN_DAYS})"), Rule::EnBareWeekday),
            (format!(r"{vi_day}(?:\s+tuần\s+(?:sau|tới|trước))?"), Rule::ViWeekday),
        ];
        rows.into_iter()
            .map(|(p, r)| (Regex::new(&format!(r"(?i)(?:^|\b){p}(?:\b|$)")).unwrap(), r))
            .collect()
    })
}

fn monday(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

fn week(d: NaiveDate, offset: i64) -> When {
    let from = monday(d) + Duration::weeks(offset);
    When::Range { from, to: from + Duration::days(6) }
}

/// Index 0 = Monday.
fn weekday_index(word: &str) -> Option<i64> {
    let w = word.to_lowercase();
    let w = w.split_whitespace().last()?;
    Some(match w {
        "monday" | "2" | "hai" => 0,
        "tuesday" | "3" | "ba" => 1,
        "wednesday" | "4" | "tư" => 2,
        "thursday" | "năm" | "5" => 3,
        "friday" | "6" | "sáu" => 4,
        "saturday" | "7" | "bảy" => 5,
        "sunday" | "nhật" => 6,
        _ => return None,
    })
}

fn next_after(d: NaiveDate, idx: i64) -> NaiveDate {
    let cur = d.weekday().num_days_from_monday() as i64;
    d + Duration::days((idx - cur - 1).rem_euclid(7) + 1)
}

fn prev_before(d: NaiveDate, idx: i64) -> NaiveDate {
    let cur = d.weekday().num_days_from_monday() as i64;
    d - Duration::days((cur - idx - 1).rem_euclid(7) + 1)
}

fn apply(rule: Rule, c: &Captures, d: NaiveDate) -> Option<When> {
    let text = c.get(0)?.as_str().to_lowercase();
    Some(match rule {
        Rule::Day(n) => When::Day(d + Duration::days(n)),
        Rule::Week(n) => week(d, n),
        Rule::MidWeek(n) => {
            let from = monday(d) + Duration::weeks(n) + Duration::days(1);
            When::Range { from, to: from + Duration::days(2) }
        }
        Rule::PastWeek => When::Range { from: d - Duration::days(7), to: d - Duration::days(1) },
        Rule::EnBareWeekday => When::Day(next_after(d, weekday_index(&text)?)),
        Rule::EnWeekday => {
            let idx = weekday_index(&text)?;
            let m = monday(d);
            When::Day(match text.split_whitespace().next()? {
                "next" => m + Duration::weeks(1) + Duration::days(idx),
                "this" => m + Duration::days(idx),
                _ => prev_before(d, idx),
            })
        }
        Rule::ViWeekday => {
            let idx = if text.starts_with("chủ") {
                6
            } else {
                weekday_index(text.split_whitespace().nth(1)?)?
            };
            let m = monday(d);
            if text.ends_with("sau") || text.ends_with("tới") {
                When::Day(m + Duration::weeks(1) + Duration::days(idx))
            } else if text.ends_with("trước") {
                When::Day(m - Duration::weeks(1) + Duration::days(idx))
            } else {
                When::Day(next_after(d, idx))
            }
        }
    })
}

/// Resolve the earliest relative-date phrase in `text` against `captured`.
/// Ties on start position go to the longer match. Diacritics are significant.
pub fn resolve_relative(text: &str, captured: NaiveDateTime) -> Option<When> {
    let text = nfc(text);
    let d = captured.date();
    let mut best: Option<(usize, usize, Captures, Rule)> = None;
    for (re, rule) in table() {
        if let Some(c) = re.captures(&text) {
            let m = c.get(0)?;
            let (s, len) = (m.start(), m.len());
            if best.as_ref().map_or(true, |(bs, bl, _, _)| s < *bs || (s == *bs && len > *bl)) {
                best = Some((s, len, c, *rule));
            }
        }
    }
    let (_, _, c, rule) = best?;
    apply(rule, &c, d)
}
