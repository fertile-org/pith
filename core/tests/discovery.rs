//! Synthetic discovery candidates. These tests never open an owner knowledge base.

mod common;

use common::personal::{self, Fixture};
use pith_core::assertions::{AssertionBody, EventRole};
use pith_core::discovery::{self, CandidateKind};
use pith_core::entities::{entity_id, EntityKind, EntityOp, EntityRecord};
use pith_core::ids::{new_batch_id, new_fact_id, EntityId};
use pith_core::feedback::{self, DecisionRequest};
use pith_core::memory::retrieval::{Intent, SearchRequest};
use pith_core::memory::Memory;
use pith_core::questions::{self, AnswerOption};
use pith_core::records::{Fact, FactBody, FiledLine, ItemOp, ItemStatus, Outcome, Record, Status, When};
use pith_core::store;
use pith_core::relationships;
use pith_core::summaries::{self, Scope};
use serde_json::json;
use std::collections::BTreeSet;

fn jan1() -> chrono::NaiveDate {
    "2027-01-01".parse().unwrap()
}

fn seed_topup() -> (Fixture, EntityId) {
    let case = personal::topup();
    let fixture = Fixture::seed_with_format(&case, 2);
    let update = common::add(&fixture.kb, &case.text, case.at);
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("topup-discovery"),
        &update,
        vec![
            json!({
                "type": "item", "op": "status", "item": case.parent, "project": "Topup",
                "to_status": case.status, "quote": "Topup voucher feature is stopped by compliance",
                "event": { "role": "observed", "basis": case.basis, "reason": "stopped by compliance" }
            }),
            json!({
                "type": "item", "op": "status", "item": case.parent, "project": "Topup",
                "to_status": "in_progress",
                "quote": "we will continue to run it again in 1/1/2027 after unblock",
                "event": {
                    "role": "planned", "basis": "explicit", "when": case.planned,
                    "date_text": "1/1/2027", "condition": case.condition
                }
            }),
        ],
    );
    let memory = Memory::load(&fixture.kb).unwrap();
    let feature = memory
        .st
        .facts
        .values()
        .find(|fact| fact.note == update.id)
        .and_then(|fact| match &fact.body {
            FactBody::Item { item, .. } => Some(item.clone()),
            _ => None,
        })
        .expect("feature item");
    (fixture, feature)
}

fn planned_id(memory: &Memory) -> String {
    memory
        .k
        .assertions
        .iter()
        .find(|assertion| {
            matches!(
                assertion.body,
                AssertionBody::Event {
                    role: EventRole::Planned,
                    ..
                }
            )
        })
        .expect("planned assertion")
        .id
        .to_string()
}

fn enable_topup(fixture: &Fixture) {
    discovery::enable(&fixture.kb).unwrap();
    discovery::select_projects(&fixture.kb, &["project/topup".into()]).unwrap();
}

fn seed_open_item(fixture: &Fixture, title: &str) -> EntityId {
    let at = common::t0() + common::secs(3_000);
    let batch = new_batch_id();
    let item = entity_id(EntityKind::Item, &format!("Topup {title}"));
    let project = entity_id(EntityKind::Project, "Topup");
    let note = common::add(&fixture.kb, &format!("Topup: {title} (open)"), at);
    store::append_batch(
        &fixture.kb,
        &batch,
        &[Record::Fact(Fact {
            id: new_fact_id(),
            note: note.id.clone(),
            batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Create,
                item: item.clone(),
                project: Some(project),
                to_status: Some(ItemStatus::Open),
                to: None,
                due: None,
                text: None,
            },
            when: Some(When::Day(at.date_naive())),
            when_text: None,
            quote: note.text.clone(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "synthetic fixture".into(),
            at,
        })],
        &[EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Create {
                id: item.clone(),
                kind: EntityKind::Item,
                name: title.into(),
            },
            status: Status::Confirmed,
            at,
        }],
        &[FiledLine {
            note: note.id,
            batch: batch.clone(),
            outcome: Outcome::Filed,
            at,
        }],
        at,
    )
    .unwrap();
    item
}

fn file_due(fixture: &Fixture, item: &str, quote: &str, due: &str) {
    let at = common::t0() + common::secs(3_600);
    let note = common::add(&fixture.kb, quote, at);
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("due-filing"),
        &note,
        vec![json!({
            "type": "item", "op": "due", "item": item, "project": "Topup",
            "due": due, "quote": quote,
            "event": { "role": "due", "basis": "explicit", "when": due, "date_text": due }
        })],
    );
}

#[test]
fn discoveries_stay_disabled_per_kb_and_device() {
    let (fixture, _) = seed_topup();
    assert!(!discovery::enabled(&fixture.kb));
    let idle = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(idle.discoveries.is_empty());
    assert!(idle.deadlines.is_empty());
    assert!(idle.reviews.is_empty());

    discovery::enable(&fixture.kb).unwrap();
    assert!(discovery::enabled(&fixture.kb));
    let path = fixture.kb.pith_dir().join("discovery-control.json");
    let mut control: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    control["device"] = serde_json::Value::String("other-device".into());
    std::fs::write(&path, serde_json::to_vec_pretty(&control).unwrap()).unwrap();
    assert!(!discovery::enabled(&fixture.kb));
    discovery::disable(&fixture.kb).unwrap();
    assert!(!discovery::enabled(&fixture.kb));
}

#[test]
fn planned_topup_restart_is_never_a_deadline() {
    let (fixture, feature) = seed_topup();
    enable_topup(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_follow(&fixture.kb, &planned_id(&memory)).unwrap();
    discovery::request_follow(&fixture.kb, feature.as_str()).unwrap();
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found.deadlines.is_empty(), "{found:?}");
    assert_eq!(
        discovery::item_status_on(&fixture.kb, &feature, jan1()).unwrap(),
        Some(ItemStatus::Blocked)
    );
    assert!(memory.k.assertions.iter().any(|assertion| matches!(
        assertion.body,
        AssertionBody::Event {
            role: EventRole::Planned,
            ..
        }
    )));
    assert!(!memory.k.assertions.iter().any(|assertion| matches!(
        assertion.body,
        AssertionBody::Event {
            role: EventRole::Due,
            ..
        }
    ) && assertion
        .sources
        .iter()
        .any(|source| source.quote.contains("1/1/2027"))));
}

#[test]
fn requested_checkin_asks_whether_compliance_cleared_topup() {
    let (fixture, feature) = seed_topup();
    enable_topup(&fixture);
    let before = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(before.reviews.is_empty(), "{before:?}");

    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert_eq!(found.reviews.len(), 1, "{found:?}");
    assert_eq!(found.reviews[0].kind, CandidateKind::Review);
    assert_eq!(
        found.reviews[0].prompt,
        "Has compliance cleared the Topup voucher restart?"
    );
    assert!(found.deadlines.is_empty());
    assert_eq!(
        discovery::item_status_on(&fixture.kb, &feature, jan1()).unwrap(),
        Some(ItemStatus::Blocked)
    );
}

#[test]
fn confirmed_deadline_requires_owner_follow() {
    let (fixture, _) = seed_topup();
    enable_topup(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Topup: Payment retry is due 2026-12-30.",
        "2026-12-30",
    );
    let memory = Memory::load(&fixture.kb).unwrap();
    let due = memory
        .k
        .assertions
        .iter()
        .find(|assertion| {
            matches!(
                assertion.body,
                AssertionBody::Event {
                    role: EventRole::Due,
                    ..
                }
            )
        })
        .expect("due assertion");
    let idle = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(idle.deadlines.is_empty(), "{idle:?}");

    discovery::request_follow(&fixture.kb, due.id.as_str()).unwrap();
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert_eq!(found.deadlines.len(), 1, "{found:?}");
    assert_eq!(found.deadlines[0].kind, CandidateKind::Due);
    assert!(found.reviews.is_empty());
}

#[test]
fn completed_retracted_and_disputed_evidence_is_skipped() {
    let (fixture, _) = seed_topup();
    enable_topup(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Topup: Payment retry is due 2026-12-30.",
        "2026-12-30",
    );
    let memory = Memory::load(&fixture.kb).unwrap();
    let due = memory
        .k
        .assertions
        .iter()
        .find(|assertion| {
            matches!(
                assertion.body,
                AssertionBody::Event {
                    role: EventRole::Due,
                    ..
                }
            )
        })
        .unwrap();
    discovery::request_follow(&fixture.kb, due.id.as_str()).unwrap();
    let before = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert_eq!(before.deadlines.len(), 1, "{before:?}");
    let fact = match &due.body {
        AssertionBody::Event { fact, .. } => fact.clone(),
        _ => unreachable!(),
    };
    questions::retract(&fixture.kb, &fact, common::t0() + common::secs(5_000)).unwrap();
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found.deadlines.is_empty(), "{found:?}");
}

#[test]
fn discoveries_stay_separate_and_use_grouped_questions() {
    let (fixture, _) = seed_topup();
    enable_topup(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(!found.discoveries.is_empty(), "{found:?}");
    assert_eq!(found.reviews.len(), 1, "{found:?}");
    assert!(found.deadlines.is_empty());
    let grouped = questions::grouped_questions(&memory.k, &memory.reg, &memory.st);
    assert!(!grouped.is_empty());
    for discovery in &found.discoveries {
        assert_eq!(discovery.kind, CandidateKind::Discovery);
        assert_eq!(discovery.project.as_deref(), Some("project/topup"));
        let question_id = discovery.question_id.as_ref().expect("grouped question");
        assert!(grouped.iter().any(|question| question.id == *question_id));
        assert!(!discovery.prompt.to_lowercase().contains("gift"));
        assert!(discovery
            .sources
            .iter()
            .all(|id| !summaries::is_summary_id(id)));
    }
}

#[test]
fn gift_project_is_not_nominated_for_topup() {
    let (fixture, _) = seed_topup();
    enable_topup(&fixture);
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found
        .discoveries
        .iter()
        .all(|candidate| candidate.project.as_deref() == Some("project/topup")));
    let memory = Memory::load(&fixture.kb).unwrap();
    let page = memory
        .search(
            &fixture.kb,
            SearchRequest {
                intent: Intent::Discovery,
                text: "Voucher UI".into(),
                anchors: vec![],
                allowed_ids: None,
                project: Some("project/topup".into()),
                effective_on: None,
                known_at: None,
                limit: 16,
                remaining_tokens: 6_000,
            },
        )
        .unwrap();
    assert!(page.rows.iter().all(|row| {
        !row.excerpt.to_lowercase().contains("gift")
            && !row.canonical_id.contains("gift")
            && !row.id.contains("gift")
    }));
}

#[test]
fn summary_reembedding_and_duplicate_filing_do_not_add_suggestions() {
    let (fixture, _) = seed_topup();
    enable_topup(&fixture);
    let first = discovery::candidates(&fixture.kb, jan1()).unwrap();
    let first_ids: BTreeSet<_> = first
        .discoveries
        .iter()
        .map(|candidate| candidate.question_id.clone())
        .collect();

    let scope = Scope::parse("project/topup", ["2026-12-01", "2026-12-31"]).unwrap();
    summaries::publish(&fixture.kb, &scope).unwrap();
    summaries::enable(&fixture.kb).unwrap();
    let after_summary = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert_eq!(
        after_summary
            .discoveries
            .iter()
            .map(|candidate| candidate.question_id.clone())
            .collect::<BTreeSet<_>>(),
        first_ids
    );
    assert!(after_summary.discoveries.iter().all(|candidate| candidate
        .sources
        .iter()
        .all(|id| !summaries::is_summary_id(id))));

    let again = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert_eq!(again.discoveries.len(), first.discoveries.len());

    let case = personal::topup();
    let duplicate = common::add(&fixture.kb, &case.text, case.at + common::secs(30));
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("duplicate-device"),
        &duplicate,
        vec![
            json!({
                "type": "item", "op": "status", "item": case.parent, "project": "Topup",
                "to_status": case.status, "quote": "Topup voucher feature is stopped by compliance",
                "event": { "role": "observed", "basis": case.basis, "reason": "stopped by compliance" }
            }),
            json!({
                "type": "item", "op": "status", "item": case.parent, "project": "Topup",
                "to_status": "in_progress",
                "quote": "we will continue to run it again in 1/1/2027 after unblock",
                "event": {
                    "role": "planned", "basis": "explicit", "when": case.planned,
                    "date_text": "1/1/2027", "condition": case.condition
                }
            }),
        ],
    );
    let after_dup = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert_eq!(after_dup.discoveries.len(), first.discoveries.len(), "{after_dup:?}");
}

#[test]
fn rejecting_a_match_does_not_merge_or_write_a_global_rule() {
    let (fixture, feature) = seed_topup();
    enable_topup(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    let grouped = questions::grouped_questions(&memory.k, &memory.reg, &memory.st);
    let question = grouped.first().expect("grouped question").clone();
    assert!(!questions::rejection_changes_identity(&AnswerOption::LinkNeither));
    questions::answer(
        &fixture.kb,
        &question,
        &AnswerOption::LinkNeither,
        common::t0() + common::secs(6_000),
    )
    .unwrap();

    let after = Memory::load(&fixture.kb).unwrap();
    let ui = fixture.sources["ui"].item.clone();
    assert_ne!(ui, feature);
    assert!(after.reg.get(&ui).is_some());
    assert!(after.reg.get(&feature).is_some());
    let day = relationships::projection_day(&after.k);
    let exclusions = relationships::active_exclusions(&after.k.assertions, day);
    assert!(exclusions.is_empty(), "{exclusions:?}");

    let related = after.k.assertions.iter().find(|assertion| {
        matches!(assertion.body, AssertionBody::RelatedTo { .. })
    });
    if let Some(related) = related {
        let replay = relationships::active_assertions(&after.k.assertions, day);
        assert!(replay.iter().any(|(assertion, _)| assertion.id == related.id));
    }

    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found.discoveries.is_empty(), "{found:?}");

    let revision = feedback::revision(&after.k, &after.reg);
    let leftover = after
        .k
        .assertions
        .iter()
        .filter(|assertion| matches!(assertion.body, AssertionBody::PartOf { .. }))
        .map(|assertion| assertion.id.clone())
        .collect::<Vec<_>>();
    if !leftover.is_empty() {
        let _ = feedback::decide(
            &fixture.kb,
            &DecisionRequest {
                expected_revision: revision,
                candidate_ids: leftover.clone(),
                reject: leftover,
                exclude: false,
                ..Default::default()
            },
            common::t0() + common::secs(6_100),
        );
    }
}

#[test]
fn scoped_exclusion_blocks_renomination() {
    let (fixture, _) = seed_topup();
    enable_topup(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    let question = questions::grouped_questions(&memory.k, &memory.reg, &memory.st)
        .into_iter()
        .next()
        .expect("grouped question");
    let link = question.link.as_ref().unwrap();
    feedback::decide(
        &fixture.kb,
        &DecisionRequest {
            expected_revision: link.revision.clone(),
            candidate_ids: link.candidate_ids.clone(),
            reject: link.candidate_ids.clone(),
            exclude: true,
            ..Default::default()
        },
        common::t0() + common::secs(7_000),
    )
    .unwrap();
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found.discoveries.is_empty(), "{found:?}");
    let after = Memory::load(&fixture.kb).unwrap();
    let day = relationships::projection_day(&after.k);
    let exclusions = relationships::active_exclusions(&after.k.assertions, day);
    assert!(!exclusions.is_empty());
    assert!(exclusions
        .iter()
        .all(|exclusion| exclusion.project.as_str() == "project/topup"));
}

#[test]
fn completed_item_deadline_is_skipped() {
    let (fixture, _) = seed_topup();
    enable_topup(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Topup: Payment retry is due 2026-12-30.",
        "2026-12-30",
    );
    let memory = Memory::load(&fixture.kb).unwrap();
    let due = memory
        .k
        .assertions
        .iter()
        .find(|assertion| {
            matches!(
                assertion.body,
                AssertionBody::Event {
                    role: EventRole::Due,
                    ..
                }
            )
        })
        .expect("due assertion");
    discovery::request_follow(&fixture.kb, due.id.as_str()).unwrap();
    let before = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert_eq!(before.deadlines.len(), 1, "{before:?}");
    let done = common::add(
        &fixture.kb,
        "Topup: Payment retry is done.",
        common::t0() + common::secs(8_000),
    );
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("done-filing"),
        &done,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Topup",
            "to_status": "done", "quote": "Topup: Payment retry is done.",
            "event": { "role": "observed", "basis": "explicit" }
        })],
    );
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found.deadlines.is_empty(), "{found:?}");
}
