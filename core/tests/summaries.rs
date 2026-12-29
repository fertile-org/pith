mod common;

use common::personal::{self, Fixture};
use pith_core::entities::{entity_id, EntityKind, EntityOp, EntityRecord};
use pith_core::ids::{new_batch_id, new_fact_id, EntityId};
use pith_core::llm::{JsonRequest, Model, ModelError};
use pith_core::memory::Memory;
use pith_core::records::{
    Doubt, Fact, FactBody, FiledLine, ItemOp, ItemStatus, Outcome, Record, Status,
};
use pith_core::store;
use pith_core::summaries::{
    corroboration, eligible_sources, render, summarize, validate, Draft, Generation, Reject, Role,
    Scope, Sentence,
};
use serde_json::{json, Value};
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
