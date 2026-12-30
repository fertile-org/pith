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

/// "lần thứ 2", "người thứ 3": `thứ N` as an ordinal, not a weekday.
fn vi_ordinal_use(before: &str) -> bool {
    before.split_whitespace().next_back().is_some_and(|w| {
        matches!(w.to_lowercase().as_str(), "lần" | "việc" | "người" | "cái" | "bước" | "điều" | "bài")
    })
}

/// Resolve the earliest relative-date phrase in `text` against `captured`.
/// Ties on start position go to the longer match. Diacritics are significant.
pub fn resolve_relative(text: &str, captured: NaiveDateTime) -> Option<When> {
    let text = nfc(text);
    let d = captured.date();
    let mut best: Option<(usize, usize, Captures, Rule)> = None;
    for (re, rule) in table() {
        let ordinal = matches!(rule, Rule::ViWeekday);
        if let Some(c) = re.captures_iter(&text).find(|c| {
            !(ordinal && c.get(0).is_some_and(|m| vi_ordinal_use(&text[..m.start()])))
        }) {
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

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Explicit calendar dates written in `text`: ISO, `d/m[/y]`, `d.m.yyyy`,
/// `<d> <Mon>`, `<Mon> <d>` and `<d> tháng <m>`. A missing year is `year`.
pub fn explicit_dates(text: &str, year: i32) -> Vec<NaiveDate> {
    dated_spans(&nfc(text), year).into_iter().map(|(date, _)| date).collect()
}

/// Byte ranges refer to the NFC-normalized input.
pub(crate) fn dated_spans(text: &str, year: i32) -> Vec<(NaiveDate, std::ops::Range<usize>)> {
    static RES: OnceLock<[Regex; 6]> = OnceLock::new();
    let res = RES.get_or_init(|| {
        let mon = MONTHS.join("|");
        [
            Regex::new(r"\b(\d{4})-(\d{2})-(\d{2})\b").unwrap(),
            Regex::new(r"\b(\d{1,2})/(\d{1,2})(?:/(\d{2,4}))?\b").unwrap(),
            Regex::new(&format!(r"(?i)\b(\d{{1,2}})(?:st|nd|rd|th)?\s+({mon})[a-z]*(?:,?\s+(\d{{4}}))?\b")).unwrap(),
            Regex::new(&format!(r"(?i)\b({mon})[a-z]*\.?\s+(\d{{1,2}})(?:st|nd|rd|th)?(?:,?\s+(\d{{4}}))?\b")).unwrap(),
            Regex::new(r"(?i)\b(\d{1,2})\s+tháng\s+(\d{1,2})(?:\s+năm\s+(\d{4}))?\b").unwrap(),
            Regex::new(r"\b(\d{1,2})\.(\d{1,2})\.(\d{4})\b").unwrap(),
        ]
    });
    let num = |s: &str| s.parse::<u32>().ok();
    let mon_of = |s: &str| MONTHS.iter().position(|m| s.to_lowercase().starts_with(m)).map(|i| i as u32 + 1);
    let mut out = Vec::new();
    let mut push = |c: &Captures<'_>, y: i32, m: Option<u32>, d: Option<u32>| {
        if let (Some(m), Some(d)) = (m, d) {
            if let Some(date) = NaiveDate::from_ymd_opt(y, m, d) {
                out.push((date, c.get(0).expect("date match").range()));
            }
        }
    };
    for c in res[0].captures_iter(text) {
        push(&c, c[1].parse().unwrap_or(0), num(&c[2]), num(&c[3]));
    }
    for c in res[1].captures_iter(text) {
        let y = c.get(3).map_or(year, |y| {
            let v: i32 = y.as_str().parse().unwrap_or(0);
            if y.as_str().len() == 2 { 2000 + v } else { v }
        });
        push(&c, y, num(&c[2]), num(&c[1]));
    }
    for c in res[2].captures_iter(text) {
        push(&c, c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(year), mon_of(&c[2]), num(&c[1]));
    }
    for c in res[3].captures_iter(text) {
        push(&c, c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(year), mon_of(&c[1]), num(&c[2]));
    }
    for c in res[4].captures_iter(text) {
        push(&c, c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(year), num(&c[2]), num(&c[1]));
    }
    for c in res[5].captures_iter(text) {
        push(&c, c[3].parse().unwrap_or(0), num(&c[2]), num(&c[1]));
    }
    out
}

/// Numeric dates with two distinct valid month/day interpretations.
pub(crate) fn ambiguous_numeric_date(text: &str) -> bool {
    static NUMERIC: OnceLock<Regex> = OnceLock::new();
    let regex = NUMERIC.get_or_init(|| Regex::new(
        r"\b(?:(\d{1,2})/(\d{1,2})(?:/\d{2,4})?|(\d{1,2})\.(\d{1,2})\.\d{4})\b"
    ).unwrap());
    regex.captures_iter(text).any(|capture| {
        let (a, b) = if let Some(day) = capture.get(1) {
            (day.as_str(), &capture[2])
        } else {
            (&capture[3], &capture[4])
        };
        let a = a.parse::<u32>().unwrap_or(0);
        let b = b.parse::<u32>().unwrap_or(0);
        a != b && (1..=12).contains(&a) && (1..=12).contains(&b)
    })
}
