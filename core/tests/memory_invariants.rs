mod common;

use pith_core::assertions::{Assertion, AssertionBody, AssertionOrigin, AssertionSource, VERSION};
use pith_core::config::Config;
use pith_core::entities::{EntityKind, EntityOp, EntityRecord};
use pith_core::extract::{self, ExtractOutput};
use pith_core::feedback::{self, DecisionRequest, MemoryFilter};
use pith_core::ids::{new_assertion_id, new_batch_id, new_fact_id, BatchId, EntityId};
use pith_core::inbox::Note;
use pith_core::kb::Kb;
use pith_core::memory;
use pith_core::records::{Fact, FactBody, FiledLine, ItemOp, Outcome, Record, Status};
use pith_core::store;
use pith_core::validate;
use serde_json::{json, Value};
use std::fs;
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
