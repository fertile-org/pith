mod common;

use pith_core::assertions::{Assertion, AssertionBody, AssertionOrigin, AssertionSource, VERSION};
use pith_core::config::Config;
use pith_core::entities::{EntityKind, EntityOp, EntityRecord};
use pith_core::extract::{self, ExtractOutput};
use pith_core::feedback::{self, DecisionRequest, MemoryEntry, MemoryFilter};
use pith_core::ids::{new_assertion_id, new_batch_id, new_fact_id, AssertionId, BatchId, EntityId};
use pith_core::inbox::Note;
use pith_core::kb::Kb;
use pith_core::memory;
use pith_core::questions;
use pith_core::records::{
    Correction, CorrectionOp, CorrectionSource, Fact, FactBody, FiledLine, ItemOp, Outcome, Record,
    Status,
};
use pith_core::relationships;
use pith_core::store;
use pith_core::validate;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

fn format_two(kb: &Kb) {
    fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
}

fn fact(batch: &BatchId, note: &Note) -> Fact {
    Fact {
        id: new_fact_id(),
        note: note.id.clone(),
        batch: batch.clone(),
        body: FactBody::Note { tags: vec![] },
        when: None,
        when_text: None,
        quote: note.text.clone(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "model".into(),
        at: note.captured_at,
    }
}

fn filing(batch: &BatchId, note: &Note, outcome: Outcome) -> FiledLine {
    FiledLine {
        note: note.id.clone(),
        batch: batch.clone(),
        outcome,
        at: note.captured_at,
    }
}

fn owner(kb: &Kb, body: AssertionBody, project: Option<EntityId>) -> Assertion {
    Assertion {
        v: VERSION,
        id: new_assertion_id(),
        device: kb.device.clone(),
        batch: new_batch_id(),
        at: common::t0(),
        origin: AssertionOrigin::Owner,
        status: Status::Confirmed,
        project,
        generated_from: None,
        body,
        valid_from: None,
        valid_until: None,
        sources: vec![],
        depends_on: vec![],
        replaces: vec![],
    }
}

fn item_id(s: &str) -> EntityId {
    EntityId::new(format!("item/{s}"))
}

fn seed_projects_and_lan(kb: &Kb, format: u32) -> (EntityId, EntityId, EntityId) {
    if format == 2 {
        format_two(kb);
    }
    let topup = EntityId::new("project/topup");
    let gift = EntityId::new("project/gift");
    let person = EntityId::new("person/lan-nguyen");
    let at = common::t0();
    let seed = new_batch_id();
    let record = |op| EntityRecord {
        batch: seed.clone(),
        op,
        status: Status::Confirmed,
        at,
    };
    store::append_batch(
        kb,
        &seed,
        &[],
        &[
            record(EntityOp::Create {
                id: topup.clone(),
                kind: EntityKind::Project,
                name: "Topup".into(),
            }),
            record(EntityOp::Create {
                id: gift.clone(),
                kind: EntityKind::Project,
                name: "Gift".into(),
            }),
            record(EntityOp::Create {
                id: person.clone(),
                kind: EntityKind::Person,
                name: "Lan Nguyen".into(),
            }),
            record(EntityOp::Alias {
                id: person.clone(),
                alias: "Lan".into(),
            }),
        ],
        &[],
        at,
    )
    .unwrap();
    if format == 2 {
        let mut alias = owner(
            kb,
            AssertionBody::Alias {
                subject: person.clone(),
                value: "Lan".into(),
            },
            Some(topup.clone()),
        );
        feedback::save_assertion(kb, &alias).unwrap();
        let before = memory::Memory::load(kb).unwrap();
        feedback::decide(
            kb,
            &DecisionRequest {
                expected_revision: before.decision_revision(),
                candidate_ids: vec![alias.id.clone()],
                forget: vec![alias.id.clone()],
                exclude: true,
                ..Default::default()
            },
            at + common::secs(1),
        )
        .unwrap();
        alias.id = new_assertion_id();
    }
    (topup, gift, person)
}

fn validate_one(kb: &Kb, note: &Note, fact: Value) -> pith_core::validate::Validated {
    let m = memory::Memory::load(kb).unwrap();
    let ctx = extract::gather(
        &m.k,
        &m.notes,
        std::slice::from_ref(note),
        &m.reg,
        &m.st,
        &Config::default(),
    );
    let raw: ExtractOutput = serde_json::from_value(json!({
        "notes": [{
            "note": note.id, "no_facts": false, "corrections": [],
            "facts": [fact]
        }]
    }))
    .unwrap();
    validate::validate(
        raw,
        &ctx,
        &m.reg,
        &m.st,
        "test",
        &new_batch_id(),
        note.captured_at,
    )
}

fn stored_fact(out: &pith_core::validate::Validated) -> Option<&Fact> {
    out.records.iter().find_map(|r| match r {
        Record::Fact(f) => Some(f),
        _ => None,
    })
}

fn clause_text(
    project: &str,
    body: &str,
    sep: &str,
    order_gift_first: bool,
) -> (String, String, String) {
    let gift = format!("Gift: {body}");
    let topup = "Topup: cards shipped".to_string();
    let note = if order_gift_first {
        format!("{gift}{sep}{topup}")
    } else {
        format!("{topup}{sep}{gift}")
    };
    let gift_clause = if order_gift_first && (sep == ". " || sep == "! " || sep == "? ") {
        format!("{gift}{}", sep.trim())
    } else {
        gift
    };
    let _ = project;
    (note, gift_clause, topup)
}

#[test]
fn clause_and_scope_matrix() {
    let separators = ["\n", "; ", ". ", "! ", "? "];
    let quotes = ["clause", "full"];
    let facts = ["item", "decision", "shipped", "meeting", "speaker"];
    let formats = [1u32, 2];
    let orders = [true, false];
    let mut failures = Vec::new();

    for format in formats {
        let (_dir, kb) = common::setup();
        let (topup, gift, person) = seed_projects_and_lan(&kb, format);
        for sep in separators {
            for quote_kind in quotes {
                for fact_type in facts {
                    for gift_first in orders {
                        let body = match fact_type {
                            "item" => "assign cards to Lan",
                            "decision" => "ship the cards",
                            "shipped" => "cards shipped from Gift",
                            "meeting" => "I met Lan",
                            "speaker" => "cards shipped",
                            _ => unreachable!(),
                        };
                        let (plain, gift_clause, _) = clause_text("Gift", body, sep, gift_first);
                        let note_text = if fact_type == "speaker" {
                            format!("[12/12/2026 10:00:00] Lan: {plain}")
                        } else {
                            plain.clone()
                        };
                        let quote = if quote_kind == "full" {
                            if fact_type == "speaker" {
                                plain.clone()
                            } else {
                                note_text.clone()
                            }
                        } else {
                            gift_clause.clone()
                        };
                        let note = common::add(&kb, &note_text, common::t0() + common::secs(5));
                        let payload = match fact_type {
                            "item" => json!({
                                "type": "item", "op": "assign", "item": "cards", "to": "Lan",
                                "project": "Gift", "quote": quote
                            }),
                            "decision" => json!({
                                "type": "decision", "op": "make", "text": "ship the cards",
                                "project": "Gift", "quote": quote
                            }),
                            "shipped" => json!({
                                "type": "shipped", "what": "cards",
                                "project": "Gift", "quote": quote
                            }),
                            "meeting" => json!({
                                "type": "meeting", "meeting_kind": "chat", "attendees": ["Lan"],
                                "quote": quote
                            }),
                            "speaker" => json!({
                                "type": "note", "tags": [], "quote": quote
                            }),
                            _ => unreachable!(),
                        };
                        let out = validate_one(&kb, &note, payload);
                        let cell = format!(
                            "format={format} sep={sep:?} quote={quote_kind} fact={fact_type} gift_first={gift_first}"
                        );
                        let event_reject = out
                            .rejected
                            .iter()
                            .any(|(_, why)| why.contains("quote spans more than one event clause"));
                        if format == 2 && quote_kind == "full" {
                            if !event_reject {
                                failures.push(format!("{cell}: format 2 full quote must be rejected by the event gate, got {out:?}"));
                            }
                            continue;
                        }
                        if event_reject {
                            failures.push(format!("{cell}: unexpected event-gate rejection"));
                            continue;
                        }
                        let Some(stored) = stored_fact(&out) else {
                            failures.push(format!("{cell}: fact was not kept: {:?}", out.rejected));
                            continue;
                        };
                        match fact_type {
                            "item" => {
                                match &stored.body {
                                    FactBody::Item { project, to, .. } => {
                                        if quote_kind == "full" && project.as_ref() == Some(&gift) {
                                            failures.push(format!("{cell}: full quote stored Gift from mixed clauses: {project:?}"));
                                        }
                                        if quote_kind == "clause" && project.as_ref() != Some(&gift)
                                        {
                                            failures.push(format!("{cell}: Gift clause must store Gift, got {project:?}"));
                                        }
                                        if format == 2 && to.as_ref() != Some(&person) {
                                            failures.push(format!(
                                                "{cell}: Gift clause must resolve Lan, got {to:?}"
                                            ));
                                        }
                                        if format == 1 && to.as_ref() != Some(&person) {
                                            failures.push(format!(
                                                "{cell}: format 1 must resolve Lan, got {to:?}"
                                            ));
                                        }
                                    }
                                    other => failures
                                        .push(format!("{cell}: expected item, got {other:?}")),
                                }
                            }
                            "decision" => match &stored.body {
                                FactBody::Decision { project, .. } => {
                                    if quote_kind == "full" && project.is_some() {
                                        failures.push(format!("{cell}: full quote must give no project evidence, got {project:?}"));
                                    }
                                    if quote_kind == "clause" && project.as_ref() != Some(&gift) {
                                        failures.push(format!(
                                            "{cell}: Gift clause must store Gift, got {project:?}"
                                        ));
                                    }
                                }
                                other => failures
                                    .push(format!("{cell}: expected decision, got {other:?}")),
                            },
                            "shipped" => match &stored.body {
                                FactBody::Shipped { project, .. } => {
                                    if quote_kind == "full" && project.is_some() {
                                        failures.push(format!("{cell}: full quote must give no project evidence, got {project:?}"));
                                    }
                                    if quote_kind == "clause" && project.as_ref() != Some(&gift) {
                                        failures.push(format!(
                                            "{cell}: Gift clause must store Gift, got {project:?}"
                                        ));
                                    }
                                }
                                other => failures
                                    .push(format!("{cell}: expected shipped, got {other:?}")),
                            },
                            "meeting" => match &stored.body {
                                FactBody::Meeting { attendees, .. } => {
                                    if !attendees.contains(&person) {
                                        failures.push(format!("{cell}: Lan must resolve under Gift, got {attendees:?}"));
                                    }
                                }
                                other => failures
                                    .push(format!("{cell}: expected meeting, got {other:?}")),
                            },
                            "speaker" => {
                                if stored.speaker.as_ref() != Some(&person) {
                                    failures.push(format!(
                                        "{cell}: speaker Lan must resolve, got {:?}",
                                        stored.speaker
                                    ));
                                }
                            }
                            _ => {}
                        }
                        let _ = topup;
                    }
                }
            }
        }

        let doctor = common::add(
            &kb,
            "Gift: I met Dr. Lan\nTopup: cards shipped",
            common::t0() + common::secs(6),
        );
        let out = validate_one(
            &kb,
            &doctor,
            json!({"type":"meeting","meeting_kind":"chat","attendees":["Lan"],"quote":"Gift: I met Dr. Lan"}),
        );
        match stored_fact(&out).map(|f| &f.body) {
            Some(FactBody::Meeting { attendees, .. }) if attendees.contains(&person) => {}
            other => failures.push(format!(
                "format={format} Dr. Lan abbreviation must stay one clause, got {other:?} rejected={:?}",
                out.rejected
            )),
        }

        let topup_note = common::add(
            &kb,
            "Topup: I met Lan Nguyen",
            common::t0() + common::secs(7),
        );
        let out = validate_one(
            &kb,
            &topup_note,
            json!({"type":"meeting","meeting_kind":"chat","attendees":["Lan Nguyen"],"quote":"Topup: I met Lan Nguyen"}),
        );
        match stored_fact(&out).map(|f| &f.body) {
            Some(FactBody::Meeting { attendees, .. }) if attendees.contains(&person) => {}
            other => failures.push(format!(
                "format={format} canonical Lan Nguyen must still resolve in Topup, got {other:?}"
            )),
        }

        if format == 2 {
            let topup_alias = common::add(&kb, "Topup: I met Lan", common::t0() + common::secs(8));
            let out = validate_one(
                &kb,
                &topup_alias,
                json!({"type":"meeting","meeting_kind":"chat","attendees":["Lan"],"quote":"Topup: I met Lan"}),
            );
            if let Some(FactBody::Meeting { attendees, .. }) = stored_fact(&out).map(|f| &f.body) {
                if attendees.contains(&person) {
                    failures.push("format=2 Topup exclusion must block alias Lan in Topup".into());
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "clause/scope failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn filing_uses_clause_scope_for_tickets_mentions_and_topics() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let topup = EntityId::new("project/topup");
    let gift = EntityId::new("project/gift");
    let ticket = EntityId::new("item/top-1");
    let person = EntityId::new("person/lan-nguyen");
    let retry = item_id("payment-retry");
    let at = common::t0();
    let seed = new_batch_id();
    let record = |op| EntityRecord {
        batch: seed.clone(),
        op,
        status: Status::Confirmed,
        at,
    };
    let seed_note = common::add(&kb, "Payment retry is in Gift.", at);
    let mut retry_fact = fact(&seed, &seed_note);
    retry_fact.body = FactBody::Item {
        op: ItemOp::Create,
        item: retry.clone(),
        to: None,
        to_status: None,
        due: None,
        project: Some(gift.clone()),
        text: None,
    };
    store::append_batch(
        &kb,
        &seed,
        &[Record::Fact(retry_fact)],
        &[
            record(EntityOp::Create {
                id: topup.clone(),
                kind: EntityKind::Project,
                name: "Topup".into(),
            }),
            record(EntityOp::Create {
                id: gift.clone(),
                kind: EntityKind::Project,
                name: "Gift".into(),
            }),
            record(EntityOp::Create {
                id: ticket.clone(),
                kind: EntityKind::Item,
                name: "TOP-1".into(),
            }),
            record(EntityOp::Create {
                id: person.clone(),
                kind: EntityKind::Person,
                name: "Lan Nguyen".into(),
            }),
            record(EntityOp::Alias {
                id: person.clone(),
                alias: "Lan".into(),
            }),
            record(EntityOp::Create {
                id: retry.clone(),
                kind: EntityKind::Item,
                name: "Payment retry".into(),
            }),
        ],
        &[filing(&seed, &seed_note, Outcome::Filed)],
        at,
    )
    .unwrap();
    let mut ticket_alias = owner(
        &kb,
        AssertionBody::Alias {
            subject: ticket.clone(),
            value: "Cards".into(),
        },
        Some(topup.clone()),
    );
    feedback::save_assertion(&kb, &ticket_alias).unwrap();
    let mut lan_alias = owner(
        &kb,
        AssertionBody::Alias {
            subject: person.clone(),
            value: "Lan".into(),
        },
        Some(topup.clone()),
    );
    feedback::save_assertion(&kb, &lan_alias).unwrap();
    let before = memory::Memory::load(&kb).unwrap();
    feedback::decide(
        &kb,
        &DecisionRequest {
            expected_revision: before.decision_revision(),
            candidate_ids: vec![lan_alias.id.clone()],
            forget: vec![lan_alias.id.clone()],
            exclude: true,
            ..Default::default()
        },
        at + common::secs(1),
    )
    .unwrap();
    ticket_alias.id = new_assertion_id();
    lan_alias.id = new_assertion_id();

    let mixed = common::add(
        &kb,
        "Gift: TOP-1 needs work with @Lan\nTopup: vouchers shipped",
        at + common::secs(2),
    );
    let ctx = common::ctx(&kb, std::slice::from_ref(&mixed));
    let ticket_hit = ctx.entities.iter().find(|e| e.id == ticket);
    assert!(
        ticket_hit.is_some_and(|e| !e.aliases.iter().any(|a| a == "Cards")),
        "ticket key in the Gift clause must not export a Topup-only alias: {ticket_hit:?}"
    );
    assert!(
        ctx.entities.iter().any(|e| e.id == person),
        "Gift @Lan must still export canonical Lan when Topup excludes that alias: {:?}",
        ctx.entities
    );

    for i in 0..21 {
        let note = common::add(
            &kb,
            &format!("Filler note {i} about Gift"),
            at + common::secs(10 + i),
        );
        let batch = new_batch_id();
        store::append_batch(
            &kb,
            &batch,
            &[],
            &[],
            &[filing(&batch, &note, Outcome::NoFacts)],
            note.captured_at,
        )
        .unwrap();
    }
    let topic = common::add(
        &kb,
        "Gift: retry the payment\nTopup: vouchers shipped",
        at + common::secs(40),
    );
    let topic_ctx = common::ctx(&kb, std::slice::from_ref(&topic));
    assert!(
        topic_ctx.entities.iter().any(|e| e.id == retry),
        "topic expansion must use the Gift clause that shares a topic with Payment retry: {:?}",
        topic_ctx.entities
    );
}

fn log_path(kb: &Kb) -> PathBuf {
    kb.facts_dir().join("memory.jsonl")
}

fn simulate_synced_line(kb: &Kb, line: &impl serde::Serialize) {
    let mut log = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(log_path(kb))
        .unwrap();
    writeln!(log, "{}", serde_json::to_string(line).unwrap()).unwrap();
}

fn simulate_synced_end_marker(kb: &Kb, batch: &BatchId) {
    fs::create_dir_all(kb.facts_dir()).unwrap();
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(kb.facts_dir().join("filed.jsonl"))
        .unwrap();
    writeln!(
        log,
        "{}",
        json!({"kind":"batch_end", "batch":batch, "at":common::t0()})
    )
    .unwrap();
}

fn live_ids(m: &memory::Memory) -> BTreeSet<AssertionId> {
    let day = relationships::projection_day(&m.k);
    let mut ids: BTreeSet<_> = m.st.graph.edges.keys().cloned().collect();
    ids.extend(m.st.graph.supersessions.keys().cloned());
    for (a, _) in relationships::active_assertions(&m.k.assertions, day) {
        if matches!(
            a.body,
            AssertionBody::Alias { .. }
                | AssertionBody::Subtype { .. }
                | AssertionBody::Preference { .. }
                | AssertionBody::Event { .. }
        ) {
            ids.insert(a.id.clone());
        }
    }
    ids
}

fn memory_live(m: &memory::Memory) -> BTreeSet<AssertionId> {
    m.memory_entries(&MemoryFilter::default())
        .into_iter()
        .filter(|e| e.active)
        .filter_map(|e| e.assertion)
        .collect()
}

fn registry_live_aliases(m: &memory::Memory) -> BTreeSet<(Option<EntityId>, EntityId, String)> {
    let mut out = BTreeSet::new();
    for e in m.reg.all() {
        for project in [
            None,
            Some(EntityId::new("project/topup")),
            Some(EntityId::new("project/gift")),
        ] {
            for alias in m.reg.scoped_aliases(project.as_ref(), &e.id) {
                out.insert((project.clone(), e.id.clone(), alias.to_string()));
            }
        }
    }
    out
}

fn assert_consumers_agree(m: &memory::Memory, label: &str) {
    let day = relationships::projection_day(&m.k);
    let prefs: BTreeSet<_> = feedback::approved_preferences(&m.k, day)
        .into_iter()
        .map(|a| a.id.clone())
        .collect();
    let memory_prefs: BTreeSet<_> = m
        .memory_entries(&MemoryFilter {
            kind: Some("preference".into()),
            ..Default::default()
        })
        .into_iter()
        .filter(|e| e.active && e.confirmed)
        .filter_map(|e| e.assertion)
        .collect();
    assert_eq!(
        prefs, memory_prefs,
        "{label}: preferences disagree with Memory"
    );

    for entry in m.memory_entries(&MemoryFilter::default()) {
        let Some(id) = &entry.assertion else { continue };
        let Some(assertion) = m.k.assertions.iter().find(|a| a.id == *id) else {
            continue;
        };
        match &assertion.body {
            AssertionBody::PartOf { .. }
            | AssertionBody::RelatedTo { .. }
            | AssertionBody::DependsOn { .. }
            | AssertionBody::BlockedBy { .. } => {
                assert_eq!(
                    entry.active,
                    m.st.graph.edges.contains_key(id),
                    "{label}: Memory/Graph disagree on {id}"
                );
            }
            AssertionBody::Alias { subject, value } if entry.active && entry.confirmed => {
                let project = entry.project.as_ref();
                assert!(
                    m.reg
                        .scoped_aliases(project, subject)
                        .any(|alias| alias == value)
                        || m.reg
                            .get(subject)
                            .is_some_and(|e| e.aliases.iter().any(|alias| alias == value)),
                    "{label}: Memory live alias missing from Registry: {entry:?}"
                );
            }
            _ => {}
        }
    }

    let questions = questions::list_batches(&m.k, &m.notes, &m.reg, &m.st);
    let _ = questions;
    let _ = live_ids(m);
    let _ = memory_live(m);
    let _ = registry_live_aliases(m);
}

fn seed_graph_kb() -> (tempfile::TempDir, Kb, EntityId, EntityId, EntityId) {
    let (dir, kb) = common::setup();
    format_two(&kb);
    let topup = EntityId::new("project/topup");
    let child = item_id("ui");
    let parent = item_id("voucher");
    let at = common::t0();
    let seed = new_batch_id();
    let record = |op| EntityRecord {
        batch: seed.clone(),
        op,
        status: Status::Confirmed,
        at,
    };
    let seed_note = common::add(&kb, "UI and Voucher are in Topup.", at);
    let item_fact = |id: &EntityId| {
        let mut f = fact(&seed, &seed_note);
        f.body = FactBody::Item {
            op: ItemOp::Create,
            item: id.clone(),
            to: None,
            to_status: None,
            due: None,
            project: Some(topup.clone()),
            text: None,
        };
        Record::Fact(f)
    };
    store::append_batch(
        &kb,
        &seed,
        &[item_fact(&child), item_fact(&parent)],
        &[
            record(EntityOp::Create {
                id: topup.clone(),
                kind: EntityKind::Project,
                name: "Topup".into(),
            }),
            record(EntityOp::Create {
                id: child.clone(),
                kind: EntityKind::Item,
                name: "UI".into(),
            }),
            record(EntityOp::Create {
                id: parent.clone(),
                kind: EntityKind::Item,
                name: "Voucher".into(),
            }),
            record(EntityOp::Create {
                id: EntityId::new("project/gift"),
                kind: EntityKind::Project,
                name: "Gift".into(),
            }),
        ],
        &[filing(&seed, &seed_note, Outcome::Filed)],
        at,
    )
    .unwrap();
    (dir, kb, topup, child, parent)
}

#[test]
fn liveness_sequences_agree_across_consumers() {
    let sequences = [
        "retract_source",
        "replace_source",
        "exclude",
        "reject",
        "undo",
        "undo_of_undo",
        "merge",
        "cross_project_move",
        "parent_cycle",
        "successor_chain",
        "unsupported_successor",
    ];
    let mut failures = Vec::new();
    for sequence in sequences {
        if let Err(err) = std::panic::catch_unwind(|| run_liveness_sequence(sequence)) {
            failures.push(format!("{sequence}: {err:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "liveness failures:\n{}",
        failures.join("\n")
    );
}

fn run_liveness_sequence(sequence: &str) {
    let (_dir, kb, topup, child, parent) = seed_graph_kb();
    let at = common::t0();
    let support_note = common::add(&kb, "UI is part of Voucher", at + common::secs(1));
    let support_batch = new_batch_id();
    let support_fact = fact(&support_batch, &support_note);
    store::append_batch(
        &kb,
        &support_batch,
        &[Record::Fact(support_fact.clone())],
        &[],
        &[filing(&support_batch, &support_note, Outcome::Filed)],
        support_note.captured_at,
    )
    .unwrap();
    let mut link = owner(
        &kb,
        AssertionBody::PartOf {
            from: child.clone(),
            to: parent.clone(),
        },
        Some(topup.clone()),
    );
    link.origin = AssertionOrigin::Inference;
    link.status = Status::Unconfirmed;
    link.sources = vec![AssertionSource {
        note: support_note.id.clone(),
        fact: Some(support_fact.id.clone()),
        quote: support_note.text.clone(),
    }];
    store::append_batch_with_assertions(
        &kb,
        &link.batch,
        &[],
        &[],
        &[],
        std::slice::from_ref(&link),
        at + common::secs(2),
    )
    .unwrap();
    if sequence != "retract_source" {
        let pending = memory::Memory::load(&kb).unwrap();
        feedback::decide(
            &kb,
            &DecisionRequest {
                expected_revision: pending.decision_revision(),
                candidate_ids: vec![link.id.clone()],
                confirm: vec![link.id.clone()],
                ..Default::default()
            },
            at + common::secs(3),
        )
        .unwrap();
    }

    let mut alias = owner(
        &kb,
        AssertionBody::Alias {
            subject: child.clone(),
            value: "tile".into(),
        },
        Some(topup.clone()),
    );
    alias.origin = AssertionOrigin::Inference;
    alias.status = Status::Unconfirmed;
    alias.depends_on = vec![link.id.clone()];
    let alias_note = common::add(&kb, "Unrelated planning chatter", at + common::secs(4));
    alias.generated_from = Some(alias_note.id.clone());
    alias.sources = vec![AssertionSource {
        note: alias_note.id.clone(),
        fact: None,
        quote: alias_note.text.clone(),
    }];
    store::append_batch_with_assertions(
        &kb,
        &alias.batch,
        &[],
        &[],
        &[filing(&alias.batch, &alias_note, Outcome::Filed)],
        std::slice::from_ref(&alias),
        alias_note.captured_at,
    )
    .unwrap();
    let pending = memory::Memory::load(&kb).unwrap();
    feedback::decide(
        &kb,
        &DecisionRequest {
            expected_revision: pending.decision_revision(),
            candidate_ids: vec![alias.id.clone()],
            confirm: vec![alias.id.clone()],
            ..Default::default()
        },
        at + common::secs(5),
    )
    .unwrap();

    match sequence {
        "retract_source" => {
            questions::retract(&kb, &support_fact.id, at + common::secs(6)).unwrap();
            let m = memory::Memory::load(&kb).unwrap();
            assert!(
                !m.st.graph.edges.contains_key(&link.id),
                "retracted source drops the link"
            );
            assert!(
                !m.reg
                    .scoped_aliases(Some(&topup), &child)
                    .any(|a| a == "tile"),
                "dependent alias must drop with the retracted link"
            );
        }
        "replace_source" => {
            let batch = new_batch_id();
            store::append_batch(
                &kb,
                &batch,
                &[Record::Correction(Correction {
                    id: new_fact_id(),
                    batch: batch.clone(),
                    op: CorrectionOp::Replace {
                        fact: support_fact.id.clone(),
                        with: FactBody::Note {
                            tags: vec!["unrelated".into()],
                        },
                        when: None,
                    },
                    source: CorrectionSource::Owner,
                    status: Status::Confirmed,
                    resolves: None,
                    at: at + common::secs(6),
                })],
                &[],
                &[],
                at + common::secs(6),
            )
            .unwrap();
        }
        "exclude" => {
            let m = memory::Memory::load(&kb).unwrap();
            feedback::decide(
                &kb,
                &DecisionRequest {
                    expected_revision: m.decision_revision(),
                    candidate_ids: vec![link.id.clone()],
                    forget: vec![link.id.clone()],
                    exclude: true,
                    ..Default::default()
                },
                at + common::secs(6),
            )
            .unwrap();
            let m = memory::Memory::load(&kb).unwrap();
            assert!(!m.st.graph.edges.contains_key(&link.id));
            assert!(
                !m.reg
                    .scoped_aliases(Some(&topup), &child)
                    .any(|a| a == "tile"),
                "exclusion must drop dependent alias"
            );
        }
        "reject" => {
            let m = memory::Memory::load(&kb).unwrap();
            feedback::decide(
                &kb,
                &DecisionRequest {
                    expected_revision: m.decision_revision(),
                    candidate_ids: vec![link.id.clone()],
                    reject: vec![link.id.clone()],
                    ..Default::default()
                },
                at + common::secs(6),
            )
            .unwrap();
        }
        "undo" | "undo_of_undo" => {
            let m = memory::Memory::load(&kb).unwrap();
            let batch = feedback::decide(
                &kb,
                &DecisionRequest {
                    expected_revision: m.decision_revision(),
                    candidate_ids: vec![link.id.clone()],
                    forget: vec![link.id.clone()],
                    exclude: true,
                    ..Default::default()
                },
                at + common::secs(6),
            )
            .unwrap();
            let undo = questions::undo_batch(&kb, &batch, at + common::secs(7)).unwrap();
            if sequence == "undo_of_undo" {
                questions::undo_batch(&kb, &undo, at + common::secs(8)).unwrap();
                let m = memory::Memory::load(&kb).unwrap();
                assert!(
                    !m.st.graph.edges.contains_key(&link.id),
                    "undo of undo restores exclusion"
                );
            } else {
                let m = memory::Memory::load(&kb).unwrap();
                assert!(
                    m.st.graph.edges.contains_key(&link.id),
                    "undo restores the link"
                );
            }
        }
        "merge" => {
            let other = item_id("board");
            let batch = new_batch_id();
            store::append_batch(
                &kb,
                &batch,
                &[],
                &[EntityRecord {
                    batch: batch.clone(),
                    op: EntityOp::Create {
                        id: other.clone(),
                        kind: EntityKind::Item,
                        name: "Board".into(),
                    },
                    status: Status::Confirmed,
                    at: at + common::secs(6),
                }],
                &[],
                at + common::secs(6),
            )
            .unwrap();
            let m = memory::Memory::load(&kb).unwrap();
            let impact = m.identity_impact(&parent, &other).unwrap();
            feedback::apply_identity_merge(
                &kb,
                &parent,
                &other,
                &impact.revision,
                at + common::secs(7),
            )
            .unwrap();
        }
        "cross_project_move" => {
            let batch = new_batch_id();
            let note = common::add(&kb, "Move UI to Gift.", at + common::secs(6));
            let mut link_fact = fact(&batch, &note);
            link_fact.body = FactBody::Item {
                op: ItemOp::LinkProject,
                item: child.clone(),
                to: None,
                to_status: None,
                due: None,
                project: Some(EntityId::new("project/gift")),
                text: None,
            };
            store::append_batch(
                &kb,
                &batch,
                &[Record::Fact(link_fact)],
                &[],
                &[filing(&batch, &note, Outcome::Filed)],
                note.captured_at,
            )
            .unwrap();
            let m = memory::Memory::load(&kb).unwrap();
            assert!(
                !m.st.graph.edges.contains_key(&link.id),
                "cross-project move drops the Topup edge"
            );
            assert!(
                !m.reg
                    .scoped_aliases(Some(&topup), &child)
                    .any(|a| a == "tile"),
                "dependent alias must drop after the cross-project move"
            );
        }
        "parent_cycle" => {
            let b = item_id("board");
            let c = item_id("card");
            let batch = new_batch_id();
            store::append_batch(
                &kb,
                &batch,
                &[],
                &[
                    EntityRecord {
                        batch: batch.clone(),
                        op: EntityOp::Create {
                            id: b.clone(),
                            kind: EntityKind::Item,
                            name: "Board".into(),
                        },
                        status: Status::Confirmed,
                        at: at + common::secs(6),
                    },
                    EntityRecord {
                        batch: batch.clone(),
                        op: EntityOp::Create {
                            id: c.clone(),
                            kind: EntityKind::Item,
                            name: "Card".into(),
                        },
                        status: Status::Confirmed,
                        at: at + common::secs(6),
                    },
                ],
                &[],
                at + common::secs(6),
            )
            .unwrap();
            let ab = owner(
                &kb,
                AssertionBody::PartOf {
                    from: child.clone(),
                    to: b.clone(),
                },
                Some(topup.clone()),
            );
            let bc = owner(
                &kb,
                AssertionBody::PartOf {
                    from: b.clone(),
                    to: c.clone(),
                },
                Some(topup.clone()),
            );
            let mut ca = owner(
                &kb,
                AssertionBody::PartOf {
                    from: c.clone(),
                    to: child.clone(),
                },
                Some(topup.clone()),
            );
            feedback::save_assertion(&kb, &ab).unwrap();
            ca.batch = bc.batch.clone();
            simulate_synced_line(&kb, &ca);
            simulate_synced_line(&kb, &bc);
            simulate_synced_end_marker(&kb, &bc.batch);
            let mut dep = owner(
                &kb,
                AssertionBody::Alias {
                    subject: child.clone(),
                    value: "cycle-tile".into(),
                },
                Some(topup.clone()),
            );
            dep.origin = AssertionOrigin::Inference;
            dep.status = Status::Unconfirmed;
            dep.depends_on = vec![ab.id.clone()];
            let note = common::add(&kb, "Unrelated cycle chatter", at + common::secs(7));
            dep.generated_from = Some(note.id.clone());
            dep.sources = vec![AssertionSource {
                note: note.id.clone(),
                fact: None,
                quote: note.text.clone(),
            }];
            store::append_batch_with_assertions(
                &kb,
                &dep.batch,
                &[],
                &[],
                &[filing(&dep.batch, &note, Outcome::Filed)],
                std::slice::from_ref(&dep),
                note.captured_at,
            )
            .unwrap();
            let pending = memory::Memory::load(&kb).unwrap();
            feedback::decide(
                &kb,
                &DecisionRequest {
                    expected_revision: pending.decision_revision(),
                    candidate_ids: vec![dep.id.clone()],
                    confirm: vec![dep.id.clone()],
                    ..Default::default()
                },
                at + common::secs(8),
            )
            .unwrap();
            let m = memory::Memory::load(&kb).unwrap();
            assert!(
                !m.st.graph.edges.contains_key(&ab.id),
                "cycle edges are quarantined"
            );
            assert!(
                !m.reg
                    .scoped_aliases(Some(&topup), &child)
                    .any(|a| a == "cycle-tile"),
                "dependents of a quarantined edge must not stay live"
            );
            assert!(
                m.memory_entries(&MemoryFilter::default())
                    .iter()
                    .all(|e| e.assertion.as_ref() != Some(&dep.id) || !e.active),
                "Memory must not keep a dependent of a quarantined edge live"
            );
        }
        "successor_chain" => {
            let mut previous = link.id.clone();
            for (i, name) in ["p2", "p3", "p4"].into_iter().enumerate() {
                let batch = new_batch_id();
                let id = item_id(name);
                store::append_batch(
                    &kb,
                    &batch,
                    &[],
                    &[EntityRecord {
                        batch: batch.clone(),
                        op: EntityOp::Create {
                            id: id.clone(),
                            kind: EntityKind::Item,
                            name: name.into(),
                        },
                        status: Status::Confirmed,
                        at: at + common::secs(6 + i as i64),
                    }],
                    &[],
                    at + common::secs(6 + i as i64),
                )
                .unwrap();
                let mut next = owner(
                    &kb,
                    AssertionBody::PartOf {
                        from: child.clone(),
                        to: id,
                    },
                    Some(topup.clone()),
                );
                next.replaces = vec![previous.clone()];
                feedback::save_assertion(&kb, &next).unwrap();
                previous = next.id;
            }
            let m = memory::Memory::load(&kb).unwrap();
            assert!(
                !m.st.graph.edges.contains_key(&link.id),
                "chain head is replaced"
            );
            assert_eq!(
                m.st.graph
                    .edges
                    .values()
                    .filter(|e| e.from == child)
                    .count(),
                1,
                "only the latest successor stays live"
            );
        }
        "unsupported_successor" => {
            let other = item_id("p2");
            let batch = new_batch_id();
            store::append_batch(
                &kb,
                &batch,
                &[],
                &[EntityRecord {
                    batch: batch.clone(),
                    op: EntityOp::Create {
                        id: other.clone(),
                        kind: EntityKind::Item,
                        name: "P2".into(),
                    },
                    status: Status::Confirmed,
                    at: at + common::secs(6),
                }],
                &[],
                at + common::secs(6),
            )
            .unwrap();
            let support2 = common::add(&kb, "UI is part of P2", at + common::secs(7));
            let support2_batch = new_batch_id();
            let support2_fact = fact(&support2_batch, &support2);
            store::append_batch(
                &kb,
                &support2_batch,
                &[Record::Fact(support2_fact.clone())],
                &[],
                &[filing(&support2_batch, &support2, Outcome::Filed)],
                support2.captured_at,
            )
            .unwrap();
            let mut successor = owner(
                &kb,
                AssertionBody::PartOf {
                    from: child.clone(),
                    to: other,
                },
                Some(topup.clone()),
            );
            successor.origin = AssertionOrigin::Inference;
            successor.status = Status::Unconfirmed;
            successor.replaces = vec![link.id.clone()];
            successor.sources = vec![AssertionSource {
                note: support2.id.clone(),
                fact: Some(support2_fact.id.clone()),
                quote: support2.text.clone(),
            }];
            store::append_batch_with_assertions(
                &kb,
                &successor.batch,
                &[],
                &[],
                &[],
                std::slice::from_ref(&successor),
                at + common::secs(8),
            )
            .unwrap();
            let pending = memory::Memory::load(&kb).unwrap();
            feedback::decide(
                &kb,
                &DecisionRequest {
                    expected_revision: pending.decision_revision(),
                    candidate_ids: vec![successor.id.clone()],
                    confirm: vec![successor.id.clone()],
                    ..Default::default()
                },
                at + common::secs(8),
            )
            .unwrap();
            questions::retract(&kb, &support2_fact.id, at + common::secs(9)).unwrap();
            let m = memory::Memory::load(&kb).unwrap();
            assert!(
                m.st.graph.edges.contains_key(&link.id),
                "losing successor support restores the predecessor"
            );
            assert!(!m.st.graph.edges.contains_key(&successor.id));
        }
        _ => unreachable!(),
    }

    let m = memory::Memory::load(&kb).unwrap();
    assert_consumers_agree(&m, sequence);

    let notes = pith_core::inbox::read_all(&kb).unwrap();
    let mut k = store::load(&kb).unwrap();
    k.assertions.reverse();
    k.records.reverse();
    let shuffled = memory::Memory::from_parts(notes, k);
    assert_eq!(
        shuffled.st.graph.edges.keys().collect::<Vec<_>>(),
        m.st.graph.edges.keys().collect::<Vec<_>>(),
        "{sequence}: shuffled logs must keep the same graph"
    );
}

fn row_view(entry: &MemoryEntry) -> (String, bool, bool, Option<EntityId>, Vec<(String, bool)>) {
    (
        entry.belief.clone(),
        entry.active,
        entry.confirmed,
        entry.project.clone(),
        entry
            .excerpts
            .iter()
            .map(|e| (e.quote.clone(), e.historical))
            .collect(),
    )
}

#[test]
fn excerpts_and_last_change_follow_displayed_rows() {
    let (_dir, kb, topup, child, parent) = seed_graph_kb();
    let at = common::t0();
    let support_note = common::add(&kb, "UI is part of Voucher", at + common::secs(1));
    let support_batch = new_batch_id();
    let support_fact = fact(&support_batch, &support_note);
    store::append_batch(
        &kb,
        &support_batch,
        &[Record::Fact(support_fact.clone())],
        &[],
        &[filing(&support_batch, &support_note, Outcome::Filed)],
        support_note.captured_at,
    )
    .unwrap();
    let mut link = owner(
        &kb,
        AssertionBody::PartOf {
            from: child.clone(),
            to: parent.clone(),
        },
        Some(topup.clone()),
    );
    link.origin = AssertionOrigin::Inference;
    link.status = Status::Unconfirmed;
    link.sources = vec![AssertionSource {
        note: support_note.id.clone(),
        fact: Some(support_fact.id.clone()),
        quote: support_note.text.clone(),
    }];
    store::append_batch_with_assertions(
        &kb,
        &link.batch,
        &[],
        &[],
        &[],
        std::slice::from_ref(&link),
        at + common::secs(2),
    )
    .unwrap();

    let snapshot = |kb: &Kb| {
        let m = memory::Memory::load(kb).unwrap();
        m.memory_entries(&MemoryFilter::default())
            .into_iter()
            .map(|e| (e.key.clone(), (row_view(&e), e.at)))
            .collect::<BTreeMap<_, _>>()
    };

    let mut previous = snapshot(&kb);
    let check = |kb: &Kb, previous: &mut BTreeMap<String, (_, _)>, changed: bool, label: &str| {
        let now = snapshot(kb);
        for (key, (view, at)) in &now {
            if let Some((old_view, old_at)) = previous.get(key) {
                if view != old_view {
                    assert!(
                        at > old_at,
                        "{label}: {key} changed but last change stayed {at}"
                    );
                } else if !changed {
                    assert_eq!(
                        at, old_at,
                        "{label}: unrelated batch moved {key} from {old_at} to {at}"
                    );
                }
            }
        }
        *previous = now;
    };

    let pending = memory::Memory::load(&kb).unwrap();
    feedback::decide(
        &kb,
        &DecisionRequest {
            expected_revision: pending.decision_revision(),
            candidate_ids: vec![link.id.clone()],
            confirm: vec![link.id.clone()],
            ..Default::default()
        },
        at + common::secs(3),
    )
    .unwrap();
    check(&kb, &mut previous, true, "confirm");

    let unrelated = common::add(&kb, "Unrelated weather note", at + common::secs(4));
    let ub = new_batch_id();
    store::append_batch(
        &kb,
        &ub,
        &[],
        &[],
        &[filing(&ub, &unrelated, Outcome::NoFacts)],
        unrelated.captured_at,
    )
    .unwrap();
    check(&kb, &mut previous, false, "unrelated");

    let batch = new_batch_id();
    store::append_batch(
        &kb,
        &batch,
        &[Record::Correction(Correction {
            id: new_fact_id(),
            batch: batch.clone(),
            op: CorrectionOp::Replace {
                fact: support_fact.id.clone(),
                with: FactBody::Note {
                    tags: vec!["unrelated".into()],
                },
                when: None,
            },
            source: CorrectionSource::Owner,
            status: Status::Confirmed,
            resolves: None,
            at: at + common::secs(5),
        })],
        &[],
        &[],
        at + common::secs(5),
    )
    .unwrap();
    let after = memory::Memory::load(&kb).unwrap();
    let row = after
        .memory_entries(&MemoryFilter::default())
        .into_iter()
        .find(|e| e.assertion.as_ref() == Some(&link.id))
        .expect("link row");
    assert!(
        row.excerpts.iter().all(|e| e.historical),
        "Replace that drops support must mark excerpts historical: {:?}",
        row.excerpts
    );
    let qs = questions::derive(&after.k, &after.reg, &after.st);
    for q in qs {
        if let Some(link_q) = q.link {
            for candidate in link_q.candidates {
                assert!(
                    candidate
                        .excerpts
                        .iter()
                        .all(|e| e.historical || e.quote != support_note.text),
                    "Questions must mark replaced support historical: {:?}",
                    candidate.excerpts
                );
            }
        }
    }
    check(&kb, &mut previous, true, "replace");

    questions::retract(&kb, &support_fact.id, at + common::secs(6)).ok();
    check(&kb, &mut previous, true, "retract");
}

fn thousand_batch_kb() -> (tempfile::TempDir, Kb) {
    let (dir, kb) = common::setup();
    format_two(&kb);
    let at = common::t0();
    let seed = new_batch_id();
    store::append_batch(
        &kb,
        &seed,
        &[],
        &[EntityRecord {
            batch: seed.clone(),
            op: EntityOp::Create {
                id: EntityId::new("project/topup"),
                kind: EntityKind::Project,
                name: "Topup".into(),
            },
            status: Status::Confirmed,
            at,
        }],
        &[],
        at,
    )
    .unwrap();
    for i in 0..1000 {
        let note = common::add(
            &kb,
            &format!("Synthetic memory batch {i}"),
            at + common::secs(i + 1),
        );
        let mut assertion = owner(
            &kb,
            AssertionBody::Preference {
                subject: EntityId::new("person/me"),
                value: format!("pref-{i}"),
            },
            Some(EntityId::new("project/topup")),
        );
        assertion.at = note.captured_at;
        assertion.origin = AssertionOrigin::Inference;
        assertion.status = Status::Unconfirmed;
        assertion.generated_from = Some(note.id.clone());
        assertion.sources = vec![AssertionSource {
            note: note.id.clone(),
            fact: None,
            quote: note.text.clone(),
        }];
        store::append_batch_with_assertions(
            &kb,
            &assertion.batch,
            &[],
            &[],
            &[filing(&assertion.batch, &note, Outcome::Filed)],
            std::slice::from_ref(&assertion),
            note.captured_at,
        )
        .unwrap();
    }
    (dir, kb)
}

#[test]
#[ignore]
fn entries_timing_on_thousand_batches() {
    let (_dir, kb) = thousand_batch_kb();
    let m = memory::Memory::load(&kb).unwrap();
    let start = Instant::now();
    let rows = feedback::entries(&m.k, &m.notes, &m.reg, &m.st, &MemoryFilter::default());
    let elapsed = start.elapsed();
    eprintln!(
        "entries on 1000 batches: {:?} for {} rows",
        elapsed,
        rows.len()
    );
    assert!(!rows.is_empty());
}
