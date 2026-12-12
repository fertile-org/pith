use chrono::{DateTime, FixedOffset};
use pith_core::entities::*;
use pith_core::ids::{BatchId, EntityId};
use pith_core::records::{Correction, CorrectionOp, CorrectionSource, Status};
use pith_core::ids::FactId;

fn at(n: u32) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("2026-01-01T00:00:{n:02}+07:00")).unwrap()
}
fn id(s: &str) -> EntityId {
    EntityId::new(s)
}
fn rec(op: EntityOp, n: u32, status: Status) -> EntityRecord {
    EntityRecord { batch: BatchId::new("b_x"), op, status, at: at(n) }
}
fn create(i: &str, kind: EntityKind, name: &str, n: u32) -> EntityRecord {
    rec(EntityOp::Create { id: id(i), kind, name: name.into() }, n, Status::Unconfirmed)
}
fn base() -> Registry {
    Registry::from_records(&[
        rec(EntityOp::Create { id: id("person/me"), kind: EntityKind::Person, name: "Hung".into() }, 0, Status::Confirmed),
        rec(EntityOp::Alias { id: id("person/me"), alias: "Hùng Nguyễn".into() }, 0, Status::Confirmed),
        create("person/nhật-quân", EntityKind::Person, "Nhật Quân", 1),
        create("person/lộc", EntityKind::Person, "Lộc", 2),
        create("person/alex", EntityKind::Person, "Alex", 3),
        create("person/al", EntityKind::Person, "Al", 4),
    ])
}

#[test]
fn exact_alias_is_known() {
    let mut recs = vec![create("person/alex", EntityKind::Person, "Alex", 1)];
    recs.push(rec(EntityOp::Alias { id: id("person/alex"), alias: "Sasha".into() }, 2, Status::Confirmed));
    let r = Registry::from_records(&recs);
    assert_eq!(r.resolve(EntityKind::Person, "  SASHA "), Resolution::Known(id("person/alex")));
}

#[test]
fn owner_alias_resolves_me() {
    assert_eq!(base().resolve(EntityKind::Person, "hùng nguyễn"), Resolution::Known(id("person/me")));
    assert_eq!(base().resolve(EntityKind::Person, "Hung"), Resolution::Known(id("person/me")));
}

#[test]
fn prefix_is_ambiguous() {
    match base().resolve(EntityKind::Person, "Quân") {
        Resolution::Ambiguous { best, candidates } => {
            assert_eq!(best, id("person/nhật-quân"));
            assert_eq!(candidates, vec![id("person/nhật-quân")]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn diacritic_variant_is_ambiguous_not_known() {
    match base().resolve(EntityKind::Person, "Loc") {
        Resolution::Ambiguous { best, .. } => assert_eq!(best, id("person/lộc")),
        other => panic!("{other:?}"),
    }
    // Lộc is not Lọc under Known matching
    assert!(matches!(base().resolve(EntityKind::Person, "Lọc"), Resolution::Ambiguous { .. }));
}

#[test]
fn unknown_is_new_with_slug() {
    assert_eq!(
        Registry::default().resolve(EntityKind::Person, "Nhật  Quân"),
        Resolution::New(id("person/nhật-quân"))
    );
    assert_eq!(entity_id(EntityKind::Item, "ABC-1506"), id("item/abc-1506"));
}

#[test]
fn kinds_do_not_mix() {
    assert!(matches!(base().resolve(EntityKind::Project, "Alex"), Resolution::New(_)));
}

#[test]
fn merge_redirects() {
    let mut recs = vec![
        create("person/alex", EntityKind::Person, "Alex", 1),
        create("person/al", EntityKind::Person, "Al", 2),
    ];
    recs.push(rec(EntityOp::Merge { from: id("person/al"), into: id("person/alex") }, 3, Status::Confirmed));
    let r = Registry::from_records(&recs);
    assert_eq!(r.resolve(EntityKind::Person, "Al"), Resolution::Known(id("person/alex")));
    assert_eq!(r.all().count(), 1);
    assert_eq!(r.get(&id("person/al")).unwrap().id, id("person/alex"));
}

#[test]
fn ambiguity_rules_and_best_is_latest_created() {
    let r = base();
    // "Ale" has Al as a prefix and is itself a prefix of Alex; Al was created last
    match r.resolve(EntityKind::Person, "Ale") {
        Resolution::Ambiguous { best, candidates } => {
            assert_eq!(candidates, vec![id("person/al"), id("person/alex")]);
            assert_eq!(best, id("person/al"));
        }
        other => panic!("{other:?}"),
    }
    // "Alexa": prefix-of-Alex no (longer), Levenshtein 1 with Alex (5 vs 4 chars ok)
    assert!(matches!(r.resolve(EntityKind::Person, "Alexa"), Resolution::Ambiguous { .. }));
    // "Alx" short: Al is prefix of Alx; best is the more recent of candidates
    match r.resolve(EntityKind::Person, "Alx") {
        Resolution::Ambiguous { best, candidates } => {
            assert_eq!(candidates, vec![id("person/al")]);
            assert_eq!(best, id("person/al"));
        }
        other => panic!("{other:?}"),
    }
    // short names do not use Levenshtein
    assert!(matches!(r.resolve(EntityKind::Person, "Bob"), Resolution::New(_)));
}

#[test]
fn corrections_merge_and_confirm() {
    let mut r = Registry::from_records(&[
        create("person/alex", EntityKind::Person, "Alex", 1),
        create("person/al", EntityKind::Person, "Al", 2),
    ]);
    assert!(!r.get(&id("person/alex")).unwrap().confirmed);
    let c = |op| Correction {
        id: FactId::new("f_1"),
        batch: BatchId::new("b_x"),
        op,
        source: CorrectionSource::Owner,
        status: Status::Confirmed,
        resolves: None,
        at: at(5),
    };
    r.apply_corrections(&[
        c(CorrectionOp::ConfirmEntity { entity: id("person/alex") }),
        c(CorrectionOp::MergeEntity { from: id("person/al"), into: id("person/alex") }),
    ]);
    assert!(r.get(&id("person/alex")).unwrap().confirmed);
    assert_eq!(r.resolve(EntityKind::Person, "al"), Resolution::Known(id("person/alex")));
    assert_eq!(r.all().count(), 1);
}

#[test]
fn retract_entity_removes_it() {
    let mut r = base();
    let gone = r.get(&id("person/nhật-quân")).unwrap().clone();
    r.apply_corrections(&[Correction {
        id: FactId::new("c1"),
        batch: BatchId::new("b"),
        op: CorrectionOp::RetractEntity { entity: gone.id.clone() },
        source: CorrectionSource::Owner,
        status: Status::Confirmed,
        resolves: None,
        at: at(50),
    }]);
    assert!(r.get(&gone.id).is_none());
    assert!(r.all().all(|e| e.id != gone.id));
    assert!(matches!(r.resolve(gone.kind, &gone.name), Resolution::New(_)));
}
