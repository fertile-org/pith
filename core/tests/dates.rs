use chrono::{NaiveDate, NaiveDateTime};
use pith_core::dates::{chat_timestamp, resolve_relative};
use pith_core::records::When;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}
fn cap() -> NaiveDateTime {
    d(2026, 12, 12).and_hms_opt(10, 0, 0).unwrap()
}
fn day(y: i32, m: u32, dd: u32) -> Option<When> {
    Some(When::Day(d(y, m, dd)))
}
fn range(a: (i32, u32, u32), b: (i32, u32, u32)) -> Option<When> {
    Some(When::Range { from: d(a.0, a.1, a.2), to: d(b.0, b.1, b.2) })
}

#[test]
fn timestamps() {
    let t = chat_timestamp("[08/12/2026 14:16:35] Lộc: Dạ", true).unwrap();
    assert_eq!(t, d(2026, 12, 8).and_hms_opt(14, 16, 35).unwrap());
    let t = chat_timestamp("  08/12/2026 14:16 Lộc: Dạ", true).unwrap();
    assert_eq!(t, d(2026, 12, 8).and_hms_opt(14, 16, 0).unwrap());
    let t = chat_timestamp("[12/08/2026 14:16:35] x", false).unwrap();
    assert_eq!(t, d(2026, 12, 8).and_hms_opt(14, 16, 35).unwrap());
    assert!(chat_timestamp("hello [08/12/2026 14:16]", true).is_none());
    assert!(chat_timestamp("[31/02/2026 14:16] x", true).is_none());
}

#[test]
fn relative_basics() {
    assert_eq!(resolve_relative("hôm qua", cap()), day(2026, 12, 11));
    assert_eq!(resolve_relative("Hôm Nay", cap()), day(2026, 12, 12));
    assert_eq!(resolve_relative("ngày mai", cap()), day(2026, 12, 13));
    assert_eq!(resolve_relative("see you tomorrow", cap()), day(2026, 12, 13));
    assert_eq!(resolve_relative("yesterday", cap()), day(2026, 12, 11));
    assert_eq!(resolve_relative("next week", cap()), range((2026, 12, 14), (2026, 12, 20)));
    assert_eq!(resolve_relative("tuần này", cap()), range((2026, 12, 7), (2026, 12, 13)));
    assert_eq!(resolve_relative("tuần trước", cap()), range((2026, 11, 30), (2026, 12, 6)));
    assert_eq!(resolve_relative("tuần tới", cap()), range((2026, 12, 14), (2026, 12, 20)));
    assert_eq!(resolve_relative("giữa tuần sau live cũng đc", cap()), range((2026, 12, 15), (2026, 12, 17)));
    assert_eq!(resolve_relative("mid next week", cap()), range((2026, 12, 15), (2026, 12, 17)));
    assert_eq!(resolve_relative("như hổm anh nói", cap()), range((2026, 12, 5), (2026, 12, 11)));
    assert_eq!(resolve_relative("hôm trước", cap()), range((2026, 12, 5), (2026, 12, 11)));
}

#[test]
fn relative_weekdays() {
    assert_eq!(resolve_relative("thứ 2 tuần sau", cap()), day(2026, 12, 14));
    assert_eq!(resolve_relative("thứ 2", cap()), day(2026, 12, 14));
    assert_eq!(resolve_relative("chủ nhật tuần trước", cap()), day(2026, 12, 6));
    assert_eq!(resolve_relative("thứ bảy", cap()), day(2026, 12, 19));
    assert_eq!(resolve_relative("last Friday", cap()), day(2026, 12, 11));
    assert_eq!(resolve_relative("next Monday", cap()), day(2026, 12, 14));
    assert_eq!(resolve_relative("this Friday", cap()), day(2026, 12, 11));
    assert_eq!(resolve_relative("on friday", cap()), day(2026, 12, 18));
}

#[test]
fn relative_matching_rules() {
    assert_eq!(resolve_relative("nothing here", cap()), None);
    assert_eq!(resolve_relative("hom qua", cap()), None);
    assert_eq!(resolve_relative("xhôm quay", cap()), None);
    assert_eq!(resolve_relative("thứ 20", cap()), None);
    // earliest match wins
    assert_eq!(resolve_relative("hôm qua hoặc ngày mai", cap()), day(2026, 12, 11));
    assert_eq!(resolve_relative("tomorrow, not yesterday", cap()), day(2026, 12, 13));
    // NFC-normalised input (decomposed diacritics)
    assert_eq!(resolve_relative("ho\u{302}m qua", cap()), day(2026, 12, 11));
}

#[test]
fn vietnamese_ordinals_are_not_weekdays() {
    assert_eq!(resolve_relative("Đây là lần thứ 2 build fail", cap()), None);
    assert_eq!(resolve_relative("lần thứ 3 rồi, họp thứ 5", cap()), day(2026, 12, 17));
}

#[test]
fn explicit_dates_keep_written_years_and_both_range_endpoints() {
    use pith_core::dates::explicit_dates;

    let date = |s: &str| s.parse::<chrono::NaiveDate>().unwrap();
    assert_eq!(explicit_dates("Jan 1, 2027", 2026), [date("2027-01-01")]);
    assert_eq!(explicit_dates("Jan. 1, 2027", 2026), [date("2027-01-01")]);
    assert_eq!(explicit_dates("1.1.2027", 2026), [date("2027-01-01")]);
    assert!(explicit_dates("Metric: 1.2", 2026).is_empty());
    assert_eq!(explicit_dates("3 tháng 1 năm 2027", 2026), [date("2027-01-03")]);
    assert_eq!(explicit_dates("28/12/2026-3/1/2027", 2026), [date("2026-12-28"), date("2027-01-03")]);
}
