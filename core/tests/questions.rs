use chrono::{DateTime, FixedOffset, NaiveDate};
use pith_core::entities::*;
use pith_core::ids::{BatchId, EntityId, FactId, NoteId};
use pith_core::inbox;
use pith_core::kb::Kb;
use pith_core::questions::{self, AnswerOption, Question};
use pith_core::records::*;
use pith_core::state::{self, State};
use pith_core::store::{self, Knowledge};
use tempfile::TempDir;

fn ts(day: u32, sec: u32) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T09:00:{sec:02}+07:00")).unwrap()
}
fn now() -> DateTime<FixedOffset> {
    ts(30, 0)
}
fn eid(s: &str) -> EntityId {
    EntityId::new(s)
}
fn setup() -> (TempDir, Kb) {
    let dir = TempDir::new().unwrap();
    let kb = Kb::init(&dir.path().join("kb"), "Minh", &[]).unwrap();
    (dir, kb)
}
fn create(batch: &str, id: &str, kind: EntityKind, name: &str, confirmed: bool, sec: u32) -> EntityRecord {
    EntityRecord {
        batch: BatchId::new(batch),
        op: EntityOp::Create { id: eid(id), kind, name: name.into() },
        status: if confirmed { Status::Confirmed } else { Status::Unconfirmed },
        at: ts(10, sec),
    }
}
fn item_body(item: &str, to: Option<&str>) -> FactBody {
    FactBody::Item {
        op: ItemOp::Assign,
        item: eid(item),
        to: to.map(eid),
        to_status: None,
        due: None,
        project: None,
        text: None,
    }
}
fn fact(id: &str, batch: &str, body: FactBody, quote: &str, doubts: &[Doubt], sec: u32) -> Fact {
    Fact {
        id: FactId::new(id),
        note: NoteId::new(format!("n_{id}")),
        batch: BatchId::new(batch),
        body,
        when: Some(When::Day(NaiveDate::from_ymd_opt(2026, 12, 10).unwrap())),
        when_text: None,
        quote: quote.into(),
        speaker: None,
        status: if doubts.is_empty() { Status::Confirmed } else { Status::Unconfirmed },
        doubts: doubts.to_vec(),
        by: "t".into(),
        at: ts(11, sec),
    }
}
fn write(kb: &Kb, batch: &str, facts: Vec<Fact>, ents: Vec<EntityRecord>) {
    let recs: Vec<Record> = facts.into_iter().map(Record::Fact).collect();
    store::append_batch(kb, &BatchId::new(batch), &recs, &ents, &[], ts(11, 59)).unwrap();
}
fn write_corr(kb: &Kb, batch: &str, c: Vec<Correction>) {
    let recs: Vec<Record> = c.into_iter().map(Record::Correction).collect();
    store::append_batch(kb, &BatchId::new(batch), &recs, &[], &[], ts(12, 0)).unwrap();
}
fn world(kb: &Kb) -> (Knowledge, Registry, State) {
    let notes = inbox::read_all(kb).unwrap();
    let k = store::load(kb).unwrap();
    let reg = Registry::from_knowledge(&k);
    let st = state::compute(&k, &notes, &reg);
    (k, reg, st)
}
fn ask(kb: &Kb) -> Vec<Question> {
    let (k, reg, st) = world(kb);
    questions::derive(&k, &reg, &st)
}

/// Nhật Khoa confirmed; three unconfirmed facts that wrote just "Khoa".
fn ambiguous_kb() -> (TempDir, Kb) {
    let (d, kb) = setup();
    write(
        &kb,
        "b0",
        vec![],
        vec![
            create("b0", "person/nhật-khoa", EntityKind::Person, "Nhật Khoa", true, 0),
            create("b0", "item/abc-1506", EntityKind::Item, "ABC-1506", true, 1),
        ],
    );
    let facts = (0..3)
        .map(|i| {
            fact(
                &format!("f{i}"),
                "b1",
                item_body("item/abc-1506", Some("person/nhật-khoa")),
                "Khoa will take ABC-1506",
                &[Doubt::AmbiguousEntity],
                i,
            )
        })
        .collect();
    write(&kb, "b1", facts, vec![]);
    (d, kb)
}

#[test]
fn ambiguous_grouped_once() {
    let (_d, kb) = ambiguous_kb();
    let qs = ask(&kb);
    assert_eq!(qs.len(), 1);
    let q = &qs[0];
    assert_eq!(q.kind, Doubt::AmbiguousEntity);
    assert_eq!(q.prompt, "Is \"Khoa\" the same as Nhật Khoa?");
    assert_eq!(q.entity, Some(eid("person/nhật-khoa")));
    assert_eq!(q.facts.len(), 3);
    assert!(q.options.contains(&AnswerOption::Yes));
    assert!(q.options.contains(&AnswerOption::NoNewEntity));
    assert!(q.options.contains(&AnswerOption::Drop));
}

#[test]
fn question_ids_are_stable() {
    let (_d, kb) = ambiguous_kb();
    let a = ask(&kb);
    let b = ask(&kb);
    assert_eq!(a[0].id, b[0].id);
    assert_eq!(a[0].id.len(), 12);
    assert!(a[0].id.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn answer_yes_confirms_and_aliases() {
    let (_d, kb) = ambiguous_kb();
    let q = ask(&kb).remove(0);
    questions::answer(&kb, &q, &AnswerOption::Yes, now()).unwrap();
    assert!(ask(&kb).is_empty());
    let (_, reg, st) = world(&kb);
    assert_eq!(reg.resolve(EntityKind::Person, "Khoa"), Resolution::Known(eid("person/nhật-khoa")));
    assert!(st.facts.values().all(|f| f.status == Status::Confirmed));
}

#[test]
fn no_new_entity_creates_and_repoints() {
    let (_d, kb) = ambiguous_kb();
    let q = ask(&kb).remove(0);
    questions::answer(&kb, &q, &AnswerOption::NoNewEntity, now()).unwrap();
    assert!(ask(&kb).is_empty());
    let (_, reg, st) = world(&kb);
    let new = eid("person/khoa");
    assert!(reg.get(&new).unwrap().confirmed);
    assert_eq!(st.items[&eid("item/abc-1506")].owner, Some(new.clone()));
    assert_eq!(reg.resolve(EntityKind::Person, "Khoa"), Resolution::Known(new));
}

#[test]
fn pick_entity_replaces_on_each_fact() {
    let (_d, kb) = ambiguous_kb();
    write(&kb, "b2", vec![], vec![create("b2", "person/lan", EntityKind::Person, "Lan", true, 5)]);
    let q = ask(&kb).remove(0);
    questions::answer(&kb, &q, &AnswerOption::PickEntity(eid("person/lan")), now()).unwrap_err();
    // Not offered for this question, so refused and nothing is written.
    assert_eq!(ask(&kb).len(), 1);
}

#[test]
fn drop_retracts() {
    let (_d, kb) = ambiguous_kb();
    let q = ask(&kb).remove(0);
    questions::answer(&kb, &q, &AnswerOption::Drop, now()).unwrap();
    let (_, _, st) = world(&kb);
    assert!(st.facts.is_empty());
    assert!(ask(&kb).is_empty());
}

#[test]
fn ignored_questions_keep_best_guess() {
    let (_d, kb) = ambiguous_kb();
    let _ = ask(&kb);
    let (_, _, st) = world(&kb);
    let item = &st.items[&eid("item/abc-1506")];
    assert_eq!(item.owner, Some(eid("person/nhật-khoa")));
    assert!(!item.confirmed);
    assert_eq!(ask(&kb).len(), 1);
}

fn new_entity_kb() -> (TempDir, Kb) {
    let (d, kb) = setup();
    write(
        &kb,
        "b0",
        vec![],
        vec![
            create("b0", "person/lân", EntityKind::Person, "Lân", true, 0),
            create("b0", "item/abc-1506", EntityKind::Item, "ABC-1506", true, 1),
        ],
    );
    write(
        &kb,
        "b1",
        vec![
            fact("f1", "b1", item_body("item/abc-1506", Some("person/lan")), "Lan has ABC-1506", &[Doubt::NewEntity], 1),
            fact("f2", "b1", item_body("item/abc-1506", Some("person/lan")), "Lan is on ABC-1506", &[Doubt::NewEntity], 2),
        ],
        vec![create("b1", "person/lan", EntityKind::Person, "Lan", false, 3)],
    );
    (d, kb)
}

#[test]
fn new_entity_one_question_per_entity() {
    let (_d, kb) = new_entity_kb();
    let qs = ask(&kb);
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].kind, Doubt::NewEntity);
    assert_eq!(qs[0].prompt, "New person: Lan?");
    assert_eq!(qs[0].facts.len(), 2);
    assert!(qs[0].options.contains(&AnswerOption::PickEntity(eid("person/lân"))));
    questions::answer(&kb, &qs[0], &AnswerOption::Yes, now()).unwrap();
    assert!(ask(&kb).is_empty());
    let (_, reg, _) = world(&kb);
    assert!(reg.get(&eid("person/lan")).unwrap().confirmed);
}

#[test]
fn new_entity_pick_merges() {
    let (_d, kb) = new_entity_kb();
    let q = ask(&kb).remove(0);
    questions::answer(&kb, &q, &AnswerOption::PickEntity(eid("person/lân")), now()).unwrap();
    assert!(ask(&kb).is_empty());
    let (_, reg, st) = world(&kb);
    assert!(reg.get(&eid("person/lan")).is_some_and(|e| e.id == eid("person/lân")));
    assert_eq!(st.items[&eid("item/abc-1506")].owner, Some(eid("person/lân")));
}

#[test]
fn conflict_question_quotes_and_answers() {
    let (_d, kb) = ambiguous_kb();
    write(
        &kb,
        "b3",
        vec![fact("fc", "b3", item_body("item/abc-1506", None), "ABC-1506 is Lan's", &[Doubt::Conflict], 9)],
        vec![],
    );
    let qs = ask(&kb);
    let q = qs.iter().find(|q| q.kind == Doubt::Conflict).unwrap();
    assert!(q.prompt.starts_with("\"ABC-1506 is Lan's\" ("), "{}", q.prompt);
    assert!(q.prompt.ends_with(") conflicts with earlier facts"), "{}", q.prompt);
    assert_eq!(qs[0].kind, Doubt::Conflict, "newest first");
    questions::answer(&kb, q, &AnswerOption::Yes, now()).unwrap();
    assert!(ask(&kb).iter().all(|q| q.kind != Doubt::Conflict));
}

#[test]
fn relative_date_set_date() {
    let (_d, kb) = ambiguous_kb();
    write(
        &kb,
        "b3",
        vec![fact("fd", "b3", item_body("item/abc-1506", None), "Khoa does it next Friday", &[Doubt::RelativeDate], 9)],
        vec![],
    );
    let q = ask(&kb).into_iter().find(|q| q.kind == Doubt::RelativeDate).unwrap();
    assert!(q.options.contains(&AnswerOption::KeepDate));
    let w = When::Day(NaiveDate::from_ymd_opt(2026, 12, 18).unwrap());
    questions::answer(&kb, &q, &AnswerOption::SetDate(w.clone()), now()).unwrap();
    let (_, _, st) = world(&kb);
    let f = &st.facts[&FactId::new("fd")];
    assert_eq!(f.when, Some(w));
    assert_eq!(f.status, Status::Confirmed);
}

fn model_correction(id: &str, fact: &str) -> Correction {
    Correction {
        id: FactId::new(id),
        batch: BatchId::new("bm"),
        op: CorrectionOp::Retract { fact: FactId::new(fact) },
        source: CorrectionSource::Model { note: NoteId::new("n_x"), quote: "forget ABC-1506".into() },
        status: Status::Unconfirmed,
        resolves: None,
        at: ts(13, 0),
    }
}

#[test]
fn model_correction_yes_and_drop() {
    for yes in [true, false] {
        let (_d, kb) = setup();
        write(&kb, "b1", vec![fact("f1", "b1", item_body("item/abc-1506", None), "ABC-1506 is open", &[], 1)], vec![]);
        write_corr(&kb, "bm", vec![model_correction("c1", "f1")]);
        let qs = ask(&kb);
        assert_eq!(qs.len(), 1);
        assert!(qs[0].prompt.contains("forget ABC-1506"));
        assert_eq!(qs[0].options, vec![AnswerOption::Yes, AnswerOption::Drop]);
        let choice = if yes { AnswerOption::Yes } else { AnswerOption::Drop };
        questions::answer(&kb, &qs[0], &choice, now()).unwrap();
        assert!(ask(&kb).is_empty());
        let (_, _, st) = world(&kb);
        // Yes confirms the model's retraction; Drop voids it.
        assert_eq!(st.facts.contains_key(&FactId::new("f1")), !yes);
    }
}

#[test]
fn retract_and_fix_unknown() {
    let (_d, kb) = ambiguous_kb();
    questions::retract(&kb, &FactId::new("f0"), now()).unwrap();
    let (_, _, st) = world(&kb);
    assert!(!st.facts.contains_key(&FactId::new("f0")));
    assert!(questions::retract(&kb, &FactId::new("nope"), now()).is_err());
}

fn assigned_kb() -> (TempDir, Kb) {
    let (d, kb) = setup();
    write(
        &kb,
        "b0",
        vec![],
        vec![
            create("b0", "person/lan", EntityKind::Person, "Lan", true, 0),
            create("b0", "person/nhật-khoa", EntityKind::Person, "Nhật Khoa", true, 1),
            create("b0", "item/abc-1506", EntityKind::Item, "ABC-1506", true, 2),
            create("b0", "project/pith", EntityKind::Project, "Pith", true, 3),
        ],
    );
    write(&kb, "b1", vec![fact("f1", "b1", item_body("item/abc-1506", Some("person/lan")), "Lan has ABC-1506", &[], 1)], vec![]);
    (d, kb)
}

fn owner_of(kb: &Kb) -> Option<EntityId> {
    world(kb).2.items[&eid("item/abc-1506")].owner.clone()
}

#[test]
fn undo_batch_restores_previous_owner() {
    let (_d, kb) = assigned_kb();
    let fix = questions::replace_field(&kb, &FactId::new("f1"), "owner", "Nhật Khoa", now()).unwrap();
    assert_eq!(owner_of(&kb), Some(eid("person/nhật-khoa")));
    let undo = questions::undo_batch(&kb, &fix, ts(30, 5)).unwrap();
    assert_eq!(owner_of(&kb), Some(eid("person/lan")));
    // Undoing the undo brings the fix back.
    questions::undo_batch(&kb, &undo, ts(30, 9)).unwrap();
    assert_eq!(owner_of(&kb), Some(eid("person/nhật-khoa")));
}

#[test]
fn undo_filer_batch_removes_facts_and_created_entities() {
    let (_d, kb) = new_entity_kb();
    questions::undo_batch(&kb, &BatchId::new("b1"), now()).unwrap();
    let (_, reg, st) = world(&kb);
    assert!(st.facts.is_empty());
    assert!(reg.get(&eid("person/lan")).is_none());
    assert!(reg.all().all(|e| e.id != eid("person/lan")));
    match reg.resolve(EntityKind::Person, "Lan") {
        Resolution::Ambiguous { candidates, .. } => assert_eq!(candidates, vec![eid("person/lân")]),
        other => panic!("{other:?}"),
    }
    assert!(ask(&kb).is_empty());
}

#[test]
fn undo_unknown_batch_errors() {
    let (_d, kb) = assigned_kb();
    assert!(questions::undo_batch(&kb, &BatchId::new("b_nope"), now()).is_err());
}

#[test]
fn replace_field_errors_and_values() {
    let (_d, kb) = assigned_kb();
    let f = FactId::new("f1");
    let err = questions::replace_field(&kb, &f, "colour", "red", ts(30, 1)).unwrap_err().to_string();
    assert!(err.contains("owner") && err.contains("status") && err.contains("due"), "{err}");
    // `project` is valid for an item; `owner` is not valid for a metric.
    questions::replace_field(&kb, &f, "project", "Pith", ts(30, 2)).unwrap();
    assert!(questions::replace_field(&kb, &f, "owner", "Minh Nobody", ts(30, 3)).unwrap_err().to_string().contains("exact name"));
    questions::replace_field(&kb, &f, "status", "done", ts(30, 4)).unwrap();
    questions::replace_field(&kb, &f, "due", "2026-12-20..2026-12-24", ts(30, 5)).unwrap();
    questions::replace_field(&kb, &f, "when", "2026-12-11", ts(30, 6)).unwrap();
    assert!(questions::replace_field(&kb, &f, "when", "tomorrow", ts(30, 7)).is_err());
    let (_, _, st) = world(&kb);
    match &st.facts[&f].body {
        FactBody::Item { to_status, due, project, to, .. } => {
            assert_eq!(*to_status, Some(ItemStatus::Done));
            assert_eq!(*project, Some(eid("project/pith")));
            assert!(matches!(due, Some(When::Range { .. })));
            assert_eq!(*to, Some(eid("person/lan")));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(st.facts[&f].when, Some(When::Day(NaiveDate::from_ymd_opt(2026, 12, 11).unwrap())));

    write(
        &kb,
        "b9",
        vec![fact("fm", "b9", FactBody::Metric { name: "users".into(), value: 3.0, unit: None }, "3 users", &[], 4)],
        vec![],
    );
    let err = questions::replace_field(&kb, &FactId::new("fm"), "owner", "Lan", ts(30, 8)).unwrap_err().to_string();
    assert!(err.contains("when"), "{err}");
}

fn two_doubt_kb() -> (TempDir, Kb) {
    let (d, kb) = setup();
    write(
        &kb,
        "b0",
        vec![],
        vec![
            create("b0", "person/nhật-khoa", EntityKind::Person, "Nhật Khoa", true, 0),
            create("b0", "item/abc-1506", EntityKind::Item, "ABC-1506", true, 1),
        ],
    );
    write(
        &kb,
        "b1",
        vec![fact(
            "fx",
            "b1",
            item_body("item/abc-1506", Some("person/nhật-khoa")),
            "Khoa takes ABC-1506",
            &[Doubt::AmbiguousEntity, Doubt::Conflict],
            1,
        )],
        vec![],
    );
    (d, kb)
}

#[test]
fn answers_clear_only_their_own_doubt() {
    let (_d, kb) = two_doubt_kb();
    let qs = ask(&kb);
    assert_eq!(qs.len(), 2);
    let q = qs.iter().find(|q| q.kind == Doubt::AmbiguousEntity).unwrap();
    questions::answer(&kb, q, &AnswerOption::Yes, ts(30, 1)).unwrap();
    let (_, _, st) = world(&kb);
    let f = &st.facts[&FactId::new("fx")];
    assert_eq!(f.status, Status::Unconfirmed);
    assert_eq!(f.doubts, vec![Doubt::Conflict]);
    let qs = ask(&kb);
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].kind, Doubt::Conflict);
    questions::answer(&kb, &qs[0], &AnswerOption::Yes, ts(30, 2)).unwrap();
    let (_, _, st) = world(&kb);
    assert_eq!(st.facts[&FactId::new("fx")].status, Status::Confirmed);
    assert!(ask(&kb).is_empty());
}

#[test]
fn replace_answers_also_keep_other_doubts() {
    let (_d, kb) = two_doubt_kb();
    let q = ask(&kb).into_iter().find(|q| q.kind == Doubt::AmbiguousEntity).unwrap();
    questions::answer(&kb, &q, &AnswerOption::NoNewEntity, ts(30, 1)).unwrap();
    let (_, _, st) = world(&kb);
    assert_eq!(st.facts[&FactId::new("fx")].status, Status::Unconfirmed);
    assert_eq!(ask(&kb).len(), 1);
}

#[test]
fn undo_of_create_does_not_delete_merge_target() {
    let (_d, kb) = new_entity_kb();
    let q = ask(&kb).remove(0);
    questions::answer(&kb, &q, &AnswerOption::PickEntity(eid("person/lân")), ts(30, 1)).unwrap();
    questions::undo_batch(&kb, &BatchId::new("b1"), ts(30, 2)).unwrap();
    let (_, reg, _) = world(&kb);
    assert!(reg.get(&eid("person/lân")).is_some());
}

#[test]
fn later_create_after_undo_exists_again() {
    let (_d, kb) = new_entity_kb();
    questions::undo_batch(&kb, &BatchId::new("b1"), ts(30, 1)).unwrap();
    let again = EntityRecord {
        batch: BatchId::new("b7"),
        op: EntityOp::Create { id: eid("person/lan"), kind: EntityKind::Person, name: "Lan".into() },
        status: Status::Confirmed,
        at: ts(31, 0),
    };
    store::append_batch(&kb, &BatchId::new("b7"), &[], &[again], &[], ts(31, 0)).unwrap();
    let (_, reg, _) = world(&kb);
    assert_eq!(reg.resolve(EntityKind::Person, "Lan"), Resolution::Known(eid("person/lan")));
}

#[test]
fn undo_of_yes_removes_alias_and_requeues_question() {
    let (_d, kb) = ambiguous_kb();
    let q = ask(&kb).remove(0);
    let b = questions::answer(&kb, &q, &AnswerOption::Yes, ts(30, 1)).unwrap();
    assert!(ask(&kb).is_empty());
    questions::undo_batch(&kb, &b, ts(30, 2)).unwrap();
    let (_, reg, _) = world(&kb);
    assert!(matches!(reg.resolve(EntityKind::Person, "Khoa"), Resolution::Ambiguous { .. }));
    assert_eq!(ask(&kb).len(), 1);
}

// ---- final review item 2: entity-scoped settlement ----

#[test]
fn one_entity_answer_does_not_settle_the_others() {
    let (_d, kb) = setup();
    write(
        &kb,
        "b0",
        vec![],
        vec![
            create("b0", "person/nhật-khoa", EntityKind::Person, "Nhật Khoa", true, 0),
            create("b0", "person/huy-anh", EntityKind::Person, "Huy Anh", true, 1),
        ],
    );
    let body = FactBody::Meeting {
        meeting_kind: None,
        attendees: vec![eid("person/nhật-khoa"), eid("person/huy-anh")],
    };
    write(&kb, "b1", vec![fact("f0", "b1", body, "Khoa and Huy met", &[Doubt::AmbiguousEntity], 0)], vec![]);
    let qs = ask(&kb);
    assert_eq!(qs.len(), 2, "{qs:?}");
    let first = qs.iter().find(|q| q.entity == Some(eid("person/nhật-khoa"))).unwrap().clone();
    questions::answer(&kb, &first, &AnswerOption::Yes, now()).unwrap();
    let (_, _, st) = world(&kb);
    assert_eq!(st.facts[&FactId::new("f0")].status, Status::Unconfirmed);
    let qs = ask(&kb);
    assert_eq!(qs.len(), 1, "{qs:?}");
    assert_eq!(qs[0].entity, Some(eid("person/huy-anh")));
    questions::answer(&kb, &qs[0], &AnswerOption::Yes, now()).unwrap();
    let (_, _, st) = world(&kb);
    let f = &st.facts[&FactId::new("f0")];
    assert_eq!(f.status, Status::Confirmed);
    assert!(f.doubts.is_empty());
}

// ---- final review item 3: interpretation in fact questions ----

#[test]
fn model_unsure_prompt_shows_owner_and_item() {
    let (_d, kb) = setup();
    write(
        &kb,
        "b0",
        vec![],
        vec![
            create("b0", "person/lan", EntityKind::Person, "Lan", true, 0),
            create("b0", "item/abc-7", EntityKind::Item, "ABC-7", true, 1),
        ],
    );
    write(
        &kb,
        "b1",
        vec![fact("f0", "b1", item_body("item/abc-7", Some("person/lan")), "she takes it", &[Doubt::ModelUnsure], 0)],
        vec![],
    );
    let qs = ask(&kb);
    assert_eq!(qs.len(), 1);
    assert!(qs[0].prompt.contains("Lan") && qs[0].prompt.contains("ABC-7"), "{}", qs[0].prompt);
}

#[test]
fn yes_on_the_fallback_question_confirms() {
    let (_d, kb) = setup();
    write(
        &kb,
        "b0",
        vec![],
        vec![
            create("b0", "person/lan", EntityKind::Person, "Lan", true, 0),
            create("b0", "item/abc-1", EntityKind::Item, "ABC-1", true, 1),
        ],
    );
    write(
        &kb,
        "b1",
        vec![fact("f0", "b1", item_body("item/abc-1", Some("person/lan")), "giao ABC-1 cho anh ấy", &[Doubt::AmbiguousEntity], 0)],
        vec![],
    );
    let qs = ask(&kb);
    assert_eq!(qs.len(), 1);
    assert!(qs[0].entity.is_none() && qs[0].prompt.starts_with("Please check"), "{:?}", qs[0]);
    questions::answer(&kb, &qs[0], &AnswerOption::Yes, now()).unwrap();
    let (_, _, st) = world(&kb);
    assert_eq!(st.facts[&FactId::new("f0")].status, Status::Confirmed);
    assert!(ask(&kb).is_empty());
}

#[test]
fn list_batches_newest_first_and_undone_flag() {
    let (_d, kb) = assigned_kb();
    write(
        &kb,
        "b2",
        vec![fact(
            "f2",
            "b2",
            item_body("item/abc-1506", Some("person/lan")),
            "Lan still has ABC-1506",
            &[],
            2,
        )],
        vec![],
    );

    let (k, reg, st) = world(&kb);
    let notes = inbox::read_all(&kb).unwrap();
    let listed = questions::list_batches(&k, &notes, &reg, &st);
    assert!(listed.len() >= 2, "{listed:?}");
    for w in listed.windows(2) {
        assert!(w[0].at >= w[1].at, "{listed:?}");
    }
    let b1 = listed.iter().find(|b| b.batch == BatchId::new("b1")).expect("b1");
    assert!(!b1.facts.is_empty(), "{b1:?}");
    assert!(!b1.undone);
    assert!(b1.can_undo);

    let undo = questions::undo_batch(&kb, &BatchId::new("b1"), ts(30, 5)).unwrap();
    let (k, reg, st) = world(&kb);
    let listed = questions::list_batches(&k, &notes, &reg, &st);
    let b1 = listed.iter().find(|b| b.batch == BatchId::new("b1")).unwrap();
    assert!(b1.undone, "{b1:?}");
    assert!(!b1.can_undo, "{b1:?}");

    questions::undo_batch(&kb, &undo, ts(30, 9)).unwrap();
    let (k, reg, st) = world(&kb);
    let listed = questions::list_batches(&k, &notes, &reg, &st);
    let b1 = listed.iter().find(|b| b.batch == BatchId::new("b1")).unwrap();
    assert!(!b1.undone, "{b1:?}");
    assert!(b1.can_undo, "{b1:?}");
}

#[test]
fn answer_then_derive_empty_for_that_case() {
    let (_d, kb) = ambiguous_kb();
    let qs = ask(&kb);
    assert_eq!(qs.len(), 1);
    questions::answer(&kb, &qs[0], &AnswerOption::Yes, now()).unwrap();
    assert!(ask(&kb).is_empty());
}

#[test]
fn reviewed_changes_are_atomic_and_only_resolve_the_selected_doubt() {
    let (_dir, kb) = assigned_kb();
    let body = item_body("item/abc-1506", Some("person/lan"));
    write(&kb, "b2", vec![fact("f2", "b2", body, "Lan started ABC-1506",
        &[Doubt::ModelUnsure, Doubt::RelativeDate], 2)], vec![]);
    let q = ask(&kb).into_iter().find(|q| q.kind == Doubt::ModelUnsure).unwrap();
    let mut edits = std::collections::BTreeMap::from([
        ("project".into(), "Pith".into()), ("status".into(), "invalid".into()),
    ]);
    let approve = |edits: &std::collections::BTreeMap<String, String>| questions::approve_edits(&kb, &q.id, &q.prompt, edits, ts(30, 1));
    assert!(approve(&edits).is_err());
    assert_eq!(ask(&kb).len(), 2);
    edits.insert("status".into(), "blocked".into());
    let batch = approve(&edits).unwrap();
    assert!(approve(&edits).is_err());
    assert_eq!(ask(&kb).len(), 1);
    assert_eq!(ask(&kb)[0].kind, Doubt::RelativeDate);
    let (k, reg, st) = world(&kb);
    let history = questions::list_batches(&k, &[], &reg, &st);
    let changed = history.iter().find(|b| b.batch == batch).unwrap();
    assert!(changed.facts[0].contains("blocked"));
    assert!(changed.facts[0].contains("Pith"));
    assert!(history.iter().all(|b| !b.facts.is_empty()));
}

#[test]
fn answer_edit_is_atomic_versioned_and_undoable() {
    let (_dir, kb) = setup();
    let body = FactBody::Shipped { what: "Harbor voucher UI".into(), to_status: None, project: None, impact: None };
    write(&kb, "b1", vec![fact("f_ship", "b1", body, "shipped Harbor voucher UI", &[], 0)],
        vec![create("b1", "project/harbor", EntityKind::Project, "Harbor", true, 0)]);
    let id = FactId::new("f_ship");
    let targets = || questions::edit_targets(&kb, std::slice::from_ref(&id)).unwrap();
    let version = targets()[&id].version.clone();
    let mut edits = std::collections::BTreeMap::from([
        ("project".into(), "Harbor".into()), ("status".into(), "bogus".into()),
    ]);
    assert!(questions::correct_fact(&kb, &id, &version, &edits, now()).is_err());
    assert!(world(&kb).2.shipped[0].project.is_none());
    edits.insert("status".into(), "done".into());
    let batch = questions::correct_fact(&kb, &id, &version, &edits, now()).unwrap();
    let state = world(&kb).2;
    assert_eq!(state.shipped[0].status, Some(ItemStatus::Done));
    assert_eq!(state.shipped[0].project, Some(eid("project/harbor")));
    assert_eq!(targets()[&id].values["status"], "done");
    assert!(questions::correct_fact(&kb, &id, &version, &edits, now()).is_err());
    questions::undo_batch(&kb, &batch, ts(30, 1)).unwrap();
    assert_eq!(targets()[&id].version, version);
}

#[test]
fn answer_edit_applies_extra_fields_to_current_item_and_preserves_doubts() {
    let (_dir, kb) = setup();
    let mut body = item_body("item/test", None);
    if let FactBody::Item { op, .. } = &mut body { *op = ItemOp::Create; }
    write(&kb, "b1", vec![fact("f_task", "b1", body, "test", &[Doubt::NewEntity], 0)],
        vec![create("b1", "person/alex", EntityKind::Person, "Alex", true, 0)]);
    let id = FactId::new("f_task");
    let targets = questions::edit_targets(&kb, std::slice::from_ref(&id)).unwrap();
    let edits = std::collections::BTreeMap::from([
        ("owner".into(), "Alex".into()), ("status".into(), "done".into()), ("when".into(), "2026-12-19".into()),
    ]);
    questions::correct_fact(&kb, &id, &targets[&id].version, &edits, now()).unwrap();
    let state = world(&kb).2;
    assert_eq!(state.items[&eid("item/test")].status, ItemStatus::Done);
    assert_eq!(state.items[&eid("item/test")].owner, Some(eid("person/alex")));
    assert_eq!(state.facts[&id].when, Some(questions::parse_when("2026-12-19").unwrap()));
    assert_eq!(state.facts[&id].doubts, vec![Doubt::NewEntity]);
}

#[test]
fn queued_rows_validate_together_return_live_versions_and_undo_together() {
    let (_dir, kb) = setup();
    let one = FactId::new("f_one");
    let two = FactId::new("f_two");
    let ids = [one.clone(), two.clone()];
    write(&kb, "b1", vec![
        fact("f_one", "b1", item_body("item/a", None), "A", &[], 0),
        fact("f_two", "b1", item_body("item/b", None), "B", &[], 1),
    ], vec![]);
    let original = questions::edit_targets(&kb, &ids).unwrap();
    let mut changes = std::collections::BTreeMap::new();
    for id in &ids {
        changes.insert(id.clone(), questions::FactEdit {
            version: original[id].version.clone(),
            edits: [("status".into(), "done".into())].into(),
        });
    }
    changes.get_mut(&two).unwrap().version = "stale".into();
    assert!(questions::correct_facts(&kb, changes, now()).is_err());
    assert_eq!(world(&kb).0.records.len(), 2);
    let result = questions::correct_facts(&kb, ids.iter().map(|id| (id.clone(), questions::FactEdit {
        version: original[id].version.clone(),
        edits: [("status".into(), "done".into()), ("when".into(), "2026-12-19".into())].into(),
    })).collect(), now()).unwrap();
    let live = questions::edit_targets(&kb, &ids).unwrap();
    for id in &ids {
        assert_eq!(live[id].version, result.targets[id].version);
        assert_eq!(live[id].values["status"], "done");
        assert_eq!(live[id].values["when"], "2026-12-19");
    }
    questions::undo_batch(&kb, &result.batch, ts(30, 1)).unwrap();
    let restored = questions::edit_targets(&kb, &ids).unwrap();
    for id in &ids {
        assert_eq!(restored[id].version, original[id].version);
    }
}

#[test]
fn reviewed_merge_validates_both_sources_and_survives_edits_undo_and_redo() {
    let (_dir, kb) = setup();
    let ship = FactBody::Shipped { what: "Voucher".into(), to_status: None, project: None, impact: None };
    write(&kb, "b1", vec![
        fact("a", "b1", item_body("item/a", None), "task", &[Doubt::NewEntity], 0),
        fact("b", "b1", ship, "release", &[], 1),
        fact("c", "b1", item_body("item/c", None), "other", &[], 2),
        fact("d", "b1", FactBody::Note { tags: vec![] }, "note", &[], 3),
    ], vec![]);
    let ids = ["a", "b", "c", "d"].map(FactId::new);
    let [a, b, c, d] = &ids;
    let targets = || questions::edit_targets(&kb, &ids).unwrap();
    let before = targets();
    let merge = |p: &FactId, s: &FactId| questions::merge_work(&kb, p, s, &before[p].version, &before[s].version, now());
    assert!(merge(a, a).is_err());
    assert!(merge(a, d).is_err());
    assert!(questions::merge_work(&kb, a, b, "stale", &before[b].version, now()).is_err());
    assert!(questions::merge_work(&kb, a, b, &before[a].version, "stale", now()).is_err());
    assert_eq!(world(&kb).0.records.len(), 4);
    let batch = merge(a, b).unwrap();
    assert!(merge(b, a).is_err());
    assert!(merge(a, c).is_err());
    assert!(merge(c, b).is_err());
    let live = targets();
    assert_eq!(live[a].note, NoteId::new("n_a"));
    assert_eq!(live[b].quote, "release");
    let pair = live[a].merge.as_ref().unwrap();
    assert_eq!((&pair.primary, &pair.secondary, &pair.batch), (a, b, &batch));
    assert_eq!(live[b].merge.as_ref(), Some(pair));
    let (k, reg, st) = world(&kb);
    assert_eq!(st.facts[a].doubts, vec![Doubt::NewEntity]);
    let history = questions::list_batches(&k, &[], &reg, &st);
    let row = history.iter().find(|row| row.batch == batch).unwrap();
    assert!(row.can_undo && row.facts[0].contains("Voucher"));
    assert_eq!(row.notes.len(), 2);

    let change = questions::FactEdit {
        version: live[b].version.clone(), edits: [("status".into(), "done".into())].into(),
    };
    let saved = questions::correct_facts(&kb, [(b.clone(), change)].into(), ts(30, 1)).unwrap();
    assert_eq!(saved.targets[b].merge.as_ref(), Some(pair));
    let undo = questions::undo_batch(&kb, &batch, ts(30, 2)).unwrap();
    let (k, reg, st) = world(&kb);
    let history = questions::list_batches(&k, &[], &reg, &st);
    assert!(history.iter().any(|row| row.batch == batch && row.undone && !row.can_undo));
    assert!(history.iter().any(|row| row.batch == undo && row.can_undo));
    let split = targets();
    assert!(split[a].merge.is_none() && split[b].merge.is_none());
    assert_eq!(split[b].values["status"], "done");
    questions::undo_batch(&kb, &undo, ts(30, 3)).unwrap();
    assert_eq!(targets()[a].merge.as_ref(), Some(pair));
    let retract = questions::retract(&kb, b, ts(30, 4)).unwrap();
    assert!(targets()[a].merge.is_none());
    assert!(merge(c, b).is_err());
    let newer = questions::merge_work(&kb, a, c, &before[a].version, &before[c].version, ts(30, 5)).unwrap();
    questions::undo_batch(&kb, &retract, ts(30, 6)).unwrap();
    let restored = targets();
    assert_eq!(restored[a].merge.as_ref().unwrap().batch, newer);
    assert_eq!(restored[c].merge, restored[a].merge);
    assert!(restored[b].merge.is_none());
}

#[test]
fn paired_releases_expose_both_sources_when_only_one_is_requested() {
    let (_dir, kb) = setup();
    let shipped = FactBody::Shipped { what: "Voucher".into(), to_status: None, project: None, impact: None };
    write(&kb, "b1", vec![
        fact("a", "b1", shipped.clone(), "first report", &[], 0),
        fact("b", "b1", shipped, "second report", &[], 1),
    ], vec![]);
    let ids = ["a", "b"].map(FactId::new);
    let [a, b] = &ids;
    let before = questions::edit_targets(&kb, &ids).unwrap();
    let batch = questions::merge_work(&kb, b, a, &before[b].version, &before[a].version, now()).unwrap();
    let single = questions::edit_targets(&kb, std::slice::from_ref(a)).unwrap();
    let target = serde_json::to_value(&single[a]).unwrap();
    assert_eq!(target["merge"], serde_json::json!({"primary": "b", "secondary": "a", "batch": batch}));
    assert_eq!(target["quote"], "first report");
    assert_eq!(target["note"], "n_a");
}

#[test]
fn project_voucher_matches_include_completed_items_and_group_the_whole_update() {
    let (_dir, kb) = setup();
    let mut entities = vec![
        create("b", "project/harbor", EntityKind::Project, "Harbor", true, 0),
        create("b", "project/other", EntityKind::Project, "Other", true, 1),
        create("b", "item/feature", EntityKind::Item, "Harbor voucher feature", false, 2),
    ];
    let mut facts = vec![];
    for (id, name, project) in [
        ("item/ui", "Harbor voucher UI", "project/harbor"),
        ("item/sort", "Sorting vouchers on miniapp Harbor", "project/harbor"),
        ("item/login", "Harbor login feature", "project/harbor"),
        ("item/other", "Other voucher UI", "project/other"),
    ] {
        entities.push(create("b", id, EntityKind::Item, name, true, 3));
        let body = FactBody::Item {
            op: ItemOp::Create, item: eid(id), project: Some(eid(project)), to_status: Some(ItemStatus::Done),
            to: None, due: None, text: None,
        };
        facts.push(fact(id, "b", body, name, &[], 0));
    }
    let quote = "Harbor voucher feature is stopped by compliance, restart on 1/1/2027";
    for (id, op, doubts) in [
        ("status", ItemOp::Status, vec![Doubt::NewEntity, Doubt::RelativeDate]),
        ("due", ItemOp::Due, vec![]),
    ] {
        let body = FactBody::Item {
            op, item: eid("item/feature"), project: Some(eid("project/harbor")), to: None,
            to_status: (op == ItemOp::Status).then_some(ItemStatus::Blocked),
            due: (op == ItemOp::Due).then(|| questions::parse_when("2027-01-01").unwrap()), text: None,
        };
        facts.push(fact(id, "b", body, quote, &doubts, 1));
    }
    write(&kb, "b", facts, entities);
    // Older versions dropped just the status, leaving a due fact with no doubts.
    let dropped = questions::retract(&kb, &FactId::new("status"), ts(12, 1)).unwrap();
    let remaining = ask(&kb);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].facts, vec![FactId::new("due")]);
    assert!(remaining[0].options.contains(&AnswerOption::PickEntity(eid("item/ui"))));
    questions::undo_batch(&kb, &dropped, ts(13, 1)).unwrap();

    let qs = ask(&kb);
    let q = qs.iter().find(|q| q.kind == Doubt::NewEntity).unwrap();
    assert_eq!(q.facts.len(), 2);
    let pick = AnswerOption::PickEntity(eid("item/ui"));
    assert!(q.options.contains(&pick));
    assert!(q.options.contains(&AnswerOption::PickEntity(eid("item/sort"))));
    assert_eq!(q.options.len(), 4);
    let date = qs.iter().find(|q| q.kind == Doubt::RelativeDate).unwrap();
    assert_eq!(date.prompt, "Was Harbor voucher feature blocked on 2026-12-10?");
    questions::answer(&kb, q, &pick, now()).unwrap();
    let (_, reg, st) = world(&kb);
    assert_eq!(reg.resolve(EntityKind::Item, "Harbor voucher feature"), Resolution::Known(eid("item/ui")));
    assert_eq!(st.items[&eid("item/ui")].due, Some(questions::parse_when("2027-01-01").unwrap()));
    assert_eq!(ask(&kb).iter().map(|q| &q.id).collect::<Vec<_>>(), vec![&date.id]);
}

// ---- Phase 2.5: grouped feature-link decisions, exclusions and undo ----

fn use_format_two(kb: &Kb) {
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
}

fn store_part_of(
    kb: &Kb,
    project: &EntityId,
    child: &EntityId,
    parent: &EntityId,
    note: &pith_core::inbox::Note,
    at: DateTime<FixedOffset>,
) -> pith_core::assertions::Assertion {
    use pith_core::assertions::*;
    let batch = BatchId::new(format!("b_{}", pith_core::ids::new_fact_id()));
    let a = Assertion {
        v: VERSION,
        id: pith_core::ids::new_assertion_id(),
        device: kb.device.clone(),
        batch: batch.clone(),
        at,
        origin: AssertionOrigin::Inference,
        status: Status::Unconfirmed,
        project: Some(project.clone()),
        generated_from: None,
        body: AssertionBody::PartOf { from: child.clone(), to: parent.clone() },
        valid_from: None,
        valid_until: None,
        sources: vec![pith_core::assertions::AssertionSource {
            note: note.id.clone(), fact: None, quote: note.text.clone(),
        }],
        depends_on: vec![],
        replaces: vec![],
    };
    store::append_batch_with_assertions(kb, &batch, &[], &[], &[], std::slice::from_ref(&a), at).unwrap();
    a
}

fn link_kb() -> (TempDir, Kb, EntityId, Vec<EntityId>, EntityId) {
    let (dir, kb) = setup();
    use_format_two(&kb);
    let project = eid("project/harbor");
    let parent = eid("item/harbor-voucher-feature");
    let children = vec![eid("item/voucher-ui"), eid("item/voucher-sort"), eid("item/voucher-api")];

    let note = inbox::append(&kb, "Voucher feature context", ts(20, 0)).unwrap();
    let b = BatchId::new("b_link_seed");
    let mut ents = vec![EntityRecord {
        batch: b.clone(), op: EntityOp::Create { id: project.clone(), kind: EntityKind::Project, name: "Harbor".into() },
        status: Status::Confirmed, at: ts(10, 0),
    }, EntityRecord {
        batch: b.clone(), op: EntityOp::Create { id: parent.clone(), kind: EntityKind::Item, name: "Harbor voucher feature".into() },
        status: Status::Unconfirmed, at: ts(10, 1),
    }];
    let mut facts = Vec::new();
    for (i, c) in children.iter().enumerate() {
        ents.push(EntityRecord {
            batch: b.clone(), op: EntityOp::Create { id: c.clone(), kind: EntityKind::Item, name: format!("Child {i}") },
            status: Status::Confirmed, at: ts(10, 2 + i as u32),
        });
    }
    // Parent facts carry NewEntity doubt; confirmed children are not new.
    let mut pf = fact("f_parent", "b_link_seed", FactBody::Item {
        op: ItemOp::Status, item: parent.clone(), to: None, to_status: Some(ItemStatus::Blocked),
        due: None, project: Some(project.clone()), text: None,
    }, "Voucher feature context", &[Doubt::NewEntity], 1);
    pf.note = note.id.clone();
    pf.batch = b.clone();
    facts.push(pf);
    for (i, c) in children.iter().enumerate() {
        let mut f = fact(&format!("f_child_{i}"), "b_link_seed", FactBody::Item {
            op: ItemOp::Create, item: c.clone(), to: None, to_status: Some(ItemStatus::Done),
            due: None, project: Some(project.clone()), text: None,
        }, "Voucher feature context", &[], 2 + i as u32);
        f.note = note.id.clone();
        f.batch = b.clone();
        facts.push(f);
    }
    store::append_batch(&kb, &b, &facts.into_iter().map(Record::Fact).collect::<Vec<_>>(), &ents, &[], ts(20, 1)).unwrap();
    for (i, c) in children.iter().enumerate() {
        store_part_of(&kb, &project, c, &parent, &note, ts(20, 5 + i as u32));
    }
    (dir, kb, parent, children, project)
}

#[test]
fn link_questions_never_route_to_pick_entity_and_validate_subsets() {
    let (_d, kb, parent, children, project) = link_kb();
    let (k, reg, st) = world(&kb);
    let qs = questions::derive(&k, &reg, &st);
    let link_qs: Vec<_> = qs.iter().filter(|q| q.link.is_some()).collect();
    assert_eq!(link_qs.len(), 1, "{qs:?}");
    let q = &link_qs[0];
    // Candidate order is by child ID (api, sort, ui), not by display name.
    assert_eq!(q.prompt, "Are the Child 2, Child 1 and Child 0 tasks part of Harbor voucher feature?");
    assert_eq!(q.link.as_ref().unwrap().parent, parent);
    assert!(q.options.contains(&AnswerOption::LinkBoth));
    assert!(q.options.contains(&AnswerOption::LinkNeither));
    let labels: Vec<_> = q.options.iter().map(|o| o.label(&reg, q.link.as_ref())).collect();
    assert_eq!(labels, ["Yes, all", "Only Child 2", "Only Child 1", "Only Child 0", "Neither", "Dismiss for now"]);
    assert!(q.options.iter().all(|o| !matches!(o, AnswerOption::PickEntity(_))));
    assert!(!qs.iter().any(|other| other.id != q.id && other.entity.as_ref() == Some(&parent)),
        "no redundant NewEntity question for link parent");

    // Invalid choices fail without touching facts.
    let before = store::load(&kb).unwrap().assertions;
    assert!(questions::answer(&kb, q, &AnswerOption::PickEntity(children[0].clone()), now()).is_err());
    assert!(questions::answer(&kb, q, &AnswerOption::LinkSubset(vec![]), now()).is_err());
    assert!(questions::answer(&kb, q, &AnswerOption::LinkSubset(vec![children[0].clone(), eid("item/unrelated")]), now()).is_err());
    assert_eq!(store::load(&kb).unwrap().assertions, before);

    // Multi-child arbitrary subset confirms picked and explicitly rejects the rest in one batch.
    let chosen = vec![children[0].clone(), children[2].clone()];
    let b = questions::answer(&kb, q, &AnswerOption::LinkSubset(chosen.clone()), now()).unwrap();
    let w = world(&kb);
    let st = &w.2;
    for child in &chosen {
        assert_eq!(st.graph.parents(child, Some(&project)).cloned().collect::<Vec<_>>(), vec![parent.clone()]);
    }
    assert_eq!(st.graph.parents(&children[1], Some(&project)).count(), 0, "unchosen child rejected");
    let k = &w.0;
    let batch_assertions: Vec<_> = k.assertions.iter().filter(|a| a.batch == b).collect();
    assert_eq!(batch_assertions.len(), 2);
    let rejected_ids: Vec<_> = batch_assertions.iter().filter_map(|a| match &a.body {
        pith_core::assertions::AssertionBody::Decision { action: pith_core::assertions::DecisionAction::Reject, targets, .. } => Some(targets.clone()),
        _ => None,
    }).flatten().collect();
    assert_eq!(rejected_ids.len(), 1, "exactly the unchosen child proposal rejected");

    // Undo restores prior question and provisional state.
    questions::undo_batch(&kb, &b, ts(30, 1)).unwrap();
    let (k2, reg2, st2) = world(&kb);
    let qs2 = questions::derive(&k2, &reg2, &st2);
    assert_eq!(qs2.iter().filter(|q| q.link.is_some()).count(), 1, "undo reopens grouped link question");
    assert_eq!(st2.graph.parents(&children[0], Some(&project)).count(), 0);
}

#[test]
fn link_dismiss_and_neither_are_distinct_and_deadline_set_date_creates_no_preference() {
    // Dismiss outcome.
    let (_d, kb, _parent, children, _project) = link_kb();
    let qs = ask(&kb);
    let q = qs.iter().find(|q| q.link.is_some()).unwrap();
    questions::answer(&kb, q, &AnswerOption::LinkDismiss, now()).unwrap();
    let (_, _, st) = world(&kb);
    assert!(st.graph.edges.values().all(|e| e.from != children[0]), "dismissed candidates inactive");
    let k = store::load(&kb).unwrap();
    assert!(k.assertions.iter().any(|a| matches!(&a.body,
        pith_core::assertions::AssertionBody::Decision { action: pith_core::assertions::DecisionAction::Dismiss, .. })));
    assert!(pith_core::relationships::active_exclusions(&k.assertions, ts(30, 0).date_naive()).is_empty());

    // Neither outcome (explicit rejection).
    let (_d2, kb2, _p2, _c2, _proj2) = link_kb();
    let q2 = ask(&kb2).into_iter().find(|q| q.link.is_some()).unwrap();
    questions::answer(&kb2, &q2, &AnswerOption::LinkNeither, now()).unwrap();
    let k2 = store::load(&kb2).unwrap();
    assert!(k2.assertions.iter().any(|a| matches!(&a.body,
        pith_core::assertions::AssertionBody::Decision { action: pith_core::assertions::DecisionAction::Reject, .. })));
    assert!(!k2.assertions.iter().any(|a| matches!(&a.body,
        pith_core::assertions::AssertionBody::Decision { action: pith_core::assertions::DecisionAction::Dismiss, .. })));

    // SetDate on a RelativeDate question only edits that fact, never a preference.
    let (_d3, kb3) = setup();
    write(&kb3, "b_due", vec![fact("f_due", "b_due", FactBody::Item {
        op: ItemOp::Due, item: eid("item/due-item"), to: None, to_status: None,
        due: Some(When::Day(NaiveDate::from_ymd_opt(2026, 12, 20).unwrap())), project: None, text: None,
    }, "due soon", &[Doubt::RelativeDate], 0)], vec![]);
    let q3 = ask(&kb3).into_iter().find(|q| q.kind == Doubt::RelativeDate).unwrap();
    questions::answer(&kb3, &q3, &AnswerOption::SetDate(questions::parse_when("2026-12-29").unwrap()), now()).unwrap();
    let k3 = store::load(&kb3).unwrap();
    assert!(k3.assertions.iter().all(|a| !matches!(a.body, pith_core::assertions::AssertionBody::Preference { .. })));
}

#[test]
fn format_two_unrelated_new_entity_second_pass_restored() {
    let (dir, kb) = setup();
    use_format_two(&kb);
    let mut entities = vec![
        create("b_f2", "project/harbor", EntityKind::Project, "Harbor", true, 0),
        create("b_f2", "item/feature", EntityKind::Item, "Harbor voucher feature", false, 1),
        create("b_f2", "item/ui", EntityKind::Item, "Harbor voucher UI", true, 2),
        create("b_f2", "item/sort", EntityKind::Item, "Sorting vouchers Harbor", true, 3),
    ];
    for e in &mut entities { e.batch = BatchId::new("b_f2"); }
    let quote = "Harbor voucher feature is stopped by compliance";
    let mut facts = vec![
        fact("f_ui", "b_f2", FactBody::Item {
            op: ItemOp::Create, item: eid("item/ui"), project: Some(eid("project/harbor")),
            to: None, to_status: Some(ItemStatus::Done), due: None, text: None,
        }, "Harbor voucher UI done", &[], 0),
        fact("f_sort", "b_f2", FactBody::Item {
            op: ItemOp::Create, item: eid("item/sort"), project: Some(eid("project/harbor")),
            to: None, to_status: Some(ItemStatus::Done), due: None, text: None,
        }, "Sorting vouchers Harbor done", &[], 1),
    ];
    facts.extend(vec![
        fact("f_status", "b_f2", FactBody::Item {
            op: ItemOp::Status, item: eid("item/feature"), project: Some(eid("project/harbor")),
            to: None, to_status: Some(ItemStatus::Blocked), due: None, text: None,
        }, quote, &[Doubt::NewEntity], 10),
        fact("f_due", "b_f2", FactBody::Item {
            op: ItemOp::Due, item: eid("item/feature"), project: Some(eid("project/harbor")),
            to: None, to_status: None, due: Some(When::Day(NaiveDate::from_ymd_opt(2027, 1, 1).unwrap())), text: None,
        }, quote, &[], 11),
    ]);
    write(&kb, "b_f2", facts, entities);
    let qs = ask(&kb);
    let q = qs.iter().find(|q| q.kind == Doubt::NewEntity).expect("format-2 NewEntity question for unrelated item");
    assert_eq!(q.facts.len(), 2, "second-pass groups whole update facts for format-2 item: {q:?}");
    assert!(q.options.contains(&AnswerOption::PickEntity(eid("item/ui"))), "project matches restored for format-2: {q:?}");

    // Second-pass format-2 behavior also covers dropping the original NewEntity fact:
    // the later fact still carries the item's NewEntity question with project matches.
    questions::retract(&kb, &FactId::new("f_status"), now()).unwrap();
    let qs2 = ask(&kb);
    let q2 = qs2.iter().find(|q| q.kind == Doubt::NewEntity).expect("NewEntity question from remaining fact in format 2");
    assert_eq!(q2.facts, vec![FactId::new("f_due")]);
    assert!(q2.options.contains(&AnswerOption::PickEntity(eid("item/ui"))));
    drop(dir);
}
