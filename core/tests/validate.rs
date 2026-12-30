use chrono::{DateTime, FixedOffset, NaiveDate};
use pith_core::config::Config;
use pith_core::entities::*;
use pith_core::extract::{self, BatchContext, ExtractOutput};
use pith_core::ids::{BatchId, EntityId, FactId, NoteId};
use pith_core::inbox::Note;
use pith_core::prep::prepare;
use pith_core::records::*;
use pith_core::state::{compute, State};
use pith_core::store::Knowledge;
use pith_core::validate::{validate, Validated};
use serde_json::json;

fn now() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("2026-12-12T10:00:00+07:00").unwrap()
}
fn eid(s: &str) -> EntityId {
    EntityId::new(s)
}
fn ent(op: EntityOp, status: Status) -> EntityRecord {
    EntityRecord { batch: BatchId::new("b_old"), op, status, at: now() }
}
fn person(id: &str, name: &str) -> EntityRecord {
    ent(EntityOp::Create { id: eid(id), kind: EntityKind::Person, name: name.into() }, Status::Confirmed)
}
fn base_entities() -> Vec<EntityRecord> {
    vec![
        person("person/me", "Hùng"),
        ent(EntityOp::Alias { id: eid("person/me"), alias: "Minh".into() }, Status::Confirmed),
        person("person/lan", "Lan"),
        person("person/nhật-khoa", "Nhật Khoa"),
        person("person/huy", "Huy"),
    ]
}
fn note(id: &str, text: &str) -> Note {
    Note { id: NoteId::new(id), device: "d".into(), captured_at: now(), text: text.into() }
}
fn ctx(notes: &[Note]) -> BatchContext {
    BatchContext {
        temporal: false,
        notes: notes.iter().map(|n| prepare(n, true)).collect(),
        entities: vec![],
        open_items: vec![],
        recent: vec![],
        today: NaiveDate::from_ymd_opt(2026, 12, 12).unwrap(),
        tz: FixedOffset::east_opt(7 * 3600).unwrap(),
    }
}
fn registry() -> Registry {
    Registry::from_records(&base_entities())
}
fn run(notes: &[Note], out: serde_json::Value) -> Validated {
    run_with(notes, out, &registry(), &State::default(), &ctx(notes))
}
fn run_with(_n: &[Note], out: serde_json::Value, reg: &Registry, st: &State, c: &BatchContext) -> Validated {
    let out: ExtractOutput = serde_json::from_value(out).unwrap();
    validate(out, c, reg, st, "claude-code", &BatchId::new("b_new"), now())
}
fn one_fact(note: &str, fact: serde_json::Value) -> serde_json::Value {
    json!({"notes":[{"note": note, "no_facts": false, "facts": [fact], "corrections": []}]})
}
fn facts(v: &Validated) -> Vec<&Fact> {
    v.records
        .iter()
        .filter_map(|r| match r {
            Record::Fact(f) => Some(f),
            _ => None,
        })
        .collect()
}
fn day(m: u32, d: u32) -> When {
    When::Day(NaiveDate::from_ymd_opt(2026, m, d).unwrap())
}

#[test]
fn fabricated_quote_rejected() {
    let n = note("n1", "Lan will ship the login page");
    let v = run(&[n.clone()], one_fact("n1", json!({"type":"note","tags":[],"quote":"Lan shipped payments"})));
    assert!(v.records.is_empty());
    assert!(v.entities.is_empty());
    assert_eq!(v.rejected, vec![(NoteId::new("n1"), "quote not in note".to_string())]);
}

#[test]
fn unknown_note_rejected() {
    let n = note("n1", "hello there");
    let v = run(&[n], one_fact("n9", json!({"type":"note","tags":[],"quote":"hello"})));
    assert!(v.records.is_empty());
    assert_eq!(v.rejected.len(), 1);
}

#[test]
fn no_facts_reported() {
    let n = note("n1", "hello there");
    let v = run(&[n], json!({"notes":[{"note":"n1","no_facts":true,"facts":[],"corrections":[]}]}));
    assert_eq!(v.no_facts, vec![NoteId::new("n1")]);
}

#[test]
fn chat_timestamp_overrides_model_date() {
    let n = note("n1", "[08/12/2026 14:16:35] Lan: login page is done");
    let v = run(
        &[n],
        one_fact(
            "n1",
            json!({"type":"note","tags":[],"quote":"login page is done","when":"2026-12-12"}),
        ),
    );
    let f = facts(&v)[0].clone();
    assert_eq!(f.when, Some(day(12, 8)));
    assert_eq!(f.speaker, Some(eid("person/lan")));
    assert_eq!(f.status, Status::Confirmed);
    assert!(f.doubts.is_empty());
}

#[test]
fn relative_date_disagreement_flags() {
    let n = note("n1", "Minh: demo giữa tuần sau");
    let v = run(
        &[n],
        one_fact(
            "n1",
            json!({"type":"meeting","meeting_kind":"demo","attendees":[],"quote":"demo giữa tuần sau",
                   "when_text":"giữa tuần sau","when":"2026-12-16"}),
        ),
    );
    let f = facts(&v)[0].clone();
    // 2026-12-12 is a Saturday; next Monday is 12-14, mid-week is Tue..Thu 15-17.
    assert_eq!(f.when, Some(When::Range { from: NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(), to: NaiveDate::from_ymd_opt(2026, 12, 17).unwrap() }));
    assert_eq!(f.doubts, vec![Doubt::RelativeDate]);
    assert_eq!(f.status, Status::Unconfirmed);
    assert_eq!(f.when_text.as_deref(), Some("giữa tuần sau"));
}

#[test]
fn relative_date_agreement_is_clean() {
    let n = note("n1", "ship it tomorrow");
    let v = run(
        &[n],
        one_fact("n1", json!({"type":"shipped","what":"it","quote":"ship it tomorrow","when_text":"tomorrow","when":"2026-12-13"})),
    );
    let f = facts(&v)[0].clone();
    assert_eq!(f.when, Some(day(12, 13)));
    assert!(f.doubts.is_empty());
}

#[test]
fn unparseable_when_text_keeps_model_date_with_doubt() {
    let n = note("n1", "ship it after the offsite");
    let v = run(
        &[n],
        one_fact("n1", json!({"type":"shipped","what":"it","quote":"after the offsite","when_text":"after the offsite","when":"2026-12-20"})),
    );
    let f = facts(&v)[0].clone();
    assert_eq!(f.when, Some(day(12, 20)));
    assert_eq!(f.doubts, vec![Doubt::RelativeDate]);
}

#[test]
fn new_person_unconfirmed_and_created() {
    let n = note("n1", "Hải will review the PR; Hải also owns deploys");
    let out = json!({"notes":[{"note":"n1","no_facts":false,"corrections":[],"facts":[
        {"type":"item","op":"assign","item":"review the PR","to":"Hải","quote":"Hải will review the PR"},
        {"type":"item","op":"assign","item":"deploys","to":"Hải","quote":"Hải also owns deploys"}
    ]}]});
    let v = run(&[n], out);
    let creates: Vec<_> = v
        .entities
        .iter()
        .filter(|e| matches!(&e.op, EntityOp::Create { id, .. } if id.as_str() == "person/hải"))
        .collect();
    assert_eq!(creates.len(), 1, "deduped within one call");
    assert_eq!(creates[0].status, Status::Unconfirmed);
    for f in facts(&v) {
        assert!(f.doubts.contains(&Doubt::NewEntity));
        assert_eq!(f.status, Status::Unconfirmed);
        match &f.body {
            FactBody::Item { to, .. } => assert_eq!(to, &Some(eid("person/hải"))),
            _ => panic!(),
        }
    }
}

#[test]
fn ambiguous_person_best_guess() {
    let n = note("n1", "Khoa will fix the build");
    let v = run(
        &[n],
        one_fact("n1", json!({"type":"item","op":"assign","item":"fix the build","to":"Khoa","quote":"Khoa will fix the build"})),
    );
    let f = facts(&v)[0].clone();
    match &f.body {
        FactBody::Item { to, .. } => assert_eq!(to, &Some(eid("person/nhật-khoa"))),
        _ => panic!(),
    }
    assert!(f.doubts.contains(&Doubt::AmbiguousEntity));
    assert_eq!(f.status, Status::Unconfirmed);
}

#[test]
fn ticket_key_from_link_confirmed() {
    let n = note("n1", "Huy finished https://jira.example.com/browse/ABC-1506 today");
    let v = run(
        &[n],
        one_fact(
            "n1",
            json!({"type":"item","op":"status","item":"ABC-1506","to_status":"done","quote":"Huy finished https://jira.example.com/browse/ABC-1506"}),
        ),
    );
    let created: Vec<_> = v.entities.iter().filter(|e| matches!(&e.op, EntityOp::Create { id, kind: EntityKind::Item, .. } if id.as_str() == "item/abc-1506")).collect();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].status, Status::Confirmed);
    let f = facts(&v)[0].clone();
    assert!(!f.doubts.contains(&Doubt::NewEntity));
    match &f.body {
        FactBody::Item { item, .. } => assert_eq!(item, &eid("item/abc-1506")),
        _ => panic!(),
    }
}

#[test]
fn ticket_key_in_rejected_fact_creates_nothing() {
    let n = note("n1", "see ABC-1506");
    let v = run(&[n], one_fact("n1", json!({"type":"item","op":"create","item":"ABC-1506","quote":"made up"})));
    assert!(v.entities.is_empty());
}

#[test]
fn speaker_from_chat_line() {
    let n = note("n1", "[08/12/2026 14:16:35] Minh: I will update the docs\n[08/12/2026 14:17:00] Lan: ok");
    let v = run(
        &[n],
        one_fact("n1", json!({"type":"note","tags":[],"quote":"I will update the docs","speaker":"Lan"})),
    );
    assert_eq!(facts(&v)[0].speaker, Some(eid("person/me")));
}

#[test]
fn model_speaker_used_when_no_chat_line() {
    let n = note("n1", "Lan will update the docs");
    let v = run(&[n], one_fact("n1", json!({"type":"note","tags":[],"quote":"update the docs","speaker":"Lan"})));
    assert_eq!(facts(&v)[0].speaker, Some(eid("person/lan")));
}

fn state_with_fact(target: &str) -> (State, Registry) {
    let fact = Fact {
        id: FactId::new(target),
        note: NoteId::new("n0"),
        batch: BatchId::new("b_old"),
        body: FactBody::Note { tags: vec![] },
        when: None,
        when_text: None,
        quote: "old".into(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "t".into(),
        at: now(),
    };
    let k = Knowledge { records: vec![Record::Fact(fact)], entities: base_entities(), ..Default::default() };
    let reg = Registry::from_knowledge(&k);
    let st = compute(&k, &[note("n0", "old")], &reg);
    (st, reg)
}

fn correction(note_id: &str, fact: &str, quote: &str) -> serde_json::Value {
    json!({"notes":[{"note":note_id,"no_facts":false,"facts":[],"corrections":[
        {"op":"retract","fact":fact,"quote":quote}]}]})
}

#[test]
fn correction_needs_existing_target() {
    let n = note("n1", "Ignore what I said before, it was wrong");
    let (st, reg) = state_with_fact("f_known");
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n.clone()], correction("n1", "f_missing", "it was wrong"), &reg, &st, &c);
    assert!(v.records.is_empty());
    assert_eq!(v.rejected.len(), 1);
    let v = run_with(&[n.clone()], correction("n1", "f_known", "not in the note"), &reg, &st, &c);
    assert!(v.records.is_empty());
    assert_eq!(v.rejected, vec![(NoteId::new("n1"), "quote not in note".to_string())]);
}

#[test]
fn model_correction_is_unconfirmed() {
    let n = note("n1", "Ignore what I said before, it was wrong");
    let (st, reg) = state_with_fact("f_known");
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n], correction("n1", "f_known", "it was wrong"), &reg, &st, &c);
    assert!(v.rejected.is_empty());
    match &v.records[..] {
        [Record::Correction(c)] => {
            assert_eq!(c.status, Status::Unconfirmed);
            assert_eq!(c.op, CorrectionOp::Retract { fact: FactId::new("f_known") });
            assert_eq!(c.source, CorrectionSource::Model { note: NoteId::new("n1"), quote: "it was wrong".into() });
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn correction_target_in_recent_is_accepted() {
    let n = note("n1", "scratch that, it was wrong");
    let (st, reg) = state_with_fact("f_known");
    let mut c = ctx(&[n.clone()]);
    let (st2, _) = state_with_fact("f_recent");
    let f = st2.facts.values().next().unwrap().clone();
    c.recent = vec![(note("n0", "old"), vec![f])];
    let v = run_with(&[n], correction("n1", "f_recent", "scratch that"), &reg, &st, &c);
    assert_eq!(v.records.len(), 1);
}

#[test]
fn conflicts_become_doubts_and_reasons() {
    let n = note("n1", "Huy marked ABC-1 done");
    let mut k = Knowledge { records: vec![], entities: base_entities(), ..Default::default() };
    k.entities.push(ent(EntityOp::Create { id: eid("item/abc-1"), kind: EntityKind::Item, name: "ABC-1".into() }, Status::Confirmed));
    let create = Fact {
        id: FactId::new("f_old"),
        note: NoteId::new("n0"),
        batch: BatchId::new("b_old"),
        body: FactBody::Item { op: ItemOp::Create, item: eid("item/abc-1"), to: Some(eid("person/lan")), to_status: None, due: None, project: None, text: None },
        when: None,
        when_text: None,
        quote: "q".into(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "t".into(),
        at: now(),
    };
    k.records.push(Record::Fact(create));
    let reg = Registry::from_knowledge(&k);
    let st = compute(&k, &[note("n0", "x")], &reg);
    let c = ctx(&[n.clone()]);
    let v = run_with(
        &[n],
        one_fact("n1", json!({"type":"item","op":"status","item":"ABC-1","to_status":"done","quote":"Huy marked ABC-1 done","speaker":"Huy"})),
        &reg,
        &st,
        &c,
    );
    let f = facts(&v)[0].clone();
    assert_eq!(f.doubts, vec![Doubt::Conflict]);
    assert_eq!(f.status, Status::Unconfirmed);
    assert_eq!(v.conflicts.len(), 1);
    assert_eq!(v.conflicts[0].0, f.id);
}

#[test]
fn unsure_flag_makes_unconfirmed() {
    let n = note("n1", "maybe ship friday");
    let v = run(&[n], one_fact("n1", json!({"type":"note","tags":[],"quote":"maybe ship","unsure":true})));
    let f = facts(&v)[0].clone();
    assert_eq!(f.doubts, vec![Doubt::ModelUnsure]);
    assert_eq!(f.status, Status::Unconfirmed);
}

#[test]
fn request_contains_only_context() {
    let n = note("n1", "Lan is working on ABC-1506 with @Nhật Khoa");
    let mut k = Knowledge { records: vec![], entities: base_entities(), ..Default::default() };
    k.entities.push(person("person/zed", "Zed Unrelated"));
    k.entities.push(ent(EntityOp::Create { id: eid("item/abc-1506"), kind: EntityKind::Item, name: "ABC-1506".into() }, Status::Confirmed));
    let mk = |id: &str, item: &str, to: &str| {
        Record::Fact(Fact {
            id: FactId::new(id),
            note: NoteId::new("n0"),
            batch: BatchId::new("b_old"),
            body: FactBody::Item { op: ItemOp::Create, item: eid(item), to: Some(eid(to)), to_status: None, due: None, project: None, text: Some(format!("task {id}")) },
            when: None,
            when_text: None,
            quote: "q".into(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "t".into(),
            at: now(),
        })
    };
    k.records.push(mk("f_lan", "item/lan-task", "person/lan"));
    k.records.push(mk("f_zed", "item/zed-task", "person/zed"));
    k.entities.push(ent(EntityOp::Create { id: eid("item/lan-task"), kind: EntityKind::Item, name: "lan task".into() }, Status::Confirmed));
    k.entities.push(ent(EntityOp::Create { id: eid("item/zed-task"), kind: EntityKind::Item, name: "zed task".into() }, Status::Confirmed));
    let reg = Registry::from_knowledge(&k);
    let old = note("n0", "old note");
    let st = compute(&k, &[old.clone()], &reg);
    let c = extract::gather(&k, &[old, n.clone()], &[n], &reg, &st, &Config::default());
    let req = extract::request(&c);
    assert!(req.user.contains("n1"));
    assert!(req.user.contains("Lan"));
    assert!(req.user.contains("person/nhật-khoa"));
    assert!(req.user.contains("item/abc-1506"));
    assert!(req.user.contains("item/lan-task"), "open item of a mentioned person");
    assert!(!req.user.contains("Zed"), "unrelated entity must be absent");
    assert!(!req.user.contains("item/zed-task"));
    assert!(!req.system.is_empty());
    assert!(req.schema.is_object());
}

fn item_state_registry() -> (State, Registry) {
    let mut k = Knowledge { records: vec![], entities: base_entities(), ..Default::default() };
    k.entities.push(ent(EntityOp::Create { id: eid("item/abc-9"), kind: EntityKind::Item, name: "ABC-9".into() }, Status::Confirmed));
    let reg = Registry::from_knowledge(&k);
    let st = compute(&k, &[], &reg);
    (st, reg)
}

#[test]
fn invented_new_key_is_unconfirmed_with_new_entity() {
    let n = note("n1", "Lan will fix the login bug");
    let v = run(&[n], one_fact("n1", json!({"type":"item","op":"create","item":"XYZ-77","quote":"fix the login bug"})));
    let c: Vec<_> = v.entities.iter().filter(|e| matches!(&e.op, EntityOp::Create { id, .. } if id.as_str() == "item/xyz-77")).collect();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].status, Status::Unconfirmed);
    let f = facts(&v)[0].clone();
    assert!(f.doubts.contains(&Doubt::NewEntity));
    assert_eq!(f.status, Status::Unconfirmed);
}

#[test]
fn invented_key_matching_existing_item_is_ambiguous() {
    let n = note("n1", "Lan will fix the login bug");
    let (st, reg) = item_state_registry();
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n], one_fact("n1", json!({"type":"item","op":"create","item":"ABC-9","quote":"fix the login bug"})), &reg, &st, &c);
    assert!(v.entities.is_empty());
    let f = facts(&v)[0].clone();
    assert_eq!(f.doubts, vec![Doubt::AmbiguousEntity]);
    match &f.body {
        FactBody::Item { item, .. } => assert_eq!(item, &eid("item/abc-9")),
        _ => panic!(),
    }
}

#[test]
fn key_in_note_with_existing_item_is_clean() {
    let n = note("n1", "ABC-9 is blocked");
    let (st, reg) = item_state_registry();
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n], one_fact("n1", json!({"type":"item","op":"status","item":"ABC-9","to_status":"blocked","quote":"ABC-9 is blocked"})), &reg, &st, &c);
    assert!(facts(&v)[0].doubts.is_empty());
}

#[test]
fn several_keys_in_name_take_first_and_flag() {
    let n = note("n1", "ABC-1 and ABC-2 are blocked");
    let v = run(&[n], one_fact("n1", json!({"type":"item","op":"status","item":"ABC-1 ABC-2","to_status":"blocked","quote":"ABC-1 and ABC-2 are blocked"})));
    let f = facts(&v)[0].clone();
    assert!(f.doubts.contains(&Doubt::AmbiguousEntity));
    match &f.body {
        FactBody::Item { item, .. } => assert_eq!(item, &eid("item/abc-1")),
        _ => panic!(),
    }
}

#[test]
fn unknown_decision_target_dropped_with_doubt() {
    let n = note("n1", "We reverse the earlier call");
    let v = run(&[n], one_fact("n1", json!({"type":"decision","op":"reverse","text":"reverse","target":"f_nope","quote":"reverse the earlier call"})));
    let f = facts(&v)[0].clone();
    match &f.body {
        FactBody::Decision { target, .. } => assert_eq!(target, &None),
        _ => panic!(),
    }
    assert_eq!(f.doubts, vec![Doubt::ModelUnsure]);
}

#[test]
fn known_decision_target_kept() {
    let n = note("n1", "We reverse the earlier call");
    let (st, reg) = state_with_fact("f_known");
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n], one_fact("n1", json!({"type":"decision","op":"reverse","text":"reverse","target":"f_known","quote":"reverse the earlier call"})), &reg, &st, &c);
    let f = facts(&v)[0].clone();
    match &f.body {
        FactBody::Decision { target, .. } => assert_eq!(target, &Some(FactId::new("f_known"))),
        _ => panic!(),
    }
    assert!(f.doubts.is_empty());
}

#[test]
fn model_speaker_absent_from_note_is_flagged() {
    let n = note("n1", "update the docs by Friday");
    let v = run(&[n], one_fact("n1", json!({"type":"note","tags":[],"quote":"update the docs","speaker":"Lan"})));
    let f = facts(&v)[0].clone();
    assert_eq!(f.speaker, Some(eid("person/lan")));
    assert_eq!(f.doubts, vec![Doubt::AmbiguousEntity]);
}

fn nickname_batch() -> (Vec<Note>, serde_json::Value) {
    let notes = vec![
        note("n1", "@Nhật Khoa làm API export ABC-1540 nhé"),
        note("n2", "nhắc Khoa review PR của Huy trước thứ 6"),
    ];
    let out = json!({"notes":[
        {"note":"n1","no_facts":false,"corrections":[],"facts":[
            {"type":"item","op":"assign","item":"ABC-1540","to":"Nhật Khoa","quote":"@Nhật Khoa làm API export ABC-1540 nhé"}]},
        {"note":"n2","no_facts":false,"corrections":[],"facts":[
            {"type":"item","op":"create","item":"review PR của Huy","to":"Khoa","quote":"nhắc Khoa review PR của Huy"}]}
    ]});
    (notes, out)
}

fn second_fact_to(v: &Validated) -> (Option<EntityId>, Vec<Doubt>) {
    let f = facts(v)[1].clone();
    match &f.body {
        FactBody::Item { to, .. } => (to.clone(), f.doubts.clone()),
        _ => panic!(),
    }
}

#[test]
fn nickname_resolves_to_person_created_earlier_in_the_same_batch() {
    let (notes, out) = nickname_batch();
    // Nhật Khoa is not in the registry yet: the first fact creates him.
    let reg = Registry::from_records(&base_entities().into_iter().filter(|e| !format!("{e:?}").contains("nhật-khoa")).collect::<Vec<_>>());
    let v = run_with(&notes, out, &reg, &State::default(), &ctx(&notes));
    let (to, doubts) = second_fact_to(&v);
    assert_eq!(to, Some(eid("person/nhật-khoa")));
    assert!(doubts.contains(&Doubt::AmbiguousEntity), "{doubts:?}");
    assert!(!v.entities.iter().any(|e| format!("{e:?}").contains("person/khoa")), "{:?}", v.entities);
}

#[test]
fn nickname_resolves_to_person_from_an_earlier_batch() {
    let (notes, out) = nickname_batch();
    let v = run_with(&notes, out, &registry(), &State::default(), &ctx(&notes));
    let (to, doubts) = second_fact_to(&v);
    assert_eq!(to, Some(eid("person/nhật-khoa")));
    assert!(doubts.contains(&Doubt::AmbiguousEntity), "{doubts:?}");
}

// ---- final review item 1: field-level support ----

#[test]
fn person_not_named_in_note_is_ambiguous() {
    let n = note("n1", "giao ABC-1 cho anh ấy");
    let v = run(&[n], one_fact("n1", json!({"type":"item","op":"assign","item":"ABC-1","to":"Lan","quote":"giao ABC-1 cho anh ấy"})));
    let f = facts(&v)[0].clone();
    assert!(f.doubts.contains(&Doubt::AmbiguousEntity), "{:?}", f.doubts);
    assert_eq!(f.status, Status::Unconfirmed);
}

#[test]
fn person_named_in_note_stays_confirmed() {
    let n = note("n1", "Lan nhận ABC-1");
    let v = run(&[n], one_fact("n1", json!({"type":"item","op":"assign","item":"ABC-1","to":"Lan","quote":"Lan nhận ABC-1"})));
    let f = facts(&v)[0].clone();
    assert!(f.doubts.is_empty(), "{:?}", f.doubts);
    assert_eq!(f.status, Status::Confirmed);
}

#[test]
fn free_text_item_not_in_note_is_ambiguous() {
    let n = note("n1", "Q4 report done");
    let mut ents = base_entities();
    ents.push(ent(EntityOp::Create { id: eid("item/finish-q4-report"), kind: EntityKind::Item, name: "finish Q4 report".into() }, Status::Confirmed));
    let reg = Registry::from_records(&ents);
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n], one_fact("n1", json!({"type":"item","op":"status","item":"finish Q4 report","to_status":"done","quote":"Q4 report done"})), &reg, &State::default(), &c);
    let f = facts(&v)[0].clone();
    assert!(f.doubts.contains(&Doubt::AmbiguousEntity), "{:?}", f.doubts);
}

#[test]
fn metric_value_absent_from_quote_is_unsure() {
    let n = note("n1", "latency giảm nhiều");
    let v = run(&[n], one_fact("n1", json!({"type":"metric","name":"latency","value":120,"quote":"latency giảm nhiều"})));
    assert!(facts(&v)[0].doubts.contains(&Doubt::ModelUnsure));
    let n = note("n2", "latency now 1,5 s");
    let v = run(&[n], one_fact("n2", json!({"type":"metric","name":"latency","value":1.5,"unit":"s","quote":"latency now 1,5 s"})));
    assert!(facts(&v)[0].doubts.is_empty());
}

#[test]
fn due_not_in_note_is_relative_date_doubt() {
    let n = note("n1", "Lan nhận ABC-1");
    let v = run(&[n], one_fact("n1", json!({"type":"item","op":"assign","item":"ABC-1","to":"Lan","due":"2026-12-20","quote":"Lan nhận ABC-1"})));
    assert!(facts(&v)[0].doubts.contains(&Doubt::RelativeDate));
    let n = note("n2", "Lan nhận ABC-1 trước 20/12");
    let v = run(&[n], one_fact("n2", json!({"type":"item","op":"assign","item":"ABC-1","to":"Lan","due":"2026-12-20","quote":"Lan nhận ABC-1 trước 20/12"})));
    assert!(facts(&v)[0].doubts.is_empty(), "{:?}", facts(&v)[0].doubts);
}

// ---- final review item 4: relative-date false positives ----

#[test]
fn vietnamese_ordinal_is_not_a_date() {
    let n = note("n1", "Đây là lần thứ 2 build fail");
    let v = run(&[n], one_fact("n1", json!({"type":"note","tags":[],"quote":"Đây là lần thứ 2 build fail"})));
    let f = facts(&v)[0].clone();
    assert_eq!(f.when, None);
    assert!(!f.doubts.contains(&Doubt::RelativeDate));
}

#[test]
fn weekday_scanned_from_quote_alone_is_asked() {
    let n = note("n1", "Friday release went fine");
    let v = run(&[n], one_fact("n1", json!({"type":"shipped","what":"release","quote":"Friday release went fine"})));
    let f = facts(&v)[0].clone();
    assert!(f.doubts.contains(&Doubt::RelativeDate));
    assert_eq!(f.status, Status::Unconfirmed);
}

// ---- final review item 5: keep the model's absolute dates ----

fn note_at(id: &str, text: &str, at: &str) -> Note {
    Note { id: NoteId::new(id), device: "d".into(), captured_at: DateTime::parse_from_rfc3339(at).unwrap(), text: text.into() }
}

#[test]
fn model_absolute_date_kept_when_note_writes_it() {
    let n = note_at("n1", "shipped auth on 2/12", "2026-12-10T10:00:00+07:00");
    let v = run(&[n], one_fact("n1", json!({"type":"shipped","what":"auth","quote":"shipped auth on 2/12","when":"2026-12-02"})));
    let f = facts(&v)[0].clone();
    assert_eq!(f.when, Some(day(12, 2)));
    assert!(f.doubts.is_empty(), "{:?}", f.doubts);
    assert_eq!(f.status, Status::Confirmed);
}

#[test]
fn model_absolute_date_not_in_note_is_asked() {
    let n = note_at("n1", "shipped auth on 2/12", "2026-12-10T10:00:00+07:00");
    let v = run(&[n], one_fact("n1", json!({"type":"shipped","what":"auth","quote":"shipped auth on 2/12","when":"2026-12-05"})));
    let f = facts(&v)[0].clone();
    assert_eq!(f.when, Some(day(12, 5)));
    assert!(f.doubts.contains(&Doubt::RelativeDate));
}

// ---- final review item 6: owner pronouns ----

#[test]
fn pronoun_maps_to_the_owner() {
    for pron in ["I", "me", "tôi", "mình"] {
        let text = format!("{pron} will take ABC-1");
        let n = note("n1", &text);
        let v = run(&[n], one_fact("n1", json!({"type":"item","op":"assign","item":"ABC-1","to":pron,"quote":text})));
        let f = facts(&v)[0].clone();
        match &f.body {
            FactBody::Item { to, .. } => assert_eq!(to, &Some(eid("person/me")), "{pron}"),
            _ => panic!(),
        }
        assert!(!f.doubts.contains(&Doubt::NewEntity), "{pron}: {:?}", f.doubts);
        assert!(f.doubts.is_empty(), "{pron}: {:?}", f.doubts);
        assert!(v.entities.iter().all(|e| !matches!(&e.op, EntityOp::Create { id, .. } if id.as_str() == "person/i" || id.as_str() == "person/me")));
    }
}

// ---- final review item 8 (Ruling 24): owner @mentions are trusted ----

fn me_only() -> Registry {
    Registry::from_records(&[person("person/me", "Hùng")])
}
fn creates<'a>(v: &'a Validated, id: &str) -> Vec<&'a EntityRecord> {
    v.entities.iter().filter(|e| matches!(&e.op, EntityOp::Create { id: i, .. } if i.as_str() == id)).collect()
}

#[test]
fn owner_mention_makes_a_new_person_confirmed() {
    let n = note("n1", "@Lan please review ABC-1");
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n], one_fact("n1", json!({"type":"item","op":"assign","item":"ABC-1","to":"Lan","quote":"@Lan please review ABC-1"})), &me_only(), &State::default(), &c);
    let cr = creates(&v, "person/lan");
    assert_eq!(cr.len(), 1);
    assert_eq!(cr[0].status, Status::Confirmed);
    let f = facts(&v)[0].clone();
    assert!(f.doubts.is_empty(), "{:?}", f.doubts);
    assert_eq!(f.status, Status::Confirmed);
}

#[test]
fn mention_on_another_speakers_line_stays_unconfirmed() {
    let n = note("n1", "[08/12/2026 14:16] Minh: @Lan ok");
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n], one_fact("n1", json!({"type":"meeting","attendees":["Lan"],"quote":"@Lan ok"})), &me_only(), &State::default(), &c);
    let cr = creates(&v, "person/lan");
    assert_eq!(cr[0].status, Status::Unconfirmed);
    assert!(facts(&v)[0].doubts.contains(&Doubt::NewEntity));
}

#[test]
fn mention_does_not_override_ambiguity_with_an_existing_person() {
    let n = note("n1", "@Khoa please fix ABC-1");
    let v = run(&[n], one_fact("n1", json!({"type":"item","op":"assign","item":"ABC-1","to":"Khoa","quote":"@Khoa please fix ABC-1"})));
    assert!(facts(&v)[0].doubts.contains(&Doubt::AmbiguousEntity));
}

#[test]
fn over_captured_mention_does_not_trust_the_model_name() {
    let n = note("n1", "@Lan Please check ABC-1");
    let c = ctx(&[n.clone()]);
    let v = run_with(&[n], one_fact("n1", json!({"type":"item","op":"assign","item":"ABC-1","to":"Lan","quote":"@Lan Please check ABC-1"})), &me_only(), &State::default(), &c);
    assert!(facts(&v)[0].doubts.contains(&Doubt::NewEntity));
    assert_eq!(creates(&v, "person/lan")[0].status, Status::Unconfirmed);
}

#[test]
fn capture_date_is_not_trusted_when_the_note_names_another_date() {
    let n = note_at("n1", "shipped auth on 2/12", "2026-12-10T10:00:00+07:00");
    let v = run(&[n], one_fact("n1", json!({"type":"shipped","what":"auth","quote":"shipped auth on 2/12","when":"2026-12-10"})));
    let f = facts(&v)[0].clone();
    assert!(f.doubts.contains(&Doubt::RelativeDate), "{:?}", f.doubts);
    assert_eq!(f.status, Status::Unconfirmed);
}

#[test]
fn extraction_examples_keep_completed_work_and_release_impact_distinct() {
    // Check the actual example facts supplied to the model against the validator.
    let notes = [
        note("n1", "This week Khoa completed: - Harbor voucher UI, released"),
        note("n2", "Released Harbor voucher UI to all users, reducing checkout time"),
    ];
    let req = extract::request(&ctx(&notes));
    let examples = notes.each_ref().map(|note| {
        let line = req.system.lines().find(|line| line.contains(&note.text)).expect("missing example");
        let example: Vec<serde_json::Value> = serde_json::from_str(line).unwrap();
        assert_eq!(example.len(), 1);
        example
    });
    let v = run(&notes, json!({"notes":[
        {"note":"n1","facts":examples[0]},
        {"note":"n2","facts":examples[1]}
    ]}));
    assert!(v.rejected.is_empty(), "{:?}", v.rejected);
    let fs = facts(&v);
    assert_eq!(fs.len(), 2);
    assert!(matches!(&fs[0].body, FactBody::Item {
        op: ItemOp::Create, to: Some(owner), to_status: Some(ItemStatus::Done), ..
    } if owner == &eid("person/nhật-khoa")));
    assert!(matches!(&fs[1].body, FactBody::Shipped { what, impact: Some(impact), .. }
        if what == "Harbor voucher UI" && impact == "reducing checkout time"));
}

#[test]
fn explicit_future_due_date_does_not_contradict_todays_status() {
    let quote = "Harbor voucher feature is stopped by compliance, restart on 1/1/2027";
    let n = note("n1", quote);
    let v = run(&[n], json!({"notes":[{"note":"n1","facts":[
        {"type":"item","op":"status","item":"Harbor voucher feature","to_status":"blocked",
         "quote":"Harbor voucher feature is stopped by compliance","when":"2026-12-12"},
        {"type":"item","op":"due","item":"Harbor voucher feature","due":"2027-01-01",
         "quote":quote,"when":"2026-12-12"}
    ]}]}));
    assert_eq!(facts(&v).len(), 2);
    for f in facts(&v) {
        assert!(!f.doubts.contains(&Doubt::RelativeDate));
    }
}
