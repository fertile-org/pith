use chrono::{DateTime, FixedOffset, NaiveDate};
use pith_core::entities::*;
use pith_core::ids::{BatchId, EntityId, FactId, NoteId};
use pith_core::inbox::Note;
use pith_core::records::*;
use pith_core::state::compute;
use pith_core::store::Knowledge;

fn ts(day: u32, sec: u32) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T09:00:{sec:02}+07:00")).unwrap()
}
fn d(day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
}
fn eid(s: &str) -> EntityId {
    EntityId::new(s)
}
fn note(n: &str, day: u32) -> Note {
    Note { id: NoteId::new(n), device: "d".into(), captured_at: ts(day, 0), text: "x".into() }
}
fn fact(id: &str, n: &str, batch: &str, body: FactBody, when: Option<NaiveDate>, sec: u32) -> Record {
    Record::Fact(Fact {
        id: FactId::new(id),
        note: NoteId::new(n),
        batch: BatchId::new(batch),
        body,
        when: when.map(When::Day),
        when_text: None,
        quote: "q".into(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "t".into(),
        at: ts(20, sec),
    })
}
fn item(op: ItemOp, i: &str, to: Option<&str>, st: Option<ItemStatus>) -> FactBody {
    FactBody::Item {
        op,
        item: eid(i),
        to: to.map(eid),
        to_status: st,
        due: None,
        project: None,
        text: None,
    }
}
fn corr(id: &str, op: CorrectionOp, source: CorrectionSource, status: Status, sec: u32) -> Record {
    Record::Correction(Correction {
        id: FactId::new(id),
        batch: BatchId::new("bc"),
        op,
        source,
        status,
        resolves: None,
        at: ts(21, sec),
    })
}
fn ent(i: &str, kind: EntityKind, name: &str, confirmed: bool) -> EntityRecord {
    EntityRecord {
        batch: BatchId::new("be"),
        op: EntityOp::Create { id: eid(i), kind, name: name.into() },
        status: if confirmed { Status::Confirmed } else { Status::Unconfirmed },
        at: ts(1, 0),
    }
}
fn knowledge(records: Vec<Record>, entities: Vec<EntityRecord>) -> Knowledge {
    Knowledge { records, entities, ..Default::default() }
}
fn base_entities() -> Vec<EntityRecord> {
    vec![
        ent("person/alex", EntityKind::Person, "Alex", true),
        ent("person/sam", EntityKind::Person, "Sam", true),
        ent("item/abc-1", EntityKind::Item, "ABC-1", true),
        ent("project/web", EntityKind::Project, "Web", true),
    ]
}
fn run(k: &Knowledge, notes: &[Note]) -> pith_core::state::State {
    use pith_core::{memory::Memory, state::advance};
    let mut m = Memory::from_parts(notes.to_vec(), Knowledge { records: Vec::new(), ..k.clone() });
    for end in (1..=k.records.len()).chain((0..k.records.len()).rev()) {
        let mut next = k.clone();
        next.records.truncate(end);
        let reg = Registry::from_knowledge(&next);
        let (st, _) = advance(&m, &next, notes, &reg);
        assert_eq!(st, compute(&next, notes, &reg), "record prefix {end}");
        m = Memory { notes: notes.to_vec(), k: next, reg, st };
    }
    compute(k, notes, &Registry::from_knowledge(k))
}

#[test]
fn assign_then_done() {
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 0),
            fact("f2", "n2", "b2", item(ItemOp::Status, "item/abc-1", None, Some(ItemStatus::Done)), Some(d(5)), 1),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1), note("n2", 5)]);
    let it = &s.items[&eid("item/abc-1")];
    assert_eq!(it.status, ItemStatus::Done);
    assert_eq!(it.owner, Some(eid("person/alex")));
    assert_eq!(it.since, Some(d(5)));
    assert_eq!(it.facts, vec![FactId::new("f1"), FactId::new("f2")]);
    assert!(it.confirmed);
}

#[test]
fn assign_moves_open_to_in_progress() {
    let k = knowledge(
        vec![fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), None, 0)],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 3)]);
    let it = &s.items[&eid("item/abc-1")];
    assert_eq!(it.status, ItemStatus::InProgress);
    assert_eq!(it.since, Some(d(3))); // falls back to note date
}

#[test]
fn order_by_when_not_filing() {
    // "done" filed first (batch b1) but with the later `when`; the assign is filed later.
    let k = knowledge(
        vec![
            fact("f1", "n2", "b1", item(ItemOp::Status, "item/abc-1", None, Some(ItemStatus::Done)), Some(d(9)), 0),
            fact("f2", "n1", "b2", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(2)), 5),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 2), note("n2", 9)]);
    let it = &s.items[&eid("item/abc-1")];
    assert_eq!(it.status, ItemStatus::Done);
    assert_eq!(it.owner, Some(eid("person/alex")));
}

#[test]
fn retract_removes() {
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", item(ItemOp::Create, "item/abc-1", None, None), Some(d(1)), 0),
            fact("f2", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 1),
            corr("c1", CorrectionOp::Retract { fact: FactId::new("f2") }, CorrectionSource::Owner, Status::Confirmed, 0),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1)]);
    let it = &s.items[&eid("item/abc-1")];
    assert_eq!(it.owner, None);
    assert_eq!(it.facts, vec![FactId::new("f1")]);
    assert!(!s.facts.contains_key(&FactId::new("f2")));
}

#[test]
fn model_correction_applied_but_unconfirmed() {
    let src = CorrectionSource::Model { note: NoteId::new("n2"), quote: "no, Sam".into() };
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 0),
            corr(
                "c1",
                CorrectionOp::Replace {
                    fact: FactId::new("f1"),
                    with: item(ItemOp::Assign, "item/abc-1", Some("person/sam"), None),
                    when: None,
                },
                src,
                Status::Unconfirmed,
                0,
            ),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1)]);
    let it = &s.items[&eid("item/abc-1")];
    assert_eq!(it.owner, Some(eid("person/sam")));
    assert!(!it.confirmed);
    assert_eq!(s.facts[&FactId::new("f1")].status, Status::Unconfirmed);
}

#[test]
fn owner_confirm_makes_confirmed_and_owner_replace_stays_confirmed() {
    let mut f = fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 0);
    if let Record::Fact(f) = &mut f {
        f.status = Status::Unconfirmed;
    }
    let k = knowledge(
        vec![f, corr("c1", CorrectionOp::Confirm { fact: FactId::new("f1") }, CorrectionSource::Owner, Status::Confirmed, 0)],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1)]);
    assert!(s.items[&eid("item/abc-1")].confirmed);
}

#[test]
fn unconfirmed_entity_makes_row_unconfirmed() {
    let mut ents = base_entities();
    ents.push(ent("person/lee", EntityKind::Person, "Lee", false));
    let k = knowledge(
        vec![fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/lee"), None), Some(d(1)), 0)],
        ents,
    );
    assert!(!run(&k, &[note("n1", 1)]).items[&eid("item/abc-1")].confirmed);
}

fn decision(op: DecisionOp, project: Option<&str>, text: &str, target: Option<&str>) -> FactBody {
    FactBody::Decision { op, project: project.map(eid), text: text.into(), target: target.map(FactId::new) }
}

#[test]
fn reverse_decision_not_in_force() {
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", decision(DecisionOp::Make, Some("project/web"), "use A", None), Some(d(1)), 0),
            fact("f2", "n1", "b1", decision(DecisionOp::Make, Some("project/web"), "use B", None), Some(d(2)), 1),
            fact("f3", "n2", "b2", decision(DecisionOp::Reverse, Some("project/web"), "drop B", None), Some(d(3)), 2),
            fact("f4", "n2", "b2", decision(DecisionOp::Make, None, "other", None), Some(d(3)), 3),
            fact("f5", "n3", "b3", decision(DecisionOp::Supersede, None, "x", Some("f1")), Some(d(4)), 4),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1), note("n2", 3), note("n3", 4)]);
    let by: Vec<(&str, bool)> = s.decisions.iter().map(|r| (r.text.as_str(), r.in_force)).collect();
    assert_eq!(by, vec![("use A", false), ("use B", false), ("other", true), ("x", true)]);
    assert_eq!(s.decisions[3].facts, vec![FactId::new("f5")]);
    assert_eq!(s.decisions[3].when, d(4));
}

#[test]
fn supersede_can_target_earlier_supersede() {
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", decision(DecisionOp::Make, Some("project/web"), "A", None), Some(d(1)), 0),
            fact("f2", "n1", "b1", decision(DecisionOp::Supersede, Some("project/web"), "B", None), Some(d(2)), 1),
            fact("f3", "n1", "b1", decision(DecisionOp::Supersede, Some("project/web"), "C", Some("f2")), Some(d(3)), 2),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1)]);
    let by: Vec<(&str, bool)> = s.decisions.iter().map(|r| (r.text.as_str(), r.in_force)).collect();
    assert_eq!(by, vec![("A", false), ("B", false), ("C", true)]);
}

#[test]
fn model_retract_leaves_unconfirmed_trace() {
    let src = CorrectionSource::Model { note: NoteId::new("n2"), quote: "never mind".into() };
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 0),
            fact("f2", "n1", "b1", item(ItemOp::Status, "item/abc-1", None, Some(ItemStatus::Done)), Some(d(2)), 1),
            corr("c1", CorrectionOp::Retract { fact: FactId::new("f2") }, src, Status::Unconfirmed, 0),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1)]);
    let it = &s.items[&eid("item/abc-1")];
    assert_eq!(it.status, ItemStatus::InProgress);
    assert!(!it.confirmed);
    assert_eq!(it.facts, vec![FactId::new("f1"), FactId::new("f2")]);
    assert!(!s.facts.contains_key(&FactId::new("f2")));
}

#[test]
fn link_project_none_keeps_project() {
    let mut link = item(ItemOp::LinkProject, "item/abc-1", None, None);
    if let FactBody::Item { project, .. } = &mut link {
        *project = Some(eid("project/web"));
    }
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", link, Some(d(1)), 0),
            fact("f2", "n1", "b1", item(ItemOp::LinkProject, "item/abc-1", None, None), Some(d(2)), 1),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1)]);
    assert_eq!(s.items[&eid("item/abc-1")].project, Some(eid("project/web")));
}

fn metric(name: &str, v: f64, unit: Option<&str>) -> FactBody {
    FactBody::Metric { name: name.into(), value: v, unit: unit.map(String::from) }
}

#[test]
fn metric_latest_and_series() {
    let k = knowledge(
        vec![
            fact("f1", "n3", "b1", metric("Signups", 30.0, Some("users")), Some(d(9)), 0),
            fact("f2", "n1", "b2", metric("signups ", 10.0, Some("users")), Some(d(1)), 1),
            fact("f3", "n2", "b3", metric("SIGNUPS", 20.0, Some("users")), Some(d(5)), 2),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1), note("n2", 5), note("n3", 9)]);
    let m = &s.metrics["signups"];
    assert_eq!(m.latest, (30.0, Some("users".to_string()), d(9)));
    assert_eq!(m.series, vec![(d(1), 10.0), (d(5), 20.0), (d(9), 30.0)]);
    assert_eq!(m.facts.len(), 3);
}

#[test]
fn merged_entity_rows_combine() {
    let mut ents = base_entities();
    ents.push(ent("item/abc1", EntityKind::Item, "ABC1", true));
    ents.push(EntityRecord {
        batch: BatchId::new("be"),
        op: EntityOp::Merge { from: eid("item/abc1"), into: eid("item/abc-1") },
        status: Status::Confirmed,
        at: ts(2, 0),
    });
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 0),
            fact("f2", "n2", "b2", item(ItemOp::Status, "item/abc1", None, Some(ItemStatus::Blocked)), Some(d(2)), 1),
        ],
        ents,
    );
    let s = run(&k, &[note("n1", 1), note("n2", 2)]);
    assert_eq!(s.items.len(), 1);
    let it = &s.items[&eid("item/abc-1")];
    assert_eq!(it.status, ItemStatus::Blocked);
    assert_eq!(it.owner, Some(eid("person/alex")));
    assert_eq!(it.facts.len(), 2);
}

#[test]
fn shipped_meeting_idea_rows() {
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", FactBody::Shipped { to_status: None, what: "v1".into(), project: Some(eid("project/web")), impact: Some("big".into()) }, Some(d(2)), 0),
            fact("f2", "n1", "b1", FactBody::Meeting { meeting_kind: Some("standup".into()), attendees: vec![eid("person/alex")] }, None, 1),
            fact("f3", "n1", "b1", FactBody::Idea { op: IdeaOp::Log, text: "Dark mode".into(), to_status: None }, None, 2),
            fact("f4", "n1", "b1", FactBody::Idea { op: IdeaOp::Status, text: "dark  mode".into(), to_status: Some(IdeaStatus::Parked) }, Some(d(6)), 3),
        ],
        base_entities(),
    );
    let s = run(&k, &[note("n1", 1)]);
    assert_eq!(s.shipped[0].what, "v1");
    assert_eq!(s.shipped[0].when, d(2));
    assert_eq!(s.meetings[0].when, d(1));
    assert_eq!(s.meetings[0].attendees, vec![eid("person/alex")]);
    assert_eq!(s.ideas.len(), 1);
    assert_eq!(s.ideas[0].status, IdeaStatus::Parked);
}

#[test]
fn deterministic() {
    let k = knowledge(
        vec![
            fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 0),
            fact("f2", "n1", "b1", metric("a", 1.0, None), Some(d(1)), 1),
        ],
        base_entities(),
    );
    let n = [note("n1", 1)];
    let a = format!("{:?}", run(&k, &n));
    let b = format!("{:?}", run(&k, &n));
    assert_eq!(a, b);
}

fn owner_corr(id: &str, op: CorrectionOp, sec: u32) -> Record {
    corr(id, op, CorrectionSource::Owner, Status::Confirmed, sec)
}
fn model_replace(id: &str, to: &str, sec: u32) -> Record {
    corr(
        id,
        CorrectionOp::Replace { fact: FactId::new("f1"), with: item(ItemOp::Assign, "item/abc-1", Some(to), None), when: None },
        CorrectionSource::Model { note: NoteId::new("n9"), quote: "q".into() },
        Status::Unconfirmed,
        sec,
    )
}
fn base_k(extra: Vec<Record>) -> Knowledge {
    let mut recs = vec![fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 0)];
    recs.extend(extra);
    knowledge(recs, base_entities())
}
fn owner_of(k: &Knowledge) -> Option<EntityId> {
    run(k, &[note("n1", 1)]).items[&eid("item/abc-1")].owner.clone()
}

#[test]
fn owner_retract_of_a_correction_voids_it() {
    let k = base_k(vec![
        model_replace("c1", "person/sam", 0),
        owner_corr("c2", CorrectionOp::Retract { fact: FactId::new("c1") }, 1),
    ]);
    assert_eq!(owner_of(&k), Some(eid("person/alex")));
    // Retracting the retraction brings the replacement back.
    let k = base_k(vec![
        model_replace("c1", "person/sam", 0),
        owner_corr("c2", CorrectionOp::Retract { fact: FactId::new("c1") }, 1),
        owner_corr("c3", CorrectionOp::Retract { fact: FactId::new("c2") }, 2),
    ]);
    assert_eq!(owner_of(&k), Some(eid("person/sam")));
}

#[test]
fn owner_confirm_of_a_model_correction_confirms_its_effect() {
    let k = base_k(vec![model_replace("c1", "person/sam", 0)]);
    assert!(!run(&k, &[note("n1", 1)]).facts[&FactId::new("f1")].status.eq(&Status::Confirmed));
    let k = base_k(vec![
        model_replace("c1", "person/sam", 0),
        owner_corr("c2", CorrectionOp::Confirm { fact: FactId::new("c1") }, 1),
    ]);
    let s = run(&k, &[note("n1", 1)]);
    assert_eq!(s.facts[&FactId::new("f1")].status, Status::Confirmed);
    assert_eq!(owner_of(&k), Some(eid("person/sam")));
}

#[test]
fn model_corrections_cannot_target_corrections() {
    let k = base_k(vec![
        model_replace("c1", "person/sam", 0),
        corr(
            "c2",
            CorrectionOp::Retract { fact: FactId::new("c1") },
            CorrectionSource::Model { note: NoteId::new("n9"), quote: "q".into() },
            Status::Unconfirmed,
            1,
        ),
    ]);
    assert_eq!(owner_of(&k), Some(eid("person/sam")));
}

// ---- final review item 17: legacy corrections (no `resolves` key) ----

fn two_doubt_fact() -> Record {
    let Record::Fact(mut f) =
        fact("f1", "n1", "b1", item(ItemOp::Assign, "item/abc-1", Some("person/alex"), None), Some(d(1)), 0)
    else {
        unreachable!()
    };
    f.doubts = vec![Doubt::NewEntity, Doubt::RelativeDate];
    f.status = Status::Unconfirmed;
    Record::Fact(f)
}

#[test]
fn legacy_owner_confirm_without_resolves_clears_every_doubt() {
    let line = r#"{"kind":"correction","id":"c1","batch":"b2","op":"confirm","fact":"f1","source":"owner","status":"confirmed","at":"2026-12-30T09:00:00+07:00"}"#;
    let c: Record = serde_json::from_str(line).unwrap();
    let k = knowledge(vec![two_doubt_fact(), c], base_entities());
    let f = &run(&k, &[note("n1", 1)]).facts[&FactId::new("f1")];
    assert_eq!(f.status, Status::Confirmed);
    assert!(f.doubts.is_empty());
}

#[test]
fn owner_confirm_with_resolves_clears_only_that_doubt() {
    let line = r#"{"kind":"correction","id":"c1","batch":"b2","op":"confirm","fact":"f1","source":"owner","status":"confirmed","resolves":["new_entity"],"at":"2026-12-30T09:00:00+07:00"}"#;
    let c: Record = serde_json::from_str(line).unwrap();
    let k = knowledge(vec![two_doubt_fact(), c], base_entities());
    let f = &run(&k, &[note("n1", 1)]).facts[&FactId::new("f1")];
    assert_eq!(f.status, Status::Unconfirmed);
    assert_eq!(f.doubts, vec![Doubt::RelativeDate]);
}

#[test]
fn new_task_reported_done_keeps_its_owner_and_completion() {
    let body = item(ItemOp::Create, "item/abc-1", Some("person/alex"), Some(ItemStatus::Done));
    let k = knowledge(vec![fact("f1", "n1", "b1", body, Some(d(1)), 0)], base_entities());
    let s = run(&k, &[note("n1", 1)]);
    let task = &s.items[&eid("item/abc-1")];
    assert_eq!(task.status, ItemStatus::Done);
    assert_eq!(task.owner, Some(eid("person/alex")));
}

#[test]
fn partitioned_item() {
    let event = |id, n, i, day, status| {
        fact(id, n, "b", item(ItemOp::Status, i, None, Some(status)), Some(d(day)), 0)
    };
    let mut k = knowledge(
        vec![
            event("a", "n1", "item/abc-1", 5, ItemStatus::Done),
            event("b", "n2", "item/xyz-2", 1, ItemStatus::Open),
        ],
        base_entities(),
    );
    let notes = vec![note("n1", 5), note("n2", 1), note("n3", 6)];
    let old = pith_core::memory::Memory::from_parts(notes.clone(), k.clone());
    k.records.push(event("c", "n3", "item/abc-1", 2, ItemStatus::Blocked));
    let reg = Registry::from_knowledge(&k);
    let fast = pith_core::state::append_item(&old, &k, &notes, &reg).unwrap();
    assert_eq!(fast, (compute(&k, &notes, &reg), 2));
    let mut rewritten = k.clone();
    rewritten.records.swap(0, 1);
    assert!(pith_core::state::append_item(&old, &rewritten, &notes, &reg).is_none());
    let mut rewritten = k.clone();
    let Record::Fact(f) = &mut rewritten.records[1] else { unreachable!() };
    f.at = f.at.with_timezone(&FixedOffset::west_opt(5 * 3600).unwrap());
    assert!(pith_core::state::append_item(&old, &rewritten, &notes, &reg).is_none());
    let (next, folded) = pith_core::state::advance(&old, &k, &notes, &reg);
    assert_eq!(next, compute(&k, &notes, &reg));
    assert_eq!(folded, 2);
    assert_eq!(next.items[&eid("item/abc-1")].status, ItemStatus::Done);
}

#[test]
fn partitioned_item_only_skips_corrections_to_other_items() {
    for (target, eligible) in [("a", false), ("b", true), ("c", false)] {
        let mut k = knowledge(
            vec![
                fact("a", "n1", "b", item(ItemOp::Create, "item/abc-1", None, None), None, 0),
                fact("b", "n1", "b", item(ItemOp::Create, "item/xyz-2", None, None), None, 1),
                corr(
                    "confirm",
                    CorrectionOp::Confirm { fact: FactId::new(target) },
                    CorrectionSource::Owner,
                    Status::Confirmed,
                    0,
                ),
            ],
            base_entities(),
        );
        let old = pith_core::memory::Memory::from_parts(vec![], k.clone());
        let mut due = item(ItemOp::Due, "item/abc-1", None, None);
        if let FactBody::Item { due, .. } = &mut due {
            *due = Some(When::Day(d(22)));
        }
        k.records.push(fact("c", "n2", "b", due, None, 2));
        let reg = Registry::from_knowledge(&k);
        let fast = pith_core::state::append_item(&old, &k, &[], &reg);
        assert_eq!(fast.is_some(), eligible, "correction targeting {target}");
        let (next, _) = pith_core::state::advance(&old, &k, &[], &reg);
        assert_eq!(next, compute(&k, &[], &reg));
    }
}

#[test]
fn partitioned_item_replays_late_capture_for_other_item() {
    let mut k = knowledge(
        vec![
            fact("a", "n1", "b", item(ItemOp::Status, "item/abc-1", None, Some(ItemStatus::Open)), None, 0),
            fact("b", "late", "b", item(ItemOp::Status, "item/xyz-2", None, Some(ItemStatus::Done)), None, 0),
        ],
        base_entities(),
    );
    let old = pith_core::memory::Memory::from_parts(vec![note("n1", 1)], k.clone());
    let notes = [note("n1", 1), note("late", 2), note("n3", 3)];
    k.records.push(fact("c", "n3", "b", item(ItemOp::Due, "item/abc-1", None, None), None, 0));
    let reg = Registry::from_knowledge(&k);
    assert!(pith_core::state::append_item(&old, &k, &notes, &reg).is_none());
    let (next, folded) = pith_core::state::advance(&old, &k, &notes, &reg);
    assert_eq!(next, compute(&k, &notes, &reg));
    assert_eq!(folded, k.records.len());
}

#[test]
fn partitioned_item_replays_changed_fallback_offset() {
    let mut k = knowledge(
        vec![
            fact(
                "a",
                "missing",
                "b",
                item(ItemOp::Status, "item/abc-1", None, Some(ItemStatus::Done)),
                None,
                0,
            ),
            fact(
                "b",
                "missing",
                "b",
                item(ItemOp::Status, "item/xyz-2", None, Some(ItemStatus::Open)),
                None,
                0,
            ),
        ],
        base_entities(),
    );
    let old = pith_core::memory::Memory::from_parts(vec![], k.clone());
    let Record::Fact(f) = &mut k.records[0] else { unreachable!() };
    f.at = f.at.with_timezone(&FixedOffset::west_opt(5 * 3600).unwrap());
    let reg = Registry::from_knowledge(&k);
    let (next, folded) = pith_core::state::advance(&old, &k, &[], &reg);
    assert_eq!(next, compute(&k, &[], &reg));
    assert_eq!(folded, k.records.len());
}
