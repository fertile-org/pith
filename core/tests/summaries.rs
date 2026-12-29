mod common;

use common::personal::{self, Fixture};
use pith_core::entities::{entity_id, EntityKind, EntityOp, EntityRecord};
use pith_core::ids::{new_batch_id, new_fact_id, EntityId, FactId};
use pith_core::jobs::{self, Job, Jobs, KIND_SUMMARY};
use pith_core::kb::Kb;
use pith_core::questions;
use pith_core::llm::{JsonRequest, Model, ModelError};
use pith_core::memory::Memory;
use pith_core::records::{
    Doubt, Fact, FactBody, FiledLine, ItemOp, ItemStatus, Outcome, Record, Status,
};
use pith_core::store;
use pith_core::summaries::{
    corroboration, current_scope_revision, eligible_sources, publish, publish_job, read, rebuild,
    render, republish, semantic_hits, semantic_visible, summarize, summary_id, validate, Draft,
    Generation, Reject, Role, Scope, Sentence,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn topup_scope() -> Scope {
    Scope::parse("project/topup", ["2026-12-01", "2026-12-31"]).unwrap()
}

fn seed_topup() -> Fixture {
    let case = personal::topup();
    let fixture = Fixture::seed_with_format(&case, 2);
    let update = common::add(&fixture.kb, &case.text, case.at);
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("topup-summary"),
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
    fixture
}

fn fact_id(memory: &Memory, quote: &str) -> String {
    memory
        .st
        .facts
        .values()
        .find(|fact| fact.quote == quote)
        .unwrap_or_else(|| panic!("missing fact {quote}"))
        .id
        .to_string()
}

fn planned_assertion(memory: &Memory) -> String {
    memory
        .k
        .assertions
        .iter()
        .find(|assertion| {
            matches!(
                assertion.body,
                pith_core::assertions::AssertionBody::Event {
                    role: pith_core::assertions::EventRole::Planned,
                    ..
                }
            )
        })
        .expect("planned assertion")
        .id
        .to_string()
}

#[test]
fn extractive_topup_keeps_roles_separate_and_jan1_is_not_a_completed_restart() {
    let fixture = seed_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let draft = render(&memory, &topup_scope());
    validate(&memory, &draft).unwrap();

    let roles: Vec<_> = draft
        .sentences
        .iter()
        .map(|sentence| sentence.role)
        .collect();
    assert!(roles.contains(&Role::Observed), "{draft:?}");
    assert!(
        roles.contains(&Role::Planned) || roles.contains(&Role::Conditional),
        "{draft:?}"
    );
    assert!(
        draft
            .sentences
            .iter()
            .filter(|sentence| sentence.role == Role::Observed)
            .all(|sentence| {
                let text = sentence.text.to_lowercase();
                !text.contains("2027-01-01")
                    && !text.contains("restarted")
                    && !text.contains("completed restart")
                    && !(text.contains("in progress") && text.contains("voucher feature"))
            }),
        "{draft:?}"
    );
    assert!(
        draft.sentences.iter().any(|sentence| {
            sentence.role == Role::Observed && sentence.text.to_lowercase().contains("blocked")
        }),
        "{draft:?}"
    );
    assert!(
        draft
            .sentences
            .iter()
            .all(|sentence| sentence.role != Role::Observed
                || !sentence.text.to_lowercase().contains("gift")),
        "{draft:?}"
    );
    for sentence in &draft.sentences {
        assert!(!sentence.cites.is_empty(), "{sentence:?}");
        assert!(
            sentence
                .cites
                .iter()
                .all(|id| !pith_core::summaries::is_summary_id(id)),
            "{sentence:?}"
        );
        assert!(corroboration(&memory, &sentence.cites) >= 1, "{sentence:?}");
    }
}

#[test]
fn fabricated_and_summary_cites_are_rejected() {
    let fixture = seed_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Topup voucher feature is stopped by compliance");
    let fabricated = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Topup voucher feature is blocked.".into(),
            cites: vec!["f_missing".into()],
        }],
    };
    assert_eq!(validate(&memory, &fabricated), Err(Reject::Fabricated));

    let summary_cite = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Topup voucher feature is blocked.".into(),
            cites: vec!["summary:1".into()],
        }],
    };
    assert_eq!(validate(&memory, &summary_cite), Err(Reject::SummaryCite));

    let ok = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Topup voucher feature is blocked as of 2026-12-22.".into(),
            cites: vec![stop],
        }],
    };
    validate(&memory, &ok).unwrap();
}

#[test]
fn two_summaries_of_one_note_count_once() {
    let fixture = seed_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Topup voucher feature is stopped by compliance");
    let note = memory
        .st
        .facts
        .values()
        .find(|fact| fact.id.as_str() == stop)
        .unwrap()
        .note
        .to_string();
    assert_eq!(
        corroboration(
            &memory,
            &["summary:1".into(), "summary:2".into(), stop.clone(), note]
        ),
        1
    );
}

#[test]
fn jan1_planned_restart_cannot_be_validated_as_completed() {
    let fixture = seed_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let planned = planned_assertion(&memory);
    let draft = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Topup voucher feature completed restart on 2027-01-01.".into(),
            cites: vec![planned],
        }],
    };
    assert!(validate(&memory, &draft).is_err(), "{draft:?}");
}

#[test]
fn wrong_project_date_status_negation_excerpt_and_number_are_rejected() {
    let fixture = seed_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Topup voucher feature is stopped by compliance");
    let gift = memory
        .st
        .facts
        .values()
        .find(|fact| fact.quote.contains("Gift") || fact.quote.contains("Voucher UI"))
        .map(|fact| fact.id.to_string());

    if let Some(gift) = gift {
        let gift_project = memory
            .st
            .facts
            .values()
            .find(|fact| fact.id.as_str() == gift)
            .and_then(|fact| match &fact.body {
                FactBody::Item { project, .. } => project.as_ref().map(ToString::to_string),
                _ => None,
            });
        if gift_project.as_deref() == Some("project/gift") {
            let draft = Draft {
                scope: "project/topup".into(),
                window: ["2026-12-01".into(), "2026-12-31".into()],
                sentences: vec![Sentence {
                    role: Role::Observed,
                    text: "Gift voucher UI is done.".into(),
                    cites: vec![gift],
                }],
            };
            assert_eq!(validate(&memory, &draft), Err(Reject::WrongProject));
        }
    }

    let wrong_date = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Topup voucher feature is blocked as of 2026-11-01.".into(),
            cites: vec![stop.clone()],
        }],
    };
    assert_eq!(validate(&memory, &wrong_date), Err(Reject::WrongDate));

    let wrong_status = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Topup voucher feature is done.".into(),
            cites: vec![stop.clone()],
        }],
    };
    assert_eq!(validate(&memory, &wrong_status), Err(Reject::WrongStatus));

    let negation = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Topup voucher feature is unblocked and running.".into(),
            cites: vec![stop.clone()],
        }],
    };
    assert_eq!(validate(&memory, &negation), Err(Reject::Negation));

    let excerpt = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Owner said \"cards shipped yesterday\".".into(),
            cites: vec![stop.clone()],
        }],
    };
    assert_eq!(validate(&memory, &excerpt), Err(Reject::Excerpt));

    let number = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Topup voucher feature is blocked after 42 retries.".into(),
            cites: vec![stop],
        }],
    };
    assert_eq!(validate(&memory, &number), Err(Reject::Number));
}

#[test]
fn missing_counterevidence_and_unsupported_generalizations_are_rejected() {
    let (_dir, kb) = common::setup();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let first = common::add(&kb, "Topup payment retry is blocked", common::t0());
    let second = common::add(
        &kb,
        "Topup payment retry is in progress",
        common::t0() + common::secs(1),
    );
    let project = EntityId::new("project/topup");
    let item = entity_id(EntityKind::Item, "Payment retry");
    let batch = new_batch_id();
    let blocked = new_fact_id();
    let running = new_fact_id();
    store::append_batch(
        &kb,
        &batch,
        &[
            Record::Fact(Fact {
                id: blocked.clone(),
                note: first.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Create,
                    item: item.clone(),
                    project: Some(project.clone()),
                    to_status: Some(ItemStatus::Blocked),
                    to: None,
                    due: None,
                    text: Some("blocked".into()),
                },
                when: None,
                when_text: None,
                quote: "Topup payment retry is blocked".into(),
                speaker: None,
                status: Status::Unconfirmed,
                doubts: vec![Doubt::Conflict],
                by: "model".into(),
                at: common::t0(),
            }),
            Record::Fact(Fact {
                id: running.clone(),
                note: second.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Status,
                    item: item.clone(),
                    project: Some(project.clone()),
                    to_status: Some(ItemStatus::InProgress),
                    to: None,
                    due: None,
                    text: Some("in progress".into()),
                },
                when: None,
                when_text: None,
                quote: "Topup payment retry is in progress".into(),
                speaker: None,
                status: Status::Unconfirmed,
                doubts: vec![Doubt::Conflict],
                by: "model".into(),
                at: common::t0() + common::secs(1),
            }),
        ],
        &[
            EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Create {
                    id: project,
                    kind: EntityKind::Project,
                    name: "Topup".into(),
                },
                status: Status::Confirmed,
                at: common::t0(),
            },
            EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Create {
                    id: item,
                    kind: EntityKind::Item,
                    name: "Payment retry".into(),
                },
                status: Status::Confirmed,
                at: common::t0(),
            },
        ],
        &[
            FiledLine {
                note: first.id,
                batch: batch.clone(),
                outcome: Outcome::Filed,
                at: common::t0(),
            },
            FiledLine {
                note: second.id,
                batch: batch.clone(),
                outcome: Outcome::Filed,
                at: common::t0() + common::secs(1),
            },
        ],
        common::t0() + common::secs(1),
    )
    .unwrap();

    let memory = Memory::load(&kb).unwrap();
    let one_side = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Payment retry is blocked.".into(),
            cites: vec![blocked.to_string()],
        }],
    };
    assert!(
        matches!(
            validate(&memory, &one_side),
            Err(Reject::MissingCounterevidence | Reject::WrongStatus)
        ),
        "{:?}",
        validate(&memory, &one_side)
    );

    let generalization = Draft {
        scope: "project/topup".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "All Topup work is done.".into(),
            cites: vec![blocked.to_string()],
        }],
    };
    assert_eq!(
        validate(&memory, &generalization),
        Err(Reject::UnsupportedGeneralization)
    );

    let draft = render(&memory, &topup_scope());
    assert!(
        draft
            .sentences
            .iter()
            .any(|sentence| sentence.role == Role::Disputed),
        "{draft:?}"
    );
}

struct Counting {
    calls: AtomicUsize,
    reply: Value,
}

impl Model for Counting {
    fn complete_json(&self, _: &JsonRequest) -> Result<Value, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.reply.clone())
    }
    fn label(&self) -> String {
        "counting".into()
    }
}

#[test]
fn default_generation_does_not_call_a_provider() {
    let fixture = seed_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let model = Counting {
        calls: AtomicUsize::new(0),
        reply: json!({"sentences": []}),
    };
    let draft = summarize(&memory, &topup_scope(), Some(&model), Generation::default()).unwrap();
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    validate(&memory, &draft).unwrap();
}

#[test]
fn generator_may_only_select_approved_ids_and_rust_renders_values() {
    let fixture = seed_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Topup voucher feature is stopped by compliance");
    let restart = planned_assertion(&memory);
    let model = Counting {
        calls: AtomicUsize::new(0),
        reply: json!({
            "scope": "project/topup",
            "window": ["2026-12-01", "2026-12-31"],
            "sentences": [
                {"role": "observed", "cites": [stop]},
                {"role": "conditional", "cites": [restart]}
            ]
        }),
    };
    let draft = summarize(
        &memory,
        &topup_scope(),
        Some(&model),
        Generation { enabled: true },
    )
    .unwrap();
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    assert!(draft
        .sentences
        .iter()
        .any(|sentence| sentence.role == Role::Observed
            && sentence.text.to_lowercase().contains("blocked")));
    assert!(draft.sentences.iter().any(|sentence| {
        sentence.role == Role::Conditional && sentence.text.contains("after unblock")
    }));
    assert!(draft
        .sentences
        .iter()
        .all(|sentence| { !sentence.text.to_lowercase().contains("completed restart") }));

    let forged = Counting {
        calls: AtomicUsize::new(0),
        reply: json!({
            "sentences": [{"role": "observed", "cites": ["summary:1"]}]
        }),
    };
    assert!(summarize(
        &memory,
        &topup_scope(),
        Some(&forged),
        Generation { enabled: true }
    )
    .is_err());
}

#[test]
fn eligible_sources_are_originals_in_scope() {
    let fixture = seed_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let sources = eligible_sources(&memory, &topup_scope());
    assert!(!sources.is_empty());
    assert!(sources.iter().all(|source| !source.notes.is_empty()));
    assert!(sources
        .iter()
        .all(|source| source.project.as_deref() != Some("project/gift")));
    assert!(sources
        .iter()
        .any(|source| source.excerpt.contains("stopped")));
}

fn source_checksums(kb: &Kb) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    collect_files(&kb.inbox_root(), &mut out);
    collect_files(&kb.facts_root(), &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn collect_files(root: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
    if !root.is_dir() {
        return;
    }
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_files(&path, out);
        } else {
            out.push((path.clone(), std::fs::read(&path).unwrap()));
        }
    }
}

fn published_topup() -> (Fixture, Draft) {
    let fixture = seed_topup();
    let draft = publish(&fixture.kb, &topup_scope()).unwrap();
    validate(&Memory::load(&fixture.kb).unwrap(), &draft).unwrap();
    assert!(read(&fixture.kb, &topup_scope()).unwrap().is_some());
    (fixture, draft)
}

#[test]
fn published_topup_summary_stays_isolated_from_gift() {
    let (fixture, draft) = published_topup();
    assert!(draft
        .sentences
        .iter()
        .all(|sentence| !sentence.text.to_lowercase().contains("gift")));
    let gift = Scope::parse("project/gift", ["2026-12-01", "2026-12-31"]).unwrap();
    let gift_draft = publish(&fixture.kb, &gift).unwrap();
    assert!(gift_draft
        .sentences
        .iter()
        .all(|sentence| !sentence.text.to_lowercase().contains("topup voucher feature")));
    let topup = read(&fixture.kb, &topup_scope()).unwrap().unwrap();
    assert!(topup
        .sentences
        .iter()
        .all(|sentence| !sentence.text.to_lowercase().contains("gift")));
}

#[test]
fn retraction_hides_the_summary_immediately_on_read() {
    let (fixture, _) = published_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Topup voucher feature is stopped by compliance");
    questions::retract(
        &fixture.kb,
        &FactId::new(stop),
        common::t0() + common::secs(30),
    )
    .unwrap();
    assert!(
        read(&fixture.kb, &topup_scope()).unwrap().is_none(),
        "retracted support must hide the summary before any job runs"
    );
}

#[test]
fn changed_alias_invalidates_the_summary() {
    let (fixture, _) = published_topup();
    let batch = new_batch_id();
    store::append_batch(
        &fixture.kb,
        &batch,
        &[],
        &[EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Alias {
                id: EntityId::new("project/topup"),
                alias: "Reload".into(),
            },
            status: Status::Confirmed,
            at: common::t0() + common::secs(40),
        }],
        &[],
        common::t0() + common::secs(40),
    )
    .unwrap();
    assert!(
        read(&fixture.kb, &topup_scope()).unwrap().is_none(),
        "a changed alias must hide the stored summary"
    );
}

#[test]
fn new_contradiction_invalidates_without_a_prior_dependency_edge() {
    let (fixture, draft) = published_topup();
    let cited: Vec<_> = draft
        .sentences
        .iter()
        .flat_map(|sentence| sentence.cites.iter().cloned())
        .collect();
    let note = common::add(
        &fixture.kb,
        "Topup voucher feature is in progress",
        common::t0() + common::secs(50),
    );
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("topup-contradiction"),
        &note,
        vec![json!({
            "type": "item", "op": "status", "item": "Topup voucher feature", "project": "Topup",
            "to_status": "in_progress", "quote": "Topup voucher feature is in progress"
        })],
    );
    let memory = Memory::load(&fixture.kb).unwrap();
    let contrary = fact_id(&memory, "Topup voucher feature is in progress");
    assert!(
        !cited.iter().any(|id| id == &contrary),
        "the new contrary fact was not a prior dependency"
    );
    assert!(
        read(&fixture.kb, &topup_scope()).unwrap().is_none(),
        "newly arrived contrary evidence must hide the summary"
    );
}

#[test]
fn undo_invalidates_or_restores_according_to_current_evidence() {
    let (fixture, original) = published_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Topup voucher feature is stopped by compliance");
    let batch = questions::retract(
        &fixture.kb,
        &FactId::new(stop.clone()),
        common::t0() + common::secs(60),
    )
    .unwrap();
    assert!(read(&fixture.kb, &topup_scope()).unwrap().is_none());
    questions::undo_batch(&fixture.kb, &batch, common::t0() + common::secs(61)).unwrap();
    let after = Memory::load(&fixture.kb).unwrap();
    assert!(after.st.facts.contains_key(&FactId::new(stop)));
    match read(&fixture.kb, &topup_scope()).unwrap() {
        Some(draft) => {
            validate(&after, &draft).unwrap();
            assert_eq!(draft.scope, original.scope);
        }
        None => {
            let restored = republish(&fixture.kb, &topup_scope()).unwrap();
            assert!(restored.is_some(), "undo restored evidence must republish");
            validate(&after, restored.as_ref().unwrap()).unwrap();
        }
    }
}

#[test]
fn late_sync_and_duplicate_winning_note_invalidate() {
    let (fixture, _) = published_topup();
    let remote = Kb {
        root: fixture.kb.root.clone(),
        device: "d_other".into(),
    };
    let late = common::add(
        &remote,
        "Topup voucher feature remains blocked after review",
        common::t0() + common::secs(70),
    );
    personal::file_note(
        &remote,
        &fixture.dir.path().join("topup-late-sync"),
        &late,
        vec![json!({
            "type": "item", "op": "status", "item": "Topup voucher feature", "project": "Topup",
            "to_status": "blocked", "quote": "Topup voucher feature remains blocked after review"
        })],
    );
    jobs::after_sync(&fixture.kb).unwrap();
    assert!(
        read(&fixture.kb, &topup_scope()).unwrap().is_none(),
        "late synced evidence must hide the summary"
    );

    let (fixture, _) = published_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = memory
        .st
        .facts
        .values()
        .find(|fact| fact.quote == "Topup voucher feature is stopped by compliance")
        .unwrap()
        .clone();
    let remote = Kb {
        root: fixture.kb.root.clone(),
        device: "d_winner".into(),
    };
    let winner = new_batch_id();
    let winning_fact = Fact {
        id: new_fact_id(),
        note: stop.note.clone(),
        batch: winner.clone(),
        body: stop.body.clone(),
        when: stop.when.clone(),
        when_text: stop.when_text.clone(),
        quote: "Topup voucher feature is stopped by compliance".into(),
        speaker: stop.speaker.clone(),
        status: Status::Confirmed,
        doubts: vec![],
        by: "owner".into(),
        at: common::t0(),
    };
    store::append_batch(
        &remote,
        &winner,
        &[Record::Fact(winning_fact)],
        &[],
        &[FiledLine {
            note: stop.note.clone(),
            batch: winner.clone(),
            outcome: Outcome::Filed,
            at: common::t0() - common::secs(1),
        }],
        common::t0() - common::secs(1),
    )
    .unwrap();
    jobs::after_sync(&fixture.kb).unwrap();
    assert!(
        read(&fixture.kb, &topup_scope()).unwrap().is_none(),
        "a duplicate winning note must hide the previous summary"
    );
}

#[test]
fn interrupted_publish_does_not_leave_a_readable_stale_payload() {
    let (fixture, _) = published_topup();
    let path = fixture.kb.pith_dir().join("summaries.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("DELETE FROM support", []).unwrap();
    drop(db);
    assert!(
        read(&fixture.kb, &topup_scope()).unwrap().is_none(),
        "a payload without dependencies must stay hidden"
    );

    let (fixture, _) = published_topup();
    let memory = Memory::load(&fixture.kb).unwrap();
    let saved = current_scope_revision(&memory, &topup_scope(), Generation::default());
    let stop = fact_id(&memory, "Topup voucher feature is stopped by compliance");
    questions::retract(
        &fixture.kb,
        &FactId::new(stop),
        common::t0() + common::secs(80),
    )
    .unwrap();
    let job = Job {
        kind: KIND_SUMMARY.into(),
        object_id: summary_id(&topup_scope()),
        revision: saved,
        generation: Jobs::open(&fixture.kb)
            .unwrap()
            .active_generation()
            .unwrap(),
        state: "leased".into(),
        lease_until: None,
        attempts: 1,
        next_run: 0,
    };
    assert!(!publish_job(&fixture.kb, &job).unwrap());
    assert!(read(&fixture.kb, &topup_scope()).unwrap().is_none());
}

#[test]
fn stale_vector_and_semantic_return_are_hidden() {
    let (fixture, _) = published_topup();
    let id = summary_id(&topup_scope());
    let memory = Memory::load(&fixture.kb).unwrap();
    let revision = current_scope_revision(&memory, &topup_scope(), Generation::default());
    assert!(semantic_visible(&fixture.kb, &id, &revision).unwrap());
    assert!(semantic_hits(&fixture.kb).unwrap().contains(&id));
    assert!(pith_core::semantic::vectors::keep_summary_hit(
        &fixture.kb,
        &id,
        &revision
    ));

    let stop = fact_id(&memory, "Topup voucher feature is stopped by compliance");
    questions::retract(
        &fixture.kb,
        &FactId::new(stop),
        common::t0() + common::secs(90),
    )
    .unwrap();
    assert!(!semantic_visible(&fixture.kb, &id, &revision).unwrap());
    assert!(!semantic_hits(&fixture.kb).unwrap().contains(&id));
    assert!(!pith_core::semantic::vectors::keep_summary_hit(
        &fixture.kb,
        &id,
        &revision
    ));
    let hits = pith_core::semantic::nearest_checked(
        &fixture.kb,
        "Topup voucher feature is blocked",
        Some("project/topup"),
        8,
        None,
    )
    .unwrap();
    assert!(hits
        .iter()
        .all(|(passage, _)| !passage.starts_with("summary:")));
}

#[test]
fn rebuild_of_summaries_sqlite_leaves_source_checksums_unchanged() {
    let (fixture, _) = published_topup();
    let before = source_checksums(&fixture.kb);
    rebuild(&fixture.kb).unwrap();
    assert!(fixture.kb.pith_dir().join("summaries.sqlite").exists());
    assert_eq!(source_checksums(&fixture.kb), before);
    std::fs::remove_file(fixture.kb.pith_dir().join("summaries.sqlite")).unwrap();
    rebuild(&fixture.kb).unwrap();
    assert_eq!(source_checksums(&fixture.kb), before);
}

#[test]
fn surviving_independent_support_is_reevaluated_before_republish() {
    let (_dir, kb) = common::setup();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let first = common::add(&kb, "Topup payment retry is blocked", common::t0());
    let second = common::add(
        &kb,
        "Topup payment retry remains blocked",
        common::t0() + common::secs(1),
    );
    let project = EntityId::new("project/topup");
    let item = entity_id(EntityKind::Item, "Payment retry");
    let batch = new_batch_id();
    let blocked = new_fact_id();
    let again = new_fact_id();
    store::append_batch(
        &kb,
        &batch,
        &[
            Record::Fact(Fact {
                id: blocked.clone(),
                note: first.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Create,
                    item: item.clone(),
                    project: Some(project.clone()),
                    to_status: Some(ItemStatus::Blocked),
                    to: None,
                    due: None,
                    text: Some("blocked".into()),
                },
                when: None,
                when_text: None,
                quote: "Topup payment retry is blocked".into(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "owner".into(),
                at: common::t0(),
            }),
            Record::Fact(Fact {
                id: again.clone(),
                note: second.id.clone(),
                batch: batch.clone(),
                body: FactBody::Item {
                    op: ItemOp::Status,
                    item: item.clone(),
                    project: Some(project.clone()),
                    to_status: Some(ItemStatus::Blocked),
                    to: None,
                    due: None,
                    text: Some("blocked".into()),
                },
                when: None,
                when_text: None,
                quote: "Topup payment retry remains blocked".into(),
                speaker: None,
                status: Status::Confirmed,
                doubts: vec![],
                by: "owner".into(),
                at: common::t0() + common::secs(1),
            }),
        ],
        &[
            EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Create {
                    id: project,
                    kind: EntityKind::Project,
                    name: "Topup".into(),
                },
                status: Status::Confirmed,
                at: common::t0(),
            },
            EntityRecord {
                batch: batch.clone(),
                op: EntityOp::Create {
                    id: item,
                    kind: EntityKind::Item,
                    name: "Payment retry".into(),
                },
                status: Status::Confirmed,
                at: common::t0(),
            },
        ],
        &[
            FiledLine {
                note: first.id,
                batch: batch.clone(),
                outcome: Outcome::Filed,
                at: common::t0(),
            },
            FiledLine {
                note: second.id,
                batch: batch.clone(),
                outcome: Outcome::Filed,
                at: common::t0() + common::secs(1),
            },
        ],
        common::t0() + common::secs(1),
    )
    .unwrap();

    let draft = publish(&kb, &topup_scope()).unwrap();
    assert!(draft
        .sentences
        .iter()
        .any(|sentence| sentence.cites.iter().any(|id| id == blocked.as_str())
            || sentence.cites.iter().any(|id| id == again.as_str())));
    questions::retract(&kb, &blocked, common::t0() + common::secs(2)).unwrap();
    assert!(read(&kb, &topup_scope()).unwrap().is_none());
    let republished = republish(&kb, &topup_scope()).unwrap().unwrap();
    assert!(republished
        .sentences
        .iter()
        .all(|sentence| !sentence.cites.iter().any(|id| id == blocked.as_str())));
    assert!(republished
        .sentences
        .iter()
        .any(|sentence| sentence.cites.iter().any(|id| id == again.as_str())));
    validate(&Memory::load(&kb).unwrap(), &republished).unwrap();
}
