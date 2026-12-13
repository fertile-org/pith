use chrono::{DateTime, FixedOffset, TimeZone};
use pith_core::inbox::{append, read_all};
use pith_core::kb::Kb;
use std::collections::HashSet;
use std::sync::Arc;

fn now() -> DateTime<FixedOffset> {
    FixedOffset::east_opt(7 * 3600).unwrap().with_ymd_and_hms(2026, 12, 12, 14, 32, 5).unwrap()
}

fn kb() -> (tempfile::TempDir, Kb) {
    let d = tempfile::tempdir().unwrap();
    let kb = Kb::init(&d.path().join("kb"), "Hung", &[]).unwrap();
    (d, kb)
}

#[test]
fn append_then_read_roundtrip() {
    let (_d, kb) = kb();
    let text = "Assigned ticket ABC-XYZ to Alex\nLộc nói: xong rồi\n\nlast line\n";
    let n = append(&kb, text, now()).unwrap();
    assert!(regex::Regex::new(r"^n_20261212143205_[a-z2-7]{13}$").unwrap().is_match(n.id.as_str()));
    let all = read_all(&kb).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].text, pith_core::text::nfc(text));
    assert_eq!(all[0].id, n.id);
    assert_eq!(all[0].device, kb.device);
    assert_eq!(all[0].captured_at, now());
    assert!(kb.inbox_dir().join("2026-12-12.md").is_file());
}

#[test]
fn rejects_blank() {
    let (_d, kb) = kb();
    assert!(append(&kb, "  \n ", now()).is_err());
    assert!(read_all(&kb).unwrap().is_empty());
}

#[test]
fn header_lookalike_body_is_not_split() {
    let (_d, kb) = kb();
    let text = "first\n## 14:32:05 · note\n## Heading\nlast";
    append(&kb, text, now()).unwrap();
    let all = read_all(&kb).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].text, text);
}

#[test]
fn huge_paste() {
    let (_d, kb) = kb();
    let text: String = "ệ".repeat(20_000);
    append(&kb, &text, now()).unwrap();
    append(&kb, "after", now()).unwrap();
    let all = read_all(&kb).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|n| n.text.chars().count() == 20_000));
}

#[test]
fn concurrent_appends_lose_nothing() {
    let (_d, kb) = kb();
    let kb = Arc::new(kb);
    let hs: Vec<_> = (0..8)
        .map(|t| {
            let kb = kb.clone();
            std::thread::spawn(move || {
                for i in 0..25 {
                    append(&kb, &format!("thread {t} note {i}\nsecond line"), now()).unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let all = read_all(&kb).unwrap();
    assert_eq!(all.len(), 200);
    assert_eq!(all.iter().map(|n| n.id.clone()).collect::<HashSet<_>>().len(), 200);
    let want: HashSet<String> =
        (0..8).flat_map(|t| (0..25).map(move |i| format!("thread {t} note {i}\nsecond line"))).collect();
    assert_eq!(all.iter().map(|n| n.text.clone()).collect::<HashSet<_>>(), want);
}

#[test]
fn add_is_fast() {
    let (_d, kb) = kb();
    let start = std::time::Instant::now();
    for i in 0..50 {
        append(&kb, &format!("note {i}"), now()).unwrap();
    }
    assert!(start.elapsed().as_millis() / 50 < 50, "too slow: {:?}", start.elapsed());
}

#[test]
fn exact_header_lines_in_body_roundtrip() {
    let (_d, kb) = kb();
    let h = "## 14:32:05+07:00 · n_20261212143205_abcdefghijklm";
    let text = format!("before\n{h}\n\\{h}\n\\\\{h}\nafter\n");
    append(&kb, &text, now()).unwrap();
    append(&kb, "next", now()).unwrap();
    let all = read_all(&kb).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|n| n.text == text));
}

#[test]
fn incomplete_trailing_entry_is_skipped() {
    let (_d, kb) = kb();
    append(&kb, "whole", now()).unwrap();
    let f = kb.inbox_dir().join("2026-12-12.md");
    let mut s = std::fs::read_to_string(&f).unwrap();
    s.push_str("## 14:40:00+07:00 · n_20261212144000_abcdefghijklm\nhalf writt");
    std::fs::write(&f, s).unwrap();
    let all = read_all(&kb).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].text, "whole");
}

#[test]
fn append_after_torn_tail_is_not_swallowed() {
    let (_d, kb) = kb();
    append(&kb, "whole", now()).unwrap();
    let f = kb.inbox_dir().join("2026-12-12.md");
    let mut s = std::fs::read_to_string(&f).unwrap();
    s.push_str("## 14:40:00+07:00 · n_20261212144000_abcdefghijklm\nhalf writt");
    std::fs::write(&f, s).unwrap();
    let n = append(&kb, "after", now()).unwrap();
    let all = read_all(&kb).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|x| x.id == n.id && x.text == "after"));
}

fn torn_between(torn: &[u8]) {
    let (_d, kb) = kb();
    let a = append(&kb, "note A", now()).unwrap();
    let f = kb.inbox_dir().join("2026-12-12.md");
    let mut bytes = std::fs::read(&f).unwrap();
    bytes.extend_from_slice(torn);
    std::fs::write(&f, bytes).unwrap();
    let c = append(&kb, "note C", now() + chrono::Duration::seconds(60)).unwrap();
    let all = read_all(&kb).unwrap();
    let texts: Vec<_> = all.iter().map(|n| (n.id.clone(), n.text.as_str())).collect();
    assert_eq!(texts, vec![(a.id, "note A"), (c.id, "note C")], "torn: {torn:?}");
}

#[test]
fn torn_header_prefix_does_not_drop_the_previous_note() {
    torn_between(b"## 14:3");
    torn_between(b"##");
    torn_between(b"## 14:30:00+07:00 \xC2");
}

#[test]
fn nul_tail_does_not_drop_the_previous_note() {
    torn_between(&[0u8; 3]);
}

#[test]
fn torn_multibyte_char_does_not_drop_the_previous_note() {
    torn_between(b"\xE1\xBB");
}
