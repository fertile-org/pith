mod common;

use chrono::{DateTime, FixedOffset, NaiveDate};
use common::*;
use pith_core::{
    ask::{self, Mode, QueryPlan},
    config::Config,
    feedback::{self, DecisionRequest},
    entities::{entity_id, EntityKind, EntityOp, EntityRecord},
    filer,
    ids::{EntityId, FactId},
    inbox::Note,
    memory::{self, Memory},
    questions::{self, AnswerOption},
    records::{
        Fact, FactBody, FiledLine, ItemOp, ItemStatus, Outcome, Record, Status, When,
    },
    store,
    views,
};
use pith_core::ids::{new_batch_id, new_fact_id, BatchId};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;

fn at(text: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(text).unwrap()
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

fn format_two(kb: &pith_core::kb::Kb) {
    std::fs::write(kb.facts_root().join("FORMAT"), "2\n").unwrap();
}

fn current_plan(entity: &str) -> QueryPlan {
    QueryPlan {
        entities: vec![entity.into()],
        types: vec!["item".into()],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        mode: Mode::Current,
        terms: vec![],
    }
}

fn retrieve(kb: &pith_core::kb::Kb, plan: &QueryPlan) -> ask::Bundle {
    let (memory, idx) = memory::consistent(kb).unwrap();
    memory.retrieve(&idx, plan, 8_000).unwrap()
}

fn item_of(memory: &Memory, note: &Note) -> EntityId {
    memory
        .st
        .facts
        .values()
        .find(|fact| fact.note == note.id)
        .and_then(|fact| match &fact.body {
            FactBody::Item { item, .. } => Some(item.clone()),
            _ => None,
        })
        .expect("item fact")
}

fn plan_fact(memory: &Memory, note: &Note) -> FactId {
    memory
        .k
        .assertions
        .iter()
        .find_map(|assertion| match &assertion.body {
            pith_core::assertions::AssertionBody::Event {
                fact,
                role: pith_core::assertions::EventRole::Planned,
                ..
            } if memory
                .st
                .facts
                .get(fact)
                .is_some_and(|stored| stored.note == note.id) =>
            {
                Some(fact.clone())
            }
            _ => None,
        })
        .expect("planned fact")
}

fn page(kb: &pith_core::kb::Kb, id: &EntityId) -> String {
    let slug = views::slug(id);
    std::fs::read_to_string(kb.root.join("state/items").join(format!("{slug}.md"))).unwrap()
}

fn file_item(
    kb: &pith_core::kb::Kb,
    rec: &Path,
    text: &str,
    when: DateTime<FixedOffset>,
    fact: serde_json::Value,
) -> Note {
    let note = add(kb, text, when);
    personal_file(kb, rec, &note, vec![fact]);
    note
}

fn personal_file(kb: &pith_core::kb::Kb, rec: &Path, note: &Note, facts: Vec<serde_json::Value>) {
    common::personal::file_note(kb, rec, note, facts);
}

fn seed_blocked_with_plan() -> (tempfile::TempDir, pith_core::kb::Kb, EntityId, Note, Note) {
    let (dir, kb) = setup();
    format_two(&kb);
    let created = file_item(
        &kb,
        &dir.path().join("create"),
        "Alpha: Payment retry is open.",
        at("2026-12-20T10:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Payment retry", "project": "Alpha",
            "to_status": "open", "quote": "Payment retry is open."
        }),
    );
    let blocked = file_item(
        &kb,
        &dir.path().join("block"),
        "Alpha: Payment retry is stopped by review.",
        at("2026-12-22T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "blocked", "quote": "Payment retry is stopped by review.",
            "event": { "role": "observed", "basis": "explicit", "when": "2026-12-22",
                "date_text": "2026-12-22", "reason": "stopped by review" }
        }),
    );
    let planned = file_item(
        &kb,
        &dir.path().join("plan"),
        "Alpha: Payment retry will restart on 2027-01-01 after approval.",
        at("2026-12-22T11:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": "Payment retry will restart on 2027-01-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-01",
                "date_text": "2027-01-01", "condition": "after approval"
            }
        }),
    );
    let memory = Memory::load(&kb).unwrap();
    let item = item_of(&memory, &created);
    assert_eq!(memory.st.items[&item].status, ItemStatus::Blocked);
    assert!(
        memory.k.assertions.iter().any(|assertion| matches!(
            &assertion.body,
            pith_core::assertions::AssertionBody::Event {
                role: pith_core::assertions::EventRole::Planned,
                condition: Some(condition),
                ..
            } if condition == "after approval"
        )),
        "fixture must store the planned restart: {:?}",
        memory.k.assertions
    );
    (dir, kb, item, blocked, planned)
}

fn plan_visible(bundle: &ask::Bundle, quote: &str) -> bool {
    plan_visible_on(bundle, quote, "2027-01-01")
}

fn plan_visible_on(bundle: &ask::Bundle, quote: &str, date: &str) -> bool {
    bundle.items.iter().any(|item| {
        item.quote.as_deref() == Some(quote)
            && item.text.contains("planned")
            && item.text.contains(date)
            && item.text.contains("after approval")
    })
}

fn history_plan(entity: &str) -> QueryPlan {
    let mut plan = current_plan(entity);
    plan.mode = Mode::History;
    plan
}

fn page_section<'a>(rendered: &'a str, title: &str) -> &'a str {
    let header = format!("## {title}\n");
    let Some(start) = rendered.find(&header) else {
        return "";
    };
    let rest = &rendered[start + header.len()..];
    rest.split("\n## ").next().unwrap_or(rest)
}

const OTHER_DEVICE: &str = "d_abcdefghijklm";
const MOVED_QUOTE: &str = "Payment retry will restart on 2027-02-01 after approval.";

fn add_captured_on(
    kb: &pith_core::kb::Kb,
    device: &str,
    text: &str,
    when: DateTime<FixedOffset>,
) -> Note {
    let id = pith_core::ids::new_note_id(when.naive_local());
    let dir = kb.inbox_root().join(device);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.md", when.format("%Y-%m-%d")));
    let mut body = std::fs::read_to_string(&path).unwrap_or_default();
    body.push_str(&format!(
        "## {} · {}\n{}\n\n",
        when.format("%H:%M:%S%:z"),
        id,
        text
    ));
    std::fs::write(&path, body).unwrap();
    Note {
        id,
        device: device.into(),
        captured_at: when,
        text: text.into(),
    }
}

fn file_plan(
    kb: &pith_core::kb::Kb,
    rec: &Path,
    text: &str,
    when: DateTime<FixedOffset>,
    date: &str,
    status: &str,
) -> Note {
    file_item(
        kb,
        rec,
        text,
        when,
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": status, "quote": text.trim_start_matches("Alpha: "),
            "event": {
                "role": "planned", "basis": "explicit", "when": date,
                "date_text": date, "condition": "after approval"
            }
        }),
    )
}

fn ask_plan(kb: &pith_core::kb::Kb, quote: &str) -> bool {
    plan_visible(&retrieve(kb, &current_plan("Payment retry")), quote)
}

fn status_fact(memory: &Memory, item: &EntityId, status: ItemStatus) -> FactId {
    memory
        .st
        .facts
        .values()
        .find(|fact| {
            matches!(
                &fact.body,
                FactBody::Item {
                    item: id,
                    to_status: Some(found),
                    op: ItemOp::Status,
                    ..
                } if id == item && *found == status
            )
        })
        .map(|fact| fact.id.clone())
        .expect("status fact")
}

fn retract_fact(
    kb: &pith_core::kb::Kb,
    rec: &Path,
    fact: &FactId,
    text: &str,
    when: DateTime<FixedOffset>,
) {
    let note = add(kb, text, when);
    let reply = json!({"notes":[{
        "note": note.id, "no_facts": false, "facts": [],
        "corrections": [{ "op": "retract", "fact": fact, "quote": text }]
    }]});
    file(kb, rec, &[note], reply, when);
}

fn file_observed_status(
    kb: &pith_core::kb::Kb,
    rec: &Path,
    text: &str,
    when: DateTime<FixedOffset>,
    status: &str,
    event_when: Option<&str>,
) -> Note {
    let mut fact = json!({
        "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
        "to_status": status, "quote": text
    });
    if let Some(day) = event_when {
        fact["event"] = json!({
            "role": "observed", "basis": "explicit", "when": day, "date_text": day
        });
    }
    file_item(kb, rec, text, when, fact)
}

fn seed_plan_without_target() -> (tempfile::TempDir, pith_core::kb::Kb, EntityId, Note) {
    let (dir, kb) = setup();
    format_two(&kb);
    let created = file_item(
        &kb,
        &dir.path().join("create"),
        "Alpha: Payment retry is open.",
        at("2026-12-20T10:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Payment retry", "project": "Alpha",
            "to_status": "open", "quote": "Payment retry is open."
        }),
    );
    file_item(
        &kb,
        &dir.path().join("block"),
        "Alpha: Payment retry is stopped by review.",
        at("2026-12-22T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "blocked", "quote": "Payment retry is stopped by review.",
            "event": { "role": "observed", "basis": "explicit", "when": "2026-12-22",
                "date_text": "2026-12-22", "reason": "stopped by review" }
        }),
    );
    let planned = file_item(
        &kb,
        &dir.path().join("plan"),
        "Payment retry is planned for a check-in on 2027-01-01 after approval.",
        at("2026-12-22T11:00:00+07:00"),
        json!({
            "type": "item", "op": "plan", "item": "Payment retry", "project": "Alpha",
            "quote": "Payment retry is planned for a check-in on 2027-01-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-01",
                "date_text": "2027-01-01", "condition": "after approval"
            }
        }),
    );
    let memory = Memory::load(&kb).unwrap();
    let item = item_of(&memory, &created);
    (dir, kb, item, planned)
}

fn seed_blocked_with_plan_shuffled() -> (tempfile::TempDir, pith_core::kb::Kb, EntityId, Note, Note) {
    let (dir, kb) = setup();
    format_two(&kb);
    let created_note = add(
        &kb,
        "Alpha: Payment retry is open.",
        at("2026-12-20T10:00:00+07:00"),
    );
    let blocked_note = add(
        &kb,
        "Alpha: Payment retry is stopped by review.",
        at("2026-12-22T10:00:00+07:00"),
    );
    let planned_note = add(
        &kb,
        "Alpha: Payment retry will restart on 2027-01-01 after approval.",
        at("2026-12-22T11:00:00+07:00"),
    );
    personal_file(
        &kb,
        &dir.path().join("create"),
        &created_note,
        vec![json!({
            "type": "item", "op": "create", "item": "Payment retry", "project": "Alpha",
            "to_status": "open", "quote": "Payment retry is open."
        })],
    );
    personal_file(
        &kb,
        &dir.path().join("plan"),
        &planned_note,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": "Payment retry will restart on 2027-01-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-01",
                "date_text": "2027-01-01", "condition": "after approval"
            }
        })],
    );
    personal_file(
        &kb,
        &dir.path().join("block"),
        &blocked_note,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "blocked", "quote": "Payment retry is stopped by review.",
            "event": { "role": "observed", "basis": "explicit", "when": "2026-12-22",
                "date_text": "2026-12-22", "reason": "stopped by review" }
        })],
    );
    let memory = Memory::load(&kb).unwrap();
    let item = item_of(&memory, &created_note);
    (dir, kb, item, blocked_note, planned_note)
}

fn append_status_without_event(
    kb: &pith_core::kb::Kb,
    item: &EntityId,
    text: &str,
    when: DateTime<FixedOffset>,
    status: ItemStatus,
    effective: NaiveDate,
) {
    let note = add(kb, text, when);
    let batch = new_batch_id();
    let fact = Fact {
        id: new_fact_id(),
        note: note.id.clone(),
        batch: batch.clone(),
        body: FactBody::Item {
            op: ItemOp::Status,
            item: item.clone(),
            to: None,
            to_status: Some(status),
            due: None,
            project: None,
            text: None,
        },
        when: Some(When::Day(effective)),
        when_text: None,
        quote: text.into(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "review fixture".into(),
        at: when,
    };
    let filed = FiledLine {
        note: note.id.clone(),
        batch: batch.clone(),
        outcome: Outcome::Filed,
        at: when,
    };
    store::append_batch(kb, &batch, &[Record::Fact(fact)], &[], &[filed], when).unwrap();
    filer::rebuild(kb).unwrap();
}

#[test]
fn current_ask_includes_live_pending_plan_without_changing_blocked_row() {
    let (_dir, kb, item, _blocked, planned) = seed_blocked_with_plan();
    let quote = "Payment retry will restart on 2027-01-01 after approval.";
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    let row = bundle
        .items
        .iter()
        .find(|row| row.id == format!("row:{item}"))
        .unwrap_or_else(|| panic!("{bundle:?}"));
    assert_eq!(
        row.fields.as_ref().unwrap()["status"],
        json!(ItemStatus::Blocked)
    );
    assert!(
        !row.facts.iter().any(|id| {
            Memory::load(&kb)
                .unwrap()
                .st
                .facts
                .get(id)
                .is_some_and(|fact| {
                    matches!(
                        &fact.body,
                        FactBody::Item {
                            op: ItemOp::Status,
                            to_status: Some(ItemStatus::InProgress),
                            ..
                        }
                    )
                })
        }),
        "plan must not support the status row"
    );
    assert!(plan_visible(&bundle, quote), "{bundle:?}");
    let _ = planned;

    let mut decisions = current_plan("Payment retry");
    decisions.types = vec!["decision".into()];
    assert!(
        !plan_visible(&retrieve(&kb, &decisions), quote),
        "types filter must hide item plans"
    );

    let mut later = current_plan("Payment retry");
    later.from = Some(day("2027-01-02"));
    assert!(
        !plan_visible(&retrieve(&kb, &later), quote),
        "from filter must hide an earlier plan"
    );

    let mut earlier = current_plan("Payment retry");
    earlier.to = Some(day("2026-12-31"));
    assert!(
        !plan_visible(&retrieve(&kb, &earlier), quote),
        "to filter must hide a later plan"
    );

    let mut known = current_plan("Payment retry");
    known.effective_on = Some(day("2026-12-23"));
    assert!(
        !plan_visible(&retrieve(&kb, &known), quote),
        "effective_on before the plan date must hide the plan"
    );

    let tiny = {
        let (memory, idx) = memory::consistent(&kb).unwrap();
        memory
            .retrieve(&idx, &current_plan("Payment retry"), 1)
            .unwrap()
    };
    assert!(
        tiny.truncated.is_some()
            || tiny.items.len() < retrieve(&kb, &current_plan("Payment retry")).items.len()
    );
}

#[test]
fn current_ask_hides_retracted_undone_overtaken_and_other_project_plans() {
    let (dir, kb, item, _blocked, planned) = seed_blocked_with_plan();
    let quote = "Payment retry will restart on 2027-01-01 after approval.";
    assert!(plan_visible(
        &retrieve(&kb, &current_plan("Payment retry")),
        quote
    ));

    file_item(
        &kb,
        &dir.path().join("other"),
        "Beta: Meadow cards will restart on 2027-01-01 after approval.",
        at("2026-12-22T12:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Meadow cards", "project": "Beta",
            "to_status": "blocked",
            "quote": "Meadow cards will restart on 2027-01-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-01",
                "date_text": "2027-01-01", "condition": "after approval"
            }
        }),
    );
    let alpha = retrieve(&kb, &current_plan("Payment retry"));
    assert!(plan_visible(&alpha, quote), "{alpha:?}");
    assert!(
        !alpha.items.iter().any(|item| item.quote.as_deref()
            == Some("Meadow cards will restart on 2027-01-01 after approval.")),
        "other project plan leaked: {alpha:?}"
    );

    let memory = Memory::load(&kb).unwrap();
    let plan_id = plan_fact(&memory, &planned);
    let retract = add(
        &kb,
        "Retract the planned restart for Payment retry.",
        at("2026-12-23T09:00:00+07:00"),
    );
    let reply = json!({"notes":[{
        "note": retract.id, "no_facts": false, "facts": [],
        "corrections": [{
            "op": "retract", "fact": plan_id, "quote": "Retract the planned restart for Payment retry."
        }]
    }]});
    file(
        &kb,
        &dir.path().join("retract"),
        &[retract],
        reply,
        at("2026-12-23T09:00:00+07:00"),
    );
    assert!(
        !plan_visible(&retrieve(&kb, &current_plan("Payment retry")), quote),
        "retracted plan must not appear"
    );

    let (_dir2, kb2, _item2, _blocked2, planned2) = seed_blocked_with_plan();
    let batch = Memory::load(&kb2)
        .unwrap()
        .st
        .facts
        .values()
        .find(|fact| fact.note == planned2.id)
        .unwrap()
        .batch
        .clone();
    questions::undo_batch(&kb2, &batch, at("2026-12-23T09:30:00+07:00")).unwrap();
    assert!(
        !plan_visible(&retrieve(&kb2, &current_plan("Payment retry")), quote),
        "undone plan must not appear"
    );

    let (dir3, kb3, item3, _blocked3, _planned3) = seed_blocked_with_plan();
    file_item(
        &kb3,
        &dir3.path().join("resume"),
        "Payment retry resumed on 2027-01-03.",
        at("2027-01-03T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress", "quote": "Payment retry resumed on 2027-01-03.",
            "event": {
                "role": "observed", "basis": "explicit", "when": "2027-01-03",
                "date_text": "2027-01-03"
            }
        }),
    );
    let after = retrieve(&kb3, &current_plan("Payment retry"));
    let row = after
        .items
        .iter()
        .find(|row| row.id == format!("row:{item3}"))
        .unwrap();
    assert_eq!(
        row.fields.as_ref().unwrap()["status"],
        json!(ItemStatus::InProgress)
    );
    assert!(
        !plan_visible(&after, quote),
        "overtaken plan must not be presented as pending: {after:?}"
    );
    let _ = item;
}

#[test]
fn item_page_shows_live_plan_section_and_matches_rebuild() {
    let (dir, kb, item, _blocked, planned) = seed_blocked_with_plan();
    let before = page(&kb, &item);
    assert!(before.contains("- Status: blocked"), "{before}");
    assert!(before.contains("- Since: 2026-12-22"), "{before}");
    let quote = "Payment retry will restart on 2027-01-01 after approval.";
    assert!(before.contains("## Plans"), "{before}");
    assert!(before.contains("2027-01-01"), "{before}");
    assert!(before.contains("after approval"), "{before}");
    assert!(before.contains(quote), "{before}");
    assert!(before.contains("inbox/"), "{before}");

    let incremental = page(&kb, &item);
    filer::rebuild(&kb).unwrap();
    assert_eq!(page(&kb, &item), incremental);

    let only_plan = file_item(
        &kb,
        &dir.path().join("second-plan"),
        "Payment retry is also planned for a check-in on 2027-01-08 after approval.",
        at("2026-12-23T10:00:00+07:00"),
        json!({
            "type": "item", "op": "plan", "item": "Payment retry", "project": "Alpha",
            "quote": "Payment retry is also planned for a check-in on 2027-01-08 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-08",
                "date_text": "2027-01-08", "condition": "after approval"
            }
        }),
    );
    let changed = page(&kb, &item);
    assert_ne!(
        changed, incremental,
        "page must rewrite when only the plan changes"
    );
    assert!(changed.contains("2027-01-08"), "{changed}");
    assert!(changed.contains("- Status: blocked"), "{changed}");
    assert!(changed.contains("- Since: 2026-12-22"), "{changed}");
    filer::rebuild(&kb).unwrap();
    assert_eq!(page(&kb, &item), changed);
    let _ = (planned, only_plan);
}

#[test]
fn item_page_hides_retracted_undone_overtaken_and_other_project_plans() {
    let (dir, kb, item, _blocked, planned) = seed_blocked_with_plan();
    let quote = "Payment retry will restart on 2027-01-01 after approval.";
    file_item(
        &kb,
        &dir.path().join("other"),
        "Beta: Meadow cards are blocked.",
        at("2026-12-22T12:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Meadow cards", "project": "Beta",
            "to_status": "blocked", "quote": "Meadow cards are blocked."
        }),
    );
    let memory = Memory::load(&kb).unwrap();
    let meadow_id = memory
        .st
        .items
        .keys()
        .find(|id| {
            memory
                .reg
                .get(id)
                .is_some_and(|entity| entity.name == "Meadow cards")
        })
        .cloned()
        .unwrap();
    assert!(
        page(&kb, &item).contains(quote),
        "live plan must appear before retraction: {}",
        page(&kb, &item)
    );
    let meadow_page = page(&kb, &meadow_id);
    assert!(!meadow_page.contains(quote), "{meadow_page}");
    assert!(
        !page(&kb, &item).contains("Meadow cards"),
        "{}",
        page(&kb, &item)
    );

    let plan_id = plan_fact(&Memory::load(&kb).unwrap(), &planned);
    let retract = add(
        &kb,
        "Retract the planned restart for Payment retry.",
        at("2026-12-23T09:00:00+07:00"),
    );
    let reply = json!({"notes":[{
        "note": retract.id, "no_facts": false, "facts": [],
        "corrections": [{
            "op": "retract", "fact": plan_id, "quote": "Retract the planned restart for Payment retry."
        }]
    }]});
    file(
        &kb,
        &dir.path().join("retract"),
        &[retract],
        reply,
        at("2026-12-23T09:00:00+07:00"),
    );
    let retracted = page(&kb, &item);
    assert!(
        !retracted.contains(quote),
        "retracted plan must leave the page: {retracted}"
    );

    let (_dir2, kb2, item2, _blocked2, planned2) = seed_blocked_with_plan();
    assert!(
        page(&kb2, &item2).contains(quote),
        "live plan must appear before undo: {}",
        page(&kb2, &item2)
    );
    let batch = Memory::load(&kb2)
        .unwrap()
        .st
        .facts
        .values()
        .find(|fact| fact.note == planned2.id)
        .unwrap()
        .batch
        .clone();
    questions::undo_batch(&kb2, &batch, at("2026-12-23T09:30:00+07:00")).unwrap();
    let undone = page(&kb2, &item2);
    assert!(
        !undone.contains(quote),
        "undone plan must leave the page: {undone}"
    );

    let (dir3, kb3, item3, _blocked3, _planned3) = seed_blocked_with_plan();
    file_item(
        &kb3,
        &dir3.path().join("resume"),
        "Payment retry resumed on 2027-01-03.",
        at("2027-01-03T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress", "quote": "Payment retry resumed on 2027-01-03.",
            "event": {
                "role": "observed", "basis": "explicit", "when": "2027-01-03",
                "date_text": "2027-01-03"
            }
        }),
    );
    let overtaken = page(&kb3, &item3);
    assert!(overtaken.contains("- Status: in_progress"), "{overtaken}");
    assert!(
        !overtaken.contains(quote),
        "overtaken plan must not stay on the page: {overtaken}"
    );
}

fn seed_linked_feature() -> (
    common::personal::Fixture,
    EntityId,
    EntityId,
    EntityId,
    EntityId,
) {
    let case = common::personal::harbor();
    let f = common::personal::Fixture::seed_with_format(&case, 2);
    let parent = case.parent.as_ref().unwrap();
    let update = add(&f.kb, &case.text, case.at);
    personal_file(
        &f.kb,
        &f.dir.path().join("feature"),
        &update,
        vec![
            json!({
                "type": "item", "op": "status", "item": parent, "project": "Harbor",
                "to_status": case.status, "quote": "Harbor voucher feature is stopped by compliance",
                "event": { "role": "observed", "basis": case.basis, "reason": "stopped by compliance" }
            }),
            json!({
                "type": "item", "op": "status", "item": parent, "project": "Harbor",
                "to_status": "in_progress",
                "quote": "we will continue to run it again in 1/1/2027 after unblock",
                "event": {
                    "role": "planned", "basis": "explicit", "when": case.planned,
                    "date_text": "1/1/2027", "condition": case.condition
                }
            }),
        ],
    );
    let memory = Memory::load(&f.kb).unwrap();
    let feature = item_of(&memory, &update);
    let ui = f.sources["ui"].item.clone();
    let sort = f.sources["sort"].item.clone();
    let meadow = f.sources["meadow"].item.clone();
    (f, feature, ui, sort, meadow)
}

fn confirm_links(kb: &pith_core::kb::Kb, when: DateTime<FixedOffset>) {
    let memory = Memory::load(kb).unwrap();
    let questions: Vec<_> = questions::derive(&memory.k, &memory.reg, &memory.st)
        .into_iter()
        .filter(|question| question.link.is_some())
        .collect();
    assert_eq!(questions.len(), 1, "{questions:?}");
    questions::answer(kb, &questions[0], &AnswerOption::LinkBoth, when).unwrap();
}

fn follow_up_ids(
    kb: &pith_core::kb::Kb,
    text: &str,
    when: DateTime<FixedOffset>,
) -> BTreeSet<EntityId> {
    let note = add(kb, text, when);
    Memory::load(kb)
        .unwrap()
        .filing(std::slice::from_ref(&note), &Config::default())
        .entities
        .into_iter()
        .map(|entity| entity.id)
        .collect()
}

#[test]
fn follow_up_topic_children_pull_confirmed_parent() {
    let (f, feature, ui, sort, meadow) = seed_linked_feature();
    let kb = &f.kb;
    confirm_links(kb, at("2026-12-22T10:00:01+07:00"));
    let visible = follow_up_ids(
        kb,
        common::personal::harbor().follow_up.as_ref().unwrap(),
        at("2026-12-23T10:00:00+07:00"),
    );
    assert!(
        visible.contains(&ui) || visible.contains(&sort),
        "{visible:?}"
    );
    assert!(
        visible.contains(&feature),
        "topic-found children must pull the confirmed parent: {visible:?}"
    );
    assert!(
        !visible.contains(&meadow),
        "other project must stay out: {visible:?}"
    );
}

#[test]
fn follow_up_does_not_pull_parent_through_unconfirmed_or_excluded_links() {
    let (f, feature, ui, sort, meadow) = seed_linked_feature();
    let kb = &f.kb;
    let follow = common::personal::harbor().follow_up.unwrap();
    let unconfirmed = follow_up_ids(kb, &follow, at("2026-12-23T10:00:00+07:00"));
    assert!(
        !unconfirmed.contains(&feature),
        "unconfirmed link must not pull the parent: {unconfirmed:?}"
    );
    assert!(!unconfirmed.contains(&meadow), "{unconfirmed:?}");

    confirm_links(kb, at("2026-12-22T10:00:01+07:00"));
    let memory = Memory::load(kb).unwrap();
    let links: Vec<_> = memory
        .k
        .assertions
        .iter()
        .filter(|assertion| {
            matches!(
                &assertion.body,
                pith_core::assertions::AssertionBody::PartOf { from, to }
                    if to == &feature && (from == &ui || from == &sort)
            ) && memory
                .st
                .graph
                .edges
                .get(&assertion.id)
                .is_some_and(|edge| edge.confirmed)
        })
        .map(|assertion| assertion.id.clone())
        .collect();
    assert_eq!(links.len(), 2, "{links:?}");
    feedback::decide(
        kb,
        &DecisionRequest {
            expected_revision: memory.decision_revision(),
            candidate_ids: links.clone(),
            forget: links,
            exclude: true,
            ..Default::default()
        },
        at("2026-12-23T11:00:00+07:00"),
    )
    .unwrap();
    let excluded = follow_up_ids(kb, &follow, at("2026-12-23T12:00:00+07:00"));
    assert!(
        !excluded.contains(&feature),
        "excluded link must not pull the parent: {excluded:?}"
    );
    assert!(!excluded.contains(&meadow), "{excluded:?}");
}

#[test]
fn format_one_current_ask_and_item_page_stay_unchanged() {
    let (dir, kb) = setup();
    common::format_one(&kb);
    let note = file_item(
        &kb,
        &dir.path().join("f1"),
        "Payment retry is blocked.",
        at("2026-12-22T10:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Payment retry",
            "to_status": "blocked", "quote": "Payment retry is blocked."
        }),
    );
    let memory = Memory::load(&kb).unwrap();
    assert!(!memory.k.scoped_identity);
    let item = item_of(&memory, &note);
    let bundle = {
        let (loaded, idx) = memory::consistent(&kb).unwrap();
        loaded
            .retrieve(&idx, &current_plan("Payment retry"), 8_000)
            .unwrap()
    };
    assert!(
        bundle
            .items
            .iter()
            .any(|row| row.id == format!("row:{item}")),
        "{bundle:?}"
    );
    assert!(
        bundle.items.iter().any(|row| {
            row.kind == "note" && row.text.contains("Payment retry is blocked.")
        }),
        "format-1 Current Ask omitted validated search evidence: {bundle:?}"
    );
    let rendered = page(&kb, &item);
    assert!(!rendered.contains("## Plans"), "{rendered}");
}

const PLAN_QUOTE: &str = "Payment retry will restart on 2027-01-01 after approval.";
const TARGETLESS_QUOTE: &str =
    "Payment retry is planned for a check-in on 2027-01-01 after approval.";

fn assert_plan(kb: &pith_core::kb::Kb, quote: &str, pending: bool, case: &str) {
    let visible = ask_plan(kb, quote);
    assert_eq!(visible, pending, "{case}: pending={pending} visible={visible}");
}

#[test]
fn pending_plan_overtaken_rule_covers_status_target_and_recording() {
    // Early restart before the plan date still reaches the target status.
    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    file_observed_status(
        &kb,
        &dir.path().join("early"),
        "Payment retry resumed on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "in_progress",
        Some("2026-12-28"),
    );
    assert_plan(&kb, PLAN_QUOTE, false, "early restart");

    // A later blocked status does not restart the work.
    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    file_observed_status(
        &kb,
        &dir.path().join("still-blocked"),
        "Payment retry is still blocked on 2027-01-02.",
        at("2027-01-02T10:00:00+07:00"),
        "blocked",
        Some("2027-01-02"),
    );
    assert_plan(&kb, PLAN_QUOTE, true, "still blocked");

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    file_observed_status(
        &kb,
        &dir.path().join("done"),
        "Payment retry is done on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "done",
        Some("2026-12-28"),
    );
    assert_plan(&kb, PLAN_QUOTE, false, "done before plan date");

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    file_observed_status(
        &kb,
        &dir.path().join("dropped"),
        "Payment retry is dropped on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "dropped",
        Some("2026-12-28"),
    );
    assert_plan(&kb, PLAN_QUOTE, false, "dropped before plan date");

    let (dir, kb, _item, _planned) = seed_plan_without_target();
    file_observed_status(
        &kb,
        &dir.path().join("restart"),
        "Payment retry resumed on 2027-01-03.",
        at("2027-01-03T10:00:00+07:00"),
        "in_progress",
        Some("2027-01-03"),
    );
    assert!(
        plan_visible_on(
            &retrieve(&kb, &current_plan("Payment retry")),
            TARGETLESS_QUOTE,
            "2027-01-01"
        ),
        "plan without a target stays pending after in_progress"
    );

    let (dir, kb, _item, _planned) = seed_plan_without_target();
    file_observed_status(
        &kb,
        &dir.path().join("done"),
        "Payment retry is done on 2027-01-03.",
        at("2027-01-03T10:00:00+07:00"),
        "done",
        Some("2027-01-03"),
    );
    assert!(
        !plan_visible_on(
            &retrieve(&kb, &current_plan("Payment retry")),
            TARGETLESS_QUOTE,
            "2027-01-01"
        ),
        "plan without a target is overtaken by done"
    );

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    file_observed_status(
        &kb,
        &dir.path().join("backdated"),
        "Payment retry had resumed on 2026-12-21.",
        at("2026-12-23T10:00:00+07:00"),
        "in_progress",
        Some("2026-12-21"),
    );
    assert_plan(&kb, PLAN_QUOTE, true, "backdated before plan recorded");

    let (_dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    assert_plan(&kb, PLAN_QUOTE, true, "passed date with no restart");

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    file_observed_status(
        &kb,
        &dir.path().join("no-event"),
        "Payment retry resumed on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "in_progress",
        None,
    );
    assert_plan(&kb, PLAN_QUOTE, false, "status without event field");

    let (dir, kb, item, blocked, _planned) = seed_blocked_with_plan();
    let blocked_id = status_fact(&Memory::load(&kb).unwrap(), &item, ItemStatus::Blocked);
    questions::replace_field(
        &kb,
        &blocked_id,
        "status",
        "in_progress",
        at("2026-12-28T10:00:00+07:00"),
    )
    .unwrap();
    assert_plan(&kb, PLAN_QUOTE, false, "owner correction to target");
    let _ = (dir, blocked);

    let (_dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    append_status_without_event(
        &kb,
        &item,
        "Payment retry resumed on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        ItemStatus::InProgress,
        day("2026-12-28"),
    );
    assert_plan(&kb, PLAN_QUOTE, false, "status fact without Event assertion");

    let (dir, kb, _item, _blocked, planned) = seed_blocked_with_plan();
    let resume = file_observed_status(
        &kb,
        &dir.path().join("resume"),
        "Payment retry resumed on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "in_progress",
        Some("2026-12-28"),
    );
    assert_plan(&kb, PLAN_QUOTE, false, "overtaken before retract");
    let resume_id = Memory::load(&kb)
        .unwrap()
        .st
        .facts
        .values()
        .find(|fact| fact.note == resume.id)
        .unwrap()
        .id
        .clone();
    retract_fact(
        &kb,
        &dir.path().join("retract-resume"),
        &resume_id,
        "Retract the resume for Payment retry.",
        at("2026-12-29T10:00:00+07:00"),
    );
    assert_plan(&kb, PLAN_QUOTE, true, "retracted overtaking fact");
    let _ = planned;

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    let resume = file_observed_status(
        &kb,
        &dir.path().join("resume"),
        "Payment retry resumed on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "in_progress",
        Some("2026-12-28"),
    );
    let batch = Memory::load(&kb)
        .unwrap()
        .st
        .facts
        .values()
        .find(|fact| fact.note == resume.id)
        .unwrap()
        .batch
        .clone();
    questions::undo_batch(&kb, &batch, at("2026-12-29T10:00:00+07:00")).unwrap();
    assert_plan(&kb, PLAN_QUOTE, true, "undone overtaking fact");
}

#[test]
fn pending_plan_overtaken_rule_ignores_shuffled_log_order() {
    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan_shuffled();
    assert_plan(&kb, PLAN_QUOTE, true, "shuffled seed still pending");
    file_observed_status(
        &kb,
        &dir.path().join("early"),
        "Payment retry resumed on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "in_progress",
        Some("2026-12-28"),
    );
    assert_plan(&kb, PLAN_QUOTE, false, "shuffled early restart");

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan_shuffled();
    file_observed_status(
        &kb,
        &dir.path().join("still-blocked"),
        "Payment retry is still blocked on 2027-01-02.",
        at("2027-01-02T10:00:00+07:00"),
        "blocked",
        Some("2027-01-02"),
    );
    assert_plan(&kb, PLAN_QUOTE, true, "shuffled still blocked");

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan_shuffled();
    file_observed_status(
        &kb,
        &dir.path().join("done"),
        "Payment retry is done on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "done",
        Some("2026-12-28"),
    );
    assert_plan(&kb, PLAN_QUOTE, false, "shuffled done");

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan_shuffled();
    file_observed_status(
        &kb,
        &dir.path().join("dropped"),
        "Payment retry is dropped on 2026-12-28.",
        at("2026-12-28T10:00:00+07:00"),
        "dropped",
        Some("2026-12-28"),
    );
    assert_plan(&kb, PLAN_QUOTE, false, "shuffled dropped");

    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan_shuffled();
    file_observed_status(
        &kb,
        &dir.path().join("backdated"),
        "Payment retry had resumed on 2026-12-21.",
        at("2026-12-23T10:00:00+07:00"),
        "in_progress",
        Some("2026-12-21"),
    );
    assert_plan(&kb, PLAN_QUOTE, true, "shuffled backdated");
}

#[test]
fn later_plan_on_one_device_moves_the_earlier_plan() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    file_plan(
        &kb,
        &dir.path().join("moved"),
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        "2027-02-01",
        "in_progress",
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(
        !plan_visible(&bundle, PLAN_QUOTE),
        "moved plan must leave current Ask: {bundle:?}"
    );
    assert!(
        plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"),
        "newest plan stays pending: {bundle:?}"
    );
    let rendered = page(&kb, &item);
    let plans = page_section(&rendered, "Plans");
    let history = page_section(&rendered, "History");
    assert!(
        !plans.contains(PLAN_QUOTE),
        "moved plan must not stay under Plans: {rendered}"
    );
    assert!(plans.contains(MOVED_QUOTE), "{rendered}");
    assert!(history.contains("2027-01-01"), "{rendered}");
    assert!(history.contains(PLAN_QUOTE), "{rendered}");
    assert!(history.contains("after approval"), "{rendered}");
    assert!(history.contains("inbox/"), "{rendered}");
    assert!(history.contains("moved to 2027-02-01"), "{rendered}");
    assert!(
        !history.contains(MOVED_QUOTE),
        "newest plan stays under Plans: {rendered}"
    );
}

fn seed_history_item(
    kb: &pith_core::kb::Kb,
    batch_name: &str,
    title: &str,
    project: Option<&EntityId>,
    status: ItemStatus,
    when: DateTime<FixedOffset>,
    entities: Vec<EntityRecord>,
) -> EntityId {
    let note = add(kb, &format!("{title} ({status:?})"), when);
    let batch = BatchId::new(batch_name);
    let item = entity_id(EntityKind::Item, title);
    let fact = Fact {
        id: FactId::new(format!("f_{batch_name}")),
        note: note.id.clone(),
        batch: batch.clone(),
        body: FactBody::Item {
            op: ItemOp::Create,
            item: item.clone(),
            to: None,
            to_status: Some(status),
            due: None,
            project: project.cloned(),
            text: None,
        },
        when: Some(When::Day(when.date_naive())),
        when_text: None,
        quote: note.text.clone(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "review fixture".into(),
        at: when,
    };
    let filed = FiledLine {
        note: note.id,
        batch: batch.clone(),
        outcome: Outcome::Filed,
        at: when,
    };
    store::append_batch(kb, &batch, &[Record::Fact(fact)], &entities, &[filed], when).unwrap();
    item
}

fn seed_named_children() -> (tempfile::TempDir, pith_core::kb::Kb, EntityId, EntityId, EntityId) {
    let (dir, kb) = setup();
    format_two(&kb);
    let project = entity_id(EntityKind::Project, "Alpha");
    let parent = entity_id(EntityKind::Item, "Checkout pipeline");
    let card = entity_id(EntityKind::Item, "Card form");
    let receipt = entity_id(EntityKind::Item, "Receipt page");
    let create = |batch: &str, id: EntityId, kind, name: &str, when| EntityRecord {
        batch: BatchId::new(batch),
        op: EntityOp::Create {
            id,
            kind,
            name: name.into(),
        },
        status: Status::Confirmed,
        at: when,
    };
    let t_parent = at("2026-12-12T10:00:00+07:00");
    seed_history_item(
        &kb,
        "b_parent",
        "Checkout pipeline",
        Some(&project),
        ItemStatus::Open,
        t_parent,
        vec![
            create("b_parent", project.clone(), EntityKind::Project, "Alpha", t_parent),
            create(
                "b_parent",
                parent.clone(),
                EntityKind::Item,
                "Checkout pipeline",
                t_parent,
            ),
        ],
    );
    let t_card = at("2026-12-12T10:01:00+07:00");
    seed_history_item(
        &kb,
        "b_card",
        "Card form",
        Some(&project),
        ItemStatus::Open,
        t_card,
        vec![create("b_card", card.clone(), EntityKind::Item, "Card form", t_card)],
    );
    let t_receipt = at("2026-12-12T10:02:00+07:00");
    seed_history_item(
        &kb,
        "b_receipt",
        "Receipt page",
        Some(&project),
        ItemStatus::Open,
        t_receipt,
        vec![create(
            "b_receipt",
            receipt.clone(),
            EntityKind::Item,
            "Receipt page",
            t_receipt,
        )],
    );
    for i in 0..21 {
        let when = at("2026-12-13T10:00:00+07:00") + common::secs(60 * i);
        let title = format!("Inventory audit {i:02}");
        let batch = format!("b_gap_{i:02}");
        let item = entity_id(EntityKind::Item, &title);
        seed_history_item(
            &kb,
            &batch,
            &title,
            None,
            ItemStatus::Done,
            when,
            vec![create(&batch, item, EntityKind::Item, &title, when)],
        );
    }
    filer::rebuild(&kb).unwrap();
    let update = add(
        &kb,
        "Alpha: Checkout pipeline is blocked. Card form is part of Checkout pipeline. Receipt page is part of Checkout pipeline.",
        at("2026-12-22T10:00:00+07:00"),
    );
    personal_file(
        &kb,
        &dir.path().join("link"),
        &update,
        vec![json!({
            "type": "item", "op": "status", "item": "Checkout pipeline", "project": "Alpha",
            "to_status": "blocked",
            "quote": "Checkout pipeline is blocked.",
            "event": { "role": "observed", "basis": "explicit", "when": "2026-12-22",
                "date_text": "2026-12-22" }
        })],
    );
    let memory = Memory::load(&kb).unwrap();
    let questions: Vec<_> = questions::derive(&memory.k, &memory.reg, &memory.st)
        .into_iter()
        .filter(|question| question.link.is_some())
        .collect();
    if questions.is_empty() {
        panic!(
            "named-child fixture must propose parent links: {:?}",
            memory
                .k
                .assertions
                .iter()
                .filter(|assertion| matches!(
                    assertion.body,
                    pith_core::assertions::AssertionBody::PartOf { .. }
                ))
                .collect::<Vec<_>>()
        );
    }
    for question in &questions {
        questions::answer(
            &kb,
            question,
            &AnswerOption::LinkBoth,
            at("2026-12-22T10:00:01+07:00"),
        )
        .unwrap();
    }
    (dir, kb, parent, card, receipt)
}

#[test]
fn named_child_plus_topic_expansion_does_not_pull_siblings_through_parent() {
    let (_dir, kb, parent, card, receipt) = seed_named_children();
    let visible = follow_up_ids(
        &kb,
        "Card form is still waiting.",
        at("2026-12-23T10:00:00+07:00"),
    );
    assert!(visible.contains(&card), "named child must match: {visible:?}");
    assert!(
        visible.contains(&parent),
        "one hop from the named child must still pull the parent: {visible:?}"
    );
    assert!(
        !visible.contains(&receipt),
        "name match plus topic expansion must not pull siblings through the parent: {visible:?}"
    );
}

#[test]
fn write_all_keeps_future_format_refusal_and_rebuild_writes_plans() {
    let (_dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    let before = page(&kb, &item);
    assert!(before.contains("## Plans"), "{before}");
    filer::rebuild(&kb).unwrap();
    assert_eq!(page(&kb, &item), before);
    let memory = Memory::load(&kb).unwrap();
    views::write_all(&kb, &memory.st, &memory.reg, &memory.notes).unwrap();
    assert_eq!(page(&kb, &item), before);
}

#[test]
fn undone_replace_does_not_lend_its_time_to_an_earlier_status() {
    let (dir, kb) = setup();
    format_two(&kb);
    file_item(
        &kb,
        &dir.path().join("create"),
        "Alpha: Payment retry is open.",
        at("2026-12-20T10:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Payment retry", "project": "Alpha",
            "to_status": "open", "quote": "Payment retry is open."
        }),
    );
    let earlier = file_observed_status(
        &kb,
        &dir.path().join("earlier"),
        "Payment retry is still blocked on 2026-12-22.",
        at("2026-12-22T09:00:00+07:00"),
        "blocked",
        Some("2026-12-22"),
    );
    let earlier_id = Memory::load(&kb)
        .unwrap()
        .st
        .facts
        .values()
        .find(|fact| fact.note == earlier.id)
        .unwrap()
        .id
        .clone();
    questions::replace_field(
        &kb,
        &earlier_id,
        "status",
        "in_progress",
        at("2026-12-22T09:30:00+07:00"),
    )
    .unwrap();
    file_observed_status(
        &kb,
        &dir.path().join("block"),
        "Alpha: Payment retry is stopped by review.",
        at("2026-12-22T10:00:00+07:00"),
        "blocked",
        Some("2026-12-22"),
    );
    file_item(
        &kb,
        &dir.path().join("plan"),
        "Alpha: Payment retry will restart on 2027-01-01 after approval.",
        at("2026-12-22T11:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": "Payment retry will restart on 2027-01-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-01",
                "date_text": "2027-01-01", "condition": "after approval"
            }
        }),
    );
    assert_plan(&kb, PLAN_QUOTE, true, "earlier in_progress recorded before the plan");

    let memory = Memory::load(&kb).unwrap();
    let item = memory
        .st
        .items
        .keys()
        .find(|id| {
            memory
                .reg
                .get(id)
                .is_some_and(|entity| entity.name == "Payment retry")
        })
        .cloned()
        .unwrap();
    let blocked_id = status_fact(&memory, &item, ItemStatus::Blocked);
    let replace = questions::replace_field(
        &kb,
        &blocked_id,
        "status",
        "in_progress",
        at("2026-12-28T10:00:00+07:00"),
    )
    .unwrap();
    assert_plan(&kb, PLAN_QUOTE, false, "owner Replace to in_progress overtakes");
    questions::undo_batch(&kb, &replace, at("2026-12-29T10:00:00+07:00")).unwrap();
    assert_plan(
        &kb,
        PLAN_QUOTE,
        true,
        "undone Replace must not give its time to the earlier in_progress status",
    );

    let later = questions::replace_field(
        &kb,
        &earlier_id,
        "status",
        "in_progress",
        at("2026-12-28T11:00:00+07:00"),
    )
    .unwrap();
    questions::undo_batch(&kb, &later, at("2026-12-29T11:00:00+07:00")).unwrap();
    assert_plan(
        &kb,
        PLAN_QUOTE,
        true,
        "undone later Replace must not move the earlier status past the plan",
    );
}

#[test]
fn plan_chain_keeps_only_the_newest_pending() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    file_plan(
        &kb,
        &dir.path().join("feb"),
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        "2027-02-01",
        "in_progress",
    );
    file_plan(
        &kb,
        &dir.path().join("mar"),
        "Alpha: Payment retry will restart on 2027-03-01 after approval.",
        at("2026-12-26T10:00:00+07:00"),
        "2027-03-01",
        "in_progress",
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(!plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(!plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"), "{bundle:?}");
    assert!(
        plan_visible_on(
            &bundle,
            "Payment retry will restart on 2027-03-01 after approval.",
            "2027-03-01"
        ),
        "{bundle:?}"
    );
    let rendered = page(&kb, &item);
    let plans = page_section(&rendered, "Plans");
    let history = page_section(&rendered, "History");
    assert!(plans.contains("2027-03-01"), "{rendered}");
    assert!(!plans.contains(PLAN_QUOTE), "{rendered}");
    assert!(!plans.contains(MOVED_QUOTE), "{rendered}");
    assert!(history.contains(PLAN_QUOTE), "{rendered}");
    assert!(history.contains(MOVED_QUOTE), "{rendered}");
    assert!(history.contains("moved to 2027-03-01"), "{rendered}");
}

#[test]
fn retracting_the_newer_plan_restores_the_older_plan() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    let moved = file_plan(
        &kb,
        &dir.path().join("moved"),
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        "2027-02-01",
        "in_progress",
    );
    assert!(!ask_plan(&kb, PLAN_QUOTE));
    let plan_id = plan_fact(&Memory::load(&kb).unwrap(), &moved);
    retract_fact(
        &kb,
        &dir.path().join("retract-moved"),
        &plan_id,
        "Retract the February restart for Payment retry.",
        at("2026-12-25T09:00:00+07:00"),
    );
    assert!(
        ask_plan(&kb, PLAN_QUOTE),
        "retracting the newer plan must restore the older plan"
    );
    let rendered = page(&kb, &item);
    assert!(page_section(&rendered, "Plans").contains(PLAN_QUOTE), "{rendered}");
    assert!(
        !page_section(&rendered, "History").contains("moved to 2027-02-01"),
        "{rendered}"
    );
}

#[test]
fn two_devices_one_hour_apart_keep_both_plans() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    let note = add_captured_on(
        &kb,
        OTHER_DEVICE,
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-22T12:00:00+07:00"),
    );
    personal_file(
        &kb,
        &dir.path().join("other-device"),
        &note,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": MOVED_QUOTE,
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-02-01",
                "date_text": "2027-02-01", "condition": "after approval"
            }
        })],
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"), "{bundle:?}");
    let rendered = page(&kb, &item);
    let plans = page_section(&rendered, "Plans");
    assert!(plans.contains(PLAN_QUOTE), "{rendered}");
    assert!(plans.contains(MOVED_QUOTE), "{rendered}");
    assert!(
        !page_section(&rendered, "History").contains("moved to"),
        "{rendered}"
    );
}

#[test]
fn two_devices_forty_eight_hours_apart_move_the_older_plan() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    let note = add_captured_on(
        &kb,
        OTHER_DEVICE,
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T11:00:00+07:00"),
    );
    personal_file(
        &kb,
        &dir.path().join("other-device-later"),
        &note,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": MOVED_QUOTE,
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-02-01",
                "date_text": "2027-02-01", "condition": "after approval"
            }
        })],
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(!plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"), "{bundle:?}");
    let rendered = page(&kb, &item);
    assert!(!page_section(&rendered, "Plans").contains(PLAN_QUOTE), "{rendered}");
    assert!(
        page_section(&rendered, "History").contains("moved to 2027-02-01"),
        "{rendered}"
    );
}

#[test]
fn plans_with_different_target_statuses_both_stay() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    file_plan(
        &kb,
        &dir.path().join("done-plan"),
        "Alpha: Payment retry will finish on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        "2027-02-01",
        "done",
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(
        plan_visible_on(
            &bundle,
            "Payment retry will finish on 2027-02-01 after approval.",
            "2027-02-01"
        ),
        "{bundle:?}"
    );
    let rendered = page(&kb, &item);
    assert!(page_section(&rendered, "Plans").contains(PLAN_QUOTE), "{rendered}");
    assert!(
        page_section(&rendered, "Plans")
            .contains("Payment retry will finish on 2027-02-01 after approval."),
        "{rendered}"
    );
}

#[test]
fn plans_without_a_target_status_are_never_moved() {
    let (dir, kb, item, _planned) = seed_plan_without_target();
    file_item(
        &kb,
        &dir.path().join("later-checkin"),
        "Payment retry is planned for a check-in on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        json!({
            "type": "item", "op": "plan", "item": "Payment retry", "project": "Alpha",
            "quote": "Payment retry is planned for a check-in on 2027-02-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-02-01",
                "date_text": "2027-02-01", "condition": "after approval"
            }
        }),
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(plan_visible(&bundle, TARGETLESS_QUOTE), "{bundle:?}");
    assert!(
        plan_visible_on(
            &bundle,
            "Payment retry is planned for a check-in on 2027-02-01 after approval.",
            "2027-02-01"
        ),
        "{bundle:?}"
    );
    let rendered = page(&kb, &item);
    assert!(
        page_section(&rendered, "Plans").contains(TARGETLESS_QUOTE),
        "{rendered}"
    );
}

#[test]
fn undated_newer_plan_moves_nothing() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    file_item(
        &kb,
        &dir.path().join("undated"),
        "Alpha: Payment retry will restart after approval.",
        at("2026-12-24T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": "Payment retry will restart after approval.",
            "event": {
                "role": "planned", "basis": "unknown", "condition": "after approval"
            }
        }),
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(
        bundle.items.iter().any(|item| {
            item.quote.as_deref() == Some("Payment retry will restart after approval.")
                && item.text.contains("planned")
        }),
        "{bundle:?}"
    );
    let rendered = page(&kb, &item);
    assert!(page_section(&rendered, "Plans").contains(PLAN_QUOTE), "{rendered}");
}

fn seed_confirmed_blocked_with_plan() -> (tempfile::TempDir, pith_core::kb::Kb, EntityId) {
    let (dir, kb) = setup();
    format_two(&kb);
    let create_at = at("2026-12-20T10:00:00+07:00");
    let block_at = at("2026-12-22T10:00:00+07:00");
    let plan_at = at("2026-12-22T11:00:00+07:00");
    let created = add(&kb, "Alpha: Payment retry is open.", create_at);
    let blocked = add(&kb, "Alpha: Payment retry is stopped by review.", block_at);
    let planned = add(
        &kb,
        "Alpha: Payment retry will restart on 2027-01-01 after approval.",
        plan_at,
    );
    let batch = BatchId::new("b_confirmedplan");
    let project = entity_id(EntityKind::Project, "Alpha");
    let item = entity_id(EntityKind::Item, "Payment retry");
    let entities = vec![
        EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Create {
                id: project.clone(),
                kind: EntityKind::Project,
                name: "Alpha".into(),
            },
            status: Status::Confirmed,
            at: create_at,
        },
        EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Create {
                id: item.clone(),
                kind: EntityKind::Item,
                name: "Payment retry".into(),
            },
            status: Status::Confirmed,
            at: create_at,
        },
    ];
    let create = Fact {
        id: FactId::new("f_confirmed_create"),
        note: created.id.clone(),
        batch: batch.clone(),
        body: FactBody::Item {
            op: ItemOp::Create,
            item: item.clone(),
            to: None,
            to_status: Some(ItemStatus::Open),
            due: None,
            project: Some(project.clone()),
            text: None,
        },
        when: Some(When::Day(day("2026-12-20"))),
        when_text: None,
        quote: "Payment retry is open.".into(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "review fixture".into(),
        at: create_at,
    };
    let block = Fact {
        id: FactId::new("f_confirmed_block"),
        note: blocked.id.clone(),
        batch: batch.clone(),
        body: FactBody::Item {
            op: ItemOp::Status,
            item: item.clone(),
            to: None,
            to_status: Some(ItemStatus::Blocked),
            due: None,
            project: Some(project.clone()),
            text: None,
        },
        when: Some(When::Day(day("2026-12-22"))),
        when_text: None,
        quote: "Payment retry is stopped by review.".into(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "review fixture".into(),
        at: block_at,
    };
    let plan = Fact {
        id: FactId::new("f_confirmed_plan"),
        note: planned.id.clone(),
        batch: batch.clone(),
        body: FactBody::Item {
            op: ItemOp::Plan,
            item: item.clone(),
            to: None,
            to_status: Some(ItemStatus::InProgress),
            due: None,
            project: Some(project.clone()),
            text: None,
        },
        when: Some(When::Day(day("2027-01-01"))),
        when_text: None,
        quote: PLAN_QUOTE.into(),
        speaker: None,
        status: Status::Confirmed,
        doubts: vec![],
        by: "review fixture".into(),
        at: plan_at,
    };
    let assertions = [
        (&created, &create, pith_core::assertions::EventRole::Observed, None),
        (&blocked, &block, pith_core::assertions::EventRole::Observed, None),
        (
            &planned,
            &plan,
            pith_core::assertions::EventRole::Planned,
            Some("after approval"),
        ),
    ]
    .into_iter()
    .map(|(note, fact, role, condition)| pith_core::assertions::Assertion {
        v: pith_core::assertions::VERSION,
        id: pith_core::ids::new_assertion_id(),
        device: kb.device.clone(),
        batch: batch.clone(),
        at: fact.at,
        origin: pith_core::assertions::AssertionOrigin::Extraction,
        status: Status::Confirmed,
        project: Some(project.clone()),
        generated_from: Some(note.id.clone()),
        body: pith_core::assertions::AssertionBody::Event {
            fact: fact.id.clone(),
            role,
            basis: pith_core::assertions::EventBasis::Explicit,
            when: fact.when.clone(),
            condition: condition.map(str::to_string),
            reason: None,
        },
        valid_from: None,
        valid_until: None,
        sources: vec![pith_core::assertions::AssertionSource {
            note: note.id.clone(),
            fact: Some(fact.id.clone()),
            quote: fact.quote.clone(),
        }],
        depends_on: vec![],
        replaces: vec![],
    })
    .collect::<Vec<_>>();
    let filed = [&created, &blocked, &planned]
        .into_iter()
        .map(|note| FiledLine {
            note: note.id.clone(),
            batch: batch.clone(),
            outcome: Outcome::Filed,
            at: note.captured_at,
        })
        .collect::<Vec<_>>();
    store::append_batch_with_assertions(
        &kb,
        &batch,
        &[Record::Fact(create), Record::Fact(block), Record::Fact(plan)],
        &entities,
        &filed,
        &assertions,
        plan_at,
    )
    .unwrap();
    filer::rebuild(&kb).unwrap();
    (dir, kb, item)
}

#[test]
fn unconfirmed_newer_plan_does_not_move_a_confirmed_older_plan() {
    let (dir, kb, item) = seed_confirmed_blocked_with_plan();
    file_item(
        &kb,
        &dir.path().join("unsure"),
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": MOVED_QUOTE,
            "unsure": true,
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-02-01",
                "date_text": "2027-02-01", "condition": "after approval"
            }
        }),
    );
    let memory = Memory::load(&kb).unwrap();
    let older = memory
        .k
        .assertions
        .iter()
        .find(|assertion| {
            matches!(
                &assertion.body,
                pith_core::assertions::AssertionBody::Event {
                    role: pith_core::assertions::EventRole::Planned,
                    when: Some(When::Day(when)),
                    ..
                } if *when == day("2027-01-01")
            )
        })
        .expect("older plan");
    let newer = memory
        .k
        .assertions
        .iter()
        .find(|assertion| {
            matches!(
                &assertion.body,
                pith_core::assertions::AssertionBody::Event {
                    role: pith_core::assertions::EventRole::Planned,
                    when: Some(When::Day(when)),
                    ..
                } if *when == day("2027-02-01")
            )
        })
        .expect("newer plan");
    assert_eq!(older.status, Status::Confirmed);
    assert_eq!(newer.status, Status::Unconfirmed);
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"), "{bundle:?}");
    let rendered = page(&kb, &item);
    assert!(page_section(&rendered, "Plans").contains(PLAN_QUOTE), "{rendered}");
    assert!(page_section(&rendered, "Plans").contains(MOVED_QUOTE), "{rendered}");
}

#[test]
fn two_plans_from_the_same_note_both_stay() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    let note = add(
        &kb,
        "Alpha: Payment retry will restart on 2027-02-01 after approval. Payment retry will restart on 2027-03-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
    );
    personal_file(
        &kb,
        &dir.path().join("same-note"),
        &note,
        vec![
            json!({
                "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
                "to_status": "in_progress",
                "quote": MOVED_QUOTE,
                "event": {
                    "role": "planned", "basis": "explicit", "when": "2027-02-01",
                    "date_text": "2027-02-01", "condition": "after approval"
                }
            }),
            json!({
                "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
                "to_status": "in_progress",
                "quote": "Payment retry will restart on 2027-03-01 after approval.",
                "event": {
                    "role": "planned", "basis": "explicit", "when": "2027-03-01",
                    "date_text": "2027-03-01", "condition": "after approval"
                }
            }),
        ],
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(
        !plan_visible(&bundle, PLAN_QUOTE),
        "the earlier note's plan is still moved by a later note: {bundle:?}"
    );
    assert!(plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"), "{bundle:?}");
    assert!(
        plan_visible_on(
            &bundle,
            "Payment retry will restart on 2027-03-01 after approval.",
            "2027-03-01"
        ),
        "{bundle:?}"
    );
    let rendered = page(&kb, &item);
    let plans = page_section(&rendered, "Plans");
    assert!(plans.contains(MOVED_QUOTE), "{rendered}");
    assert!(
        plans.contains("Payment retry will restart on 2027-03-01 after approval."),
        "{rendered}"
    );
}

#[test]
fn a_plan_on_another_item_or_project_does_not_move() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    file_item(
        &kb,
        &dir.path().join("other-item"),
        "Alpha: Meadow cards will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Meadow cards", "project": "Alpha",
            "to_status": "blocked",
            "quote": "Meadow cards will restart on 2027-02-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-02-01",
                "date_text": "2027-02-01", "condition": "after approval"
            }
        }),
    );
    file_item(
        &kb,
        &dir.path().join("other-project"),
        "Beta: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T11:00:00+07:00"),
        json!({
            "type": "item", "op": "create", "item": "Payment retry", "project": "Beta",
            "to_status": "blocked",
            "quote": "Payment retry will restart on 2027-02-01 after approval.",
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-02-01",
                "date_text": "2027-02-01", "condition": "after approval"
            }
        }),
    );
    assert!(ask_plan(&kb, PLAN_QUOTE));
    let rendered = page(&kb, &item);
    assert!(page_section(&rendered, "Plans").contains(PLAN_QUOTE), "{rendered}");
}

#[test]
fn a_newer_plan_with_an_earlier_date_still_moves_the_older_plan() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    file_plan(
        &kb,
        &dir.path().join("feb"),
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        "2027-02-01",
        "in_progress",
    );
    file_plan(
        &kb,
        &dir.path().join("jan15"),
        "Alpha: Payment retry will restart on 2027-01-15 after approval.",
        at("2026-12-26T10:00:00+07:00"),
        "2027-01-15",
        "in_progress",
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(!plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(!plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"), "{bundle:?}");
    assert!(
        plan_visible_on(
            &bundle,
            "Payment retry will restart on 2027-01-15 after approval.",
            "2027-01-15"
        ),
        "{bundle:?}"
    );
    let rendered = page(&kb, &item);
    assert!(
        page_section(&rendered, "History").contains("moved to 2027-01-15"),
        "{rendered}"
    );
    assert!(
        page_section(&rendered, "Plans")
            .contains("Payment retry will restart on 2027-01-15 after approval."),
        "{rendered}"
    );
}

#[test]
fn overtaken_after_the_move_leaves_neither_plan_pending() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    file_plan(
        &kb,
        &dir.path().join("moved"),
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        "2027-02-01",
        "in_progress",
    );
    file_observed_status(
        &kb,
        &dir.path().join("resume"),
        "Payment retry resumed on 2027-02-02.",
        at("2027-02-02T10:00:00+07:00"),
        "in_progress",
        Some("2027-02-02"),
    );
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(!plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(!plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"), "{bundle:?}");
    let rendered = page(&kb, &item);
    assert!(!page_section(&rendered, "Plans").contains(PLAN_QUOTE), "{rendered}");
    assert!(!page_section(&rendered, "Plans").contains(MOVED_QUOTE), "{rendered}");
}

#[test]
fn moved_plan_page_matches_rebuild() {
    let (dir, kb, item, _blocked, _planned) = seed_blocked_with_plan();
    file_plan(
        &kb,
        &dir.path().join("moved"),
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        "2027-02-01",
        "in_progress",
    );
    let incremental = page(&kb, &item);
    filer::rebuild(&kb).unwrap();
    assert_eq!(page(&kb, &item), incremental);
    assert!(
        page_section(&incremental, "History").contains("moved to 2027-02-01"),
        "{incremental}"
    );
}

#[test]
fn moved_plans_do_not_depend_on_log_order() {
    let (dir, kb) = setup();
    format_two(&kb);
    let created = add(
        &kb,
        "Alpha: Payment retry is open.",
        at("2026-12-20T10:00:00+07:00"),
    );
    let blocked = add(
        &kb,
        "Alpha: Payment retry is stopped by review.",
        at("2026-12-22T10:00:00+07:00"),
    );
    let first = add(
        &kb,
        "Alpha: Payment retry will restart on 2027-01-01 after approval.",
        at("2026-12-22T11:00:00+07:00"),
    );
    let second = add(
        &kb,
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
    );
    personal_file(
        &kb,
        &dir.path().join("create"),
        &created,
        vec![json!({
            "type": "item", "op": "create", "item": "Payment retry", "project": "Alpha",
            "to_status": "open", "quote": "Payment retry is open."
        })],
    );
    personal_file(
        &kb,
        &dir.path().join("second"),
        &second,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": MOVED_QUOTE,
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-02-01",
                "date_text": "2027-02-01", "condition": "after approval"
            }
        })],
    );
    personal_file(
        &kb,
        &dir.path().join("first"),
        &first,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "in_progress",
            "quote": PLAN_QUOTE,
            "event": {
                "role": "planned", "basis": "explicit", "when": "2027-01-01",
                "date_text": "2027-01-01", "condition": "after approval"
            }
        })],
    );
    personal_file(
        &kb,
        &dir.path().join("block"),
        &blocked,
        vec![json!({
            "type": "item", "op": "status", "item": "Payment retry", "project": "Alpha",
            "to_status": "blocked", "quote": "Payment retry is stopped by review.",
            "event": { "role": "observed", "basis": "explicit", "when": "2026-12-22",
                "date_text": "2026-12-22", "reason": "stopped by review" }
        })],
    );
    let memory = Memory::load(&kb).unwrap();
    let item = item_of(&memory, &created);
    let bundle = retrieve(&kb, &current_plan("Payment retry"));
    assert!(!plan_visible(&bundle, PLAN_QUOTE), "{bundle:?}");
    assert!(plan_visible_on(&bundle, MOVED_QUOTE, "2027-02-01"), "{bundle:?}");
    let rendered = page(&kb, &item);
    assert!(
        page_section(&rendered, "History").contains("moved to 2027-02-01"),
        "{rendered}"
    );
}

#[test]
fn history_ask_returns_the_moved_plan_with_its_original_date() {
    let (dir, kb, _item, _blocked, _planned) = seed_blocked_with_plan();
    file_plan(
        &kb,
        &dir.path().join("moved"),
        "Alpha: Payment retry will restart on 2027-02-01 after approval.",
        at("2026-12-24T10:00:00+07:00"),
        "2027-02-01",
        "in_progress",
    );
    let current = retrieve(&kb, &current_plan("Payment retry"));
    assert!(!plan_visible(&current, PLAN_QUOTE), "{current:?}");
    let history = retrieve(&kb, &history_plan("Payment retry"));
    assert!(
        plan_visible(&history, PLAN_QUOTE),
        "history Ask must keep the older plan on its original date: {history:?}"
    );
    assert!(
        history.items.iter().any(|item| {
            item.quote.as_deref() == Some(PLAN_QUOTE) && item.date == Some(day("2027-01-01"))
        }),
        "{history:?}"
    );
}

fn timing_status_store(status_facts: usize) -> (tempfile::TempDir, pith_core::kb::Kb) {
    let (dir, kb) = setup();
    format_two(&kb);
    let when = at("2026-12-22T10:00:00+07:00");
    let note = add(&kb, "Alpha timing store", when);
    let batch = BatchId::new("b_timing");
    let project = entity_id(EntityKind::Project, "Alpha");
    let mut entities = vec![EntityRecord {
        batch: batch.clone(),
        op: EntityOp::Create {
            id: project.clone(),
            kind: EntityKind::Project,
            name: "Alpha".into(),
        },
        status: Status::Confirmed,
        at: when,
    }];
    let mut records = Vec::new();
    let mut assertions = Vec::new();
    let plans = 50usize;
    for i in 0..plans {
        let title = format!("Plan item {i:02}");
        let item = entity_id(EntityKind::Item, &title);
        entities.push(EntityRecord {
            batch: batch.clone(),
            op: EntityOp::Create {
                id: item.clone(),
                kind: EntityKind::Item,
                name: title.clone(),
            },
            status: Status::Confirmed,
            at: when,
        });
        let create = Fact {
            id: FactId::new(format!("f_create_{i:02}")),
            note: note.id.clone(),
            batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Create,
                item: item.clone(),
                to: None,
                to_status: Some(ItemStatus::Open),
                due: None,
                project: Some(project.clone()),
                text: None,
            },
            when: Some(When::Day(day("2026-12-20"))),
            when_text: None,
            quote: "Alpha timing store".into(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "timing fixture".into(),
            at: at("2026-12-20T10:00:00+07:00"),
        };
        let blocked = Fact {
            id: FactId::new(format!("f_block_{i:02}")),
            note: note.id.clone(),
            batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Status,
                item: item.clone(),
                to: None,
                to_status: Some(ItemStatus::Blocked),
                due: None,
                project: Some(project.clone()),
                text: None,
            },
            when: Some(When::Day(day("2026-12-22"))),
            when_text: None,
            quote: "Alpha timing store".into(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "timing fixture".into(),
            at: when,
        };
        let plan_at = at("2026-12-22T11:00:00+07:00");
        let planned = Fact {
            id: FactId::new(format!("f_plan_{i:02}")),
            note: note.id.clone(),
            batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Plan,
                item: item.clone(),
                to: None,
                to_status: Some(ItemStatus::InProgress),
                due: None,
                project: Some(project.clone()),
                text: None,
            },
            when: Some(When::Day(day("2027-01-01"))),
            when_text: None,
            quote: "Alpha timing store".into(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "timing fixture".into(),
            at: plan_at,
        };
        assertions.push(pith_core::assertions::Assertion {
            v: pith_core::assertions::VERSION,
            id: pith_core::ids::new_assertion_id(),
            device: kb.device.clone(),
            batch: batch.clone(),
            at: plan_at,
            origin: pith_core::assertions::AssertionOrigin::Extraction,
            status: Status::Confirmed,
            project: Some(project.clone()),
            generated_from: Some(note.id.clone()),
            body: pith_core::assertions::AssertionBody::Event {
                fact: planned.id.clone(),
                role: pith_core::assertions::EventRole::Planned,
                basis: pith_core::assertions::EventBasis::Explicit,
                when: Some(When::Day(day("2027-01-01"))),
                condition: None,
                reason: None,
            },
            valid_from: None,
            valid_until: None,
            sources: vec![pith_core::assertions::AssertionSource {
                note: note.id.clone(),
                fact: Some(planned.id.clone()),
                quote: planned.quote.clone(),
            }],
            depends_on: vec![],
            replaces: vec![],
        });
        records.push(Record::Fact(create));
        records.push(Record::Fact(blocked));
        records.push(Record::Fact(planned));
    }
    let mut written = plans * 2;
    let mut extra = 0usize;
    while written < status_facts {
        let item_index = extra % plans;
        let title = format!("Plan item {item_index:02}");
        let item = entity_id(EntityKind::Item, &title);
        records.push(Record::Fact(Fact {
            id: FactId::new(format!("f_status_{extra:05}")),
            note: note.id.clone(),
            batch: batch.clone(),
            body: FactBody::Item {
                op: ItemOp::Status,
                item,
                to: None,
                to_status: Some(ItemStatus::Blocked),
                due: None,
                project: Some(project.clone()),
                text: None,
            },
            when: Some(When::Day(day("2026-12-22"))),
            when_text: None,
            quote: "Alpha timing store".into(),
            speaker: None,
            status: Status::Confirmed,
            doubts: vec![],
            by: "timing fixture".into(),
            at: when + common::secs(extra as i64 + 1),
        }));
        written += 1;
        extra += 1;
    }
    let filed = FiledLine {
        note: note.id,
        batch: batch.clone(),
        outcome: Outcome::Filed,
        at: when,
    };
    store::append_batch_with_assertions(
        &kb,
        &batch,
        &records,
        &entities,
        &[filed],
        &assertions,
        when,
    )
    .unwrap();
    filer::rebuild(&kb).unwrap();
    (dir, kb)
}

fn time_current_retrieve(kb: &pith_core::kb::Kb) -> std::time::Duration {
    let (memory, idx) = memory::consistent(kb).unwrap();
    let plan = QueryPlan {
        entities: vec![],
        types: vec!["item".into()],
        from: None,
        to: None,
        known_at: None,
        effective_on: None,
        mode: Mode::Current,
        terms: vec![],
    };
    let start = std::time::Instant::now();
    let bundle = memory.retrieve(&idx, &plan, 8_000_000).unwrap();
    let elapsed = start.elapsed();
    assert!(
        bundle.items.iter().any(|item| item.text.contains("planned")),
        "timing store must retrieve live plans"
    );
    elapsed
}

#[test]
#[ignore = "release timing for pending plan scans"]
fn pending_plans_timing_grows_linearly_with_status_facts() {
    let (_dir_small, small) = timing_status_store(2_000);
    let (_dir_large, large) = timing_status_store(8_000);
    let small_elapsed = time_current_retrieve(&small);
    let large_elapsed = time_current_retrieve(&large);
    let ratio = large_elapsed.as_secs_f64() / small_elapsed.as_secs_f64().max(1e-9);
    eprintln!(
        "pending plans retrieve: 2000 facts {:?}, 8000 facts {:?}, ratio {ratio:.2}",
        small_elapsed, large_elapsed
    );
}
