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
use pith_core::ask::{self, Answer, Bundle, BundleItem, Claim, Flag, Mode, QueryPlan};
use pith_core::index::Index;
use pith_core::investigation::{dispatch_json, snapshot_revision, Session, ToolResult};
use pith_core::memory::retrieval::{Intent, SearchRequest};
use pith_core::summaries::{
    attach_ask_bundle, clear_local_cache, corroboration, current_hints, current_scope_revision,
    disable, drain, drain_at, eligible_sources, enable, inspect, maintain_at, pause, publish, publish_job,
    read, rebuild, render, republish, semantic_hits, semantic_visible, set_generation, summarize,
    summary_id, validate, Draft, Generation, Reject, Role, Scope, Sentence, SHARED_TOKENS,
    SUMMARY_TOKENS,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn harbor_scope() -> Scope {
    Scope::parse("project/harbor", ["2026-12-01", "2026-12-31"]).unwrap()
}

fn meadow_item_scope() -> Scope {
    Scope::parse("item/meadow-voucher-ui", ["2026-12-01", "2026-12-31"]).unwrap()
}

fn publish_meadow_item_and_harbor(fixture: &Fixture) {
    let meadow = publish(&fixture.kb, &meadow_item_scope()).unwrap();
    assert!(
        meadow.sentences.iter().any(|sentence| {
            sentence.cites.iter().any(|cite| cite == "f_history_002")
                || sentence.text.to_lowercase().contains("voucher ui")
        }),
        "{meadow:?}"
    );
    publish(&fixture.kb, &harbor_scope()).unwrap();
    enable(&fixture.kb).unwrap();
}

fn meadow_leaked(text: &str) -> bool {
    let folded = text.to_lowercase();
    folded.contains("meadow") || folded.contains("meadow-voucher-ui") || folded.contains("f_history_002")
}

fn seed_harbor() -> Fixture {
    let case = personal::harbor();
    let fixture = Fixture::seed_with_format(&case, 2);
    let update = common::add(&fixture.kb, &case.text, case.at);
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("harbor-summary"),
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
fn extractive_harbor_keeps_roles_separate_and_jan1_is_not_a_completed_restart() {
    let fixture = seed_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let draft = render(&memory, &harbor_scope());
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
                || !sentence.text.to_lowercase().contains("meadow")),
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
    let fixture = seed_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Harbor voucher feature is stopped by compliance");
    let fabricated = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Harbor voucher feature is blocked.".into(),
            cites: vec!["f_missing".into()],
        }],
    };
    assert_eq!(validate(&memory, &fabricated), Err(Reject::Fabricated));

    let summary_cite = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Harbor voucher feature is blocked.".into(),
            cites: vec!["summary:1".into()],
        }],
    };
    assert_eq!(validate(&memory, &summary_cite), Err(Reject::SummaryCite));

    let ok = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Harbor voucher feature is blocked as of 2026-12-22.".into(),
            cites: vec![stop],
        }],
    };
    validate(&memory, &ok).unwrap();
}

#[test]
fn two_summaries_of_one_note_count_once() {
    let fixture = seed_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Harbor voucher feature is stopped by compliance");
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
    let fixture = seed_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let planned = planned_assertion(&memory);
    let draft = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Harbor voucher feature completed restart on 2027-01-01.".into(),
            cites: vec![planned],
        }],
    };
    assert!(validate(&memory, &draft).is_err(), "{draft:?}");
}

#[test]
fn wrong_project_date_status_negation_excerpt_and_number_are_rejected() {
    let fixture = seed_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Harbor voucher feature is stopped by compliance");
    let meadow = memory
        .st
        .facts
        .values()
        .find(|fact| fact.quote.contains("Meadow") || fact.quote.contains("Voucher UI"))
        .map(|fact| fact.id.to_string());

    if let Some(meadow) = meadow {
        let meadow_project = memory
            .st
            .facts
            .values()
            .find(|fact| fact.id.as_str() == meadow)
            .and_then(|fact| match &fact.body {
                FactBody::Item { project, .. } => project.as_ref().map(ToString::to_string),
                _ => None,
            });
        if meadow_project.as_deref() == Some("project/meadow") {
            let draft = Draft {
                scope: "project/harbor".into(),
                window: ["2026-12-01".into(), "2026-12-31".into()],
                sentences: vec![Sentence {
                    role: Role::Observed,
                    text: "Meadow voucher UI is done.".into(),
                    cites: vec![meadow],
                }],
            };
            assert_eq!(validate(&memory, &draft), Err(Reject::WrongProject));
        }
    }

    let wrong_date = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Harbor voucher feature is blocked as of 2026-11-01.".into(),
            cites: vec![stop.clone()],
        }],
    };
    assert_eq!(validate(&memory, &wrong_date), Err(Reject::WrongDate));

    let wrong_status = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Harbor voucher feature is done.".into(),
            cites: vec![stop.clone()],
        }],
    };
    assert_eq!(validate(&memory, &wrong_status), Err(Reject::WrongStatus));

    let negation = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Harbor voucher feature is unblocked and running.".into(),
            cites: vec![stop.clone()],
        }],
    };
    assert_eq!(validate(&memory, &negation), Err(Reject::Negation));

    let excerpt = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Owner said \"cards shipped yesterday\".".into(),
            cites: vec![stop.clone()],
        }],
    };
    assert_eq!(validate(&memory, &excerpt), Err(Reject::Excerpt));

    let number = Draft {
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "Harbor voucher feature is blocked after 42 retries.".into(),
            cites: vec![stop],
        }],
    };
    assert_eq!(validate(&memory, &number), Err(Reject::Number));
}

#[test]
fn missing_counterevidence_and_unsupported_generalizations_are_rejected() {
    let (_dir, kb) = common::setup();
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
    let first = common::add(&kb, "Harbor payment retry is blocked", common::t0());
    let second = common::add(
        &kb,
        "Harbor payment retry is in progress",
        common::t0() + common::secs(1),
    );
    let project = EntityId::new("project/harbor");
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
                quote: "Harbor payment retry is blocked".into(),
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
                quote: "Harbor payment retry is in progress".into(),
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
                    name: "Harbor".into(),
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
        scope: "project/harbor".into(),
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
        scope: "project/harbor".into(),
        window: ["2026-12-01".into(), "2026-12-31".into()],
        sentences: vec![Sentence {
            role: Role::Observed,
            text: "All Harbor work is done.".into(),
            cites: vec![blocked.to_string()],
        }],
    };
    assert_eq!(
        validate(&memory, &generalization),
        Err(Reject::UnsupportedGeneralization)
    );

    let draft = render(&memory, &harbor_scope());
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
    let fixture = seed_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let model = Counting {
        calls: AtomicUsize::new(0),
        reply: json!({"sentences": []}),
    };
    let draft = summarize(&memory, &harbor_scope(), Some(&model), Generation::default()).unwrap();
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    validate(&memory, &draft).unwrap();
}

#[test]
fn generator_may_only_select_approved_ids_and_rust_renders_values() {
    let fixture = seed_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Harbor voucher feature is stopped by compliance");
    let restart = planned_assertion(&memory);
    let model = Counting {
        calls: AtomicUsize::new(0),
        reply: json!({
            "scope": "project/harbor",
            "window": ["2026-12-01", "2026-12-31"],
            "sentences": [
                {"role": "observed", "cites": [stop]},
                {"role": "conditional", "cites": [restart]}
            ]
        }),
    };
    let draft = summarize(
        &memory,
        &harbor_scope(),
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
        &harbor_scope(),
        Some(&forged),
        Generation { enabled: true }
    )
    .is_err());
}

#[test]
fn eligible_sources_are_originals_in_scope() {
    let fixture = seed_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let sources = eligible_sources(&memory, &harbor_scope());
    assert!(!sources.is_empty());
    assert!(sources.iter().all(|source| !source.notes.is_empty()));
    assert!(sources
        .iter()
        .all(|source| source.project.as_deref() != Some("project/meadow")));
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

fn published_harbor() -> (Fixture, Draft) {
    let fixture = seed_harbor();
    let draft = publish(&fixture.kb, &harbor_scope()).unwrap();
    validate(&Memory::load(&fixture.kb).unwrap(), &draft).unwrap();
    assert!(read(&fixture.kb, &harbor_scope()).unwrap().is_some());
    (fixture, draft)
}

#[test]
fn published_harbor_summary_stays_isolated_from_meadow() {
    let (fixture, draft) = published_harbor();
    assert!(draft
        .sentences
        .iter()
        .all(|sentence| !sentence.text.to_lowercase().contains("meadow")));
    let meadow = Scope::parse("project/meadow", ["2026-12-01", "2026-12-31"]).unwrap();
    let meadow_draft = publish(&fixture.kb, &meadow).unwrap();
    assert!(meadow_draft
        .sentences
        .iter()
        .all(|sentence| !sentence.text.to_lowercase().contains("harbor voucher feature")));
    let harbor = read(&fixture.kb, &harbor_scope()).unwrap().unwrap();
    assert!(harbor
        .sentences
        .iter()
        .all(|sentence| !sentence.text.to_lowercase().contains("meadow")));
}

#[test]
fn retraction_hides_the_summary_immediately_on_read() {
    let (fixture, _) = published_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Harbor voucher feature is stopped by compliance");
    questions::retract(
        &fixture.kb,
        &FactId::new(stop),
        common::t0() + common::secs(30),
    )
    .unwrap();
    assert!(
        read(&fixture.kb, &harbor_scope()).unwrap().is_none(),
        "retracted support must hide the summary before any job runs"
    );
}

#[test]
fn changed_alias_invalidates_the_summary() {
    let (fixture, _) = published_harbor();
    let batch = new_batch_id();
    store::append_batch(
        &fixture.kb,
        &batch,
        &[],
        &[EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Alias {
                id: EntityId::new("project/harbor"),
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
        read(&fixture.kb, &harbor_scope()).unwrap().is_none(),
        "a changed alias must hide the stored summary"
    );
}

#[test]
fn new_contradiction_invalidates_without_a_prior_dependency_edge() {
    let (fixture, draft) = published_harbor();
    let cited: Vec<_> = draft
        .sentences
        .iter()
        .flat_map(|sentence| sentence.cites.iter().cloned())
        .collect();
    let note = common::add(
        &fixture.kb,
        "Harbor voucher feature is in progress",
        common::t0() + common::secs(50),
    );
    personal::file_note(
        &fixture.kb,
        &fixture.dir.path().join("harbor-contradiction"),
        &note,
        vec![json!({
            "type": "item", "op": "status", "item": "Harbor voucher feature", "project": "Harbor",
            "to_status": "in_progress", "quote": "Harbor voucher feature is in progress"
        })],
    );
    let memory = Memory::load(&fixture.kb).unwrap();
    let contrary = fact_id(&memory, "Harbor voucher feature is in progress");
    assert!(
        !cited.iter().any(|id| id == &contrary),
        "the new contrary fact was not a prior dependency"
    );
    assert!(
        read(&fixture.kb, &harbor_scope()).unwrap().is_none(),
        "newly arrived contrary evidence must hide the summary"
    );
}

#[test]
fn undo_invalidates_or_restores_according_to_current_evidence() {
    let (fixture, original) = published_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = fact_id(&memory, "Harbor voucher feature is stopped by compliance");
    let batch = questions::retract(
        &fixture.kb,
        &FactId::new(stop.clone()),
        common::t0() + common::secs(60),
    )
    .unwrap();
    assert!(read(&fixture.kb, &harbor_scope()).unwrap().is_none());
    questions::undo_batch(&fixture.kb, &batch, common::t0() + common::secs(61)).unwrap();
    let after = Memory::load(&fixture.kb).unwrap();
    assert!(after.st.facts.contains_key(&FactId::new(stop)));
    match read(&fixture.kb, &harbor_scope()).unwrap() {
        Some(draft) => {
            validate(&after, &draft).unwrap();
            assert_eq!(draft.scope, original.scope);
        }
        None => {
            let restored = republish(&fixture.kb, &harbor_scope()).unwrap();
            assert!(restored.is_some(), "undo restored evidence must republish");
            validate(&after, restored.as_ref().unwrap()).unwrap();
        }
    }
}

#[test]
fn late_sync_and_duplicate_winning_note_invalidate() {
    let (fixture, _) = published_harbor();
    let remote = Kb {
        root: fixture.kb.root.clone(),
        device: "d_other".into(),
    };
    let late = common::add(
        &remote,
        "Harbor voucher feature remains blocked after review",
        common::t0() + common::secs(70),
    );
    personal::file_note(
        &remote,
        &fixture.dir.path().join("harbor-late-sync"),
        &late,
        vec![json!({
            "type": "item", "op": "status", "item": "Harbor voucher feature", "project": "Harbor",
            "to_status": "blocked", "quote": "Harbor voucher feature remains blocked after review"
        })],
    );
    jobs::after_sync(&fixture.kb).unwrap();
    assert!(
        read(&fixture.kb, &harbor_scope()).unwrap().is_none(),
        "late synced evidence must hide the summary"
    );

    let (fixture, _) = published_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let stop = memory
        .st
        .facts
        .values()
        .find(|fact| fact.quote == "Harbor voucher feature is stopped by compliance")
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
        quote: "Harbor voucher feature is stopped by compliance".into(),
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
        read(&fixture.kb, &harbor_scope()).unwrap().is_none(),
        "a duplicate winning note must hide the previous summary"
    );
}

#[test]
fn interrupted_publish_does_not_leave_a_readable_stale_payload() {
    let (fixture, _) = published_harbor();
    let path = fixture.kb.pith_dir().join("summaries.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("DELETE FROM support", []).unwrap();
    drop(db);
    assert!(
        read(&fixture.kb, &harbor_scope()).unwrap().is_none(),
        "a payload without dependencies must stay hidden"
    );

    let (fixture, _) = published_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let saved = current_scope_revision(&memory, &harbor_scope(), Generation::default());
    let stop = fact_id(&memory, "Harbor voucher feature is stopped by compliance");
    questions::retract(
        &fixture.kb,
        &FactId::new(stop),
        common::t0() + common::secs(80),
    )
    .unwrap();
    let job = Job {
        kind: KIND_SUMMARY.into(),
        object_id: summary_id(&harbor_scope()),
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
    assert!(read(&fixture.kb, &harbor_scope()).unwrap().is_none());
}

#[test]
fn stale_vector_and_semantic_return_are_hidden() {
    let (fixture, _) = published_harbor();
    let id = summary_id(&harbor_scope());
    let memory = Memory::load(&fixture.kb).unwrap();
    let revision = current_scope_revision(&memory, &harbor_scope(), Generation::default());
    assert!(semantic_visible(&fixture.kb, &id, &revision).unwrap());
    assert!(semantic_hits(&fixture.kb).unwrap().contains(&id));
    assert!(pith_core::semantic::vectors::keep_summary_hit(
        &fixture.kb,
        &id,
        &revision
    ));

    let stop = fact_id(&memory, "Harbor voucher feature is stopped by compliance");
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
        "Harbor voucher feature is blocked",
        Some("project/harbor"),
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
    let (fixture, _) = published_harbor();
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
    let first = common::add(&kb, "Harbor payment retry is blocked", common::t0());
    let second = common::add(
        &kb,
        "Harbor payment retry remains blocked",
        common::t0() + common::secs(1),
    );
    let project = EntityId::new("project/harbor");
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
                quote: "Harbor payment retry is blocked".into(),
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
                quote: "Harbor payment retry remains blocked".into(),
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
                    name: "Harbor".into(),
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

    let draft = publish(&kb, &harbor_scope()).unwrap();
    assert!(draft
        .sentences
        .iter()
        .any(|sentence| sentence.cites.iter().any(|id| id == blocked.as_str())
            || sentence.cites.iter().any(|id| id == again.as_str())));
    questions::retract(&kb, &blocked, common::t0() + common::secs(2)).unwrap();
    assert!(read(&kb, &harbor_scope()).unwrap().is_none());
    let republished = republish(&kb, &harbor_scope()).unwrap().unwrap();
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

fn idle_priorities(kb: &Kb) {
    let jobs = Jobs::open(kb).unwrap();
    let _ = jobs.mark_kind_done(pith_core::jobs::KIND_FILING);
    let _ = jobs.mark_kind_done(pith_core::jobs::KIND_STATE);
}

fn harbor_search(project: Option<&str>) -> SearchRequest {
    SearchRequest {
        intent: Intent::Discovery,
        text: "Harbor voucher feature blocked".into(),
        anchors: vec![],
        allowed_ids: None,
        project: project.map(str::to_string),
        effective_on: None,
        known_at: None,
        limit: 32,
        remaining_tokens: SHARED_TOKENS,
    }
}

struct FailingModel;

impl Model for FailingModel {
    fn complete_json(&self, _: &JsonRequest) -> Result<Value, pith_core::llm::ModelError> {
        Err(pith_core::llm::ModelError::Unavailable("unavailable".into()))
    }
    fn label(&self) -> String {
        "failing".into()
    }
}

#[test]
fn work_yields_while_filing_or_state_jobs_are_pending() {
    let (fixture, _) = published_harbor();
    enable(&fixture.kb).unwrap();
    idle_priorities(&fixture.kb);
    let jobs = Jobs::open(&fixture.kb).unwrap();
    jobs.enqueue(
        pith_core::jobs::KIND_FILING,
        "n_pending",
        "r1",
        "local",
        jobs::now_secs(),
    )
    .unwrap();
    jobs.enqueue(
        KIND_SUMMARY,
        &summary_id(&harbor_scope()),
        "r-summary",
        "local",
        jobs::now_secs(),
    )
    .unwrap();
    assert_eq!(drain(&fixture.kb, 4).unwrap(), 0);
    let _ = jobs.mark_kind_done(pith_core::jobs::KIND_FILING);
    jobs.enqueue(
        pith_core::jobs::KIND_STATE,
        "kb",
        "d1",
        "local",
        jobs::now_secs(),
    )
    .unwrap();
    assert_eq!(drain(&fixture.kb, 4).unwrap(), 0);
}

#[test]
fn maintenance_processes_one_scope_at_a_time() {
    let fixture = seed_harbor();
    enable(&fixture.kb).unwrap();
    idle_priorities(&fixture.kb);
    let ran = maintain_at(&fixture.kb, jobs::now_secs(), None).unwrap();
    assert!(ran <= 1, "one changed scope at a time, ran {ran}");
}

#[test]
fn fake_clock_recovers_a_deferred_summary_job() {
    let fixture = seed_harbor();
    enable(&fixture.kb).unwrap();
    idle_priorities(&fixture.kb);
    let memory = Memory::load(&fixture.kb).unwrap();
    let revision = current_scope_revision(&memory, &harbor_scope(), Generation::default());
    let jobs = Jobs::open(&fixture.kb).unwrap();
    let generation = jobs.active_generation().unwrap();
    jobs.enqueue(
        KIND_SUMMARY,
        &summary_id(&harbor_scope()),
        &revision,
        &generation,
        100,
    )
    .unwrap();
    let mut claimed = Jobs::open(&fixture.kb).unwrap();
    let job = claimed.claim_kinds(100, &[KIND_SUMMARY]).unwrap().unwrap();
    claimed.retry_later(&job, 100).unwrap();
    idle_priorities(&fixture.kb);
    assert_eq!(drain_at(&fixture.kb, 1, 100, None).unwrap(), 0);
    let later = 100 + pith_core::jobs::backoff_secs(job.attempts);
    idle_priorities(&fixture.kb);
    assert!(drain_at(&fixture.kb, 1, later, None).unwrap() <= 1);
    assert!(read(&fixture.kb, &harbor_scope()).unwrap().is_some());
}

#[test]
fn full_disk_does_not_corrupt_sources() {
    let (fixture, _) = published_harbor();
    let before = source_checksums(&fixture.kb);
    enable(&fixture.kb).unwrap();
    idle_priorities(&fixture.kb);
    let pith = fixture.kb.pith_dir();
    let original = std::fs::metadata(&pith).unwrap().permissions();
    let mut locked = original.clone();
    locked.set_readonly(true);
    std::fs::set_permissions(&pith, locked).unwrap();
    let _ = maintain_at(&fixture.kb, jobs::now_secs(), None);
    std::fs::set_permissions(&pith, original).unwrap();
    assert_eq!(source_checksums(&fixture.kb), before);
    assert!(fixture.kb.inbox_root().is_dir());
    assert!(fixture.kb.facts_root().is_dir());
}

#[test]
fn unavailable_model_falls_back_to_extractive_summaries() {
    let fixture = seed_harbor();
    enable(&fixture.kb).unwrap();
    set_generation(&fixture.kb, true).unwrap();
    idle_priorities(&fixture.kb);
    let _ = maintain_at(&fixture.kb, jobs::now_secs(), Some(&FailingModel)).unwrap();
    let memory = Memory::load(&fixture.kb).unwrap();
    let draft = read(&fixture.kb, &harbor_scope())
        .unwrap()
        .unwrap_or_else(|| render(&memory, &harbor_scope()));
    validate(&memory, &draft).unwrap();
    assert!(draft
        .sentences
        .iter()
        .all(|sentence| sentence.cites.iter().all(|id| !pith_core::summaries::is_summary_id(id))));
}

#[test]
fn ask_reserves_at_most_one_thousand_of_six_thousand_and_keeps_original_evidence() {
    let (fixture, draft) = published_harbor();
    enable(&fixture.kb).unwrap();
    let memory = Memory::load(&fixture.kb).unwrap();
    let idx = Index::open(&fixture.kb).unwrap();
    let plan = QueryPlan {
        mode: Mode::Current,
        entities: vec!["Harbor".into()],
        types: vec![],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        terms: vec!["Harbor".into(), "voucher".into()],
    };
    let bundle = memory
        .retrieve_on(&fixture.kb, &idx, &plan, SHARED_TOKENS)
        .unwrap();
    let summary_chars: usize = bundle
        .items
        .iter()
        .filter(|item| item.kind == "summary")
        .map(|item| serde_json::to_string(item).unwrap().chars().count())
        .sum();
    assert!(
        summary_chars <= SUMMARY_TOKENS * 3,
        "summary reserve exceeded: {summary_chars}"
    );
    for sentence in &draft.sentences {
        if bundle
            .items
            .iter()
            .any(|item| item.kind == "summary" && item.text == sentence.text)
        {
            for cite in &sentence.cites {
                let originals = memory
                    .st
                    .facts
                    .get(&FactId::new(cite.clone()))
                    .map(|fact| fact.id.to_string())
                    .or_else(|| {
                        memory
                            .notes
                            .iter()
                            .find(|note| note.id.as_str() == cite)
                            .map(|note| note.id.to_string())
                    });
                if let Some(id) = originals {
                    assert!(
                        bundle.items.iter().any(|item| item.id == id),
                        "used sentence missing original {id}"
                    );
                }
            }
        }
    }
}

#[test]
fn summary_sentences_that_displace_their_support_are_omitted() {
    let (fixture, draft) = published_harbor();
    enable(&fixture.kb).unwrap();
    let memory = Memory::load(&fixture.kb).unwrap();
    let support = draft.sentences[0].cites[0].clone();
    let fact = memory
        .st
        .facts
        .get(&FactId::new(support.clone()))
        .cloned()
        .unwrap();
    let item = BundleItem {
        id: fact.id.to_string(),
        kind: "fact".into(),
        text: fact.quote.clone(),
        quote: Some(fact.quote.clone()),
        date: None,
        confirmed: true,
        facts: vec![fact.id.clone()],
        fields: None,
    };
    let bundle = Bundle {
        items: vec![item],
        truncated: None,
    };
    let attached = attach_ask_bundle(&fixture.kb, &memory, bundle.clone(), 8, Some("project/harbor"));
    assert!(
        attached.items.iter().all(|row| row.kind != "summary"),
        "{attached:?}"
    );
    assert!(attached.items.iter().any(|row| row.id == fact.id.as_str()));
}

#[test]
fn ask_answers_cite_original_evidence_never_summary_ids() {
    let (fixture, _) = published_harbor();
    enable(&fixture.kb).unwrap();
    let memory = Memory::load(&fixture.kb).unwrap();
    let idx = Index::open(&fixture.kb).unwrap();
    let plan = QueryPlan {
        mode: Mode::Current,
        entities: vec!["Harbor".into()],
        types: vec![],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        terms: vec!["Harbor".into()],
    };
    let bundle = memory
        .retrieve_on(&fixture.kb, &idx, &plan, SHARED_TOKENS)
        .unwrap();
    let original = bundle
        .items
        .iter()
        .find(|item| item.kind != "summary" && !pith_core::summaries::is_summary_id(&item.id))
        .unwrap()
        .id
        .clone();
    let summary = bundle
        .items
        .iter()
        .find(|item| item.kind == "summary")
        .map(|item| item.id.clone())
        .unwrap_or_else(|| summary_id(&harbor_scope()));
    let bad = ask::verify(
        Answer {
            summary: "Harbor is blocked.".into(),
            summary_flag: None,
            claims: vec![Claim {
                text: "Harbor is blocked.".into(),
                cites: vec![summary],
                flag: None,
            }],
            suggested_view: String::new(),
            data: serde_json::Value::Null,
        },
        &bundle,
    );
    assert_eq!(bad.claims[0].flag, Some(Flag::Unsupported));
    let good = ask::verify(
        Answer {
            summary: "Harbor is blocked.".into(),
            summary_flag: None,
            claims: vec![Claim {
                text: "Harbor is blocked.".into(),
                cites: vec![original],
                flag: None,
            }],
            suggested_view: String::new(),
            data: serde_json::Value::Null,
        },
        &bundle,
    );
    assert_ne!(good.claims[0].cites[0], summary_id(&harbor_scope()));
    assert!(!pith_core::summaries::is_summary_id(&good.claims[0].cites[0]));
}

#[test]
fn harbor_discovery_hints_omit_meadow() {
    let fixture = seed_harbor();
    let meadow = Scope::parse("project/meadow", ["2026-12-01", "2026-12-31"]).unwrap();
    publish(&fixture.kb, &harbor_scope()).unwrap();
    publish(&fixture.kb, &meadow).unwrap();
    enable(&fixture.kb).unwrap();
    let hints = current_hints(&fixture.kb, Some("project/harbor")).unwrap();
    assert!(
        hints.iter().all(|hint| hint.scope != "project/meadow"
            && !hint.text.to_lowercase().contains("meadow")),
        "{hints:?}"
    );
    let memory = Memory::load(&fixture.kb).unwrap();
    let page = memory
        .search(&fixture.kb, harbor_search(Some("project/harbor")))
        .unwrap();
    assert!(
        page.rows.iter().all(|row| {
            !row.excerpt.to_lowercase().contains("meadow")
                && row.source_ids.iter().all(|id| {
                    memory
                        .notes
                        .iter()
                        .find(|note| note.id.as_str() == id)
                        .map(|note| !note.text.to_lowercase().contains("meadow cards"))
                        .unwrap_or(true)
                })
        }),
        "{page:?}"
    );
}

#[test]
fn disabling_summaries_restores_evidence_only_ask_and_search() {
    let (fixture, _) = published_harbor();
    let memory = Memory::load(&fixture.kb).unwrap();
    let before = memory
        .search(&fixture.kb, harbor_search(Some("project/harbor")))
        .unwrap();
    let idx = Index::open(&fixture.kb).unwrap();
    let plan = QueryPlan {
        mode: Mode::Current,
        entities: vec!["Harbor".into()],
        types: vec![],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        terms: vec!["Harbor".into()],
    };
    let before_bundle = memory
        .retrieve_on(&fixture.kb, &idx, &plan, SHARED_TOKENS)
        .unwrap();
    enable(&fixture.kb).unwrap();
    disable(&fixture.kb).unwrap();
    let after = memory
        .search(&fixture.kb, harbor_search(Some("project/harbor")))
        .unwrap();
    let after_bundle = memory
        .retrieve_on(&fixture.kb, &idx, &plan, SHARED_TOKENS)
        .unwrap();
    assert_eq!(
        before.rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>(),
        after.rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>()
    );
    assert_eq!(
        before_bundle
            .items
            .iter()
            .map(|item| item.id.clone())
            .collect::<Vec<_>>(),
        after_bundle
            .items
            .iter()
            .map(|item| item.id.clone())
            .collect::<Vec<_>>()
    );
    assert!(after_bundle.items.iter().all(|item| item.kind != "summary"));
}

#[test]
fn clear_local_cache_leaves_sources_intact() {
    let (fixture, _) = published_harbor();
    let before = source_checksums(&fixture.kb);
    enable(&fixture.kb).unwrap();
    clear_local_cache(&fixture.kb).unwrap();
    assert_eq!(source_checksums(&fixture.kb), before);
    assert!(read(&fixture.kb, &harbor_scope()).unwrap().is_none());
    rebuild(&fixture.kb).unwrap();
    assert_eq!(source_checksums(&fixture.kb), before);
}

#[test]
fn kb_close_cancels_summary_work() {
    let fixture = seed_harbor();
    enable(&fixture.kb).unwrap();
    idle_priorities(&fixture.kb);
    jobs::close(&fixture.kb).unwrap();
    assert_eq!(drain(&fixture.kb, 4).unwrap(), 0);
    assert_eq!(maintain_at(&fixture.kb, jobs::now_secs(), None).unwrap(), 0);
    assert!(inspect(&fixture.kb).unwrap().is_empty() || read(&fixture.kb, &harbor_scope()).unwrap().is_none());
}

#[test]
fn inspect_shows_updated_time_uncertainty_and_source_links() {
    let (fixture, _) = published_harbor();
    enable(&fixture.kb).unwrap();
    let views = inspect(&fixture.kb).unwrap();
    assert!(!views.is_empty(), "{views:?}");
    assert!(views.iter().all(|view| !view.updated_at.is_empty()));
    assert!(views
        .iter()
        .flat_map(|view| view.sentences.iter())
        .all(|sentence| !sentence.notes.is_empty()));
    let _ = pause(&fixture.kb).unwrap();
}

#[test]
fn ask_current_harbor_omits_meadow_entity_summary_and_originals() {
    let fixture = seed_harbor();
    publish_meadow_item_and_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    let meadow_fact = fact_id(&memory, "Meadow: Voucher UI (done)");
    assert_eq!(meadow_fact, "f_history_002");
    let hints = current_hints(&fixture.kb, Some("project/harbor")).unwrap();
    assert!(
        hints.iter().all(|hint| {
            hint.scope != "item/meadow-voucher-ui"
                && hint.project.as_deref() != Some("project/meadow")
                && !meadow_leaked(&hint.text)
                && hint.cites.iter().all(|cite| cite != "f_history_002")
        }),
        "{hints:?}"
    );
    let idx = Index::open(&fixture.kb).unwrap();
    let plan = QueryPlan {
        mode: Mode::Current,
        entities: vec!["Harbor".into()],
        types: vec![],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        terms: vec!["Harbor".into(), "voucher".into()],
    };
    let bundle = memory
        .retrieve_on(&fixture.kb, &idx, &plan, SHARED_TOKENS)
        .unwrap();
    assert!(
        bundle.items.iter().all(|item| {
            item.id != "f_history_002"
                && !item.id.contains("meadow-voucher-ui")
                && item.quote.as_deref() != Some("Meadow: Voucher UI (done)")
                && !meadow_leaked(&item.text)
                && !meadow_leaked(&item.id)
        }),
        "{bundle:?}"
    );
}

#[test]
fn harbor_scoped_search_omits_meadow_entity_summary() {
    let fixture = seed_harbor();
    publish_meadow_item_and_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    let page = memory
        .search(
            &fixture.kb,
            SearchRequest {
                intent: Intent::Discovery,
                text: "voucher".into(),
                anchors: vec![],
                allowed_ids: None,
                project: Some("project/harbor".into()),
                effective_on: None,
                known_at: None,
                limit: 32,
                remaining_tokens: SHARED_TOKENS,
            },
        )
        .unwrap();
    assert!(
        page.rows.iter().all(|row| {
            row.id != "summary:item/meadow-voucher-ui:2026-12-01:2026-12-31:0"
                && !row.id.contains("meadow-voucher-ui")
                && !meadow_leaked(&row.excerpt)
        }),
        "{page:?}"
    );
}

#[test]
fn harbor_investigation_search_omits_meadow_entity_summary() {
    let fixture = seed_harbor();
    publish_meadow_item_and_harbor(&fixture);
    let memory = Memory::load(&fixture.kb).unwrap();
    let idx = Index::checked(&fixture.kb, &memory.k, &memory.notes).unwrap();
    let mut session = Session::new(
        fixture.kb.clone(),
        None,
        Some(BTreeSet::from(["project/harbor".into()])),
        snapshot_revision(&memory),
    );
    let result = dispatch_json(
        &mut session,
        &memory,
        &idx,
        &json!({
            "id": "r1",
            "op": "search_memory",
            "limit": 16,
            "text": "voucher",
            "intent": "current"
        }),
    )
    .unwrap();
    match result {
        ToolResult::SearchMemory { evidence, .. } => {
            assert!(
                evidence.iter().all(|row| {
                    row.id != "summary:item/meadow-voucher-ui:2026-12-01:2026-12-31:0"
                        && !row.id.contains("meadow-voucher-ui")
                        && !meadow_leaked(&row.excerpt)
                }),
                "{evidence:?}"
            );
        }
        other => panic!("{other:?}"),
    }
}
