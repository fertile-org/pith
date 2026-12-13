use chrono::DateTime;
use pith_core::ids::NoteId;
use pith_core::inbox::Note;
use pith_core::prep::prepare;

fn note(text: &str) -> Note {
    Note {
        id: NoteId::new("n1"),
        device: "d1".into(),
        captured_at: DateTime::parse_from_rfc3339("2026-12-08T14:30:00+07:00").unwrap(),
        text: text.into(),
    }
}

fn fixture(name: &str) -> String {
    let p = format!("{}/../fixtures/public/prep/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn ticket_keys_from_urls_deduped_in_order() {
    let p = prepare(&note("see https://jira.example.com/browse/ABC-1506 and ABC-1506 then XY2-7"), true);
    assert_eq!(p.ticket_keys, vec!["ABC-1506", "XY2-7"]);
    let p = prepare(&note(&fixture("assign.md")), true);
    assert_eq!(p.ticket_keys, vec!["ABC-1506", "ABC-1511"]);
}

#[test]
fn mentions_stop_at_non_uppercase_word() {
    let p = prepare(&note("@Nhật Quân @Lan có 2 cái task"), true);
    assert_eq!(p.mentions, vec!["Nhật Quân", "Lan"]);
    let p = prepare(&note("@Minh ơi, nhờ @Bảo."), true);
    assert_eq!(p.mentions, vec!["Minh", "Bảo"]);
    let p = prepare(&note(&fixture("assign.md")), true);
    assert_eq!(p.mentions, vec!["Nhật Quân", "Lan", "Bảo", "Minh"]);
}

#[test]
fn chat_paste_has_three_lines() {
    let p = prepare(&note(&fixture("chat.md")), true);
    let sp: Vec<_> = p.lines.iter().map(|l| l.speaker.as_deref()).collect();
    assert_eq!(sp, vec![Some("Lan"), Some("Minh"), Some("Minh")]);
    assert_eq!(p.lines[0].at.unwrap().to_string(), "2026-12-08 14:16:35");
    assert_eq!(p.lines[2].at.unwrap().to_string(), "2026-12-08 14:20:10");
    assert_eq!(p.lines[0].text, "Anh Minh ơi, build tối qua fail rồi");
    assert_eq!(
        p.lines[1].text,
        "ok em, để anh check log\ndòng này là phần tiếp theo, ABC-1506 vẫn chưa merge"
    );
    assert_eq!(p.ticket_keys, vec!["ABC-1506"]);
}

#[test]
fn preamble_before_first_speaker_is_own_line() {
    let p = prepare(&note("forwarded:\n[08/12/2026 14:16] Lan: hi"), true);
    assert_eq!(p.lines.len(), 2);
    assert_eq!(p.lines[0].speaker, None);
    assert_eq!(p.lines[0].at, None);
    assert_eq!(p.lines[0].text, "forwarded:");
    assert_eq!(p.lines[1].speaker.as_deref(), Some("Lan"));
}

#[test]
fn todo_list_is_one_unspoken_line() {
    let t = fixture("todo.md");
    let p = prepare(&note(&t), true);
    assert_eq!(p.lines.len(), 1);
    assert_eq!(p.lines[0].speaker, None);
    assert_eq!(p.lines[0].at, None);
    assert_eq!(p.lines[0].text, t.trim_end());
    assert!(p.ticket_keys.is_empty() && p.mentions.is_empty());
}

#[test]
fn timestamp_without_name_is_not_a_speaker_line() {
    let p = prepare(&note("[08/12/2026 14:16] just text here, no colon"), true);
    assert_eq!(p.lines.len(), 1);
    assert_eq!(p.lines[0].speaker, None);
}

#[test]
fn mention_needs_a_left_boundary() {
    let p = prepare(&note("mail foo@Bar.com about it"), true);
    assert!(p.mentions.is_empty(), "{:?}", p.mentions);
    let p = prepare(&note("(@Lan) and x@Lan"), true);
    assert_eq!(p.mentions, vec!["Lan"]);
}

#[test]
fn over_captured_mention_is_kept_as_written() {
    let p = prepare(&note("@Lan Please check"), true);
    assert_eq!(p.mentions, vec!["Lan Please"]);
}

#[test]
fn owner_mentions_exclude_other_speakers_lines() {
    let p = prepare(&note("@Bảo look at this\n[08/12/2026 14:16] Minh: @Lan ok"), true);
    assert_eq!(p.mentions, vec!["Bảo", "Lan"]);
    assert_eq!(p.owner_mentions, vec!["Bảo"]);
    let p = prepare(&note("hi @Lan"), true);
    assert_eq!(p.owner_mentions, vec!["Lan"]);
}
