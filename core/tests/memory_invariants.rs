mod common;

use pith_core::ask::{Mode, QueryPlan};
use pith_core::assertions::{
    Assertion, AssertionBody, AssertionOrigin, AssertionSource, DecisionAction, EventBasis,
    EventRole, VERSION,
};
use pith_core::config::Config;
use pith_core::entities::{EntityKind, EntityOp, EntityRecord};
use pith_core::extract::{self, ExtractOutput};
use pith_core::feedback::{self, DecisionRequest, MemoryEntry, MemoryFilter};
use pith_core::ids::{
    new_assertion_id, new_batch_id, new_fact_id, AssertionId, BatchId, EntityId, FactId,
};
use pith_core::inbox::Note;
use pith_core::index::{self, Index};
use pith_core::kb::Kb;
use pith_core::memory;
use pith_core::questions;
use pith_core::records::{
    Correction, CorrectionOp, CorrectionSource, Fact, FactBody, FiledLine, ItemOp, ItemStatus,
    Outcome, Record, Status, When,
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
    } else {
        fs::write(kb.facts_root().join("FORMAT"), "1\n").unwrap();
    }
    let harbor = EntityId::new("project/harbor");
    let meadow = EntityId::new("project/meadow");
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
                id: harbor.clone(),
                kind: EntityKind::Project,
                name: "Harbor".into(),
            }),
            record(EntityOp::Create {
                id: meadow.clone(),
                kind: EntityKind::Project,
                name: "Meadow".into(),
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
            Some(harbor.clone()),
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
    (harbor, meadow, person)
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

fn clause_text(body: &str, sep: &str, order_meadow_first: bool) -> (String, String) {
    let meadow = format!("Meadow: {body}");
    let harbor = "Harbor: cards shipped".to_string();
    let note = if order_meadow_first {
        format!("{meadow}{sep}{harbor}")
    } else {
        format!("{harbor}{sep}{meadow}")
    };
    let meadow_clause = if order_meadow_first && (sep == ". " || sep == "! " || sep == "? ") {
        format!("{meadow}{}", sep.trim())
    } else {
        meadow
    };
    (note, meadow_clause)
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
        let (_harbor, meadow, person) = seed_projects_and_lan(&kb, format);
        for sep in separators {
            for quote_kind in quotes {
                for fact_type in facts {
                    for meadow_first in orders {
                        let body = match fact_type {
                            "item" => "assign cards to Lan",
                            "decision" => "ship the cards",
                            "shipped" => "cards shipped from Meadow",
                            "meeting" => "I met Lan",
                            "speaker" => "cards shipped",
                            _ => unreachable!(),
                        };
                        let (plain, meadow_clause) = clause_text(body, sep, meadow_first);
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
                            meadow_clause.clone()
                        };
                        let note = common::add(&kb, &note_text, common::t0() + common::secs(5));
                        let payload = match fact_type {
                            "item" => json!({
                                "type": "item", "op": "assign", "item": "cards", "to": "Lan",
                                "project": "Meadow", "quote": quote
                            }),
                            "decision" => json!({
                                "type": "decision", "op": "make", "text": "ship the cards",
                                "project": "Meadow", "quote": quote
                            }),
                            "shipped" => json!({
                                "type": "shipped", "what": "cards",
                                "project": "Meadow", "quote": quote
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
                            "format={format} sep={sep:?} quote={quote_kind} fact={fact_type} meadow_first={meadow_first}"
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
                                        if quote_kind == "full" && project.as_ref() == Some(&meadow) {
                                            failures.push(format!("{cell}: full quote stored Meadow from mixed clauses: {project:?}"));
                                        }
                                        if quote_kind == "clause" && project.as_ref() != Some(&meadow)
                                        {
                                            failures.push(format!("{cell}: Meadow clause must store Meadow, got {project:?}"));
                                        }
                                        if format == 2 && to.as_ref() != Some(&person) {
                                            failures.push(format!(
                                                "{cell}: Meadow clause must resolve Lan, got {to:?}"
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
                                    if quote_kind == "clause" && project.as_ref() != Some(&meadow) {
                                        failures.push(format!(
                                            "{cell}: Meadow clause must store Meadow, got {project:?}"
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
                                    if quote_kind == "clause" && project.as_ref() != Some(&meadow) {
                                        failures.push(format!(
                                            "{cell}: Meadow clause must store Meadow, got {project:?}"
                                        ));
                                    }
                                }
                                other => failures
                                    .push(format!("{cell}: expected shipped, got {other:?}")),
                            },
                            "meeting" => match &stored.body {
                                FactBody::Meeting { attendees, .. } => {
                                    if !attendees.contains(&person) {
                                        failures.push(format!("{cell}: Lan must resolve under Meadow, got {attendees:?}"));
                                    }
                                }
                                other => failures
                                    .push(format!("{cell}: expected meeting, got {other:?}")),
                            },
                            "speaker" if stored.speaker.as_ref() != Some(&person) => {
                                failures.push(format!(
                                    "{cell}: speaker Lan must resolve, got {:?}",
                                    stored.speaker
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        let doctor = common::add(
            &kb,
            "Meadow: I met Dr. Lan\nHarbor: cards shipped",
            common::t0() + common::secs(6),
        );
        let out = validate_one(
            &kb,
            &doctor,
            json!({"type":"meeting","meeting_kind":"chat","attendees":["Lan"],"quote":"Meadow: I met Dr. Lan"}),
        );
        match stored_fact(&out).map(|f| &f.body) {
            Some(FactBody::Meeting { attendees, .. }) if attendees.contains(&person) => {}
            other => failures.push(format!(
                "format={format} Dr. Lan abbreviation must stay one clause, got {other:?} rejected={:?}",
                out.rejected
            )),
        }

        let harbor_note = common::add(
            &kb,
            "Harbor: I met Lan Nguyen",
            common::t0() + common::secs(7),
        );
        let out = validate_one(
            &kb,
            &harbor_note,
            json!({"type":"meeting","meeting_kind":"chat","attendees":["Lan Nguyen"],"quote":"Harbor: I met Lan Nguyen"}),
        );
        match stored_fact(&out).map(|f| &f.body) {
            Some(FactBody::Meeting { attendees, .. }) if attendees.contains(&person) => {}
            other => failures.push(format!(
                "format={format} canonical Lan Nguyen must still resolve in Harbor, got {other:?}"
            )),
        }

        if format == 2 {
            let harbor_alias = common::add(&kb, "Harbor: I met Lan", common::t0() + common::secs(8));
            let out = validate_one(
                &kb,
                &harbor_alias,
                json!({"type":"meeting","meeting_kind":"chat","attendees":["Lan"],"quote":"Harbor: I met Lan"}),
            );
            if let Some(FactBody::Meeting { attendees, .. }) = stored_fact(&out).map(|f| &f.body) {
                if attendees.contains(&person) {
                    failures.push("format=2 Harbor exclusion must block alias Lan in Harbor".into());
                }
            }
        }

        // Full quote whose naming clause excludes the alias. Format 2 rejects
        // multi-clause quotes at the event gate, so person resolution is unreachable
        // there. Format 1 has no scoped identity, so a Harbor exclusion cannot apply.
        let excluded_note = common::add(
            &kb,
            "Harbor: I met Lan\nMeadow: cards shipped",
            common::t0() + common::secs(9),
        );
        let excluded_out = validate_one(
            &kb,
            &excluded_note,
            json!({
                "type":"meeting","meeting_kind":"chat","attendees":["Lan"],
                "quote":"Harbor: I met Lan\nMeadow: cards shipped"
            }),
        );
        let excluded_reject = excluded_out
            .rejected
            .iter()
            .any(|(_, why)| why.contains("quote spans more than one event clause"));
        if format == 2 {
            if !excluded_reject {
                failures.push(format!(
                    "format=2 excluded-alias full quote must be rejected by the event gate, got {excluded_out:?}"
                ));
            }
        } else if excluded_reject {
            failures.push("format=1 excluded-alias full quote must not hit the format 2 event gate".into());
        } else {
            match stored_fact(&excluded_out).map(|f| &f.body) {
                Some(FactBody::Meeting { attendees, .. }) if attendees.contains(&person) => {}
                other => failures.push(format!(
                    "format=1 excluded-alias full quote still resolves Lan because format 1 has no scoped exclusion, got {other:?}"
                )),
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
fn separator_month_and_initial_rows() {
    let separators = [
        "Meadow: fix shipped in May. Harbor: meeting notes",
        "Meadow: fix shipped in Dec. Harbor: meeting notes",
        "Meadow: we picked plan B. Harbor: meeting notes",
    ];
    let facts = ["item", "decision", "shipped", "meeting", "speaker"];
    let formats = [1u32, 2];
    let mut failures = Vec::new();
    for format in formats {
        let (_dir, kb) = common::setup();
        let (harbor, meadow, _person) = seed_projects_and_lan(&kb, format);
        for note_text in separators {
            for fact_type in facts {
                let note = common::add(&kb, note_text, common::t0() + common::secs(5));
                let payload = match fact_type {
                    "item" => json!({
                        "type": "item", "op": "create", "item": "cards",
                        "project": "Harbor", "quote": note_text
                    }),
                    "decision" => json!({
                        "type": "decision", "op": "make", "text": "meeting notes",
                        "project": "Harbor", "quote": note_text
                    }),
                    "shipped" => json!({
                        "type": "shipped", "what": "cards",
                        "project": "Harbor", "quote": note_text
                    }),
                    "meeting" => json!({
                        "type": "meeting", "meeting_kind": "chat", "attendees": ["Lan"],
                        "quote": note_text
                    }),
                    "speaker" => json!({
                        "type": "note", "tags": [], "quote": note_text
                    }),
                    _ => unreachable!(),
                };
                let out = validate_one(&kb, &note, payload);
                let cell = format!("format={format} fact={fact_type} quote={note_text:?}");
                let event_reject = out
                    .rejected
                    .iter()
                    .any(|(_, why)| why.contains("quote spans more than one event clause"));
                if format == 2 {
                    if !event_reject {
                        failures.push(format!(
                            "{cell}: format 2 must reject the split full quote, got {out:?}"
                        ));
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
                let stored_project = match &stored.body {
                    FactBody::Item { project, .. }
                    | FactBody::Decision { project, .. }
                    | FactBody::Shipped { project, .. } => project.clone(),
                    _ => None,
                };
                if stored_project.as_ref() == Some(&harbor) {
                    failures.push(format!(
                        "{cell}: split sentences must not store Harbor, got {stored_project:?}"
                    ));
                }
            }
        }
        let dated = common::add(
            &kb,
            "Meadow: due Dec. 5 for the cards",
            common::t0() + common::secs(6),
        );
        let out = validate_one(
            &kb,
            &dated,
            json!({
                "type": "item", "op": "create", "item": "cards",
                "project": "Meadow", "quote": "Meadow: due Dec. 5 for the cards"
            }),
        );
        match stored_fact(&out).map(|f| &f.body) {
            Some(FactBody::Item { project, .. }) if project.as_ref() == Some(&meadow) => {}
            other => failures.push(format!(
                "format={format} Dec. 5 must stay one clause and keep Meadow, got {other:?} rejected={:?}",
                out.rejected
            )),
        }
        let initial = common::add(
            &kb,
            "Meadow: I met J. Smith",
            common::t0() + common::secs(7),
        );
        let out = validate_one(
            &kb,
            &initial,
            json!({
                "type": "item", "op": "create", "item": "cards",
                "project": "Meadow", "quote": "Meadow: I met J. Smith"
            }),
        );
        match stored_fact(&out).map(|f| &f.body) {
            Some(FactBody::Item { project, .. }) if project.as_ref() == Some(&meadow) => {}
            other => failures.push(format!(
                "format={format} J. Smith must stay one clause and keep Meadow, got {other:?} rejected={:?}",
                out.rejected
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "separator failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn filing_uses_clause_scope_for_tickets_mentions_and_topics() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let harbor = EntityId::new("project/harbor");
    let meadow = EntityId::new("project/meadow");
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
    let seed_note = common::add(&kb, "Payment retry is in Meadow.", at);
    let mut retry_fact = fact(&seed, &seed_note);
    retry_fact.body = FactBody::Item {
        op: ItemOp::Create,
        item: retry.clone(),
        to: None,
        to_status: None,
        due: None,
        project: Some(meadow.clone()),
        text: None,
    };
    store::append_batch(
        &kb,
        &seed,
        &[Record::Fact(retry_fact)],
        &[
            record(EntityOp::Create {
                id: harbor.clone(),
                kind: EntityKind::Project,
                name: "Harbor".into(),
            }),
            record(EntityOp::Create {
                id: meadow.clone(),
                kind: EntityKind::Project,
                name: "Meadow".into(),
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
        Some(harbor.clone()),
    );
    feedback::save_assertion(&kb, &ticket_alias).unwrap();
    let mut lan_alias = owner(
        &kb,
        AssertionBody::Alias {
            subject: person.clone(),
            value: "Lan".into(),
        },
        Some(harbor.clone()),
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
        "Meadow: TOP-1 needs work with @Lan\nHarbor: vouchers shipped",
        at + common::secs(2),
    );
    let ctx = common::ctx(&kb, std::slice::from_ref(&mixed));
    let ticket_hit = ctx.entities.iter().find(|e| e.id == ticket);
    assert!(
        ticket_hit.is_some_and(|e| !e.aliases.iter().any(|a| a == "Cards")),
        "ticket key in the Meadow clause must not export a Harbor-only alias: {ticket_hit:?}"
    );
    assert!(
        ctx.entities.iter().any(|e| e.id == person),
        "Meadow @Lan must still export canonical Lan when Harbor excludes that alias: {:?}",
        ctx.entities
    );

    for i in 0..21 {
        let note = common::add(
            &kb,
            &format!("Filler note {i} about Meadow"),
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
        "Meadow: retry the payment\nHarbor: vouchers shipped",
        at + common::secs(40),
    );
    let topic_ctx = common::ctx(&kb, std::slice::from_ref(&topic));
    assert!(
        topic_ctx.entities.iter().any(|e| e.id == retry),
        "topic expansion must use the Meadow clause that shares a topic with Payment retry: {:?}",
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
    let mut ids: BTreeSet<_> = m.st.graph.edges.keys().cloned().collect();
    ids.extend(m.st.graph.supersessions.keys().cloned());
    ids.extend(memory_live(m));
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
            Some(EntityId::new("project/harbor")),
            Some(EntityId::new("project/meadow")),
        ] {
            for alias in m.reg.scoped_aliases(project.as_ref(), &e.id) {
                out.insert((project.clone(), e.id.clone(), alias.to_string()));
            }
        }
    }
    out
}

fn memory_rows(m: &memory::Memory) -> BTreeMap<String, (String, bool, bool, Option<EntityId>)> {
    m.memory_entries(&MemoryFilter::default())
        .into_iter()
        .map(|e| (e.key, (e.belief, e.active, e.confirmed, e.project)))
        .collect()
}

fn assert_consumers_agree(kb: &Kb, m: &memory::Memory, label: &str) {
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

    let live = live_ids(m);
    let memory_active = memory_live(m);
    for id in &live {
        let Some(assertion) = m.k.assertions.iter().find(|a| a.id == *id) else {
            continue;
        };
        if matches!(
            assertion.body,
            AssertionBody::Decision { .. } | AssertionBody::Event { .. }
        ) {
            continue;
        }
        assert!(
            memory_active.contains(id)
                || m.st.graph.edges.contains_key(id)
                || m.st.graph.supersessions.contains_key(id),
            "{label}: live assertion {id} missing from Memory"
        );
    }
    for id in &memory_active {
        assert!(
            live.contains(id),
            "{label}: Memory live {id} missing from shared liveness"
        );
    }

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

    let aliases = registry_live_aliases(m);
    for (project, subject, alias) in &aliases {
        if m.reg.scoped_aliases(project.as_ref(), subject).any(|value| value == alias) {
            continue;
        }
        panic!("{label}: registry alias {alias} for {subject} disappeared");
    }

    let open_links: BTreeSet<_> = questions::derive(&m.k, &m.reg, &m.st)
        .into_iter()
        .filter_map(|q| q.link)
        .flat_map(|link| link.candidate_ids)
        .collect();
    for id in &open_links {
        assert!(
            m.st.graph.edges.contains_key(id) && !m.st.graph.edges[id].confirmed,
            "{label}: Questions link candidate {id} is not an unconfirmed live edge"
        );
    }
    for (id, edge) in &m.st.graph.edges {
        if edge.kind == pith_core::assertions::EdgeKind::PartOf && !edge.confirmed {
            assert!(
                open_links.contains(id),
                "{label}: unconfirmed live PartOf {id} missing from Questions"
            );
        }
    }

    let batches = questions::list_batches(&m.k, &m.notes, &m.reg, &m.st);
    for batch in &batches {
        let live_assertion = m.k.assertions.iter().any(|a| {
            a.batch == batch.batch
                && match &a.body {
                    AssertionBody::Decision { .. } => false,
                    AssertionBody::PartOf { .. }
                    | AssertionBody::RelatedTo { .. }
                    | AssertionBody::DependsOn { .. }
                    | AssertionBody::BlockedBy { .. }
                    | AssertionBody::Supersedes { .. } => m.st.graph.edges.contains_key(&a.id)
                        || m.st.graph.supersessions.contains_key(&a.id),
                    _ => live.contains(&a.id),
                }
        });
        let live_fact = m
            .k
            .records
            .iter()
            .any(|r| matches!(r, Record::Fact(f) if f.batch == batch.batch && m.st.facts.contains_key(&f.id)));
        if !batch.can_undo {
            assert!(
                !live_assertion && !live_fact,
                "{label}: batch {} cannot be undone but still has live rows",
                batch.batch
            );
        }
        if live_assertion || live_fact {
            assert!(
                batch.can_undo,
                "{label}: batch {} still has live rows but Questions says it cannot be undone",
                batch.batch
            );
        }
    }

    index::rebuild(kb, &m.k, &m.notes, &m.st).unwrap();
    let idx = Index::open(kb).unwrap();
    let plan = QueryPlan {
        entities: vec![],
        types: vec!["item".into(), "meeting".into(), "note".into()],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        mode: Mode::History,
        terms: vec![],
    };
    let bundle = m.retrieve(&idx, &plan, 20_000).unwrap();
    let retrieved: BTreeSet<_> = bundle.items.iter().map(|item| item.id.clone()).collect();
    for assertion in &m.k.assertions {
        let AssertionBody::Event { fact, .. } = &assertion.body else {
            continue;
        };
        let rejected = m.k.assertions.iter().any(|decision| {
            matches!(
                &decision.body,
                AssertionBody::Decision { action, targets, .. }
                    if matches!(
                        action,
                        pith_core::assertions::DecisionAction::Reject
                            | pith_core::assertions::DecisionAction::Forget
                            | pith_core::assertions::DecisionAction::Dismiss
                    ) && targets.contains(&assertion.id)
            )
        });
        let event_live = m.st.facts.contains_key(fact) && !rejected;
        let present = retrieved.contains(fact.as_str());
        if event_live {
            assert!(
                present,
                "{label}: Ask dropped live event fact {fact}"
            );
        } else {
            assert!(
                !present,
                "{label}: Ask retrieved event fact {fact} after its assertion or source died"
            );
        }
    }
}

fn seed_graph_kb() -> (tempfile::TempDir, Kb, EntityId, EntityId, EntityId) {
    let (dir, kb) = common::setup();
    format_two(&kb);
    let harbor = EntityId::new("project/harbor");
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
    let seed_note = common::add(&kb, "UI and Voucher are in Harbor.", at);
    let item_fact = |id: &EntityId| {
        let mut f = fact(&seed, &seed_note);
        f.body = FactBody::Item {
            op: ItemOp::Create,
            item: id.clone(),
            to: None,
            to_status: None,
            due: None,
            project: Some(harbor.clone()),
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
                id: harbor.clone(),
                kind: EntityKind::Project,
                name: "Harbor".into(),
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
                id: EntityId::new("project/meadow"),
                kind: EntityKind::Project,
                name: "Meadow".into(),
            }),
        ],
        &[filing(&seed, &seed_note, Outcome::Filed)],
        at,
    )
    .unwrap();
    (dir, kb, harbor, child, parent)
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
    let (_dir, kb, harbor, child, parent) = seed_graph_kb();
    let at = common::t0();
    let support_note = common::add(&kb, "UI is part of Voucher", at + common::secs(1));
    let support_batch = new_batch_id();
    let mut support_fact = fact(&support_batch, &support_note);
    support_fact.body = FactBody::Item {
        op: ItemOp::Create,
        item: child.clone(),
        to: None,
        to_status: None,
        due: None,
        project: Some(harbor.clone()),
        text: None,
    };
    store::append_batch(
        &kb,
        &support_batch,
        &[Record::Fact(support_fact.clone())],
        &[],
        &[filing(&support_batch, &support_note, Outcome::Filed)],
        support_note.captured_at,
    )
    .unwrap();
    let mut event = owner(
        &kb,
        AssertionBody::Event {
            fact: support_fact.id.clone(),
            role: EventRole::Observed,
            basis: EventBasis::Explicit,
            when: None,
            condition: None,
            reason: None,
        },
        Some(harbor.clone()),
    );
    event.origin = AssertionOrigin::Owner;
    event.status = Status::Confirmed;
    event.sources = vec![AssertionSource {
        note: support_note.id.clone(),
        fact: Some(support_fact.id.clone()),
        quote: support_note.text.clone(),
    }];
    store::append_batch_with_assertions(
        &kb,
        &event.batch,
        &[],
        &[],
        &[],
        std::slice::from_ref(&event),
        at + common::secs(2),
    )
    .unwrap();
    let mut link = owner(
        &kb,
        AssertionBody::PartOf {
            from: child.clone(),
            to: parent.clone(),
        },
        Some(harbor.clone()),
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
        Some(harbor.clone()),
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
                    .scoped_aliases(Some(&harbor), &child)
                    .any(|a| a == "tile"),
                "dependent alias must drop with the retracted link"
            );
        }
        "replace_source" => {
            let other = item_id("board");
            let create = new_batch_id();
            store::append_batch(
                &kb,
                &create,
                &[],
                &[EntityRecord {
                    batch: create.clone(),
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
            let batch = new_batch_id();
            store::append_batch(
                &kb,
                &batch,
                &[Record::Correction(Correction {
                    id: new_fact_id(),
                    batch: batch.clone(),
                    op: CorrectionOp::Replace {
                        fact: support_fact.id.clone(),
                        with: FactBody::Item {
                            op: ItemOp::Create,
                            item: other,
                            to: None,
                            to_status: None,
                            due: None,
                            project: Some(harbor.clone()),
                            text: None,
                        },
                        when: None,
                    },
                    source: CorrectionSource::Owner,
                    status: Status::Confirmed,
                    resolves: None,
                    at: at + common::secs(7),
                })],
                &[],
                &[],
                at + common::secs(7),
            )
            .unwrap();
            let m = memory::Memory::load(&kb).unwrap();
            assert!(
                !m.st.graph.edges.contains_key(&link.id),
                "Replace that drops UI must drop the link"
            );
            questions::undo_batch(&kb, &batch, at + common::secs(8)).unwrap();
            let m = memory::Memory::load(&kb).unwrap();
            assert!(
                m.st.graph.edges.contains_key(&link.id),
                "undo of the Replace restores the link"
            );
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
                    .scoped_aliases(Some(&harbor), &child)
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
            let reject_event = owner(
                &kb,
                AssertionBody::Decision {
                    action: DecisionAction::Reject,
                    targets: vec![event.id.clone()],
                    predecessor_heads: vec![],
                    exclusion: None,
                },
                Some(harbor.clone()),
            );
            store::append_batch_with_assertions(
                &kb,
                &reject_event.batch,
                &[],
                &[],
                &[],
                std::slice::from_ref(&reject_event),
                at + common::secs(7),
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
            let note = common::add(&kb, "Move UI to Meadow.", at + common::secs(6));
            let mut link_fact = fact(&batch, &note);
            link_fact.body = FactBody::Item {
                op: ItemOp::LinkProject,
                item: child.clone(),
                to: None,
                to_status: None,
                due: None,
                project: Some(EntityId::new("project/meadow")),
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
                "cross-project move drops the Harbor edge"
            );
            assert!(
                !m.reg
                    .scoped_aliases(Some(&harbor), &child)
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
                Some(harbor.clone()),
            );
            let bc = owner(
                &kb,
                AssertionBody::PartOf {
                    from: b.clone(),
                    to: c.clone(),
                },
                Some(harbor.clone()),
            );
            let mut ca = owner(
                &kb,
                AssertionBody::PartOf {
                    from: c.clone(),
                    to: child.clone(),
                },
                Some(harbor.clone()),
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
                Some(harbor.clone()),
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
                    .scoped_aliases(Some(&harbor), &child)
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
                    Some(harbor.clone()),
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
                Some(harbor.clone()),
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
    assert_consumers_agree(&kb, &m, sequence);

    let notes = pith_core::inbox::read_all(&kb).unwrap();
    let mut k = store::load(&kb).unwrap();
    k.assertions.reverse();
    k.records.reverse();
    let shuffled = memory::Memory::from_parts(notes, k);
    assert_eq!(
        live_ids(&shuffled),
        live_ids(&m),
        "{sequence}: shuffled logs must keep the same live set"
    );
    assert_eq!(
        memory_rows(&shuffled),
        memory_rows(&m),
        "{sequence}: shuffled logs must keep the same Memory rows"
    );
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
    let (_dir, kb, harbor, child, parent) = seed_graph_kb();
    let at = common::t0();
    let support_note = common::add(&kb, "UI is part of Voucher", at + common::secs(1));
    let support_batch = new_batch_id();
    let mut support_fact = fact(&support_batch, &support_note);
    support_fact.body = FactBody::Item {
        op: ItemOp::Create,
        item: child.clone(),
        to: None,
        to_status: None,
        due: None,
        project: Some(harbor.clone()),
        text: None,
    };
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
        Some(harbor.clone()),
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

    let other = item_id("board");
    let create = new_batch_id();
    store::append_batch(
        &kb,
        &create,
        &[],
        &[EntityRecord {
            batch: create.clone(),
            op: EntityOp::Create {
                id: other.clone(),
                kind: EntityKind::Item,
                name: "Board".into(),
            },
            status: Status::Confirmed,
            at: at + common::secs(5),
        }],
        &[],
        at + common::secs(5),
    )
    .unwrap();
    check(&kb, &mut previous, true, "create-board");
    let batch = new_batch_id();
    store::append_batch(
        &kb,
        &batch,
        &[Record::Correction(Correction {
            id: new_fact_id(),
            batch: batch.clone(),
            op: CorrectionOp::Replace {
                fact: support_fact.id.clone(),
                with: FactBody::Item {
                    op: ItemOp::Create,
                    item: other,
                    to: None,
                    to_status: None,
                    due: None,
                    project: Some(harbor.clone()),
                    text: None,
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

    questions::retract(&kb, &support_fact.id, at + common::secs(7)).ok();
    check(&kb, &mut previous, true, "retract");
}

fn seed_supported_link() -> (tempfile::TempDir, Kb, EntityId, EntityId, EntityId, Fact, Assertion) {
    let (dir, kb, harbor, child, parent) = seed_graph_kb();
    let at = common::t0();
    let support_note = common::add(&kb, "UI is part of Voucher", at + common::secs(1));
    let support_batch = new_batch_id();
    let mut support_fact = fact(&support_batch, &support_note);
    support_fact.body = FactBody::Item {
        op: ItemOp::Create,
        item: child.clone(),
        to: None,
        to_status: None,
        due: None,
        project: Some(harbor.clone()),
        text: None,
    };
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
        Some(harbor.clone()),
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
    (dir, kb, harbor, child, parent, support_fact, link)
}

fn replace_body(kb: &Kb, fact: &FactId, with: FactBody, at: chrono::DateTime<chrono::FixedOffset>) -> BatchId {
    let batch = new_batch_id();
    store::append_batch(
        kb,
        &batch,
        &[Record::Correction(Correction {
            id: new_fact_id(),
            batch: batch.clone(),
            op: CorrectionOp::Replace {
                fact: fact.clone(),
                with,
                when: None,
            },
            source: CorrectionSource::Owner,
            status: Status::Confirmed,
            resolves: None,
            at,
        })],
        &[],
        &[],
        at,
    )
    .unwrap();
    batch
}

#[test]
fn replace_due_date_and_tags_keep_support() {
    let (_dir, kb, harbor, child, _parent, support_fact, link) = seed_supported_link();
    let at = common::t0();
    let due_batch = replace_body(
        &kb,
        &support_fact.id,
        FactBody::Item {
            op: ItemOp::Create,
            item: child.clone(),
            to: None,
            to_status: None,
            due: Some(When::Day(chrono::NaiveDate::from_ymd_opt(2026, 12, 20).unwrap())),
            project: Some(harbor.clone()),
            text: None,
        },
        at + common::secs(4),
    );
    let m = memory::Memory::load(&kb).unwrap();
    assert!(
        m.st.graph.edges.contains_key(&link.id),
        "adding a due date must keep the link live"
    );
    let row = m
        .memory_entries(&MemoryFilter::default())
        .into_iter()
        .find(|e| e.assertion.as_ref() == Some(&link.id))
        .expect("link row");
    assert!(
        row.excerpts.iter().any(|e| !e.historical),
        "due-date Replace must keep the excerpt current: {:?}",
        row.excerpts
    );
    questions::undo_batch(&kb, &due_batch, at + common::secs(5)).unwrap();
    let m = memory::Memory::load(&kb).unwrap();
    assert!(m.st.graph.edges.contains_key(&link.id));

    let note = common::add(&kb, "A tagged note", at + common::secs(6));
    let batch = new_batch_id();
    let mut note_fact = fact(&batch, &note);
    note_fact.body = FactBody::Note {
        tags: vec!["keep".into()],
    };
    store::append_batch(
        &kb,
        &batch,
        &[Record::Fact(note_fact.clone())],
        &[],
        &[filing(&batch, &note, Outcome::Filed)],
        note.captured_at,
    )
    .unwrap();
    let mut tagged = owner(
        &kb,
        AssertionBody::PartOf {
            from: child.clone(),
            to: item_id("voucher"),
        },
        Some(harbor.clone()),
    );
    tagged.origin = AssertionOrigin::Owner;
    tagged.status = Status::Confirmed;
    tagged.sources = vec![AssertionSource {
        note: note.id.clone(),
        fact: Some(note_fact.id.clone()),
        quote: note.text.clone(),
    }];
    store::append_batch_with_assertions(
        &kb,
        &tagged.batch,
        &[],
        &[],
        &[],
        std::slice::from_ref(&tagged),
        at + common::secs(7),
    )
    .unwrap();
    let tag_batch = replace_body(
        &kb,
        &note_fact.id,
        FactBody::Note {
            tags: vec!["edited".into()],
        },
        at + common::secs(8),
    );
    let m = memory::Memory::load(&kb).unwrap();
    let row = m
        .memory_entries(&MemoryFilter::default())
        .into_iter()
        .find(|e| e.assertion.as_ref() == Some(&tagged.id))
        .expect("tagged row");
    assert!(
        row.excerpts.iter().any(|e| !e.historical),
        "tag edit must keep the excerpt current: {:?}",
        row.excerpts
    );
    questions::undo_batch(&kb, &tag_batch, at + common::secs(9)).unwrap();
    let m = memory::Memory::load(&kb).unwrap();
    let row = m
        .memory_entries(&MemoryFilter::default())
        .into_iter()
        .find(|e| e.assertion.as_ref() == Some(&tagged.id))
        .expect("tagged row after undo");
    assert!(row.excerpts.iter().any(|e| !e.historical));
    assert_consumers_agree(&kb, &m, "due-and-tags");
}

#[test]
fn unrelated_replace_does_not_source_alias() {
    let (_dir, kb, harbor, child, parent) = seed_graph_kb();
    let at = common::t0();
    let voucher_note = common::add(&kb, "Voucher colour is blue", at + common::secs(1));
    let voucher_batch = new_batch_id();
    let mut voucher_fact = fact(&voucher_batch, &voucher_note);
    voucher_fact.body = FactBody::Item {
        op: ItemOp::Create,
        item: parent.clone(),
        to: None,
        to_status: None,
        due: None,
        project: Some(harbor.clone()),
        text: None,
    };
    store::append_batch(
        &kb,
        &voucher_batch,
        &[Record::Fact(voucher_fact.clone())],
        &[],
        &[filing(&voucher_batch, &voucher_note, Outcome::Filed)],
        voucher_note.captured_at,
    )
    .unwrap();
    let alias_batch = new_batch_id();
    store::append_batch(
        &kb,
        &alias_batch,
        &[
            Record::Correction(Correction {
                id: new_fact_id(),
                batch: alias_batch.clone(),
                op: CorrectionOp::Replace {
                    fact: voucher_fact.id.clone(),
                    with: FactBody::Item {
                        op: ItemOp::Create,
                        item: parent.clone(),
                        to: None,
                        to_status: None,
                        due: Some(When::Day(
                            chrono::NaiveDate::from_ymd_opt(2026, 12, 21).unwrap(),
                        )),
                        project: Some(harbor.clone()),
                        text: None,
                    },
                    when: None,
                },
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at: at + common::secs(2),
            }),
        ],
        &[EntityRecord {
            batch: alias_batch.clone(),
            op: EntityOp::Alias {
                id: child.clone(),
                alias: "tile".into(),
            },
            status: Status::Confirmed,
            at: at + common::secs(2),
        }],
        &[],
        at + common::secs(2),
    )
    .unwrap();
    let m = memory::Memory::load(&kb).unwrap();
    let row = m
        .memory_entries(&MemoryFilter::default())
        .into_iter()
        .find(|e| e.kind == "alias" && e.belief.contains("tile"))
        .expect("alias row");
    assert!(
        row.excerpts
            .iter()
            .all(|e| e.quote != "Voucher colour is blue"),
        "unrelated Voucher replace must not source the UI alias: {:?}",
        row.excerpts
    );
}

#[derive(Clone, Copy)]
enum ReplacedKind {
    Link,
    Alias,
    Subtype,
    Preference,
}

struct ReplacedBelief {
    _dir: tempfile::TempDir,
    kb: Kb,
    harbor: EntityId,
    subject: EntityId,
    predecessor: AssertionId,
    successor: AssertionId,
    successor_batch: BatchId,
    predecessor_value: &'static str,
    successor_value: &'static str,
    kind: ReplacedKind,
}

fn seed_replaced_belief(kind: ReplacedKind) -> ReplacedBelief {
    let at = common::t0();
    match kind {
        ReplacedKind::Link => {
            let (dir, kb, harbor, child, _parent, _fact, link) = seed_supported_link();
            let board = item_id("board");
            let create = new_batch_id();
            store::append_batch(
                &kb,
                &create,
                &[],
                &[EntityRecord {
                    batch: create.clone(),
                    op: EntityOp::Create {
                        id: board.clone(),
                        kind: EntityKind::Item,
                        name: "Board".into(),
                    },
                    status: Status::Confirmed,
                    at: at + common::secs(4),
                }],
                &[],
                at + common::secs(4),
            )
            .unwrap();
            let mut successor = owner(
                &kb,
                AssertionBody::PartOf {
                    from: child.clone(),
                    to: board,
                },
                Some(harbor.clone()),
            );
            successor.replaces = vec![link.id.clone()];
            let successor_batch = successor.batch.clone();
            feedback::save_assertion(&kb, &successor).unwrap();
            ReplacedBelief {
                _dir: dir,
                kb,
                harbor,
                subject: child,
                predecessor: link.id,
                successor: successor.id,
                successor_batch,
                predecessor_value: "voucher",
                successor_value: "board",
                kind,
            }
        }
        ReplacedKind::Alias | ReplacedKind::Subtype | ReplacedKind::Preference => {
            let (dir, kb, harbor, child, _parent) = seed_graph_kb();
            let (predecessor_body, successor_body, predecessor_value, successor_value, subject) =
                match kind {
                    ReplacedKind::Alias => (
                        AssertionBody::Alias {
                            subject: child.clone(),
                            value: "tile".into(),
                        },
                        AssertionBody::Alias {
                            subject: child.clone(),
                            value: "board".into(),
                        },
                        "tile",
                        "board",
                        child.clone(),
                    ),
                    ReplacedKind::Subtype => (
                        AssertionBody::Subtype {
                            subject: child.clone(),
                            value: "frontend".into(),
                        },
                        AssertionBody::Subtype {
                            subject: child.clone(),
                            value: "widget".into(),
                        },
                        "frontend",
                        "widget",
                        child.clone(),
                    ),
                    ReplacedKind::Preference => (
                        AssertionBody::Preference {
                            subject: EntityId::new("person/me"),
                            value: "compact lists".into(),
                        },
                        AssertionBody::Preference {
                            subject: EntityId::new("person/me"),
                            value: "dense lists".into(),
                        },
                        "compact lists",
                        "dense lists",
                        EntityId::new("person/me"),
                    ),
                    ReplacedKind::Link => unreachable!(),
                };
            let predecessor = owner(&kb, predecessor_body, Some(harbor.clone()));
            feedback::save_assertion(&kb, &predecessor).unwrap();
            let mut successor = owner(&kb, successor_body, Some(harbor.clone()));
            successor.replaces = vec![predecessor.id.clone()];
            let successor_batch = successor.batch.clone();
            feedback::save_assertion(&kb, &successor).unwrap();
            ReplacedBelief {
                _dir: dir,
                kb,
                harbor,
                subject,
                predecessor: predecessor.id,
                successor: successor.id,
                successor_batch,
                predecessor_value,
                successor_value,
                kind,
            }
        }
    }
}

fn belief_is_live(m: &memory::Memory, seed: &ReplacedBelief, id: &AssertionId) -> bool {
    match seed.kind {
        ReplacedKind::Link => m.st.graph.edges.contains_key(id),
        _ => m
            .memory_entries(&MemoryFilter::default())
            .into_iter()
            .find(|e| e.assertion.as_ref() == Some(id))
            .is_some_and(|e| e.active),
    }
}

fn alias_in_registry(m: &memory::Memory, seed: &ReplacedBelief, value: &str) -> bool {
    m.reg
        .scoped_aliases(Some(&seed.harbor), &seed.subject)
        .any(|alias| alias == value)
}

fn assert_replacement_liveness(
    seed: &ReplacedBelief,
    predecessor_live: bool,
    successor_live: bool,
    label: &str,
) {
    let m = memory::Memory::load(&seed.kb).unwrap();
    assert_eq!(
        belief_is_live(&m, seed, &seed.predecessor),
        predecessor_live,
        "{label}: predecessor liveness"
    );
    assert_eq!(
        belief_is_live(&m, seed, &seed.successor),
        successor_live,
        "{label}: successor liveness"
    );
    if matches!(seed.kind, ReplacedKind::Alias) {
        assert_eq!(
            alias_in_registry(&m, seed, seed.predecessor_value),
            predecessor_live,
            "{label}: Registry predecessor alias"
        );
        assert_eq!(
            alias_in_registry(&m, seed, seed.successor_value),
            successor_live,
            "{label}: Registry successor alias"
        );
    }
}

#[test]
fn exclusion_does_not_revive_predecessor() {
    let at = common::t0();
    for kind in [
        ReplacedKind::Link,
        ReplacedKind::Alias,
        ReplacedKind::Subtype,
        ReplacedKind::Preference,
    ] {
        for action in [
            "exclude",
            "forget",
            "reject",
            "undo_exclusion",
            "undo_replacement",
        ] {
            let seed = seed_replaced_belief(kind);
            assert_replacement_liveness(&seed, false, true, &format!("{action}: after replacement"));
            match action {
                "exclude" => {
                    let m = memory::Memory::load(&seed.kb).unwrap();
                    feedback::decide(
                        &seed.kb,
                        &DecisionRequest {
                            expected_revision: m.decision_revision(),
                            candidate_ids: vec![seed.successor.clone()],
                            forget: vec![seed.successor.clone()],
                            exclude: true,
                            ..Default::default()
                        },
                        at + common::secs(5),
                    )
                    .unwrap();
                    assert_replacement_liveness(
                        &seed,
                        false,
                        false,
                        "excluding the successor must not revive the predecessor",
                    );
                }
                "forget" => {
                    let m = memory::Memory::load(&seed.kb).unwrap();
                    feedback::decide(
                        &seed.kb,
                        &DecisionRequest {
                            expected_revision: m.decision_revision(),
                            candidate_ids: vec![seed.successor.clone()],
                            forget: vec![seed.successor.clone()],
                            exclude: false,
                            ..Default::default()
                        },
                        at + common::secs(5),
                    )
                    .unwrap();
                    assert_replacement_liveness(
                        &seed,
                        true,
                        false,
                        "Forget without exclude restores the predecessor",
                    );
                }
                "reject" => {
                    let m = memory::Memory::load(&seed.kb).unwrap();
                    feedback::decide(
                        &seed.kb,
                        &DecisionRequest {
                            expected_revision: m.decision_revision(),
                            candidate_ids: vec![seed.successor.clone()],
                            reject: vec![seed.successor.clone()],
                            ..Default::default()
                        },
                        at + common::secs(5),
                    )
                    .unwrap();
                    assert_replacement_liveness(
                        &seed,
                        true,
                        false,
                        "reject restores the predecessor",
                    );
                }
                "undo_exclusion" => {
                    let m = memory::Memory::load(&seed.kb).unwrap();
                    let forget = feedback::decide(
                        &seed.kb,
                        &DecisionRequest {
                            expected_revision: m.decision_revision(),
                            candidate_ids: vec![seed.successor.clone()],
                            forget: vec![seed.successor.clone()],
                            exclude: true,
                            ..Default::default()
                        },
                        at + common::secs(5),
                    )
                    .unwrap();
                    questions::undo_batch(&seed.kb, &forget, at + common::secs(6)).unwrap();
                    assert_replacement_liveness(
                        &seed,
                        false,
                        true,
                        "undoing the exclusion restores the successor",
                    );
                }
                "undo_replacement" => {
                    questions::undo_batch(&seed.kb, &seed.successor_batch, at + common::secs(5))
                        .unwrap();
                    assert_replacement_liveness(
                        &seed,
                        true,
                        false,
                        "undo of the replacement restores the predecessor",
                    );
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn inferred_entity_last_change_ignores_later_unchanged_facts() {
    let (_dir, kb) = common::setup();
    format_two(&kb);
    let at = common::t0();
    let inferred = item_id("ranker");
    let create = new_batch_id();
    store::append_batch(
        &kb,
        &create,
        &[],
        &[EntityRecord {
            batch: create.clone(),
            op: EntityOp::Create {
                id: inferred.clone(),
                kind: EntityKind::Item,
                name: "Ranker".into(),
            },
            status: Status::Unconfirmed,
            at,
        }],
        &[],
        at,
    )
    .unwrap();

    let row = |kb: &Kb| {
        memory::Memory::load(kb)
            .unwrap()
            .memory_entries(&MemoryFilter::default())
            .into_iter()
            .find(|e| e.key == format!("entity:{}", inferred.as_str()))
            .expect("inferred Ranker")
    };
    let view = |entry: &MemoryEntry| {
        (
            entry.belief.clone(),
            entry.active,
            entry.confirmed,
            entry.project.clone(),
            entry
                .excerpts
                .iter()
                .map(|e| (e.quote.clone(), e.historical, e.fact.clone()))
                .collect::<Vec<_>>(),
        )
    };

    let mut previous = None;
    for i in 1..=6 {
        let fact_at = at + common::secs(i);
        let note = common::add(&kb, &format!("Ranker note {i}."), fact_at);
        let batch = new_batch_id();
        let mut item_fact = fact(&batch, &note);
        item_fact.id = FactId::new(format!("f_ranker_{i}"));
        item_fact.at = fact_at;
        item_fact.body = FactBody::Item {
            op: ItemOp::Status,
            item: inferred.clone(),
            to: None,
            to_status: Some(ItemStatus::Blocked),
            due: None,
            project: None,
            text: None,
        };
        store::append_batch(
            &kb,
            &batch,
            &[Record::Fact(item_fact)],
            &[],
            &[filing(&batch, &note, Outcome::Filed)],
            fact_at,
        )
        .unwrap();
        let current = row(&kb);
        if i >= 4 {
            let (old_view, old_at) = previous.as_ref().expect("row after three facts");
            assert_eq!(
                &view(&current),
                old_view,
                "fact {i} must leave the inferred entity row unchanged"
            );
            assert_eq!(
                current.at, *old_at,
                "fact {i} left the inferred entity row identical and must not move last change"
            );
        }
        previous = Some((view(&current), current.at));
    }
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
                id: EntityId::new("project/harbor"),
                kind: EntityKind::Project,
                name: "Harbor".into(),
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
            Some(EntityId::new("project/harbor")),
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

fn correction_kb(links: usize, replaces: usize, merges: usize) -> (tempfile::TempDir, Kb) {
    let (dir, kb) = common::setup();
    format_two(&kb);
    let at = common::t0();
    let harbor = EntityId::new("project/harbor");
    let seed = new_batch_id();
    let mut entities = vec![EntityRecord {
        batch: seed.clone(),
        op: EntityOp::Create {
            id: harbor.clone(),
            kind: EntityKind::Project,
            name: "Harbor".into(),
        },
        status: Status::Confirmed,
        at,
    }];
    let mut facts = Vec::new();
    let mut links_out = Vec::new();
    let seed_note = common::add(&kb, "Seed items for timing.", at);
    for i in 0..links {
        let child = item_id(&format!("c{i}"));
        let parent = item_id(&format!("p{i}"));
        for (id, name) in [(&child, format!("C{i}")), (&parent, format!("P{i}"))] {
            entities.push(EntityRecord {
                batch: seed.clone(),
                op: EntityOp::Create {
                    id: id.clone(),
                    kind: EntityKind::Item,
                    name,
                },
                status: Status::Confirmed,
                at,
            });
        }
        let mut child_fact = fact(&seed, &seed_note);
        child_fact.body = FactBody::Item {
            op: ItemOp::Create,
            item: child.clone(),
            to: None,
            to_status: None,
            due: None,
            project: Some(harbor.clone()),
            text: None,
        };
        facts.push(Record::Fact(child_fact.clone()));
        let mut parent_fact = fact(&seed, &seed_note);
        parent_fact.body = FactBody::Item {
            op: ItemOp::Create,
            item: parent.clone(),
            to: None,
            to_status: None,
            due: None,
            project: Some(harbor.clone()),
            text: None,
        };
        facts.push(Record::Fact(parent_fact));
        let mut link = owner(
            &kb,
            AssertionBody::PartOf {
                from: child,
                to: parent,
            },
            Some(harbor.clone()),
        );
        link.sources = vec![AssertionSource {
            note: seed_note.id.clone(),
            fact: Some(child_fact.id.clone()),
            quote: seed_note.text.clone(),
        }];
        links_out.push(link);
    }
    store::append_batch(
        &kb,
        &seed,
        &facts,
        &entities,
        &[filing(&seed, &seed_note, Outcome::Filed)],
        at,
    )
    .unwrap();
    for link in &links_out {
        store::append_batch_with_assertions(
            &kb,
            &link.batch,
            &[],
            &[],
            &[],
            std::slice::from_ref(link),
            at,
        )
        .unwrap();
    }
    let support_ids: Vec<_> = facts
        .iter()
        .filter_map(|r| match r {
            Record::Fact(f) => Some(f.id.clone()),
            _ => None,
        })
        .collect();
    for i in 0..replaces {
        let batch = new_batch_id();
        let target = support_ids[i % support_ids.len()].clone();
        store::append_batch(
            &kb,
            &batch,
            &[Record::Correction(Correction {
                id: new_fact_id(),
                batch: batch.clone(),
                op: CorrectionOp::Replace {
                    fact: target,
                    with: FactBody::Item {
                        op: ItemOp::Create,
                        item: item_id(&format!("c{}", i % links)),
                        to: None,
                        to_status: None,
                        due: Some(When::Day(
                            chrono::NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
                        )),
                        project: Some(harbor.clone()),
                        text: None,
                    },
                    when: None,
                },
                source: CorrectionSource::Owner,
                status: Status::Confirmed,
                resolves: None,
                at: at + common::secs(i as i64 + 1),
            })],
            &[],
            &[],
            at + common::secs(i as i64 + 1),
        )
        .unwrap();
    }
    for i in 0..merges {
        let from = item_id(&format!("p{i}"));
        let into = item_id(&format!("p{}", (i + 1) % links.max(1)));
        if from == into {
            continue;
        }
        let m = memory::Memory::load(&kb).unwrap();
        if let Ok(impact) = m.identity_impact(&from, &into) {
            let _ = feedback::apply_identity_merge(
                &kb,
                &from,
                &into,
                &impact.revision,
                at + common::secs(100 + i as i64),
            );
        }
    }
    (dir, kb)
}

#[test]
#[ignore]
fn entries_timing_on_correction_shapes() {
    for (links, replaces, merges) in [(200, 40, 0), (50, 40, 0), (50, 40, 10)] {
        let (_dir, kb) = correction_kb(links, replaces, merges);
        let start = Instant::now();
        let m = memory::Memory::load(&kb).unwrap();
        let load = start.elapsed();
        let start = Instant::now();
        let rows = feedback::entries(&m.k, &m.notes, &m.reg, &m.st, &MemoryFilter::default());
        let entries = start.elapsed();
        eprintln!(
            "shape links={links} replaces={replaces} merges={merges}: load={load:?} entries={entries:?} rows={}",
            rows.len()
        );
        assert!(!rows.is_empty());
    }
}
