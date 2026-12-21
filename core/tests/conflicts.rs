use chrono::{DateTime, FixedOffset, NaiveDate};
use pith_core::conflicts::check;
use pith_core::ids::{BatchId, EntityId, FactId, NoteId};
use pith_core::inbox::Note;
use pith_core::records::*;
use pith_core::state::{DecisionRow, ItemState, MetricState, State};

fn ts(day: u32, hour: u32) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T{hour:02}:00:00+07:00")).unwrap()
}
fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
}
fn eid(s: &str) -> EntityId {
    EntityId::new(s)
}
fn note(day: u32) -> Note {
    Note { id: NoteId::new("n-new"), device: "d".into(), captured_at: ts(day, 10), text: "x".into() }
}
fn fact(id: &str, body: FactBody, when: Option<u32>, speaker: Option<&str>, at: DateTime<FixedOffset>) -> Fact {
    Fact {
        id: FactId::new(id),
        note: NoteId::new("n-old"),
        batch: BatchId::new("b"),
        body,
        when: when.map(|w| When::Day(d(w))),
        when_text: None,
        quote: "q".into(),
        speaker: speaker.map(eid),
        status: Status::Confirmed,
        doubts: vec![],
        by: "t".into(),
        at,
    }
}
fn item(op: ItemOp, to: Option<&str>, st: Option<ItemStatus>) -> FactBody {
    FactBody::Item { op, item: eid("item/abc-1"), to: to.map(eid), to_status: st, due: None, project: None, text: None }
}
fn item_state(owner: Option<&str>, facts: &[&Fact]) -> ItemState {
    ItemState {
        owner: owner.map(eid),
        status: ItemStatus::InProgress,
        since: None,
        due: None,
        project: None,
        facts: facts.iter().map(|f| f.id.clone()).collect(),
        confirmed: true,
    }
}
fn state_with(item_st: Option<ItemState>, facts: &[&Fact]) -> State {
    let mut s = State::default();
    if let Some(i) = item_st {
        s.items.insert(eid("item/abc-1"), i);
    }
    for f in facts {
        s.facts.insert(f.id.clone(), (*f).clone());
    }
    s
}
fn done() -> FactBody {
    item(ItemOp::Status, None, Some(ItemStatus::Done))
}

// Rule 1
#[test]
fn rule1_done_by_non_owner() {
    let st = state_with(Some(item_state(Some("person/lan"), &[])), &[]);
    let f = fact("f1", done(), Some(10), Some("person/bao"), ts(10, 9));
    let r = check(&f, &note(10), &st, &[]);
    assert_eq!(r, vec!["ABC-1 is owned by lan, but bao marked it done".to_string()]);
}
#[test]
fn rule1_done_by_non_owner_negative() {
    let st = state_with(Some(item_state(Some("person/lan"), &[])), &[]);
    let by_owner = fact("f1", done(), Some(10), Some("person/lan"), ts(10, 9));
    assert!(check(&by_owner, &note(10), &st, &[]).is_empty());
    let by_kb_owner = fact("f2", done(), Some(10), Some("person/me"), ts(10, 9));
    assert!(check(&by_kb_owner, &note(10), &st, &[]).is_empty());
    let no_one = fact("f3", done(), Some(10), None, ts(10, 9));
    assert!(check(&no_one, &note(10), &st, &[]).is_empty());
}

// Rule 2
#[test]
fn rule2_reassign_right_after_assign() {
    let a = fact("fa", item(ItemOp::Assign, Some("person/lan"), None), Some(10), None, ts(10, 9));
    let st = state_with(Some(item_state(Some("person/lan"), &[&a])), &[&a]);
    let f = fact("f1", item(ItemOp::Assign, Some("person/bao"), None), Some(11), None, ts(11, 9));
    let r = check(&f, &note(11), &st, &[]);
    assert_eq!(r.len(), 1, "{r:?}");
    assert!(r[0].contains("lan") && r[0].contains("bao"));
}
#[test]
fn rule2_reassign_in_same_batch() {
    let a = fact("fa", item(ItemOp::Assign, Some("person/lan"), None), Some(1), None, ts(1, 9));
    let st = state_with(Some(item_state(Some("person/lan"), &[&a])), &[&a]);
    let f = fact("f1", item(ItemOp::Assign, Some("person/bao"), None), Some(11), None, ts(11, 9));
    let other = fact("f2", item(ItemOp::Assign, Some("person/hoa"), None), Some(11), None, ts(11, 9));
    assert_eq!(check(&f, &note(11), &st, &[other]).len(), 1);
}
#[test]
fn rule2_reassign_negative() {
    let a = fact("fa", item(ItemOp::Assign, Some("person/lan"), None), Some(1), None, ts(1, 9));
    let st = state_with(Some(item_state(Some("person/lan"), &[&a])), &[&a]);
    let f = fact("f1", item(ItemOp::Assign, Some("person/bao"), None), Some(11), None, ts(11, 9));
    assert!(check(&f, &note(11), &st, &[]).is_empty(), "old assignment");
    let same = fact("f3", item(ItemOp::Assign, Some("person/lan"), None), Some(2), None, ts(2, 9));
    assert!(check(&same, &note(2), &st, &[]).is_empty(), "same owner");
}

// Rule 3
fn metric_state(latest: f64) -> State {
    let mut s = State::default();
    s.metrics.insert(
        "signups".into(),
        MetricState { latest: (latest, None, d(1)), series: vec![(d(1), latest)], facts: vec![], confirmed: true },
    );
    s
}
fn metric(v: f64) -> FactBody {
    FactBody::Metric { name: "Signups".into(), value: v, unit: None }
}
#[test]
fn rule3_metric_jump() {
    let st = metric_state(100.0);
    for v in [1500.0, 5.0] {
        let f = fact("f1", metric(v), Some(10), None, ts(10, 9));
        assert_eq!(check(&f, &note(10), &st, &[]).len(), 1, "{v}");
    }
}
#[test]
fn rule3_metric_jump_negative() {
    let st = metric_state(100.0);
    let f = fact("f1", metric(150.0), Some(10), None, ts(10, 9));
    assert!(check(&f, &note(10), &st, &[]).is_empty());
    let zero = metric_state(0.0);
    let f = fact("f2", metric(500.0), Some(10), None, ts(10, 9));
    assert!(check(&f, &note(10), &zero, &[]).is_empty());
    let f = fact("f3", metric(5.0), Some(10), None, ts(10, 9));
    assert!(check(&f, &note(10), &State::default(), &[]).is_empty());
}

// Rule 4
fn dec_state(when: u32) -> State {
    let mut s = State::default();
    s.decisions.push(DecisionRow {
        project: Some(eid("project/web")),
        text: "use postgres".into(),
        when: d(when),
        in_force: true,
        facts: vec![FactId::new("fd")],
        confirmed: true,
    });
    s
}
fn reverse(target: Option<&str>) -> FactBody {
    FactBody::Decision {
        op: DecisionOp::Reverse,
        project: Some(eid("project/web")),
        text: "no postgres".into(),
        target: target.map(FactId::new),
    }
}
#[test]
fn rule4_same_day_reversal() {
    let st = dec_state(10);
    let f = fact("f1", reverse(None), Some(10), None, ts(10, 9));
    assert_eq!(check(&f, &note(10), &st, &[]).len(), 1);
    let f = fact("f2", reverse(Some("fd")), None, None, ts(10, 9));
    assert_eq!(check(&f, &note(10), &st, &[]).len(), 1, "target + note date");
}
#[test]
fn rule4_same_day_reversal_negative() {
    let st = dec_state(10);
    let f = fact("f1", reverse(None), Some(12), None, ts(12, 9));
    assert!(check(&f, &note(12), &st, &[]).is_empty());
    let f = fact("f2", reverse(Some("fd")), Some(12), None, ts(12, 9));
    assert!(check(&f, &note(12), &st, &[]).is_empty());
    let mut out = dec_state(12);
    out.decisions[0].in_force = false;
    let f = fact("f3", reverse(None), Some(12), None, ts(12, 9));
    assert!(check(&f, &note(12), &out, &[]).is_empty(), "not in force");
}

// Rule 5
#[test]
fn rule5_out_of_order() {
    // existing status fact effective on 10th, filed on the 11th; a new note captured on the 14th says done on the 8th.
    let e = fact("fe", item(ItemOp::Status, None, Some(ItemStatus::Blocked)), Some(10), None, ts(11, 9));
    let st = state_with(Some(item_state(None, &[&e])), &[&e]);
    let f = fact("f1", item(ItemOp::Status, None, Some(ItemStatus::Open)), Some(8), None, ts(14, 9));
    let r = check(&f, &note(14), &st, &[]);
    assert_eq!(r.len(), 1, "{r:?}");
}
#[test]
fn rule5_out_of_order_negative() {
    let e = fact("fe", item(ItemOp::Status, None, Some(ItemStatus::Blocked)), Some(10), None, ts(11, 9));
    let st = state_with(Some(item_state(None, &[&e])), &[&e]);
    // later effective date: in order
    let f = fact("f1", item(ItemOp::Status, None, Some(ItemStatus::Done)), Some(12), None, ts(14, 9));
    assert!(check(&f, &note(14), &st, &[]).is_empty());
    // earlier date but note captured before the existing fact was filed
    let f = fact("f2", item(ItemOp::Status, None, Some(ItemStatus::Open)), Some(8), None, ts(9, 9));
    assert!(check(&f, &note(9), &st, &[]).is_empty());
    // different field
    let f = fact("f3", item(ItemOp::Due, None, None), Some(8), None, ts(14, 9));
    assert!(check(&f, &note(14), &st, &[]).is_empty());
}

// ---- final review item 7: same-batch assigns of an unowned item ----

#[test]
fn rule2_same_batch_conflict_without_an_existing_owner() {
    let st = State::default();
    let first = fact("f1", item(ItemOp::Assign, Some("person/lan"), None), Some(10), None, ts(10, 9));
    let second = fact("f2", item(ItemOp::Assign, Some("person/bao"), None), Some(10), None, ts(10, 9));
    let r = check(&second, &note(10), &st, &[first.clone()]);
    assert_eq!(r.len(), 1, "{r:?}");
    let same = fact("f3", item(ItemOp::Assign, Some("person/lan"), None), Some(10), None, ts(10, 9));
    assert!(check(&same, &note(10), &st, &[first]).is_empty());
}

#[test]
fn completed_create_checks_owner_and_status_history() {
    let later = fact("later", item(ItemOp::Status, None, Some(ItemStatus::Blocked)), Some(12), None, ts(12, 8));
    let st = state_with(Some(item_state(Some("person/lan"), &[&later])), &[&later]);
    let first = item(ItemOp::Create, Some("person/bao"), Some(ItemStatus::Done));
    let f = fact("earlier", first, Some(10), None, ts(13, 9));
    let reasons = check(&f, &note(13), &st, &[]);
    assert!(reasons.iter().any(|r| r.contains("bao marked it done")));
    assert!(reasons.iter().any(|r| r.contains("later status")));
}
