//! Synthetic discovery candidates. These tests never open an owner knowledge base.

mod common;

use common::personal::{self, Fixture};
use pith_core::ask;
use pith_core::assertions::{AssertionBody, EventRole};
use pith_core::config::Config;
use pith_core::discovery::{self, CandidateKind, FakeClock, SchedulePolicy, ScheduleState};
use pith_core::entities::{entity_id, EntityKind, EntityOp, EntityRecord};
use pith_core::feedback::{self, DecisionRequest};
use pith_core::ids::{new_batch_id, new_fact_id, EntityId};
use pith_core::inbox;
use pith_core::llm::{JsonRequest, Model, ModelError};
use pith_core::memory::retrieval::{Intent, SearchRequest};
use pith_core::memory::Memory;
use pith_core::questions::{self, AnswerOption};
use pith_core::records::{
    Fact, FactBody, FiledLine, ItemOp, ItemStatus, Outcome, Record, Status, When,
};
use pith_core::relationships;
use pith_core::store;
use pith_core::summaries::{self, Scope};
use serde_json::json;
use std::collections::BTreeSet;

fn jan1() -> chrono::NaiveDate {
    "2027-01-01".parse().unwrap()
}

fn seed_harbor() -> (Fixture, EntityId) {
    let case = personal::harbor();
    let fixture = Fixture::seed_with_format(&case, 2);
    let update = common::add(&fixture.kb, &case.text, case.at);
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("harbor-discovery"),
        &update,
        vec![
            json!({
                "type": "item", "op": "status", "item": case.parent, "project": "Harbor",
                "to_status": case.status, "quote": "Harbor voucher feature is stopped by compliance",
                "event": { "role": "observed", "basis": case.basis, "reason": "stopped by compliance" }
            }),
            json!({
                "type": "item", "op": "status", "item": case.parent, "project": "Harbor",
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

fn enable_harbor(fixture: &Fixture) {
    discovery::enable(&fixture.kb).unwrap();
    discovery::select_projects(&fixture.kb, &["project/harbor".into()]).unwrap();
}

fn seed_open_item(fixture: &Fixture, title: &str) -> EntityId {
    let at = common::t0() + common::secs(3_000);
    let batch = new_batch_id();
    let item = entity_id(EntityKind::Item, &format!("Harbor {title}"));
    let project = entity_id(EntityKind::Project, "Harbor");
    let note = common::add(&fixture.kb, &format!("Harbor: {title} (open)"), at);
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
            "type": "item", "op": "due", "item": item, "project": "Harbor",
            "due": due, "quote": quote,
            "event": { "role": "due", "basis": "explicit", "when": due, "date_text": due }
        })],
    );
}

#[test]
fn discoveries_stay_disabled_per_kb_and_device() {
    let (fixture, _) = seed_harbor();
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
fn planned_harbor_restart_is_never_a_deadline() {
    let (fixture, feature) = seed_harbor();
    enable_harbor(&fixture);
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
fn requested_checkin_asks_whether_compliance_cleared_harbor() {
    let (fixture, feature) = seed_harbor();
    enable_harbor(&fixture);
    let before = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(before.reviews.is_empty(), "{before:?}");

    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert_eq!(found.reviews.len(), 1, "{found:?}");
    assert_eq!(found.reviews[0].kind, CandidateKind::Review);
    assert_eq!(
        found.reviews[0].prompt,
        "Has compliance cleared the Harbor voucher restart?"
    );
    assert!(found.deadlines.is_empty());
    assert_eq!(
        discovery::item_status_on(&fixture.kb, &feature, jan1()).unwrap(),
        Some(ItemStatus::Blocked)
    );
}

#[test]
fn confirmed_deadline_requires_owner_follow() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Harbor: Payment retry is due 2026-12-30.",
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
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Harbor: Payment retry is due 2026-12-30.",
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
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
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
        assert_eq!(discovery.project.as_deref(), Some("project/harbor"));
        let question_id = discovery.question_id.as_ref().expect("grouped question");
        assert!(grouped.iter().any(|question| question.id == *question_id));
        assert!(!discovery.prompt.to_lowercase().contains("meadow"));
        assert!(discovery
            .sources
            .iter()
            .all(|id| !summaries::is_summary_id(id)));
    }
}

#[test]
fn meadow_project_is_not_nominated_for_harbor() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found
        .discoveries
        .iter()
        .all(|candidate| candidate.project.as_deref() == Some("project/harbor")));
    let memory = Memory::load(&fixture.kb).unwrap();
    let page = memory
        .search(
            &fixture.kb,
            SearchRequest {
                intent: Intent::Discovery,
                text: "Voucher UI".into(),
                anchors: vec![],
                allowed_ids: None,
                project: Some("project/harbor".into()),
                effective_on: None,
                known_at: None,
                limit: 16,
                remaining_tokens: 6_000,
            },
        )
        .unwrap();
    assert!(page.rows.iter().all(|row| {
        !row.excerpt.to_lowercase().contains("meadow")
            && !row.canonical_id.contains("meadow")
            && !row.id.contains("meadow")
    }));
}

#[test]
fn summary_reembedding_and_duplicate_filing_do_not_add_suggestions() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let first = discovery::candidates(&fixture.kb, jan1()).unwrap();
    let first_ids: BTreeSet<_> = first
        .discoveries
        .iter()
        .map(|candidate| candidate.question_id.clone())
        .collect();

    let scope = Scope::parse("project/harbor", ["2026-12-01", "2026-12-31"]).unwrap();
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

    let case = personal::harbor();
    let duplicate = common::add(&fixture.kb, &case.text, case.at + common::secs(30));
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("duplicate-device"),
        &duplicate,
        vec![
            json!({
                "type": "item", "op": "status", "item": case.parent, "project": "Harbor",
                "to_status": case.status, "quote": "Harbor voucher feature is stopped by compliance",
                "event": { "role": "observed", "basis": case.basis, "reason": "stopped by compliance" }
            }),
            json!({
                "type": "item", "op": "status", "item": case.parent, "project": "Harbor",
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
    assert_eq!(
        after_dup.discoveries.len(),
        first.discoveries.len(),
        "{after_dup:?}"
    );
}

#[test]
fn rejecting_a_match_does_not_merge_or_write_a_global_rule() {
    let (fixture, feature) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    let grouped = questions::grouped_questions(&memory.k, &memory.reg, &memory.st);
    let question = grouped.first().expect("grouped question").clone();
    assert!(!questions::rejection_changes_identity(
        &AnswerOption::LinkNeither
    ));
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

    let related = after
        .k
        .assertions
        .iter()
        .find(|assertion| matches!(assertion.body, AssertionBody::RelatedTo { .. }));
    if let Some(related) = related {
        let replay = relationships::active_assertions(&after.k.assertions, day);
        assert!(replay
            .iter()
            .any(|(assertion, _)| assertion.id == related.id));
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
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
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
        .all(|exclusion| exclusion.project.as_str() == "project/harbor"));
}

#[test]
fn completed_item_deadline_is_skipped() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Harbor: Payment retry is due 2026-12-30.",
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
        "Harbor: Payment retry is done.",
        common::t0() + common::secs(8_000),
    );
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("done-filing"),
        &done,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Harbor",
            "to_status": "done", "quote": "Harbor: Payment retry is done.",
            "event": { "role": "observed", "basis": "explicit" }
        })],
    );
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found.deadlines.is_empty(), "{found:?}");
}

fn utc(stamp: &str) -> chrono::DateTime<chrono::Utc> {
    stamp.parse().unwrap()
}

fn policy(zone: &str) -> SchedulePolicy {
    SchedulePolicy {
        zone: zone.into(),
        quiet_start: 22 * 60,
        quiet_end: 8 * 60,
        deliver_minute: 9 * 60,
        day_first: true,
    }
}

fn pending_rows(kb: &pith_core::kb::Kb) -> Vec<discovery::ScheduledRow> {
    discovery::scheduled_rows(kb)
        .unwrap()
        .into_iter()
        .filter(|row| row.state == ScheduleState::Pending)
        .collect()
}

struct AskOnce(std::sync::Mutex<u8>);

impl Model for AskOnce {
    fn complete_json(&self, _: &JsonRequest) -> Result<serde_json::Value, ModelError> {
        let mut n = self.0.lock().unwrap();
        *n += 1;
        if *n == 1 {
            Ok(json!({"entities": [], "types": ["item"], "mode": "current", "terms": []}))
        } else {
            Ok(json!({
                "summary": "Harbor stays blocked.",
                "claims": [],
                "suggested_view": "",
                "data": {}
            }))
        }
    }
    fn label(&self) -> String {
        "canned".into()
    }
}

#[test]
fn disabled_discoveries_leave_capture_and_ask_usable() {
    let (fixture, _) = seed_harbor();
    assert!(!discovery::enabled(&fixture.kb));
    let note = inbox::append(
        &fixture.kb,
        "Harbor: capture still works while discoveries stay off.",
        common::t0() + common::secs(9_000),
    )
    .unwrap();
    assert!(!note.text.is_empty());
    let (answer, _) = ask::ask(
        &fixture.kb,
        &AskOnce(std::sync::Mutex::new(0)),
        &Config::default(),
        "What is the Harbor voucher status?",
        common::t0() + common::secs(9_100),
    )
    .unwrap();
    assert!(!answer.summary.is_empty());
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    let report = discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    assert!(report.pending.is_empty());
    assert!(!discovery::sidecar_path(&fixture.kb).exists());
}

#[test]
fn schedule_rejects_invalid_minutes_and_unknown_zones() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    let mut bad_minute = policy("UTC");
    bad_minute.deliver_minute = 1440;
    assert!(discovery::schedule(&fixture.kb, &clock, &bad_minute).is_err());
    assert!(discovery::schedule(&fixture.kb, &clock, &policy("Not/AZone")).is_err());
    let mut cfg = Config::default();
    cfg.timezone = "Not/AZone".into();
    assert!(cfg.validate().is_err());
    cfg.timezone = "UTC".into();
    cfg.quiet_start = 2000;
    assert!(cfg.validate().is_err());
}

#[test]
fn planned_harbor_is_not_scheduled_as_a_deadline() {
    let (fixture, feature) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_follow(&fixture.kb, &planned_id(&memory)).unwrap();
    discovery::request_follow(&fixture.kb, feature.as_str()).unwrap();
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let rows = discovery::scheduled_rows(&fixture.kb).unwrap();
    assert!(rows.iter().all(|row| row.key.trigger != "due"), "{rows:?}");
    assert_eq!(
        discovery::item_status_on(&fixture.kb, &feature, jan1()).unwrap(),
        Some(ItemStatus::Blocked)
    );
}

#[test]
fn requested_checkin_can_schedule_a_review_row() {
    let (fixture, feature) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let rows = pending_rows(&fixture.kb);
    let review = rows
        .iter()
        .find(|row| row.key.trigger == "review")
        .expect("review row");
    assert_eq!(
        review.prompt,
        "Has compliance cleared the Harbor voucher restart?"
    );
    assert_eq!(review.date_precision, "day");
    assert_eq!(review.zone, "UTC");
    assert_eq!(review.local_date, "2027-01-01");
    assert!(review.deliver_at_utc > 0);
    assert!(rows.iter().all(|row| row.key.trigger != "due"));
    assert_eq!(
        discovery::item_status_on(&fixture.kb, &feature, jan1()).unwrap(),
        Some(ItemStatus::Blocked)
    );
}

#[test]
fn meadow_evidence_does_not_enter_harbor_schedule_rows() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2026-12-22T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    for row in discovery::scheduled_rows(&fixture.kb).unwrap() {
        assert_eq!(row.project.as_deref(), Some("project/harbor"));
        assert!(!row.prompt.to_lowercase().contains("meadow"), "{row:?}");
        assert!(
            row.sources
                .iter()
                .all(|id| !id.to_lowercase().contains("meadow") && !summaries::is_summary_id(id)),
            "{row:?}"
        );
        assert_ne!(row.state, ScheduleState::Shown);
    }
}

#[test]
fn midnight_quiet_hours_delay_delivery() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2027-01-01T00:30:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let review = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "review")
        .unwrap();
    let deliver =
        chrono::DateTime::<chrono::Utc>::from_timestamp(review.deliver_at_utc, 0).unwrap();
    assert_eq!(deliver, utc("2027-01-01T08:00:00Z"));
}

#[test]
fn quiet_hours_delay_an_already_pending_same_day_row() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let noon = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "review")
        .unwrap();
    assert_eq!(noon.deliver_at_utc, utc("2027-01-01T12:00:00Z").timestamp());
    assert_eq!(noon.local_date, "2027-01-01");
    assert_eq!(noon.date_precision, "day");
    assert_eq!(noon.zone, "UTC");

    clock.set(utc("2027-01-01T23:15:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let delayed = pending_rows(&fixture.kb)
        .into_iter()
        .filter(|row| row.key.trigger == "review")
        .collect::<Vec<_>>();
    assert_eq!(delayed.len(), 1, "{delayed:?}");
    assert_eq!(delayed[0].key, noon.key);
    assert_eq!(delayed[0].local_date, "2027-01-01");
    assert_eq!(delayed[0].date_precision, "day");
    assert_eq!(delayed[0].zone, "UTC");
    assert_eq!(
        delayed[0].deliver_at_utc,
        utc("2027-01-02T08:00:00Z").timestamp()
    );
}

#[test]
fn leap_day_keeps_day_precision_and_zone() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Harbor: Payment retry is due 2028-02-29.",
        "2028-02-29",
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
    let clock = FakeClock::new(utc("2028-02-20T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let due_row = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "due")
        .expect("future due row");
    assert_eq!(due_row.local_date, "2028-02-29");
    assert_eq!(due_row.date_precision, "day");
    assert_eq!(due_row.zone, "UTC");
    assert_eq!(
        due_row.deliver_at_utc,
        utc("2028-02-29T09:00:00Z").timestamp()
    );
}

#[test]
fn daylight_gap_skips_forward_and_fold_uses_first_occurrence() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    discovery::set_timezone(&fixture.kb, "America/New_York").unwrap();

    let mut gap_policy = policy("America/New_York");
    gap_policy.quiet_start = 0;
    gap_policy.quiet_end = 0;
    gap_policy.deliver_minute = 2 * 60 + 30;
    let gap_clock = FakeClock::new(utc("2026-03-08T06:00:00Z"));
    discovery::schedule(&fixture.kb, &gap_clock, &gap_policy).unwrap();
    let gap_row = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "review")
        .unwrap();
    let gap_deliver =
        chrono::DateTime::<chrono::Utc>::from_timestamp(gap_row.deliver_at_utc, 0).unwrap();
    assert_eq!(gap_deliver, utc("2026-03-08T07:00:00Z"));

    let mut fold_policy = policy("America/New_York");
    fold_policy.quiet_start = 0;
    fold_policy.quiet_end = 0;
    fold_policy.deliver_minute = 90;
    let fold_clock = FakeClock::new(utc("2026-11-01T04:00:00Z"));
    discovery::schedule(&fixture.kb, &fold_clock, &fold_policy).unwrap();
    let fold_row = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "review")
        .unwrap();
    assert_eq!(
        fold_row.deliver_at_utc,
        utc("2026-11-01T05:30:00Z").timestamp()
    );
}

#[test]
fn timezone_edit_recomputes_utc_and_locale_change_keeps_local_date() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let before = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "review")
        .unwrap();
    assert_eq!(before.zone, "UTC");
    let utc_deliver = before.deliver_at_utc;

    discovery::set_timezone(&fixture.kb, "Asia/Ho_Chi_Minh").unwrap();
    discovery::recompute_timezone(&fixture.kb, &clock, &policy("Asia/Ho_Chi_Minh")).unwrap();
    let after = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "review")
        .unwrap();
    assert_eq!(after.zone, "Asia/Ho_Chi_Minh");
    assert_eq!(after.local_date, before.local_date);
    assert_eq!(after.date_precision, "day");
    assert_ne!(after.deliver_at_utc, utc_deliver);

    discovery::set_day_first(&fixture.kb, false).unwrap();
    let mut locale = policy("Asia/Ho_Chi_Minh");
    locale.day_first = false;
    discovery::schedule(&fixture.kb, &clock, &locale).unwrap();
    let locale_row = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "review")
        .unwrap();
    assert_eq!(locale_row.local_date, after.local_date);
    assert_eq!(locale_row.date_precision, "day");
}

#[test]
fn sleep_restart_and_missed_windows_coalesce_without_a_burst() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2026-12-29T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let first = pending_rows(&fixture.kb);
    assert_eq!(
        first
            .iter()
            .filter(|row| row.key.trigger == "review")
            .count(),
        1
    );

    clock.advance(chrono::Duration::days(3));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let after_sleep = pending_rows(&fixture.kb);
    let reviews: Vec<_> = after_sleep
        .iter()
        .filter(|row| row.key.trigger == "review")
        .collect();
    assert_eq!(reviews.len(), 1, "{after_sleep:?}");
    assert_eq!(reviews[0].local_date, "2027-01-01");
    let days: BTreeSet<_> = after_sleep
        .iter()
        .map(|row| row.local_date.clone())
        .collect();
    assert_eq!(days.len(), 1, "{after_sleep:?}");

    let restarted = discovery::scheduled_rows(&fixture.kb).unwrap();
    assert!(restarted
        .iter()
        .any(|row| row.state == ScheduleState::Pending));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let again = pending_rows(&fixture.kb);
    assert_eq!(
        again
            .iter()
            .filter(|row| row.key.trigger == "review")
            .count(),
        1
    );
}

#[test]
fn dismissal_survives_identical_evidence_until_explicit_reschedule() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let review = pending_rows(&fixture.kb)
        .into_iter()
        .find(|row| row.key.trigger == "review")
        .unwrap();
    discovery::dismiss(&fixture.kb, &review.key).unwrap();
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    assert!(pending_rows(&fixture.kb)
        .iter()
        .all(|row| row.key.trigger != "review"));
    let dismissed = discovery::scheduled_rows(&fixture.kb)
        .unwrap()
        .into_iter()
        .find(|row| row.key == review.key)
        .unwrap();
    assert_eq!(dismissed.state, ScheduleState::Dismissed);

    let again = discovery::reschedule(&fixture.kb, &review.key, &clock, &policy("UTC")).unwrap();
    assert_eq!(again.state, ScheduleState::Pending);
    assert_ne!(again.key.occurrence, review.key.occurrence);
}

#[test]
fn snooze_shown_and_local_day_cap_are_transactional() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let rows = pending_rows(&fixture.kb);
    let review = rows
        .iter()
        .find(|row| row.key.trigger == "review")
        .unwrap()
        .clone();
    discovery::snooze(
        &fixture.kb,
        &review.key,
        utc("2027-01-01T15:00:00Z").timestamp(),
    )
    .unwrap();
    clock.set(utc("2027-01-01T15:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let woken = discovery::scheduled_rows(&fixture.kb)
        .unwrap()
        .into_iter()
        .find(|row| row.key == review.key)
        .unwrap();
    assert_eq!(woken.state, ScheduleState::Pending);

    discovery::mark_shown(&fixture.kb, &review.key).unwrap();
    assert_eq!(discovery::shown_on(&fixture.kb, "2027-01-01").unwrap(), 1);
    if let Some(other) = pending_rows(&fixture.kb).into_iter().next() {
        assert!(discovery::mark_shown(&fixture.kb, &other.key).is_err());
    }
    assert!(discovery::transition(&fixture.kb, &review.key, ScheduleState::Pending, None).is_err());
}

#[test]
fn retracted_evidence_cancels_pending_rows() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Harbor: Payment retry is due 2026-12-30.",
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
        .unwrap()
        .clone();
    discovery::request_follow(&fixture.kb, due.id.as_str()).unwrap();
    let clock = FakeClock::new(utc("2026-12-30T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    assert!(pending_rows(&fixture.kb)
        .iter()
        .any(|row| row.key.trigger == "due"));
    let fact = match &due.body {
        AssertionBody::Event { fact, .. } => fact.clone(),
        _ => unreachable!(),
    };
    questions::retract(&fixture.kb, &fact, common::t0() + common::secs(5_000)).unwrap();
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    assert!(pending_rows(&fixture.kb)
        .iter()
        .all(|row| row.key.trigger != "due"));
}

#[test]
fn other_device_rows_are_not_a_delivery_promise() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    let clock = FakeClock::new(utc("2027-01-01T12:00:00Z"));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    let path = fixture.kb.pith_dir().join("discovery-control.json");
    let mut control: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    control["device"] = serde_json::Value::String("other-device".into());
    std::fs::write(&path, serde_json::to_vec_pretty(&control).unwrap()).unwrap();
    assert!(!discovery::enabled(&fixture.kb));
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    assert!(pending_rows(&fixture.kb).is_empty());
}

fn ready_checkin(fixture: &Fixture) -> FakeClock {
    enable_harbor(fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    discovery::request_checkin(&fixture.kb, &planned_id(&memory)).unwrap();
    FakeClock::new(utc("2027-01-01T12:00:00Z"))
}

#[test]
fn claim_revalidates_and_shows_one_in_app_card() {
    let (fixture, feature) = seed_harbor();
    let clock = ready_checkin(&fixture);
    let before = Memory::load(&fixture.kb).unwrap();
    let revision = feedback::revision(&before.k, &before.reg);
    let card = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("review card");
    assert_eq!(
        card.prompt,
        "Has compliance cleared the Harbor voucher restart?"
    );
    assert!(card.uncertain);
    assert!(card.sources.iter().all(|source| {
        !source.id.to_lowercase().contains("meadow") && !summaries::is_summary_id(&source.id)
    }));
    assert!(!card.key.is_empty());
    let again = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("interrupted render");
    assert_eq!(again.key, card.key);
    assert_eq!(discovery::shown_on(&fixture.kb, "2027-01-01").unwrap(), 1);
    let after = Memory::load(&fixture.kb).unwrap();
    assert_eq!(feedback::revision(&after.k, &after.reg), revision);
    assert_eq!(
        discovery::item_status_on(&fixture.kb, &feature, jan1()).unwrap(),
        Some(ItemStatus::Blocked)
    );
}

#[test]
fn disable_while_queued_cancels_pending_and_hides_the_card() {
    let (fixture, _) = seed_harbor();
    let clock = ready_checkin(&fixture);
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    assert!(!pending_rows(&fixture.kb).is_empty());
    discovery::disable(&fixture.kb).unwrap();
    assert!(pending_rows(&fixture.kb).is_empty());
    assert!(discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .is_none());
}

#[test]
fn quiet_window_and_daily_cap_block_a_second_card() {
    let (fixture, _) = seed_harbor();
    let clock = ready_checkin(&fixture);
    clock.set(utc("2027-01-01T23:15:00Z"));
    assert!(discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .is_none());
    clock.set(utc("2027-01-01T12:00:00Z"));
    let first = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("noon card");
    let second = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("same card");
    assert_eq!(first.key, second.key);
    assert_eq!(discovery::shown_on(&fixture.kb, "2027-01-01").unwrap(), 1);
}

#[test]
fn shown_card_hides_during_quiet_hours_without_consuming_the_day() {
    let (fixture, feature) = seed_harbor();
    let clock = ready_checkin(&fixture);
    let card = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("noon review card");
    assert_eq!(
        card.prompt,
        "Has compliance cleared the Harbor voucher restart?"
    );
    assert_eq!(discovery::shown_on(&fixture.kb, "2027-01-01").unwrap(), 1);

    clock.set(utc("2027-01-01T23:15:00Z"));
    assert!(discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .is_none());
    assert_eq!(discovery::shown_on(&fixture.kb, "2027-01-01").unwrap(), 1);
    let shown = discovery::scheduled_rows(&fixture.kb)
        .unwrap()
        .into_iter()
        .find(|row| row.key.trigger == "review" && row.state == ScheduleState::Shown)
        .expect("quiet hours hide delivery without cancelling the shown row");
    assert_eq!(shown.local_date, "2027-01-01");
    assert_eq!(
        discovery::item_status_on(&fixture.kb, &feature, jan1()).unwrap(),
        Some(ItemStatus::Blocked)
    );

    let (same_day, _) = seed_harbor();
    let same_clock = ready_checkin(&same_day);
    let mut afternoon = policy("UTC");
    afternoon.quiet_start = 13 * 60;
    afternoon.quiet_end = 14 * 60;
    let first = discovery::current_card(&same_day.kb, &same_clock, &afternoon)
        .unwrap()
        .expect("pre-quiet card");
    same_clock.set(utc("2027-01-01T13:15:00Z"));
    assert!(
        discovery::current_card(&same_day.kb, &same_clock, &afternoon)
            .unwrap()
            .is_none()
    );
    assert_eq!(discovery::shown_on(&same_day.kb, "2027-01-01").unwrap(), 1);
    same_clock.set(utc("2027-01-01T14:00:00Z"));
    let again = discovery::current_card(&same_day.kb, &same_clock, &afternoon)
        .unwrap()
        .expect("same card after quiet ends");
    assert_eq!(again.key, first.key);
    assert_eq!(discovery::shown_on(&same_day.kb, "2027-01-01").unwrap(), 1);
}

#[test]
fn exclusion_leaves_zero_cards() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    let clock = FakeClock::new(utc("2026-12-22T12:00:00Z"));
    let card = discovery::current_card(&fixture.kb, &clock, &policy("UTC")).unwrap();
    if let Some(card) = card {
        if let Some(question_id) = card.question_id {
            discovery::exclude_card(&fixture.kb, &question_id).unwrap();
        }
    } else {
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
    }
    let after = discovery::current_card(&fixture.kb, &clock, &policy("UTC")).unwrap();
    assert!(after.is_none() || after.unwrap().kind != "discovery");
    let found = discovery::candidates(&fixture.kb, jan1()).unwrap();
    assert!(found.discoveries.is_empty(), "{found:?}");
}

#[test]
fn two_simulated_devices_enable_only_the_selected_pilot() {
    let (fixture, _) = seed_harbor();
    let clock = ready_checkin(&fixture);
    let mut other = fixture.kb.clone();
    other.device = "d_otherdevice01".into();
    assert!(discovery::enabled(&fixture.kb));
    assert!(!discovery::enabled(&other));
    assert!(discovery::current_card(&other, &clock, &policy("UTC"))
        .unwrap()
        .is_none());
    let card = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("pilot card");
    assert_eq!(
        card.prompt,
        "Has compliance cleared the Harbor voucher restart?"
    );
}

#[test]
fn retract_edit_and_undo_cancel_stale_cards() {
    let (fixture, _) = seed_harbor();
    enable_harbor(&fixture);
    seed_open_item(&fixture, "Payment retry");
    file_due(
        &fixture,
        "Payment retry",
        "Harbor: Payment retry is due 2026-12-30.",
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
        .unwrap()
        .clone();
    discovery::request_follow(&fixture.kb, due.id.as_str()).unwrap();
    let clock = FakeClock::new(utc("2026-12-30T12:00:00Z"));
    let card = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("due card");
    assert_eq!(card.kind, "due");
    let fact = match &due.body {
        AssertionBody::Event { fact, .. } => fact.clone(),
        _ => unreachable!(),
    };
    questions::retract(&fixture.kb, &fact, common::t0() + common::secs(5_000)).unwrap();
    discovery::after_knowledge_change(&fixture.kb).unwrap();
    let after = discovery::current_card(&fixture.kb, &clock, &policy("UTC")).unwrap();
    assert!(
        after.as_ref().is_none_or(|next| next.kind != "due"),
        "{after:?}"
    );
    assert!(discovery::scheduled_rows(&fixture.kb)
        .unwrap()
        .iter()
        .all(|row| row.kind != "due" || row.state != ScheduleState::Shown));
}

#[test]
fn shutdown_and_consent_withdrawal_cancel_queued_jobs() {
    let (fixture, _) = seed_harbor();
    let clock = ready_checkin(&fixture);
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    discovery::shutdown(&fixture.kb).unwrap();
    assert!(pending_rows(&fixture.kb).is_empty());
    discovery::enable(&fixture.kb).unwrap();
    discovery::select_projects(&fixture.kb, &["project/harbor".into()]).unwrap();
    discovery::schedule(&fixture.kb, &clock, &policy("UTC")).unwrap();
    discovery::disable(&fixture.kb).unwrap();
    assert!(discovery::scheduled_rows(&fixture.kb)
        .unwrap()
        .iter()
        .all(|row| row.state != ScheduleState::Pending && row.state != ScheduleState::Shown));
}

#[test]
fn dismiss_is_not_an_exclusion_and_can_be_undone() {
    let (fixture, feature) = seed_harbor();
    let clock = ready_checkin(&fixture);
    let card = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("review card");
    discovery::dismiss_card(&fixture.kb, &card.key).unwrap();
    let memory = Memory::load(&fixture.kb).unwrap();
    let day = relationships::projection_day(&memory.k);
    assert!(relationships::active_exclusions(&memory.k.assertions, day).is_empty());
    assert_eq!(
        discovery::item_status_on(&fixture.kb, &feature, jan1()).unwrap(),
        Some(ItemStatus::Blocked)
    );
    discovery::undo_decision(&fixture.kb).unwrap();
    let restored = discovery::current_card(&fixture.kb, &clock, &policy("UTC"))
        .unwrap()
        .expect("undone card");
    assert_eq!(restored.target, card.target);
}

#[test]
fn disabled_delivery_leaves_capture_and_ask_usable() {
    let (fixture, _) = seed_harbor();
    assert!(!discovery::enabled(&fixture.kb));
    assert!(discovery::current_card_now(&fixture.kb).unwrap().is_none());
    let note = inbox::append(
        &fixture.kb,
        "Harbor: capture still works while cards stay off.",
        common::t0() + common::secs(9_200),
    )
    .unwrap();
    assert!(!note.text.is_empty());
}
